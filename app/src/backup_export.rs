//! Explicit, offline, portable metadata export. Constructing a plan has no side
//! effects; publishing the JSON is a second action after the user sees its scope.
use crate::api::Manga;
use crate::legacy_backup::{chapter_ok, source, MAX_BYTES};
use crate::store::{Shelf, State};
use serde_json::{json, Map, Value};
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

pub struct ExportPlan {
    json: Vec<u8>,
    name: String,
    summary: String,
}
impl ExportPlan {
    pub fn summary(&self) -> String {
        self.summary.clone()
    }
    pub fn bytes(&self) -> &[u8] {
        &self.json
    }
    pub fn filename(&self) -> &str {
        &self.name
    }
}
struct Bounded(Vec<u8>);
impl Write for Bounded {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.0.len().saturating_add(buf.len()) > MAX_BYTES {
            return Err(io::Error::other("size limit"));
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn portable(m: &Manga) -> bool {
    source(&m.id).is_some_and(|(src, _)| m.source == src) && !m.title.trim().is_empty()
}
fn shelf_name(s: Shelf) -> &'static str {
    match s {
        Shelf::Reading => "reading",
        Shelf::Planned => "planned",
        Shelf::Favorite => "favorite",
        Shelf::Done => "done",
    }
}

pub fn prepare(state: &State) -> Result<ExportPlan, String> {
    let mut books = Map::new();
    let mut progress = Map::new();
    let mut read = Map::new();
    let mut marks = Vec::new();
    let mut notes = Map::new();
    let mut omitted = 0;
    let now = crate::store::now_ms();
    for m in &state.library {
        if !portable(m) {
            omitted += 1;
            continue;
        }
        books.insert(m.id.clone(),json!({"id":m.id,"source":m.source,"slug":m.slug,"title":m.title,"altTitle":m.alt_title,"desc":m.desc,"status":m.status,"year":m.year,"tags":m.tags,"lastChapter":m.last_chapter,"shelf":shelf_name(state.shelf(&m.id)),"updatedAt":state.library_updated.get(&m.id).copied().unwrap_or(0)}));
    }
    for (id, p) in &state.progress {
        if !portable(&p.manga)
            || &p.manga.id != id
            || !chapter_ok(&p.chapter_id, Some(&p.manga))
            || !(1..=10000).contains(&p.pages)
            || !(0..p.pages).contains(&p.page)
        {
            omitted += 1;
            continue;
        }
        progress.insert(id.clone(),json!({"mangaId":id,"title":p.manga.title,"chapterId":p.chapter_id,"chapter":p.chapter_number,"page":p.page,"pages":p.pages,"updated":p.updated_at,"updatedAt":p.updated_at}));
    }
    for id in &state.read_chapters {
        if chapter_ok(id, None) {
            read.insert(id.clone(), Value::Bool(true));
        } else {
            omitted += 1
        }
    }
    for b in &state.bookmarks {
        if !portable(&b.manga)
            || !chapter_ok(&b.chapter.id, Some(&b.manga))
            || !(0..10000).contains(&b.page)
        {
            omitted += 1;
            continue;
        }
        // Delimiters cannot appear in a validated source/chapter id. Stable IDs make
        // repeated exports idempotent for the original reader's bookmark union.
        let id = format!("bm-rust-{}|{}|{}", b.manga.id, b.chapter.id, b.page);
        marks.push(json!({"id":id,"mangaId":b.manga.id,"title":b.manga.title,"chapterId":b.chapter.id,"chapter":b.chapter.number,"page":b.page,"createdAt":b.created_at}));
    }
    for (id, n) in &state.notes {
        if !portable(&n.manga)
            || &n.chapter.id != id
            || !chapter_ok(id, Some(&n.manga))
            || n.text.trim().is_empty()
        {
            omitted += 1;
            continue;
        }
        notes.insert(id.clone(),json!({"mangaId":n.manga.id,"title":n.manga.title,"chapter":n.chapter.number,"text":n.text,"updatedAt":n.created_at}));
    }
    if [
        books.len(),
        progress.len(),
        read.len(),
        marks.len(),
        notes.len(),
    ]
    .iter()
    .any(|&n| n > 20000)
    {
        return Err("В одном разделе более 20 000 записей: копия не создана".into());
    }
    let summary=format!("В JSON попадут: книги и полки — {}, позиции чтения — {}, прочитанные главы — {}, закладки — {}, заметки с их текстом — {}. Файлы книг и учётные данные не включены. Записей без переносимого идентификатора пропущено: {}. Позиция сохраняется с точностью до страницы.",books.len(),progress.len(),read.len(),marks.len(),notes.len(),omitted);
    let root = json!({"app":"tush","version":2,"exportedAt":now,"state":{"library":books,"progress":progress,"read":read,"bookmarks":marks,"notes":notes,"updatedAt":now}});
    let mut buf = Bounded(Vec::new());
    serde_json::to_writer(&mut buf, &root)
        .map_err(|_| "Копия превышает 8 МиБ; ничего не сохранено".to_string())?;
    Ok(ExportPlan {
        json: buf.0,
        name: format!("tush-backup-{now}.json"),
        summary,
    })
}
#[cfg(not(target_os = "android"))]
pub fn save_local(plan: &ExportPlan, dir: &Path) -> Result<PathBuf, String> {
    if !dir.is_dir() {
        return Err("Выбери существующую папку для копии".into());
    }
    let mut stage = tempfile::Builder::new()
        .prefix(".tush-export-")
        .tempfile_in(dir)
        .map_err(|_| "Папка недоступна для записи")?;
    stage
        .write_all(plan.bytes())
        .and_then(|_| stage.as_file().sync_all())
        .map_err(|_| "Не удалось записать копию")?;
    let dest = dir.join(plan.filename());
    stage.persist_noclobber(&dest).map_err(|e| {
        if e.error.kind() == io::ErrorKind::AlreadyExists {
            "Файл уже существует; он не изменён"
        } else {
            "Не удалось завершить сохранение"
        }
    })?;
    Ok(dest)
}
#[cfg(target_os = "android")]
pub fn save_android(app: &slint::android::AndroidApp, plan: &ExportPlan) -> Result<String, String> {
    // SAFETY: AndroidApp owns the VM and Activity global reference for this call.
    unsafe {
        tush_local_import::android::export_confirmed(
            app.vm_as_ptr().cast(),
            app.activity_as_ptr().cast(),
            plan.filename(),
            plan.bytes(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::Chapter,
        store::{Mark, Progress},
    };
    fn sample() -> State {
        let mut s = State::default();
        let m = Manga {
            id: "senkuro:forest".into(),
            source: "senkuro".into(),
            slug: "forest".into(),
            title: "Лес".into(),
            cover: "private-cover-url".into(),
            ..Default::default()
        };
        let c = Chapter {
            id: "senkuro:42".into(),
            source: m.source.clone(),
            number: "1.5".into(),
            ..Default::default()
        };
        s.library.push(m.clone());
        s.shelves.insert(m.id.clone(), Shelf::Planned);
        s.progress.insert(
            m.id.clone(),
            Progress {
                manga: m.clone(),
                chapter_id: c.id.clone(),
                chapter_number: c.number.clone(),
                page: 2,
                pages: 9,
                updated_at: 123,
                ..Default::default()
            },
        );
        s.read_chapters.insert(c.id.clone());
        let mark = Mark {
            manga: m,
            chapter: c,
            page: 2,
            within_page: 0.,
            created_at: 124,
            text: "Пример\\nзаметки".into(),
        };
        s.bookmarks.push(mark.clone());
        s.notes.insert(mark.chapter.id.clone(), mark);
        s
    }
    #[test]
    fn v2_round_trip_preserves_shelves_progress_notes_and_marks() {
        let state = sample();
        let plan = prepare(&state).unwrap();
        assert!(plan.summary().contains("заметки с их текстом — 1"));
        let back = crate::legacy_backup::preview_json(plan.bytes(), &State::default())
            .unwrap()
            .apply(&State::default())
            .unwrap();
        assert_eq!(back.library.len(), 1);
        assert!(matches!(back.shelf("senkuro:forest"), Shelf::Planned));
        assert_eq!(back.progress["senkuro:forest"].page, 2);
        assert_eq!(back.bookmarks[0].page, 2);
        assert_eq!(
            back.notes["senkuro:42"].text,
            state.notes["senkuro:42"].text
        );
        assert!(back.read_chapters.contains("senkuro:42"));
    }
    #[test]
    fn no_files_cover_urls_or_incognito_settings_are_exported() {
        let mut s = sample();
        s.incognito = true;
        let m = Manga {
            id: "local:imp-12345".into(),
            source: "local".into(),
            title: "private-local-book".into(),
            ..Default::default()
        };
        s.library.push(m);
        let p = prepare(&s).unwrap();
        let json = std::str::from_utf8(p.bytes()).unwrap();
        for key in [
            "private-cover-url",
            "private-local-book",
            "local:imp",
            "settings",
            "incognito",
            "downloads",
            "imports",
            "access_token",
        ] {
            assert!(!json.contains(key), "{key}")
        }
        assert!(p.summary().contains("пропущено: 1"));
    }
    #[test]
    fn explicit_save_publishes_new_file_only() {
        let dir = tempfile::tempdir().unwrap();
        let p = prepare(&sample()).unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        let path = save_local(&p, dir.path()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), p.bytes());
        std::fs::write(&path, b"keep-existing").unwrap();
        assert!(save_local(&p, dir.path()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"keep-existing");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1)
    }
    #[test]
    fn bounded_writer_rejects_oversize_instead_of_truncating_notes() {
        let mut s = sample();
        s.notes.get_mut("senkuro:42").unwrap().text = "a".repeat(MAX_BYTES);
        assert!(prepare(&s).is_err());
    }
    #[test]
    #[ignore = "requires the unmodified original app.js at the documented revision and Node.js"]
    fn original_js_reader_accepts_rust_export() {
        use std::process::{Command, Stdio};
        assert!(std::env::var_os("SCROLL_REFERENCE_JS").is_some());
        let plan = prepare(&sample()).unwrap();
        let mut child = Command::new("node")
            .arg("-e")
            .arg(include_str!("../../tests/legacy-backup-reference.cjs"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(plan.bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert!(std::str::from_utf8(&out.stdout)
            .unwrap()
            .contains("original v2 sanitizer and repeated merge: OK"));
    }
}
