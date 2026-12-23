//! Account UI. Пароль не хранится; refresh-токен сессии лежит в приватном
//! файле приложения (cloud-session.json, 0600), чтобы вход переживал
//! перезапуск. В бэкапы и облако токен не попадает.
use super::{
    backup_export, cloud_merge,
    cloud_transport::{Client, PublicConfig, RemoteSnapshot, Session},
    legacy_backup, store, AppWindow, Core, Msg, State,
};
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) trait Account: Send + Sync {
    fn id(&self) -> &str;
    fn origin(&self) -> &str;
    fn scope(&self) -> String {
        format!("{}/{}", self.origin(), self.id())
    }
    fn pull(&self) -> Result<RemoteSnapshot, String>;
    fn write(&self, base: &RemoteSnapshot, next: &Value) -> Result<(), String>;
}
struct Live {
    origin: String,
    user_id: String,
    key: String,
    email: String,
    client: Client,
    session: std::sync::Mutex<Session>,
}

impl Live {
    /// Access-токен мог истечь в долгой сессии: при Auth один раз
    /// обновляем сессию refresh-токеном и повторяем запрос.
    fn with_refresh<T>(
        &self,
        op: impl Fn(&Session) -> Result<T, String>,
    ) -> Result<T, String> {
        let session = self.session.lock().unwrap().clone();
        match op(&session) {
            Err(e) if e.contains("сессия истекла") || e.contains("Вход не подтверждён") => {
                let fresh = self
                    .client
                    .refresh(session.refresh_token())
                    .map_err(|e| e.to_string())?;
                persist_session(&self.origin, &self.key, &self.email, &fresh);
                *self.session.lock().unwrap() = fresh.clone();
                op(&fresh)
            }
            other => other,
        }
    }
}

fn session_file() -> std::path::PathBuf {
    store::data_dir().join("cloud-session.json")
}

fn persist_session(origin: &str, key: &str, email: &str, session: &Session) {
    if session.refresh_token().is_empty() {
        return;
    }
    let value = json!({
        "origin": origin,
        "key": key,
        "email": email,
        "refresh": session.refresh_token(),
    });
    let path = session_file();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::write(&path, value.to_string()).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
    }
}

fn forget_session() {
    let _ = std::fs::remove_file(session_file());
}
impl Account for Live {
    fn origin(&self) -> &str {
        &self.origin
    }
    fn id(&self) -> &str {
        &self.user_id
    }
    fn pull(&self) -> Result<RemoteSnapshot, String> {
        self.with_refresh(|s| self.client.pull(s).map_err(|e| e.to_string()))
    }
    fn write(&self, base: &RemoteSnapshot, next: &Value) -> Result<(), String> {
        self.with_refresh(|s| self.client.save(s, base, next).map_err(|e| e.to_string()))
    }
}
enum ResultKind {
    Signed(Arc<dyn Account>),
    Registered,
    Pulled(RemoteSnapshot),
    Written,
}
pub(super) struct Outcome {
    gen: u64,
    result: Result<ResultKind, String>,
}
#[derive(Default, Copy, Clone, PartialEq, Eq)]
enum Busy {
    #[default]
    Idle,
    Read,
    Write,
}
#[derive(Default)]
pub(super) struct Cloud {
    generation: u64,
    busy: Busy,
    account: Option<Arc<dyn Account>>,
    review: Option<Review>,
    auto_sync: bool,
    /// Авто-push: штамп state.json после последней синхронизации и
    /// момент последнего изменения (дебаунс 5 c).
    state_stamp: Option<(u64, i64)>,
    dirty_since: Option<std::time::Instant>,
    auto_inflight: bool,
}

fn current_stamp() -> Option<(u64, i64)> {
    let meta = std::fs::metadata(store::data_dir().join("state.json")).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis() as i64;
    Some((meta.len(), mtime))
}

/// Авто-push в облако: изменения state.json после привязки аккаунта
/// уходят сами через 5 c тишины (то же слияние, что автосинк при
/// запуске; конфликт сервер отклонит, локальные данные не теряются).
/// Вызывается из UI-таймера; сама проверка — дешёвый stat файла.
pub(super) fn tick_auto_push(core: &mut Core, ui: &AppWindow) {
    if !core.state.auto_cloud_push
        || core.cloud.busy != Busy::Idle
        || core.cloud.auto_inflight
        || core.cloud.review.is_some()
    {
        return;
    }
    let Some(account) = core.cloud.account.clone() else {
        return;
    };
    if !bound(core, account.as_ref()) {
        return;
    }
    let Some(stamp) = current_stamp() else { return };
    match core.cloud.state_stamp {
        None => {
            core.cloud.state_stamp = Some(stamp);
            return;
        }
        Some(prev) if prev != stamp => {
            core.cloud.state_stamp = Some(stamp);
            core.cloud.dirty_since = Some(std::time::Instant::now());
            return;
        }
        _ => {}
    }
    let Some(since) = core.cloud.dirty_since else {
        return;
    };
    if since.elapsed() < std::time::Duration::from_secs(5) {
        return;
    }
    core.cloud.dirty_since = None;
    core.cloud.auto_sync = true;
    core.cloud.auto_inflight = true;
    begin(core, ui, Busy::Read, move || {
        account.pull().map(ResultKind::Pulled)
    });
}
struct Review {
    remote: RemoteSnapshot,
    local_base: Value,
    outgoing: Value,
    incoming: legacy_backup::BackupPreview,
    description: String,
}
fn portable(current: &State) -> Result<(Value, String), String> {
    let plan = backup_export::prepare(current)?;
    let mut envelope: Value = serde_json::from_slice(plan.bytes())
        .map_err(|_| "Не удалось прочитать локальный снимок")?;
    let state = envelope
        .get_mut("state")
        .ok_or("Неверный формат локального снимка")?
        .take();
    // Top-level export creation time is different every call, not a local record edit.
    Ok((state, plan.summary()))
}
impl Review {
    fn new(remote: RemoteSnapshot, current: &State, id: &str) -> Result<Self, String> {
        let empty = json!({});
        let value = remote.state.as_ref().unwrap_or(&empty);
        let (local_base, contents) = portable(current)?;
        let (outgoing, overlay) = cloud_merge::overlay_remote(value, &local_base)?;
        let no_changes = json!({"library":{}});
        let import_value = if value.as_object().is_some_and(|o| o.is_empty()) {
            &no_changes
        } else {
            value
        };
        let bytes = serde_json::to_vec(&json!({"app":"tush","version":2,"state":import_value}))
            .map_err(|_| "Неверный снимок")?;
        let incoming = legacy_backup::preview_json(&bytes, current)?;
        let description=format!("Учётная запись: {id}\nНа устройстве: {}\nВ облаке: {overlay}\n{contents}\nЛичные файлы и пароли не отправляются. Заметки входят вместе с текстом. Выбери только нужное направление.",incoming.summary());
        Ok(Self {
            remote,
            local_base,
            outgoing,
            incoming,
            description,
        })
    }
    fn unchanged(&self, current: &State) -> Result<(), String> {
        let mut current_portable = portable(current)?.0;
        current_portable["updatedAt"] = self.local_base["updatedAt"].clone();
        if current_portable != self.local_base {
            return Err(
                "Пока ты читал, данные на устройстве изменились. Прочитай облако ещё раз.".into(),
            );
        }
        Ok(())
    }
}
fn bound(core: &Core, account: &dyn Account) -> bool {
    core.state.cloud_scope.as_deref() == Some(account.scope().as_str())
}
pub(super) fn bind(core: &mut Core, ui: &AppWindow) {
    if ui.get_screen() != 9 || core.cloud.busy != Busy::Idle || core.state.cloud_scope.is_some() {
        return;
    }
    let Some(account) = core.cloud.account.as_ref() else {
        return;
    };
    let mut next = core.state.clone();
    next.cloud_scope = Some(account.scope());
    match next.save_checked() {
        Ok(()) => {
            core.state = next;
            ui.set_cloud_status(
                "Библиотека привязана к выбранному аккаунту на этом устройстве. Сервер не изменён."
                    .into(),
            );
        }
        Err(e) => ui.set_cloud_status(format!("Привязка не сохранена: {e}").into()),
    }
    set_idle(core, ui);
}
/// Сброс привязки: выход из ловушки «привязал не тот аккаунт». Данные на
/// устройстве и в облаке не трогаем, только разрешаем привязать заново.
pub(super) fn unbind(core: &mut Core, ui: &AppWindow) {
    if core.cloud.busy != Busy::Idle || core.state.cloud_scope.is_none() {
        return;
    }
    let mut next = core.state.clone();
    next.cloud_scope = None;
    match next.save_checked() {
        Ok(()) => {
            core.state = next;
            core.cloud.auto_sync = false;
            core.cloud.state_stamp = None;
            core.cloud.dirty_since = None;
            ui.set_cloud_status(
                "Библиотека отвязана. Данные на устройстве и в облаке не изменены; теперь можно привязать другой аккаунт.".into(),
            );
        }
        Err(e) => ui.set_cloud_status(format!("Отвязка не сохранена: {e}").into()),
    }
    set_idle(core, ui);
}
fn set_idle(core: &mut Core, ui: &AppWindow) {
    core.cloud.busy = Busy::Idle;
    ui.set_cloud_busy(false);
    ui.set_cloud_review(core.cloud.review.is_some());
    ui.set_cloud_logged(core.cloud.account.is_some());
    let active = core.cloud.account.as_deref();
    ui.set_cloud_bound(active.is_some_and(|a| bound(core, a)));
    ui.set_cloud_can_bind(active.is_some() && core.state.cloud_scope.is_none());
    ui.set_cloud_has_scope(core.state.cloud_scope.is_some());
    let binding=active.map_or_else(String::new,|a|{
        let scope=a.scope();
        match &core.state.cloud_scope{
            None=>format!("Аккаунт: {scope}\nПеред синхронизацией явно привяжи к нему локальную библиотеку, включая заметки. Само это действие не отправляет данные."),
            Some(previous) if previous!=&scope=>"Эта библиотека привязана к другому аккаунту или проекту. Перенос местных данных в этот аккаунт отключён. Выйди и войди в исходный.".into(),
            _=>format!("Привязанный аккаунт: {scope}")
        }
    });
    ui.set_cloud_binding(binding.into());
}
fn discard(core: &mut Core, ui: &AppWindow) {
    core.cloud.review = None;
    ui.set_cloud_review(false);
    ui.set_cloud_summary("".into());
}
fn begin(
    core: &mut Core,
    ui: &AppWindow,
    op: Busy,
    job: impl FnOnce() -> Result<ResultKind, String> + Send + 'static,
) {
    core.cloud.generation = core.cloud.generation.wrapping_add(1);
    let gen = core.cloud.generation;
    core.cloud.busy = op;
    ui.set_cloud_busy(true);
    let tx = core.tx.clone();
    std::thread::spawn(move || {
        let _ = tx.send(Msg::Cloud(Outcome { gen, result: job() }));
    });
}
pub(super) fn receive(core: &mut Core, ui: &AppWindow, msg: Outcome) {
    if core.cloud.generation != msg.gen || core.cloud.busy == Busy::Idle {
        return;
    }
    let mut auto_pull = false;
    let result = match msg.result {
        Ok(ResultKind::Signed(account)) => {
            let bound_ok = bound(core, account.as_ref());
            core.cloud.account = Some(account);
            auto_pull = core.cloud.auto_sync && bound_ok;
            if core.cloud.auto_sync && !bound_ok {
                core.cloud.auto_sync = false;
            }
            Ok("Вход выполнен, сессия сохранена на устройстве.".to_owned())
        }
        Ok(ResultKind::Registered) => Ok(
            "Запрос регистрации принят. Проверь почту, если проект требует подтверждение, затем войди вручную."
                .into(),
        ),
        Ok(ResultKind::Pulled(snapshot)) => {
            let account = core.cloud.account.clone();
            match account
                .as_ref()
                .ok_or_else(|| "Сеанс завершён".to_owned())
                .and_then(|a| Review::new(snapshot, &core.state, a.id()))
            {
                Ok(plan) if core.cloud.auto_sync => {
                    core.cloud.auto_sync = false;
                    // Автосинхронизация: объединяем в обе стороны без экрана сравнения.
                    // Слияние — то же overlay/preview, что и вручную; конфликт версий
                    // сервер отклонит, локальные данные при этом не теряются.
                    let applied = plan
                        .incoming
                        .apply(&core.state)
                        .and_then(|s| s.save_checked().map(|_| s));
                    match applied {
                        Ok(next) => {
                            core.state = next;
                            super::refresh_home(core, ui);
                            super::refresh_library(core, ui);
                            super::refresh_more(core, ui);
                            let need_write = plan
                                .remote
                                .state
                                .as_ref()
                                .map_or(true, |remote| remote != &plan.outgoing);
                            if need_write {
                                if let Some(account) = account {
                                    let remote = plan.remote.clone();
                                    let outgoing = plan.outgoing.clone();
                                    set_idle(core, ui);
                                    begin(core, ui, Busy::Write, move || {
                                        account
                                            .write(&remote, &outgoing)
                                            .map(|_| ResultKind::Written)
                                    });
                                    ui.set_cloud_status(
                                        "Синхронизировано с облаком.".into(),
                                    );
                                    return;
                                }
                            }
                            Ok("Синхронизировано с облаком.".into())
                        }
                        Err(e) => Err(format!("Автосинхронизация не применена: {e}")),
                    }
                }
                Ok(plan) => {
                    ui.set_cloud_summary(plan.description.clone().into());
                    core.cloud.review = Some(plan);
                    Ok("Снимок прочитан, ничего ещё не изменено.".into())
                }
                Err(e) => Err(e),
            }
        }
        Ok(ResultKind::Written) => {
            Ok("Облако подтвердило запись.".into())
        }
        Err(e) => Err(e),
    };
    if core.cloud.auto_inflight && !auto_pull {
        // Автосинк/авто-push завершён (успех или ошибка): новый штамп —
        // база, повторная попытка только после следующего изменения,
        // чтобы на плохой связи не было цикла запросов.
        core.cloud.auto_inflight = false;
        core.cloud.state_stamp = current_stamp();
        core.cloud.dirty_since = None;
    }
    set_idle(core, ui);
    ui.set_cloud_status(
        result
            .unwrap_or_else(|e| format!("Не завершено: {e}"))
            .into(),
    );
    if auto_pull {
        if let Some(account) = core.cloud.account.clone() {
            core.cloud.auto_inflight = true;
            begin(core, ui, Busy::Read, move || {
                account.pull().map(ResultKind::Pulled)
            });
        }
    }
}

/// Восстановление сессии при запуске: refresh-токен из приватного файла,
/// затем автосинхронизация привязанного аккаунта. Без файла — ничего.
pub(super) fn restore_session(core: &mut Core, ui: &AppWindow) {
    if core.cloud.busy != Busy::Idle || core.cloud.account.is_some() {
        return;
    }
    let Ok(raw) = std::fs::read(session_file()) else { return };
    let Ok(value) = serde_json::from_slice::<Value>(&raw) else { return };
    let origin = value["origin"].as_str().unwrap_or("").to_string();
    let key = value["key"].as_str().unwrap_or("").to_string();
    let email = value["email"].as_str().unwrap_or("").to_string();
    let refresh = value["refresh"].as_str().unwrap_or("").to_string();
    if refresh.is_empty() {
        return;
    }
    let Ok(cfg) = PublicConfig::new(&origin, &key) else { return };
    ui.set_cloud_origin(origin.clone().into());
    ui.set_cloud_key(key.clone().into());
    ui.set_cloud_email(email.clone().into());
    core.cloud.auto_sync = true;
    begin(core, ui, Busy::Read, move || {
        let client = Client::new(cfg);
        let session = client.refresh(&refresh).map_err(|e| e.to_string())?;
        persist_session(&origin, &key, &email, &session);
        let user_id = session.user_id().to_string();
        Ok(ResultKind::Signed(Arc::new(Live {
            client,
            session: std::sync::Mutex::new(session),
            user_id,
            key,
            email,
            origin,
        })))
    });
}

pub(super) fn enter(core: &mut Core, ui: &AppWindow) {
    if core.cloud.busy != Busy::Idle {
        return;
    }
    discard(core, ui);
    set_idle(core, ui);
    ui.set_cloud_status("Облако необязательно. Укажи только свой проект с таблицей tush_state и правилами доступа к строкам.".into());
    ui.set_screen(9);
}
pub(super) fn leave(core: &mut Core, ui: &AppWindow) {
    if core.cloud.busy == Busy::Write {
        ui.set_cloud_status("Запрос уже отправлен. Дождись ответа перед выходом.".into());
        return;
    }
    core.cloud.generation = core.cloud.generation.wrapping_add(1);
    discard(core, ui);
    set_idle(core, ui);
    ui.set_cloud_password("".into());
    ui.set_cloud_signup_confirm(false);
    ui.set_screen(3);
}
pub(super) fn logout(core: &mut Core, ui: &AppWindow) {
    if core.cloud.busy == Busy::Write {
        return;
    }
    core.cloud.generation = core.cloud.generation.wrapping_add(1);
    core.cloud.account = None;
    core.cloud.auto_sync = false;
    core.cloud.state_stamp = None;
    core.cloud.dirty_since = None;
    core.cloud.auto_inflight = false;
    forget_session();
    discard(core, ui);
    set_idle(core, ui);
    ui.set_cloud_password("".into());
    ui.set_cloud_signup_confirm(false);
    ui.set_cloud_email("".into());
    ui.set_cloud_status(
        "Сеанс закрыт, сохранённая сессия удалена с устройства. Библиотека сохранена.".into(),
    );
}
pub(super) fn auth(core: &mut Core, ui: &AppWindow, register: bool) {
    if ui.get_screen() != 9 || core.cloud.busy != Busy::Idle || core.cloud.account.is_some() {
        return;
    }
    if register && !ui.get_cloud_signup_confirm() {
        return;
    }
    let origin = ui
        .get_cloud_origin()
        .trim()
        .trim_end_matches('/')
        .to_owned();
    let cfg = match PublicConfig::new(&origin, ui.get_cloud_key().as_str()) {
        Ok(c) => c,
        Err(e) => {
            ui.set_cloud_status(e.to_string().into());
            return;
        }
    };
    let key_for_persist = cfg.key().to_string();
    let email = ui.get_cloud_email().trim().to_owned();
    let password = ui.get_cloud_password().to_string();
    ui.set_cloud_password("".into());
    ui.set_cloud_signup_confirm(false);
    ui.set_cloud_status(
        if register {
            "Регистрация…"
        } else {
            "Вход…"
        }
        .into(),
    );
    begin(
        core,
        ui,
        if register { Busy::Write } else { Busy::Read },
        move || {
            let client = Client::new(cfg);
            if register {
                client
                    .sign_up(&email, &password)
                    .map(|_| ResultKind::Registered)
                    .map_err(|e| e.to_string())
            } else {
                let session = client
                    .sign_in(&email, &password)
                    .map_err(|e| e.to_string())?;
                persist_session(&origin, &key_for_persist, &email, &session);
                let user_id = session.user_id().to_string();
                Ok(ResultKind::Signed(Arc::new(Live {
                    client,
                    session: std::sync::Mutex::new(session),
                    user_id,
                    key: key_for_persist,
                    email,
                    origin,
                })))
            }
        },
    );
}
pub(super) fn read(core: &mut Core, ui: &AppWindow) {
    if ui.get_screen() != 9 || core.cloud.busy != Busy::Idle {
        return;
    }
    let Some(account) = core.cloud.account.clone() else {
        return;
    };
    if !bound(core, account.as_ref()) {
        return;
    }
    discard(core, ui);
    ui.set_cloud_status("Читаю только твою строку; локальные файлы не отправляются…".into());
    begin(core, ui, Busy::Read, move || {
        account.pull().map(ResultKind::Pulled)
    });
}
pub(super) fn decide(core: &mut Core, ui: &AppWindow, direction: i32) {
    if ui.get_screen() != 9 || core.cloud.busy != Busy::Idle {
        return;
    }
    let Some(plan) = core.cloud.review.take() else {
        return;
    };
    discard(core, ui);
    if direction == 0 {
        ui.set_cloud_status("Просмотр закрыт без изменений.".into());
        return;
    }
    if !core
        .cloud
        .account
        .as_deref()
        .is_some_and(|a| bound(core, a))
    {
        ui.set_cloud_status("Учётная запись не соответствует привязке библиотеки.".into());
        return;
    }
    if store::state_read_only() {
        ui.set_cloud_status(
            "Локальные данные не были прочитаны. Подтверждение заблокировано.".into(),
        );
        return;
    }
    if let Err(e) = plan.unchanged(&core.state) {
        ui.set_cloud_status(e.into());
        return;
    }
    match direction {
        1 => match plan
            .incoming
            .apply(&core.state)
            .and_then(|s| s.save_checked().map(|_| s))
        {
            Ok(s) => {
                core.state = s;
                super::refresh_home(core, ui);
                super::refresh_library(core, ui);
                super::refresh_more(core, ui);
                ui.set_cloud_status("Объединено и сохранено только на этом устройстве. В облако ничего не отправлено.".into());
            }
            Err(e) => ui.set_cloud_status(format!("Локальные данные не подтверждены: {e}").into()),
        },
        2 => {
            let Some(account) = core.cloud.account.clone() else {
                return;
            };
            if plan
                .remote
                .state
                .as_ref()
                .is_some_and(|s| s == &plan.outgoing)
                || (plan.remote.state.is_none()
                    && plan.outgoing.as_object().is_some_and(|m| {
                        m.iter().all(|(k, v)| {
                            k == "updatedAt"
                                || v.as_object().is_some_and(|x| x.is_empty())
                                || v.as_array().is_some_and(|x| x.is_empty())
                        })
                    }))
            {
                ui.set_cloud_status("Отправлять нечего: данные уже совпадают.".into());
                return;
            }
            ui.set_cloud_status("Проверяю версию и отправляю согласованные данные…".into());
            begin(core, ui, Busy::Write, move || {
                account
                    .write(&plan.remote, &plan.outgoing)
                    .map(|_| ResultKind::Written)
            });
        }
        _ => {}
    }
}
#[cfg(test)]
pub(super) fn exercise_app(
    ui: &AppWindow,
    core: &std::rc::Rc<std::cell::RefCell<Core>>,
    wait: impl Fn(&dyn Fn() -> bool),
) {
    use serde_json::json;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    };
    struct Fake {
        owner: &'static str,
        row: Mutex<Option<Value>>,
        reads: AtomicUsize,
        writes: AtomicUsize,
        conflict: std::sync::atomic::AtomicBool,
    }
    impl Account for Fake {
        fn id(&self) -> &str {
            self.owner
        }
        fn origin(&self) -> &str {
            "https://example.supabase.co"
        }
        fn pull(&self) -> Result<RemoteSnapshot, String> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(RemoteSnapshot::fixture(self.row.lock().unwrap().clone()))
        }
        fn write(&self, _: &RemoteSnapshot, next: &Value) -> Result<(), String> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            if self.conflict.load(Ordering::SeqCst) {
                return Err("Конфликт версий (тестовый ответ)".into());
            }
            *self.row.lock().unwrap() = Some(next.clone());
            Ok(())
        }
    }
    let fake = Arc::new(Fake {
        owner: "00000000-0000-4000-8000-000000000001",
        row: Mutex::new(None),
        reads: 0.into(),
        writes: 0.into(),
        conflict: false.into(),
    });
    ui.invoke_cloud_enter();
    assert!(ui.get_screen() == 9 && !ui.get_cloud_review());
    ui.set_cloud_password("not-a-real-password".into());
    ui.invoke_cloud_leave();
    assert!(ui.get_cloud_password().is_empty());
    ui.invoke_cloud_enter();
    // Simulate the typed result of a pre-authenticated test account; no real user, URL or traffic.
    core.borrow_mut().cloud.account = Some(fake.clone());
    set_idle(&mut core.borrow_mut(), ui);
    ui.invoke_cloud_read();
    assert_eq!(fake.reads.load(Ordering::SeqCst), 0);
    assert!(ui.get_cloud_can_bind());
    ui.invoke_cloud_bind();
    assert!(ui.get_cloud_bound());
    assert_eq!(
        State::load().cloud_scope.as_deref(),
        Some(fake.scope().as_str())
    );
    assert_eq!(fake.reads.load(Ordering::SeqCst), 0);
    ui.invoke_cloud_decide(2);
    assert_eq!(fake.writes.load(Ordering::SeqCst), 0);
    ui.invoke_cloud_read();
    wait(&|| !ui.get_cloud_busy());
    assert!(ui.get_cloud_review(), "{}", ui.get_cloud_status());
    assert!(ui.get_cloud_summary().contains("заметк"));
    ui.invoke_cloud_decide(0);
    assert_eq!(fake.writes.load(Ordering::SeqCst), 0);
    ui.invoke_cloud_read();
    wait(&|| !ui.get_cloud_busy());
    ui.invoke_cloud_decide(2);
    wait(&|| !ui.get_cloud_busy());
    assert_eq!(fake.writes.load(Ordering::SeqCst), 1);
    let post = fake.row.lock().unwrap().clone().unwrap();
    assert!(post["library"].get("senkuro:demo").is_some());
    assert!(!post.to_string().contains("local:"));
    ui.invoke_cloud_read();
    wait(&|| !ui.get_cloud_busy());
    ui.invoke_cloud_decide(2);
    assert_eq!(fake.writes.load(Ordering::SeqCst), 1); // no duplicate PUT of identical content
    let mut remote = post.clone();
    remote["library"]["senkuro:more"] = json!({"id":"senkuro:more","source":"senkuro","slug":"more","title":"Cloud-only fixture","shelf":"reading","updatedAt":20});
    *fake.row.lock().unwrap() = Some(remote);
    let local_before = serde_json::to_value(&core.borrow().state).unwrap();
    ui.invoke_cloud_read();
    wait(&|| !ui.get_cloud_busy());
    assert!(!core.borrow().state.in_library("senkuro:more"));
    ui.invoke_cloud_decide(1);
    assert!(State::load().in_library("senkuro:more"));
    assert_eq!(fake.writes.load(Ordering::SeqCst), 1);
    let imported = serde_json::to_value(&core.borrow().state).unwrap();
    assert_eq!(local_before["imports"], imported["imports"]);
    assert_eq!(local_before["journal"], imported["journal"]);
    ui.invoke_cloud_read();
    wait(&|| !ui.get_cloud_busy());
    core.borrow_mut()
        .state
        .set_shelf("senkuro:demo", crate::store::Shelf::Done);
    ui.invoke_cloud_decide(2);
    assert!(ui.get_cloud_status().contains("изменились"));
    assert_eq!(fake.writes.load(Ordering::SeqCst), 1);
    ui.invoke_cloud_read();
    wait(&|| !ui.get_cloud_busy());
    fake.conflict.store(true, Ordering::SeqCst);
    let pre = serde_json::to_value(&core.borrow().state).unwrap();
    ui.invoke_cloud_decide(2);
    wait(&|| !ui.get_cloud_busy());
    assert!(ui.get_cloud_status().contains("Конфликт"));
    assert_eq!(serde_json::to_value(&core.borrow().state).unwrap(), pre);
    assert!(!ui.get_cloud_review());
    ui.invoke_cloud_logout();
    let other = Arc::new(Fake {
        owner: "00000000-0000-4000-8000-000000000002",
        row: Mutex::new(None),
        reads: 0.into(),
        writes: 0.into(),
        conflict: false.into(),
    });
    core.borrow_mut().cloud.account = Some(other.clone());
    set_idle(&mut core.borrow_mut(), ui);
    assert!(!ui.get_cloud_can_bind() && !ui.get_cloud_bound());
    ui.invoke_cloud_bind();
    ui.invoke_cloud_read();
    ui.invoke_cloud_decide(2);
    assert_eq!(other.reads.load(Ordering::SeqCst), 0);
    assert_eq!(other.writes.load(Ordering::SeqCst), 0);
    assert_eq!(
        State::load().cloud_scope.as_deref(),
        Some(fake.scope().as_str())
    );
    assert!(!backup_export::prepare(&core.borrow().state)
        .unwrap()
        .bytes()
        .windows(fake.id().len())
        .any(|w| w == fake.id().as_bytes()));
    ui.invoke_cloud_logout();
    assert!(!ui.get_cloud_logged());
    ui.invoke_cloud_leave();
    assert_eq!(ui.get_screen(), 3);
}
