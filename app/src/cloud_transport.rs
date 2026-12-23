//! Opt-in Supabase REST client. Constructing it performs no I/O. Callers must
//! invoke account/upload actions explicitly. No credentials are persisted or logged.
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value};
use std::{
    fmt,
    io::{self, Read, Write},
    sync::Arc,
    time::Duration,
};

const MAX: usize = 8 * 1024 * 1024;
const AUTH_MAX: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CloudError {
    Config,
    Input,
    Scope,
    Auth,
    Forbidden,
    Rate,
    Conflict,
    Unavailable,
    Network,
    Protocol,
    TooLarge,
    Redirect,
}
impl fmt::Display for CloudError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Config => "Нужны HTTPS-адрес проекта Supabase и его публичный ключ sb_publishable_.",
            Self::Input => "Проверь адрес почты и пароль.", Self::Scope => "Снимок или сессия принадлежат другому аккаунту или серверу.",
            Self::Auth => "Вход не подтверждён или сессия истекла. Войди снова.", Self::Forbidden => "Сервер не разрешил доступ к данным аккаунта.",
            Self::Rate => "Слишком много запросов. Повтори позже.", Self::Conflict => "Библиотека изменилась на другом устройстве. Загрузи свежую копию перед повтором.",
            Self::Unavailable => "Облачный сервис недоступен. Проверь настройки проекта и попробуй позже.",
            Self::Network => "Не удалось подтвердить результат запроса. Проверь соединение и загрузи состояние перед повтором.",
            Self::Protocol => "Ответ сервера не соответствует формату приложения.", Self::TooLarge => "Облачные данные превышают лимит размера.",
            Self::Redirect => "Сервер предложил перенаправление. Запрос не продолжен.",
        })
    }
}
impl std::error::Error for CloudError {}

#[derive(Clone)]
pub struct PublicConfig {
    origin: String,
    key: String,
}
impl PublicConfig {
    pub fn new(origin: &str, publishable: &str) -> Result<Self, CloudError> {
        let origin = origin.trim().strip_suffix('/').unwrap_or(origin.trim());
        let id = origin
            .strip_prefix("https://")
            .and_then(|h| h.strip_suffix(".supabase.co"))
            .ok_or(CloudError::Config)?;
        let publishable = publishable.trim();
        let k = publishable
            .strip_prefix("sb_publishable_")
            .ok_or(CloudError::Config)?;
        if id.is_empty()
            || id.len() > 63
            || !id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            || !(8..=256).contains(&k.len())
            || !k
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err(CloudError::Config);
        }
        Ok(Self {
            origin: origin.to_owned(),
            key: publishable.to_owned(),
        })
    }
}
impl PublicConfig {
    pub fn origin(&self) -> &str {
        &self.origin
    }
    pub fn key(&self) -> &str {
        &self.key
    }
}
#[derive(Clone)]
pub struct Session {
    origin: String,
    user: String,
    bearer: String,
    refresh: String,
}
impl Session {
    pub fn user_id(&self) -> &str {
        &self.user
    }
    pub fn refresh_token(&self) -> &str {
        &self.refresh
    }
}
// Metadata is private so a snapshot from a different owner/project cannot be used for writes.
#[derive(Clone)]
pub struct RemoteSnapshot {
    pub state: Option<Value>,
    origin: String,
    user: String,
    revision: Option<String>,
}
#[derive(Clone)]
pub struct Client {
    config: PublicConfig,
    transport: Arc<dyn Transport>,
}
struct Request<'a> {
    method: &'static str,
    path: String,
    bearer: Option<&'a str>,
    body: Option<Vec<u8>>,
    ret: bool,
    cap: usize,
}
struct Reply {
    status: u16,
    body: Vec<u8>,
}
trait Transport: Send + Sync {
    fn send(&self, cfg: &PublicConfig, req: Request<'_>) -> Result<Reply, CloudError>;
}
struct Https(ureq::Agent);
impl Transport for Https {
    fn send(&self, cfg: &PublicConfig, req: Request<'_>) -> Result<Reply, CloudError> {
        let mut r = self
            .0
            .request(req.method, &format!("{}{}", cfg.origin, req.path))
            .set("apikey", &cfg.key)
            .set("Accept", "application/json");
        if let Some(b) = req.bearer {
            r = r.set("Authorization", &format!("Bearer {b}"));
        }
        if req.ret {
            r = r.set("Prefer", "return=representation");
        }
        let raw = match req.body {
            Some(b) => r.set("Content-Type", "application/json").send_bytes(&b),
            None => r.call(),
        };
        let raw = match raw {
            Ok(r) | Err(ureq::Error::Status(_, r)) => r,
            Err(ureq::Error::Transport(_)) => return Err(CloudError::Network),
        };
        let status = raw.status();
        // Never echo or parse a server's error response, which may contain secrets.
        if !(200..300).contains(&status) {
            return Ok(Reply {
                status,
                body: vec![],
            });
        }
        let mut body = Vec::new();
        raw.into_reader()
            .take(req.cap as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|_| CloudError::Network)?;
        if body.len() > req.cap {
            return Err(CloudError::TooLarge);
        }
        Ok(Reply { status, body })
    }
}
struct Capped(Vec<u8>, usize);
impl Write for Capped {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.0.len().saturating_add(buf.len()) > self.1 {
            return Err(io::Error::other("size limit"));
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn encode(v: &impl serde::Serialize, cap: usize) -> Result<Vec<u8>, CloudError> {
    let mut b = Capped(Vec::new(), cap);
    serde_json::to_writer(&mut b, v).map_err(|_| CloudError::TooLarge)?;
    Ok(b.0)
}
fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}
fn pct(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            o.push(b as char)
        } else {
            use fmt::Write;
            let _ = write!(o, "%{b:02X}");
        }
    }
    o
}
fn revision(s: &str) -> Option<DateTime<Utc>> {
    (s.len() <= 40 && s.is_ascii())
        .then(|| DateTime::parse_from_rfc3339(s).ok())
        .flatten()
        .map(|t| t.with_timezone(&Utc))
}
impl Client {
    pub fn new(config: PublicConfig) -> Self {
        let a = ureq::AgentBuilder::new()
            .https_only(true)
            .redirects(0)
            .try_proxy_from_env(false)
            .timeout_connect(Duration::from_secs(8))
            .timeout_read(Duration::from_secs(15))
            .timeout_write(Duration::from_secs(15))
            .timeout(Duration::from_secs(30))
            .build();
        Self {
            config,
            transport: Arc::new(Https(a)),
        }
    }
    fn call(&self, r: Request<'_>) -> Result<Value, CloudError> {
        let cap = r.cap;
        let is_auth = r.path.starts_with("/auth/");
        let res = self.transport.send(&self.config, r)?;
        match res.status {
            200..=299 => {}
            300..=399 => return Err(CloudError::Redirect),
            401 => return Err(CloudError::Auth),
            403 => return Err(CloudError::Forbidden),
            400 | 422 if is_auth => return Err(CloudError::Auth),
            409 => return Err(CloudError::Conflict),
            429 => return Err(CloudError::Rate),
            _ => return Err(CloudError::Unavailable),
        }
        if res.body.len() > cap {
            return Err(CloudError::TooLarge);
        }
        serde_json::from_slice(&res.body).map_err(|_| CloudError::Protocol)
    }
    fn auth(&self, path: &str, email: &str, password: &str) -> Result<Value, CloudError> {
        let email = email.trim();
        if email.is_empty()
            || email.len() > 320
            || !email.contains('@')
            || email.chars().any(|c| c.is_control())
            || password.is_empty()
            || password.len() > 1024
        {
            return Err(CloudError::Input);
        }
        self.call(Request {
            method: "POST",
            path: path.into(),
            bearer: None,
            body: Some(encode(
                &json!({"email":email,"password":password}),
                AUTH_MAX,
            )?),
            ret: false,
            cap: AUTH_MAX,
        })
    }
    fn session_from(&self, d: &Value) -> Result<Session, CloudError> {
        let user = d
            .pointer("/user/id")
            .and_then(Value::as_str)
            .filter(|s| uuid(s))
            .ok_or(CloudError::Protocol)?;
        let tok = d["access_token"]
            .as_str()
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 16384
                    && s.bytes().all(|b| {
                        b.is_ascii_alphanumeric()
                            || matches!(b, b'-' | b'.' | b'_' | b'~' | b'+' | b'/' | b'=')
                    })
            })
            .ok_or(CloudError::Protocol)?;
        let refresh = d["refresh_token"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 16384 && !s.chars().any(|c| c.is_control()))
            .unwrap_or("")
            .to_string();
        Ok(Session {
            origin: self.config.origin.clone(),
            user: user.to_ascii_lowercase(),
            bearer: tok.into(),
            refresh,
        })
    }
    pub fn sign_in(&self, email: &str, password: &str) -> Result<Session, CloudError> {
        let d = self.auth("/auth/v1/token?grant_type=password", email, password)?;
        self.session_from(&d)
    }
    /// Восстановление сессии после перезапуска без пароля.
    pub fn refresh(&self, refresh_token: &str) -> Result<Session, CloudError> {
        if refresh_token.is_empty() || refresh_token.len() > 16384 {
            return Err(CloudError::Input);
        }
        let d = self.call(Request {
            method: "POST",
            path: "/auth/v1/token?grant_type=refresh_token".into(),
            bearer: None,
            body: Some(encode(
                &json!({"refresh_token": refresh_token}),
                AUTH_MAX,
            )?),
            ret: false,
            cap: AUTH_MAX,
        })?;
        self.session_from(&d)
    }
    pub fn sign_up(&self, email: &str, password: &str) -> Result<(), CloudError> {
        let v = self.auth("/auth/v1/signup", email, password)?;
        if !v
            .get("id")
            .or_else(|| v.pointer("/user/id"))
            .and_then(Value::as_str)
            .is_some_and(uuid)
        {
            return Err(CloudError::Protocol);
        }
        Ok(())
    }
    fn scope(&self, s: &Session) -> Result<(), CloudError> {
        if self.config.origin != s.origin {
            return Err(CloudError::Scope);
        }
        Ok(())
    }
    pub fn pull(&self, s: &Session) -> Result<RemoteSnapshot, CloudError> {
        self.scope(s)?;
        let v = self.call(Request {
            method: "GET",
            path: format!(
                "/rest/v1/tush_state?user_id=eq.{}&select=user_id,state,updated_at&limit=2",
                s.user
            ),
            bearer: Some(&s.bearer),
            body: None,
            ret: false,
            cap: MAX,
        })?;
        let rows = v.as_array().ok_or(CloudError::Protocol)?;
        let (state, rev) = match &rows[..] {
            [] => (None, None),
            [r] if r["user_id"].as_str() == Some(s.user.as_str()) && r["state"].is_object() => {
                let t = r["updated_at"]
                    .as_str()
                    .filter(|v| revision(v).is_some())
                    .ok_or(CloudError::Protocol)?;
                (Some(r["state"].clone()), Some(t.to_owned()))
            }
            _ => return Err(CloudError::Protocol),
        };
        Ok(RemoteSnapshot {
            state,
            revision: rev,
            origin: s.origin.clone(),
            user: s.user.clone(),
        })
    }
    pub fn save(
        &self,
        s: &Session,
        base: &RemoteSnapshot,
        state: &Value,
    ) -> Result<(), CloudError> {
        self.scope(s)?;
        if base.user != s.user || base.origin != s.origin {
            return Err(CloudError::Scope);
        }
        if !state.is_object() {
            return Err(CloudError::Protocol);
        }
        let prev = base
            .revision
            .as_deref()
            .map(|x| revision(x).ok_or(CloudError::Protocol))
            .transpose()?;
        let now = Utc::now();
        let stamp = match prev {
            Some(p) if p.timestamp_micros() >= now.timestamp_micros() => p
                .checked_add_signed(chrono::TimeDelta::microseconds(1))
                .ok_or(CloudError::Protocol)?,
            _ => now,
        };
        let ts = stamp.to_rfc3339_opts(SecondsFormat::Micros, true);
        let expected = revision(&ts).ok_or(CloudError::Protocol)?;
        #[derive(serde::Serialize)]
        struct Row<'a> {
            user_id: &'a str,
            state: &'a Value,
            updated_at: &'a str,
        }
        let body = encode(
            &Row {
                user_id: &s.user,
                state,
                updated_at: &ts,
            },
            MAX,
        )?;
        let (method, path) = match &base.revision {
            None => (
                "POST",
                "/rest/v1/tush_state?select=user_id,updated_at".into(),
            ),
            Some(t) => (
                "PATCH",
                format!(
                    "/rest/v1/tush_state?user_id=eq.{}&updated_at=eq.{}&select=user_id,updated_at",
                    s.user,
                    pct(t)
                ),
            ),
        };
        let v = self.call(Request {
            method,
            path,
            bearer: Some(&s.bearer),
            body: Some(body),
            ret: true,
            cap: AUTH_MAX,
        })?;
        match v.as_array().map(Vec::as_slice) {
            Some([]) => Err(CloudError::Conflict),
            Some([r])
                if r["user_id"].as_str() == Some(&s.user)
                    && r["updated_at"].as_str().and_then(revision) == Some(expected) =>
            {
                Ok(())
            }
            _ => Err(CloudError::Protocol),
        }
    }
}

#[cfg(test)]
impl RemoteSnapshot {
    /// No credentials and no transport. Only for injecting a synthetic UI event.
    pub(crate) fn fixture(state: Option<Value>) -> Self {
        Self {
            state,
            origin: "https://localtest.supabase.co".into(),
            user: "00000000-0000-4000-8000-000000000001".into(),
            revision: None,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::VecDeque, sync::Mutex};
    const U: &str = "00000000-0000-4000-8000-000000000001";
    const V: &str = "00000000-0000-4000-8000-000000000002";
    const DT: &str = "2026-03-05T05:04:03.123456+00:00";
    const KEY: &str = "sb_publishable_fakefixture123";
    const ORIGIN: &str = "https://localtest.supabase.co";
    struct Seen {
        method: &'static str,
        path: String,
        authorized: bool,
        representation: bool,
        body: Option<Value>,
    }
    #[derive(Default)]
    struct Mock {
        replies: Mutex<VecDeque<Reply>>,
        seen: Mutex<Vec<Seen>>,
    }
    impl Mock {
        fn add(&self, status: u16, body: Value) {
            self.replies.lock().unwrap().push_back(Reply {
                status,
                body: body.to_string().into_bytes(),
            })
        }
    }
    impl Transport for Mock {
        fn send(&self, cfg: &PublicConfig, r: Request<'_>) -> Result<Reply, CloudError> {
            assert_eq!(cfg.origin, ORIGIN);
            assert_eq!(cfg.key, KEY);
            let body = r.body.map(|b| serde_json::from_slice::<Value>(&b).unwrap());
            let mut expected = self.replies.lock().unwrap();
            let reply = expected.pop_front();
            let reply = if let Some(r) = reply {
                r
            } else {
                assert!(r.ret);
                let row = body.as_ref().unwrap();
                Reply {
                    status: 201,
                    body: json!([{"user_id":row["user_id"],"updated_at":row["updated_at"]}])
                        .to_string()
                        .into_bytes(),
                }
            };
            self.seen.lock().unwrap().push(Seen {
                method: r.method,
                path: r.path,
                authorized: r.bearer == Some("mock-session"),
                representation: r.ret,
                body,
            });
            Ok(reply)
        }
    }
    fn setup() -> (Client, Arc<Mock>, Session) {
        let m = Arc::new(Mock::default());
        let config = PublicConfig::new(ORIGIN, KEY).unwrap();
        (
            Client {
                config,
                transport: m.clone(),
            },
            m,
            Session {
                origin: ORIGIN.into(),
                user: U.into(),
                bearer: "mock-session".into(),
                refresh: "mock-refresh".into(),
            },
        )
    }
    #[test]
    fn only_hosted_https_public_keys_no_requests_on_setup() {
        let (_, m, _) = setup();
        assert_eq!(m.seen.lock().unwrap().len(), 0);
        for bad in [
            "http://localtest.supabase.co",
            "https://sub.localtest.supabase.co",
            "https://localtest.supabase.co.attacker.invalid",
            "https://evil@localtest.supabase.co",
            "https://localtest.supabase.co:444",
            "https://localtest.supabase.co/foo",
            "https://localtest.supabase.co?x=y",
            "https://localtest%2esupabase.co",
            "https://localtest.supabase.co//",
        ] {
            assert!(PublicConfig::new(bad, KEY).is_err());
        }
        for bad in [
            "legacy-token",
            "sb_secret_example123",
            "sb_publishable_\nx",
            "sb_publishable_public123!",
            "sb_publishable_X",
        ] {
            assert!(PublicConfig::new(ORIGIN, bad).is_err());
        }
        assert!(PublicConfig::new(&format!("{ORIGIN}/"), KEY).is_ok());
    }
    #[test]
    fn sign_in_and_registration_never_push_or_carry_authorization() {
        let (c, m, _) = setup();
        assert_eq!(c.sign_up("invalid", "m").err(), Some(CloudError::Input));
        m.add(200, json!({"id":U}));
        c.sign_up(" synthetic@example.invalid ", "test-only")
            .unwrap();
        m.add(200,json!({"user":{"id":U},"access_token":"mock-session", "refresh_token":"ignored-synthetic"}));
        assert_eq!(
            c.sign_in("synthetic@example.invalid", "test-only")
                .unwrap()
                .user_id(),
            U
        );
        let s = m.seen.lock().unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].path, "/auth/v1/signup");
        assert_eq!(s[1].path, "/auth/v1/token?grant_type=password");
        assert!(s
            .iter()
            .all(|r| !r.authorized && !r.representation && r.method == "POST"));
        assert_eq!(
            s[0].body.as_ref().unwrap()["email"],
            "synthetic@example.invalid"
        );
    }
    #[test]
    fn malformed_sessions_rejected() {
        let (c, m, _) = setup();
        for v in [
            json!({"access_token":"mock-session","user":{"id":"bad"}}),
            json!({"user":{"id":U},"access_token":"abc\r\ndef"}),
            json!({"user":{"id":U}}),
        ] {
            m.add(200, v);
            assert_eq!(
                c.sign_in("u@example.invalid", "x").err(),
                Some(CloudError::Protocol)
            );
        }
        m.add(200, json!({}));
        assert_eq!(
            c.sign_up("u@example.invalid", "x").unwrap_err(),
            CloudError::Protocol
        );
    }
    #[test]
    fn missing_uses_insert_not_overwrite_then_conflict_on_competitor() {
        let (c, m, s) = setup();
        m.add(200, json!([]));
        let base = c.pull(&s).unwrap();
        assert!(base.state.is_none());
        c.save(&s, &base, &json!({"library":{}})).unwrap();
        m.add(409, json!({}));
        assert_eq!(c.save(&s, &base, &json!({})), Err(CloudError::Conflict));
        let seen = m.seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[0].method, "GET");
        assert!(seen[0].path.contains(&format!("user_id=eq.{U}&")));
        assert!(seen.iter().all(|r| r.authorized));
        assert_eq!(seen[1].method, "POST");
        assert!(seen[1].representation);
        assert_eq!(seen[1].body.as_ref().unwrap()["user_id"], U);
    }
    #[test]
    fn date_cas_requires_matching_read_revision_and_valid_ack() {
        let (c, m, s) = setup();
        m.add(200, json!([{"user_id":U,"state":{"x":1},"updated_at":DT}]));
        let base = c.pull(&s).unwrap();
        assert_eq!(base.state.as_ref().unwrap()["x"], 1);
        c.save(&s, &base, &json!({"x":2})).unwrap();
        m.add(200, json!([]));
        assert_eq!(
            c.save(&s, &base, &json!({"x":2})),
            Err(CloudError::Conflict)
        );
        m.add(200, json!([{"user_id":V,"updated_at":DT}]));
        assert_eq!(c.save(&s, &base, &json!({})), Err(CloudError::Protocol));
        let seen = m.seen.lock().unwrap();
        assert_eq!(seen[1].method, "PATCH");
        assert!(seen[1]
            .path
            .contains("updated_at=eq.2026-03-05T05%3A04%3A03.123456%2B00%3A00"));
        assert!(seen[1].path.contains(&format!("user_id=eq.{U}&")));
        assert_ne!(seen[1].body.as_ref().unwrap()["updated_at"], DT);
    }
    #[test]
    fn no_cross_account_or_project_and_bad_rows_never_write() {
        let (c, m, s) = setup();
        let other = Session {
            user: V.into(),
            ..s.clone()
        };
        let foreign = Session {
            origin: "https://another.supabase.co".into(),
            ..s.clone()
        };
        assert_eq!(c.pull(&foreign).err(), Some(CloudError::Scope));
        let base = RemoteSnapshot::fixture(None);
        assert_eq!(c.save(&other, &base, &json!({})), Err(CloudError::Scope));
        assert_eq!(c.save(&foreign, &base, &json!({})), Err(CloudError::Scope));
        assert_eq!(c.save(&s, &base, &json!([])), Err(CloudError::Protocol));
        assert!(m.seen.lock().unwrap().is_empty());
        let ok = json!({"user_id":U,"state":{},"updated_at":DT});
        for v in [
            json!([{"user_id":V,"state":{},"updated_at":DT}]),
            json!([ok.clone(), ok]),
            json!([{"user_id":U,"state":{},"updated_at":"not a date"}]),
            json!([{"user_id":U,"state":[],"updated_at":DT}]),
        ] {
            m.add(200, v);
            assert_eq!(c.pull(&s).err(), Some(CloudError::Protocol));
        }
        assert!(m.seen.lock().unwrap().iter().all(|r| r.method == "GET"));
    }
    #[test]
    fn future_revision_increments_one_microsecond_without_clock_rollback() {
        let (c, m, s) = setup();
        let future = "2099-12-31T23:59:59.999999Z";
        m.add(200, json!([{"user_id":U,"state":{},"updated_at":future}]));
        let snap = c.pull(&s).unwrap();
        c.save(&s, &snap, &json!({})).unwrap();
        let seen = m.seen.lock().unwrap();
        assert_eq!(
            seen[1].body.as_ref().unwrap()["updated_at"],
            "2100-01-01T00:00:00.000000Z"
        );
        drop(seen);
        m.add(
            200,
            json!([{"user_id":U,"state":{},"updated_at":"9999-12-31T23:59:59.999999Z"}]),
        );
        let last = c.pull(&s).unwrap();
        assert_eq!(c.save(&s, &last, &json!({})), Err(CloudError::Protocol));
        assert_eq!(m.seen.lock().unwrap().len(), 3);
    }
    #[test]
    fn failed_responses_are_safe_and_bounded_no_retry() {
        let (c, m, _) = setup();
        for (status, err) in [
            (302, CloudError::Redirect),
            (400, CloudError::Auth),
            (401, CloudError::Auth),
            (403, CloudError::Forbidden),
            (429, CloudError::Rate),
            (503, CloudError::Unavailable),
        ] {
            m.add(status, json!({"message":"synthetic private data"}));
            let e = c.sign_in("u@example.invalid", "fixture").err().unwrap();
            assert_eq!(e, err);
            assert!(!e.to_string().contains("synthetic"));
        }
        m.replies.lock().unwrap().push_back(Reply {
            status: 200,
            body: vec![0; AUTH_MAX + 1],
        });
        assert_eq!(
            c.sign_in("u@example.invalid", "fixture").err(),
            Some(CloudError::TooLarge)
        );
        assert_eq!(m.seen.lock().unwrap().len(), 7);
        assert_eq!(
            encode(&"x".repeat(100), 20).err(),
            Some(CloudError::TooLarge)
        );
    }
}
