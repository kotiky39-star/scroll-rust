//! Локальное состояние: библиотека, прогресс, прочитанное, скачанное.
//! Один JSON-файл в каталоге приложения, переживает перезапуск.

use crate::api::{Chapter, Manga};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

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
    pub dir: String, // имя папки внутри downloads/
}

#[derive(Clone, Serialize, Deserialize)]
pub struct State {
    pub library: Vec<Manga>,
    pub progress: HashMap<String, Progress>, // manga_id -> прогресс
    pub read_chapters: HashSet<String>,      // chapter_id
    pub downloads: HashMap<String, DownloadInfo>, // chapter_id -> скачанное
    pub source: String,
    pub reader_mode: String, // paged | strip
    pub auto_next: bool,
}

impl Default for State {
    fn default() -> Self {
        State {
            library: Vec::new(),
            progress: HashMap::new(),
            read_chapters: HashSet::new(),
            downloads: HashMap::new(),
            source: "senkuro".into(),
            reader_mode: "paged".into(),
            auto_next: true,
        }
    }
}

impl State {
    pub fn load() -> State {
        let path = data_dir().join("state.json");
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => State::default(),
        }
    }

    pub fn save(&self) {
        let dir = data_dir();
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        if let Ok(text) = serde_json::to_string(self) {
            let tmp = dir.join("state.json.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, dir.join("state.json"));
            }
        }
    }

    pub fn in_library(&self, manga_id: &str) -> bool {
        self.library.iter().any(|m| m.id == manga_id)
    }

    pub fn toggle_library(&mut self, manga: &Manga) -> bool {
        if self.in_library(&manga.id) {
            self.library.retain(|m| m.id != manga.id);
            false
        } else {
            self.library.insert(0, manga.clone());
            true
        }
    }

    pub fn set_progress(&mut self, manga: &Manga, chapter: &Chapter, page: i32, pages: i32) {
        self.progress.insert(
            manga.id.clone(),
            Progress {
                manga: manga.clone(),
                chapter_id: chapter.id.clone(),
                chapter_number: chapter.number.clone(),
                page,
                pages,
                updated_at: now_ms(),
            },
        );
    }

    pub fn downloads_dir(&self) -> PathBuf {
        data_dir().join("downloads")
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
    let info = state.downloads.get(chapter_id)?;
    let dir = state.downloads_dir().join(&info.dir);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension()
                .map(|x| x == "img")
                .unwrap_or(false)
        })
        .collect();
    files.sort();
    if files.is_empty() || files.len() as i32 != info.pages {
        None
    } else {
        Some(files)
    }
}
