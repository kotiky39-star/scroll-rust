//! Локальное состояние: библиотека, прогресс, прочитанное, скачанное.
//! Один JSON-файл в каталоге приложения, переживает перезапуск.

use crate::api::{Chapter, Manga};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
static STATE_GUARD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SAVE_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub fn state_read_only() -> bool {
    STATE_GUARD.load(std::sync::atomic::Ordering::Acquire)
}

#[cfg(any(test, target_os = "android"))]
pub fn set_data_dir(dir: PathBuf) {
    let _ = DATA_DIR.set(dir);
}

pub fn data_dir() -> PathBuf {
    if let Some(dir) = DATA_DIR.get() {
        return dir.clone();
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".tush-rust");
    }
    PathBuf::from(".tush-rust")
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Progress {
    pub manga: Manga,
    pub chapter_id: String,
    pub chapter_number: String,
    pub page: i32,
    #[serde(default)]
    pub within_page: f32,
    pub pages: i32,
    pub updated_at: i64,
}

#[derive(Clone, Serialize, Deserialize, Default)]
pub struct DownloadInfo {
    pub manga_id: String,
    pub manga_title: String,
    pub chapter_number: String,
    pub pages: i32,
    pub bytes: i64,
    #[serde(default)]
    pub manga: Option<Manga>,
    #[serde(default)]
    pub chapter: Option<Chapter>,
    pub dir: String, // имя папки внутри downloads/
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Shelf {
    #[default]
    Reading,
    Planned,
    Favorite,
    Done,
}
impl Shelf {
    pub fn from_index(index: i32) -> Option<Self> {
        [Self::Reading, Self::Planned, Self::Favorite, Self::Done]
            .get(index as usize)
            .copied()
    }
    pub fn index(self) -> i32 {
        self as i32
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Mark {
    pub manga: Manga,
    pub chapter: Chapter,
    pub page: i32,
    pub within_page: f32,
    pub created_at: i64,
    #[serde(default)]
    pub text: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct State {
    // Local consent/ownership marker, never copied by portable backup or cloud export.
    #[serde(default)]
    pub cloud_scope: Option<String>,
    pub library: Vec<Manga>,
    pub progress: HashMap<String, Progress>, // manga_id -> прогресс
    pub read_chapters: HashSet<String>,      // chapter_id
    #[serde(default)]
    pub imports: HashMap<String, DownloadInfo>,
    pub downloads: HashMap<String, DownloadInfo>, // chapter_id -> скачанное
    #[serde(default)]
    pub shelves: HashMap<String, Shelf>,
    #[serde(default)]
    pub library_updated: HashMap<String, i64>,
    #[serde(default)]
    pub right_to_left: bool,
    #[serde(default)]
    pub incognito: bool,
    #[serde(default)]
    pub theme_index: u8,
    #[serde(default)]
    pub reading_millis: u64,
    #[serde(default)]
    pub journal: crate::reading_journal::ReadingJournal,
    #[serde(default)]
    pub dim_level: u8,
    #[serde(default = "default_scroll_speed")]
    pub scroll_speed: u16,
    #[serde(default)]
    pub bookmarks: Vec<Mark>,
    #[serde(default)]
    pub notes: HashMap<String, Mark>,
    pub source: String,
    pub reader_mode: String, // paged | strip
    pub auto_next: bool,
    #[serde(default = "default_true")]
    pub volume_keys: bool,
    #[serde(default = "default_true")]
    pub auto_download_next: bool,
    #[serde(default)]
    pub search_history: Vec<String>,
    /// Порядок глав в карточке: false — с первой, true — сначала новые.
    #[serde(default)]
    pub chapters_new_first: bool,
    /// Язык глав: 0 — RU+EN, 1 — только RU, 2 — только EN.
    #[serde(default)]
    pub chapter_lang: u8,
    /// Предпочитаемая команда перевода по тайтлу (manga_id -> группа).
    #[serde(default)]
    pub team_prefs: HashMap<String, String>,
    /// Фильтр страницы: 0 нет, 1 сепия, 2 инверсия, 3 контраст.
    #[serde(default)]
    pub page_filter: u8,
    /// Показывать 18+ (erotica) в каталоге MangaDex.
    #[serde(default)]
    pub show_adult: bool,
    /// Уведомления Android о новых главах (проверка при запуске/библиотеке).
    #[serde(default)]
    pub notify_new: bool,
    /// Новые главы библиотечных тайтлов качать автоматически по Wi-Fi.
    #[serde(default)]
    pub wifi_auto_download: bool,
    /// Вся очередь скачивания ждёт Wi-Fi (мобильный трафик не тратим).
    #[serde(default)]
    pub wifi_only_downloads: bool,
    /// Авто-push в облако после изменений (дебаунс, только привязанный аккаунт).
    #[serde(default = "default_true")]
    pub auto_cloud_push: bool,
    /// Скрывать в каталоге тайтлы, уже лежащие в библиотеке.
    #[serde(default)]
    pub hide_in_library: bool,
    /// Последняя глава, о которой уже уведомили (manga_id -> номер).
    #[serde(default)]
    pub notified_chapters: HashMap<String, String>,
}

fn default_true() -> bool {
    true
}

fn default_scroll_speed() -> u16 {
    60
}

impl Default for State {
    fn default() -> Self {
        State {
            cloud_scope: None,
            library: Vec::new(),
            shelves: HashMap::new(),
            library_updated: HashMap::new(),
            right_to_left: false,
            incognito: false,
            theme_index: 0,
            reading_millis: 0,
            journal: Default::default(),
            dim_level: 0,
            scroll_speed: default_scroll_speed(),
            bookmarks: Vec::new(),
            notes: HashMap::new(),
            progress: HashMap::new(),
            read_chapters: HashSet::new(),
            downloads: HashMap::new(),
            imports: HashMap::new(),
            source: "senkuro".into(),
            reader_mode: "paged".into(),
            auto_next: true,
            volume_keys: true,
            auto_download_next: true,
            search_history: Vec::new(),
            chapters_new_first: false,
            chapter_lang: 0,
            team_prefs: HashMap::new(),
            page_filter: 0,
            show_adult: false,
            notify_new: false,
            wifi_auto_download: false,
            wifi_only_downloads: false,
            auto_cloud_push: true,
            hide_in_library: false,
            notified_chapters: HashMap::new(),
        }
    }
}

impl State {
    pub fn load() -> State {
        match std::fs::read(data_dir().join("state.json")) {
            Ok(raw) => match serde_json::from_slice(&raw) {
                Ok(state) => state,
                Err(_) => {
                    // A broken/newer state must not be silently replaced by defaults.
                    STATE_GUARD.store(true, std::sync::atomic::Ordering::Release);
                    State::default()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => State::default(),
            Err(_) => {
                STATE_GUARD.store(true, std::sync::atomic::Ordering::Release);
                State::default()
            }
        }
    }

    pub fn save_checked(&self) -> Result<(), String> {
        use std::{fs, io::Write};
        if state_read_only() {
            return Err(
                "Исходный state.json не прочитан; запись заблокирована, чтобы не потерять данные."
                    .into(),
            );
        }
        let dir = data_dir();
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let tmp = dir.join(format!(
            ".state-{}-{}-{}.tmp",
            std::process::id(),
            now_ms(),
            SAVE_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        let result = (|| {
            serde_json::to_writer(&mut file, self).map_err(|e| e.to_string())?;
            file.flush()
                .and_then(|_| file.sync_all())
                .map_err(|e| e.to_string())?;
            drop(file);
            fs::rename(&tmp, dir.join("state.json")).map_err(|e| e.to_string())?;
            if let Ok(folder) = fs::File::open(&dir) {
                folder.sync_all().map_err(|e| {
                    format!("Данные заменены, но синхронизация каталога не подтверждена: {e}")
                })?;
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
    pub fn save(&self) {
        if let Err(e) = self.save_checked() {
            eprintln!("Не удалось сохранить состояние: {e}");
        }
    }

    pub fn in_library(&self, manga_id: &str) -> bool {
        self.library.iter().any(|m| m.id == manga_id)
    }

    pub fn toggle_library(&mut self, manga: &Manga) -> bool {
        if self.in_library(&manga.id) {
            self.library.retain(|m| m.id != manga.id);
            self.shelves.remove(&manga.id);
            self.library_updated.remove(&manga.id);
            false
        } else {
            self.library.insert(0, manga.clone());
            self.library_updated.insert(manga.id.clone(), now_ms());
            true
        }
    }

    pub fn shelf(&self, id: &str) -> Shelf {
        self.shelves.get(id).copied().unwrap_or_default()
    }
    pub fn set_shelf(&mut self, id: &str, shelf: Shelf) {
        if self.in_library(id) {
            self.shelves.insert(id.to_owned(), shelf);
            self.library_updated.insert(id.to_owned(), now_ms());
        }
    }
    pub fn library_view(&self, shelf: Option<Shelf>, order: i32) -> Vec<Manga> {
        let mut items: Vec<_> = self
            .library
            .iter()
            .filter(|m| shelf.is_none_or(|s| self.shelf(&m.id) == s))
            .cloned()
            .collect();
        match order {
            1 => items.sort_by_cached_key(|m| m.title.to_lowercase()),
            2 => {
                let fraction = |id: &str| {
                    self.progress
                        .get(id)
                        .filter(|p| p.pages > 0)
                        .map_or(-1., |p| p.page.max(0) as f64 / p.pages as f64)
                };
                items.sort_by(|a, b| fraction(&b.id).total_cmp(&fraction(&a.id)));
            }
            _ => items.sort_by_key(|m| {
                std::cmp::Reverse(
                    self.library_updated
                        .get(&m.id)
                        .copied()
                        .unwrap_or(0)
                        .max(self.progress.get(&m.id).map_or(0, |p| p.updated_at)),
                )
            }),
        }
        items
    }

    pub fn set_progress(
        &mut self,
        manga: &Manga,
        chapter: &Chapter,
        page: i32,
        within_page: f32,
        pages: i32,
    ) {
        if self.incognito {
            return;
        }
        self.progress.insert(
            manga.id.clone(),
            Progress {
                manga: manga.clone(),
                chapter_id: chapter.id.clone(),
                chapter_number: chapter.number.clone(),
                page,
                within_page,
                pages,
                updated_at: now_ms(),
            },
        );
    }

    pub fn toggle_mark(&mut self, mark: Mark) -> bool {
        if let Some(i) = self.bookmarks.iter().position(|m| {
            m.manga.id == mark.manga.id && m.chapter.id == mark.chapter.id && m.page == mark.page
        }) {
            self.bookmarks.remove(i);
            false
        } else {
            self.bookmarks.insert(0, mark);
            true
        }
    }
    pub fn set_note(&mut self, mark: Mark) {
        if mark.text.trim().is_empty() {
            self.notes.remove(&mark.chapter.id);
        } else {
            self.notes.insert(mark.chapter.id.clone(), mark);
        }
    }

    pub fn offline_titles(&self) -> Vec<Manga> {
        let mut titles = std::collections::BTreeMap::new();
        for info in self.downloads.values().chain(self.imports.values()) {
            if titles.contains_key(&info.manga_id) {
                continue;
            }
            let manga = info
                .manga
                .clone()
                .or_else(|| self.library.iter().find(|m| m.id == info.manga_id).cloned())
                .or_else(|| self.progress.get(&info.manga_id).map(|p| p.manga.clone()))
                .unwrap_or_else(|| {
                    let source = if info.manga_id.starts_with("lib:") {
                        "mangalib"
                    } else if info.manga_id.starts_with("senkuro:") {
                        "senkuro"
                    } else {
                        "mangadex"
                    };
                    Manga {
                        id: info.manga_id.clone(),
                        title: info.manga_title.clone(),
                        source: source.into(),
                        ..Manga::default()
                    }
                });
            titles.insert(info.manga_id.clone(), manga);
        }
        let mut out: Vec<_> = titles.into_values().collect();
        out.sort_by_key(|m| m.title.to_lowercase());
        out
    }

    pub fn offline_chapters(&self, manga: &Manga) -> Vec<Chapter> {
        let mut out: Vec<_> = self
            .downloads
            .iter()
            .chain(self.imports.iter())
            .filter(|(_, d)| d.manga_id == manga.id)
            .map(|(id, d)| {
                d.chapter.clone().unwrap_or_else(|| Chapter {
                    id: id.clone(),
                    source: manga.source.clone(),
                    number: d.chapter_number.clone(),
                    pages: i64::from(d.pages),
                    ..Chapter::default()
                })
            })
            .collect();
        out.sort_by(crate::api::chapter_sort);
        out
    }

    pub fn downloads_dir(&self) -> PathBuf {
        data_dir().join("downloads")
    }

    /// Сколько глав и байт скачано/импортировано по одному тайтлу.
    pub fn title_download_stats(&self, manga_id: &str) -> (usize, i64) {
        let mut count = 0usize;
        let mut bytes = 0i64;
        for info in self.downloads.values().chain(self.imports.values()) {
            if info.manga_id == manga_id {
                count += 1;
                bytes += info.bytes;
            }
        }
        (count, bytes)
    }

    /// Удалить скачанное и импортированное только одного тайтла.
    /// Папки проверяются так же строго, как в local_pages: чужие и
    /// подменённые пути не трогаем. Возвращает (глав, байт).
    pub fn delete_title_downloads(&mut self, manga_id: &str) -> (usize, i64) {
        let mut removed = 0usize;
        let mut bytes = 0i64;
        let download_ids: Vec<String> = self
            .downloads
            .iter()
            .filter(|(_, d)| d.manga_id == manga_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in download_ids {
            if let Some(info) = self.downloads.remove(&id) {
                removed += 1;
                bytes += info.bytes;
                if info.dir == chapter_dir_name(&id) {
                    let _ = std::fs::remove_dir_all(self.downloads_dir().join(&info.dir));
                    let _ = std::fs::remove_dir_all(
                        self.downloads_dir().join(format!("{}.part", info.dir)),
                    );
                }
            }
        }
        let import_ids: Vec<String> = self
            .imports
            .iter()
            .filter(|(_, d)| d.manga_id == manga_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in import_ids {
            if let Some(info) = self.imports.remove(&id) {
                removed += 1;
                bytes += info.bytes;
                let valid = id.strip_prefix("local:").is_some_and(|inner| {
                    inner == info.dir
                        && inner.starts_with("imp-")
                        && inner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                });
                if valid {
                    let _ = std::fs::remove_dir_all(data_dir().join("imports").join(&info.dir));
                }
            }
        }
        (removed, bytes)
    }

    pub fn downloads_bytes(&self) -> i64 {
        self.downloads.values().map(|d| d.bytes).sum()
    }
}

/// Имя папки скачанной главы: без двоеточий и слешей, с хэшем от коллизий.
pub fn chapter_dir_name(chapter_id: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in chapter_id.bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    let safe: String = chapter_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(60)
        .collect();
    format!("{safe}-{hash:016x}")
}

/// Пути локальных страниц скачанной главы, если папка цела.
pub fn local_pages(state: &State, chapter_id: &str) -> Option<Vec<PathBuf>> {
    let (info, dir, first) = if let Some(info) = state.imports.get(chapter_id) {
        let id = chapter_id.strip_prefix("local:")?;
        if id != info.dir
            || !id.starts_with("imp-")
            || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return None;
        }
        (info, data_dir().join("imports").join(id), 1)
    } else {
        let info = state.downloads.get(chapter_id)?;
        if info.dir != chapter_dir_name(chapter_id) {
            return None;
        }
        (info, state.downloads_dir().join(&info.dir), 0)
    };
    if !(1..=10000).contains(&info.pages) {
        return None;
    }
    if !dir.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let mut pages = Vec::with_capacity(info.pages as usize);
    for i in first..first + info.pages {
        let path = dir.join(format!("{i:04}.img"));
        let metadata = path.symlink_metadata().ok()?;
        if !metadata.is_file() || metadata.len() == 0 || metadata.len() > 40 * 1024 * 1024 {
            return None;
        }
        pages.push(path);
    }
    Some(pages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_state_json_gets_new_defaults() {
        // state.json версии 0.6 без новых полей обязан читаться.
        let raw = br#"{"library":[],"progress":{},"read_chapters":[],"downloads":{},
            "source":"senkuro","reader_mode":"paged","auto_next":true}"#;
        let state: State = serde_json::from_slice(raw).unwrap();
        assert!(!state.notify_new);
        assert!(!state.wifi_auto_download);
        assert!(!state.wifi_only_downloads);
        assert!(state.auto_cloud_push);
        assert!(!state.hide_in_library);
        assert!(state.notified_chapters.is_empty());
    }
}
