//! Separate opt-in account UI. No token, password, remote state or managed key
//! is written to app settings, the journal, logs or backups. No startup request.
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
    client: Client,
    session: Session,
}
impl Account for Live {
    fn origin(&self) -> &str {
        &self.origin
    }
    fn id(&self) -> &str {
        self.session.user_id()
    }
    fn pull(&self) -> Result<RemoteSnapshot, String> {
        self.client.pull(&self.session).map_err(|e| e.to_string())
    }
    fn write(&self, base: &RemoteSnapshot, next: &Value) -> Result<(), String> {
        self.client
            .save(&self.session, base, next)
            .map_err(|e| e.to_string())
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
fn set_idle(core: &mut Core, ui: &AppWindow) {
    core.cloud.busy = Busy::Idle;
    ui.set_cloud_busy(false);
    ui.set_cloud_review(core.cloud.review.is_some());
    ui.set_cloud_logged(core.cloud.account.is_some());
    let active = core.cloud.account.as_deref();
    ui.set_cloud_bound(active.is_some_and(|a| bound(core, a)));
    ui.set_cloud_can_bind(active.is_some() && core.state.cloud_scope.is_none());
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
    let result=match msg.result{
      Ok(ResultKind::Signed(account))=>{core.cloud.account=Some(account);Ok("Вход выполнен. Результат остаётся в памяти; чтение облака ещё не началось.".to_owned())}
      Ok(ResultKind::Registered)=>Ok("Запрос регистрации принят. Проверь почту, если проект требует подтверждение, затем войди вручную.".into()),
      Ok(ResultKind::Pulled(snapshot))=>core.cloud.account.as_ref().ok_or("Сеанс завершён".to_owned()).and_then(|a|Review::new(snapshot,&core.state,a.id())).map(|plan|{ui.set_cloud_summary(plan.description.clone().into());core.cloud.review=Some(plan);"Снимок прочитан, ничего ещё не изменено.".into()}),
      Ok(ResultKind::Written)=>Ok("Облако подтвердило запись. На этом устройстве ничего не менялось.".into()),
      Err(e)=>Err(e)
    };
    set_idle(core, ui);
    ui.set_cloud_status(
        result
            .unwrap_or_else(|e| format!("Не завершено: {e}"))
            .into(),
    );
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
    discard(core, ui);
    set_idle(core, ui);
    ui.set_cloud_password("".into());
    ui.set_cloud_signup_confirm(false);
    ui.set_cloud_email("".into());
    ui.set_cloud_status(
        "Локальный сеанс закрыт, ключ доступа удалён из приложения. Библиотека сохранена.".into(),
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
    let cfg = match PublicConfig::new(ui.get_cloud_origin().as_str(), ui.get_cloud_key().as_str()) {
        Ok(c) => c,
        Err(e) => {
            ui.set_cloud_status(e.to_string().into());
            return;
        }
    };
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
                Ok(ResultKind::Signed(Arc::new(Live {
                    client,
                    session,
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
