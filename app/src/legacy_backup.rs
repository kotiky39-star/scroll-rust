//! Offline import of an explicitly selected original «Тушь» portable backup (v2).
//! Parses to a typed, allowlisted plan. No URL, login, token, phone path or downloaded
//! document is accepted; parsing never mutates the running application or its files.
use crate::api::{Chapter, Manga};
use crate::store::{Mark, Progress, Shelf, State};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_RECORDS: usize = 20_000;
type Obj = Map<String, Value>;
#[derive(Default)]
struct Batch {
    books: Vec<(Manga, Shelf, i64)>,
    progress: Vec<Progress>,
    read: HashSet<String>,
    bookmarks: Vec<Mark>,
    notes: Vec<Mark>,
    skipped: usize,
    ignored: Vec<&'static str>,
}
#[derive(Default)]
struct Changes {
    books: usize,
    progress: usize,
    read: usize,
    bookmarks: usize,
    notes: usize,
}
pub struct BackupPreview {
    batch: Batch,
    changes: Changes,
}
impl BackupPreview {
    pub fn summary(&self) -> String {
        let c = &self.changes;
        let b = &self.batch;
        let mut s=format!("Книги и полки: {} · позиции чтения: {} · прочитанные главы: {} · закладки: {} · заметки: {}. Удалений на устройстве не будет.",c.books,c.progress,c.read,c.bookmarks,c.notes);
        if b.skipped > 0 {
            s.push_str(&format!(
                " Пропущено недоступных или неполных записей: {}.",
                b.skipped
            ))
        }
        if !b.ignored.is_empty() {
            s.push_str(&format!(" Не переносятся: {}.", b.ignored.join(", ")))
        }
        s
    }
    /// Re-evaluate the preview against the latest state at confirmation time. If the
    /// user changed a newer position while viewing the preview, do not overwrite it.
    pub fn apply(&self, current: &State) -> Result<State, String> {
        let mut state = current.clone();
        self.batch.merge(&mut state);
        Ok(state)
    }
}
fn field<'a>(obj: &'a Obj, k: &str) -> Option<&'a str> {
    obj.get(k)?.as_str()
}
fn text(v: Option<&str>, max: usize) -> String {
    v.unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
}
fn ts(v: Option<&Value>) -> i64 {
    v.and_then(Value::as_i64)
        .unwrap_or(0)
        .clamp(0, crate::store::now_ms().saturating_add(5 * 60 * 1000))
}
fn when(obj: &Obj) -> i64 {
    ts(obj.get("updatedAt")).max(ts(obj.get("updated")))
}
fn integer(v: Option<&Value>, max: i64) -> Option<i32> {
    let v = v?.as_i64()?;
    if (0..=max).contains(&v) {
        Some(v as i32)
    } else {
        None
    }
}
fn label(o: &Obj, k: &str) -> String {
    match o.get(k) {
        Some(Value::String(s)) => text(Some(s), 96),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}
fn slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && s != "."
        && s != ".."
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '~'))
}
fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}
pub(crate) fn source(id: &str) -> Option<(&'static str, &str)> {
    if let Some(s) = id.strip_prefix("senkuro:").filter(|s| slug(s)) {
        Some(("senkuro", s))
    } else if let Some(s) = id.strip_prefix("lib:").filter(|s| slug(s)) {
        Some(("mangalib", s))
    } else if uuid(id) {
        Some(("mangadex", id))
    } else {
        None
    }
}
pub(crate) fn chapter_ok(id: &str, m: Option<&Manga>) -> bool {
    if id.len() > 640 {
        return false;
    }
    let source = if let Some(s) = id.strip_prefix("senkuro:") {
        if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) {
            return false;
        }
        "senkuro"
    } else if let Some(s) = id.strip_prefix("lib:") {
        let parts: Vec<_> = s.split(':').collect();
        if parts.len() != 3
            || !slug(parts[0])
            || !parts[1..].iter().all(|x| {
                x.len() < 48
                    && x.bytes()
                        .all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'_'))
            })
            || parts[2].is_empty()
        {
            return false;
        }
        if m.is_some_and(|m| m.slug != parts[0]) {
            return false;
        }
        "mangalib"
    } else if uuid(id) {
        "mangadex"
    } else {
        return false;
    };
    m.is_none_or(|m| m.source == source)
}
fn array<'a>(o: &'a Obj, k: &str) -> Result<&'a [Value], String> {
    match o.get(k) {
        None => Ok(&[]),
        Some(Value::Array(v)) if v.len() <= MAX_RECORDS => Ok(v),
        _ => Err(format!("Повреждён раздел копии: {k}")),
    }
}
fn dict<'a>(o: &'a Obj, k: &str) -> Result<Option<&'a Obj>, String> {
    match o.get(k) {
        None => Ok(None),
        Some(Value::Object(v)) if v.len() <= MAX_RECORDS => Ok(Some(v)),
        _ => Err(format!("Повреждён раздел копии: {k}")),
    }
}
fn dead(tombs: Option<&Obj>, id: &str, at: i64) -> bool {
    tombs
        .and_then(|m| m.get(id))
        .is_some_and(|v| ts(Some(v)) > 0 && ts(Some(v)) >= at)
}
fn manga(id: &str, title: &str) -> Option<Manga> {
    let (source, slug) = source(id)?;
    if title.is_empty() {
        return None;
    }
    Some(Manga {
        id: id.to_owned(),
        source: source.into(),
        slug: slug.into(),
        title: title.to_owned(),
        ..Default::default()
    })
}
fn data_present(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::Object(o)) => !o.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Number(n)) => n.as_f64() != Some(0.),
        Some(Value::String(s)) => !s.is_empty(),
        _ => true,
    }
}
fn add_metalabels(m: &mut Manga, v: &Obj) {
    m.alt_title = text(field(v, "altTitle"), 300);
    m.desc = text(field(v, "desc"), 4096);
    m.status = text(field(v, "status"), 64);
    m.last_chapter = label(v, "lastChapter");
    m.year = v
        .get("year")
        .and_then(Value::as_i64)
        .filter(|v| (1000..=3000).contains(v));
    if let Some(a) = v.get("tags").and_then(Value::as_array) {
        m.tags = a
            .iter()
            .filter_map(Value::as_str)
            .take(32)
            .map(|s| text(Some(s), 64))
            .collect();
    }
}
fn ref_manga(id: &str, o: &Obj, known: &HashMap<String, Manga>) -> Option<Manga> {
    known
        .get(id)
        .cloned()
        .or_else(|| manga(id, &text(field(o, "title"), 300)))
}

pub fn preview_json(bytes: &[u8], current: &State) -> Result<BackupPreview, String> {
    if bytes.len() > MAX_BYTES {
        return Err("Копия больше 8 МиБ".into());
    }
    let v: Value = serde_json::from_slice(bytes)
        .map_err(|_| "Некорректный JSON резервной копии".to_string())?;
    if v.get("app").and_then(Value::as_str) != Some("tush")
        || v.get("version").and_then(Value::as_u64) != Some(2)
    {
        return Err("Нужна резервная копия «Туши» версии 2".into());
    }
    let state = v
        .get("state")
        .and_then(Value::as_object)
        .ok_or_else(|| "В копии нет объекта state".to_string())?;
    if ![
        "library",
        "progress",
        "read",
        "bookmarks",
        "notes",
        "libraryDeleted",
        "progressDeleted",
        "bookmarksDeleted",
        "notesDeleted",
        "settings",
        "history",
        "stats",
    ]
    .iter()
    .any(|k| state.contains_key(*k))
    {
        return Err("В копии нет известных разделов «Туши»".into());
    }
    let mut b = Batch::default();
    let mut known: HashMap<_, _> = current
        .library
        .iter()
        .map(|m| (m.id.clone(), m.clone()))
        .chain(
            current
                .progress
                .values()
                .map(|p| (p.manga.id.clone(), p.manga.clone())),
        )
        .collect();
    let tbooks = dict(state, "libraryDeleted")?;
    let tprog = dict(state, "progressDeleted")?;
    let tmarks = dict(state, "bookmarksDeleted")?;
    let tnotes = dict(state, "notesDeleted")?;
    for (id, item) in dict(state, "library")?.into_iter().flatten() {
        let Some(o) = item.as_object() else {
            b.skipped += 1;
            continue;
        };
        let Some(mut m) = manga(id, &text(field(o, "title"), 300)) else {
            b.skipped += 1;
            continue;
        };
        if field(o, "source").is_some_and(|s| !s.is_empty() && s != m.source) {
            b.skipped += 1;
            continue;
        }
        add_metalabels(&mut m, o);
        let at = when(o);
        known.insert(id.clone(), m.clone());
        if dead(tbooks, id, at) {
            continue;
        }
        let shelf = match field(o, "shelf") {
            Some("planned") => Shelf::Planned,
            Some("favorite") => Shelf::Favorite,
            Some("done") => Shelf::Done,
            _ => Shelf::Reading,
        };
        b.books.push((m, shelf, at));
    }
    // Progress itself does not contain a title in the original; use matching saved
    // library/history/bookmark/note metadata, never fabricate a title or a source.
    for item in array(state, "history")?
        .iter()
        .chain(array(state, "bookmarks")?.iter())
        .chain(dict(state, "notes")?.into_iter().flat_map(|o| o.values()))
    {
        if let Some(o) = item.as_object() {
            if let Some(id) = field(o, "mangaId") {
                if !known.contains_key(id) {
                    if let Some(m) = manga(id, &text(field(o, "title"), 300)) {
                        known.insert(id.into(), m);
                    }
                }
            }
        }
    }
    for (id, item) in dict(state, "progress")?.into_iter().flatten() {
        let Some(o) = item.as_object() else {
            b.skipped += 1;
            continue;
        };
        let at = when(o);
        if dead(tprog, id, at) {
            continue;
        }
        let (Some(m), Some(cid), Some(page), Some(pages)) = (
            ref_manga(id, o, &known),
            field(o, "chapterId"),
            integer(o.get("page"), 10000),
            integer(o.get("pages"), 10000),
        ) else {
            b.skipped += 1;
            continue;
        };
        if !chapter_ok(cid, Some(&m)) || pages == 0 || page >= pages {
            b.skipped += 1;
            continue;
        };
        b.progress.push(Progress {
            manga: m,
            chapter_id: cid.into(),
            chapter_number: label(o, "chapter"),
            page,
            pages,
            within_page: 0.,
            updated_at: at,
        });
    }
    for (id, value) in dict(state, "read")?.into_iter().flatten() {
        if value.as_bool() == Some(true) {
            if chapter_ok(id, None) {
                b.read.insert(id.clone());
            } else {
                b.skipped += 1
            }
        }
    }
    for (kind, key, item) in array(state, "bookmarks")?
        .iter()
        .map(|v| (false, "", v))
        .chain(
            dict(state, "notes")?
                .into_iter()
                .flat_map(|o| o.iter().map(|(id, v)| (true, id.as_str(), v))),
        )
    {
        let Some(o) = item.as_object() else {
            b.skipped += 1;
            continue;
        };
        let cid = if kind {
            key
        } else {
            field(o, "chapterId").unwrap_or("")
        };
        let mid = field(o, "mangaId").unwrap_or("");
        let stamp = if kind {
            when(o)
        } else {
            ts(o.get("createdAt"))
        };
        if dead(
            if kind { tnotes } else { tmarks },
            if kind {
                key
            } else {
                field(o, "id").unwrap_or("")
            },
            stamp,
        ) {
            continue;
        }
        let Some(m) = ref_manga(mid, o, &known) else {
            b.skipped += 1;
            continue;
        };
        if !chapter_ok(cid, Some(&m)) {
            b.skipped += 1;
            continue;
        }
        let page = if kind {
            0
        } else {
            let Some(p) = integer(o.get("page"), 10000) else {
                b.skipped += 1;
                continue;
            };
            p
        };
        let note = if kind {
            field(o, "text").unwrap_or_default().to_owned()
        } else {
            String::new()
        };
        if kind && note.is_empty() {
            b.skipped += 1;
            continue;
        };
        let chapter = Chapter {
            id: cid.into(),
            source: m.source.clone(),
            number: label(o, "chapter"),
            ..Default::default()
        };
        let mark = Mark {
            manga: m,
            chapter,
            page,
            within_page: 0.,
            created_at: stamp,
            text: note,
        };
        if kind {
            b.notes.push(mark)
        } else {
            b.bookmarks.push(mark)
        }
    }
    for (k, msg) in [
        ("history", "история"),
        ("stats", "статистика"),
        ("settings", "настройки устройства"),
        ("mangaPrefs", "настройки по манге"),
        ("knownLatest", "индекс обновлений"),
        ("newChapters", "счётчики новых глав"),
    ] {
        if data_present(state.get(k)) {
            b.ignored.push(msg)
        }
    }
    let mut dry = current.clone();
    let changes = b.merge(&mut dry);
    Ok(BackupPreview { batch: b, changes })
}
impl Batch {
    fn merge(&self, state: &mut State) -> Changes {
        let mut c = Changes::default();
        let mut positions: BTreeMap<_, _> = state
            .library
            .iter()
            .enumerate()
            .map(|(i, m)| (m.id.clone(), i))
            .collect();
        for (m, shelf, at) in &self.books {
            if let Some(&i) = positions.get(&m.id) {
                let Some(prev) = state.library_updated.get(&m.id) else {
                    continue;
                };
                if at <= prev {
                    continue;
                }
                let mut m = m.clone();
                m.cover.clone_from(&state.library[i].cover);
                state.library[i] = m;
            } else {
                positions.insert(m.id.clone(), state.library.len());
                state.library.push(m.clone())
            }
            state.shelves.insert(m.id.clone(), *shelf);
            state.library_updated.insert(m.id.clone(), *at);
            c.books += 1;
        }
        for p in &self.progress {
            if state
                .progress
                .get(&p.manga.id)
                .is_none_or(|o| p.updated_at > o.updated_at)
            {
                state.progress.insert(p.manga.id.clone(), p.clone());
                c.progress += 1
            }
        }
        for id in &self.read {
            if state.read_chapters.insert(id.clone()) {
                c.read += 1
            }
        }
        let mut marks: HashSet<_> = state
            .bookmarks
            .iter()
            .map(|m| (m.manga.id.clone(), m.chapter.id.clone(), m.page))
            .collect();
        for m in &self.bookmarks {
            if marks.insert((m.manga.id.clone(), m.chapter.id.clone(), m.page)) {
                state.bookmarks.push(m.clone());
                c.bookmarks += 1
            }
        }
        for m in &self.notes {
            if state
                .notes
                .get(&m.chapter.id)
                .is_none_or(|n| m.created_at > n.created_at)
            {
                state.notes.insert(m.chapter.id.clone(), m.clone());
                c.notes += 1
            }
        }
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn bytes(state: Value) -> Vec<u8> {
        serde_json::to_vec(&json!({"app":"tush","version":2,"exportedAt":314159,"state":state}))
            .unwrap()
    }
    fn fixture() -> Value {
        json!({"library":{"senkuro:book":{"id":"senkuro:book","title":"История","shelf":"planned","updatedAt":100,"cover":"not a trusted cover","altTitle":"Пример"}},"progress":{"senkuro:book":{"chapterId":"senkuro:17","chapter":"1.5","page":2,"pages":8,"updatedAt":110}},"read":{"senkuro:17":true},"bookmarks":[{"id":"bm-1","mangaId":"senkuro:book","chapterId":"senkuro:17","chapter":"1.5","page":2,"createdAt":112}],"notes":{"senkuro:17":{"mangaId":"senkuro:book","chapter":"1.5","title":"История","text":"остановился здесь","updatedAt":113}},"settings":{"incognito":false},"downloads":{"invented":{"dir":"does-not-belong"}},"auth":{"access_token":"must-never-copy-this"}})
    }
    #[test]
    fn preview_changes_nothing_then_explicit_apply_merges_compatible_fields() {
        let mut current = State::default();
        current.incognito = true;
        let before = serde_json::to_string(&current).unwrap();
        let p = preview_json(&bytes(fixture()), &current).unwrap();
        assert_eq!(serde_json::to_string(&current).unwrap(), before);
        assert!(p.summary().contains("Книги и полки: 1"));
        assert!(p.summary().contains("настройки устройства"));
        let next = p.apply(&current).unwrap();
        assert_eq!(next.library.len(), 1);
        assert!(matches!(next.shelf("senkuro:book"), Shelf::Planned));
        assert_eq!(next.library[0].cover, "");
        assert_eq!(next.progress["senkuro:book"].page, 2);
        assert!(next.read_chapters.contains("senkuro:17"));
        assert_eq!(next.bookmarks.len(), 1);
        assert_eq!(next.notes["senkuro:17"].text, "остановился здесь");
        assert!(next.incognito);
        assert!(next.downloads.is_empty());
        let serialized = serde_json::to_string(&next).unwrap();
        assert!(!serialized.contains("must-never-copy-this"));
        assert!(!serialized.contains("not a trusted cover"));
    }
    #[test]
    fn newer_local_progress_changed_during_confirmation_wins() {
        let current = State::default();
        let p = preview_json(&bytes(fixture()), &current).unwrap();
        let mut changed = p.apply(&current).unwrap();
        changed.progress.get_mut("senkuro:book").unwrap().updated_at = 990;
        changed.progress.get_mut("senkuro:book").unwrap().page = 4;
        let final_state = p.apply(&changed).unwrap();
        assert_eq!(final_state.progress["senkuro:book"].page, 4);
        assert_eq!(final_state.bookmarks.len(), 1);
        assert_eq!(final_state.library.len(), 1);
    }
    #[test]
    fn old_incoming_rows_dont_revive_tombstoned_items_or_delete_local_data() {
        let src = fixture();
        let current = preview_json(&bytes(src.clone()), &State::default())
            .unwrap()
            .apply(&State::default())
            .unwrap();
        let mut tombs = src;
        tombs["libraryDeleted"] = json!({"senkuro:book":200});
        tombs["progressDeleted"] = json!({"senkuro:book":200});
        tombs["notesDeleted"] = json!({"senkuro:17":200});
        tombs["bookmarksDeleted"] = json!({"bm-1":200});
        let p = preview_json(&bytes(tombs), &current).unwrap();
        let empty = p.apply(&State::default()).unwrap();
        assert!(
            empty.library.is_empty()
                && empty.progress.is_empty()
                && empty.notes.is_empty()
                && empty.bookmarks.is_empty()
        );
        let again = p.apply(&current).unwrap();
        assert_eq!(again.library.len(), 1);
        assert!(again.progress.contains_key("senkuro:book"));
        assert_eq!(again.bookmarks.len(), 1);
    }
    #[test]
    fn refused_or_out_of_scope_backup_never_touches_existing_state() {
        let current = State::default();
        let start = serde_json::to_string(&current).unwrap();
        for input in [
            b"bad".to_vec(),
            bytes(json!({"library":[]})),
            br#"{"app":"tush","version":3,"state":{"library":{}}}"#.to_vec(),
            vec![32; MAX_BYTES + 1],
            bytes(json!({"auth":{"token":"do-not-restore"}})),
        ] {
            assert!(preview_json(&input, &current).is_err());
        }
        assert_eq!(serde_json::to_string(&current).unwrap(), start);
    }
    #[test]
    fn unknown_source_and_irreconcilable_positions_count_without_fetch() {
        let p=preview_json(&bytes(json!({"library":{"madara:title":{"title":"A"},"senkuro:bad/slug":{"title":"B"}},"progress":{"lib:stuff":{"chapterId":"lib:stuff:1:2","page":1,"pages":3}},"history":[]})),&State::default()).unwrap();
        assert!(p.summary().contains("записей: 3"));
        let new = p.apply(&State::default()).unwrap();
        assert!(new.library.is_empty() && new.progress.is_empty());
    }
    #[test]
    fn title_available_only_in_history_can_restore_nonlibrary_position() {
        let p=preview_json(&bytes(json!({"history":[{"mangaId":"lib:cat","title":"Кот"}],"progress":{"lib:cat":{"chapterId":"lib:cat:1:2","chapter":"2","page":5,"pages":9,"updatedAt":1}}})),&State::default()).unwrap();
        let s = p.apply(&State::default()).unwrap();
        assert!(s.library.is_empty());
        assert_eq!(s.progress["lib:cat"].manga.title, "Кот");
        assert_eq!(s.progress["lib:cat"].page, 5);
    }
}
