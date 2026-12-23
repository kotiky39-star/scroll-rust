mod api;
mod backup_export;
mod catalog_cache;
mod cloud_merge;
mod cloud_transport;
mod cloud_ui;
#[cfg(target_os = "android")]
mod import_android;
mod legacy_backup;
mod paging;
use paging::adjacent_strip_stop;
mod reading_journal;
mod store;
mod update;
#[cfg(target_os = "android")]
mod jni_bridge;

enum ImportInput {
    Book(tush_local_import::ImportedBook),
    Backup(Vec<u8>),
}
type ImportResult = Result<ImportInput, String>;
type ImportJob = Box<dyn FnOnce(&std::path::Path) -> ImportResult + Send>;

use api::{Chapter, Manga};
use slint::{Image, Model, ModelRc, Rgb8Pixel, SharedPixelBuffer, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use store::State;

slint::include_modules!();

type PixBuf = SharedPixelBuffer<Rgb8Pixel>;

enum Msg {
    Cloud(cloud_ui::Outcome),
    ImportDone(ImportResult),
    ExportDone(Result<String, String>),
    Catalog {
        cache_notice: Option<String>,
        gen: u64,
        append: bool,
        result: Result<api::CatalogPage, String>,
    },
    Cover {
        section: i32, // 0 home, 1 catalog, 2 library, 3 popular, 4 detail, 5 hero
        gen: u64,
        idx: usize,
        manga_id: String,
        url: String,
        buffer: Option<PixBuf>,
    },
    Popular {
        gen: u64,
        result: Result<Vec<Manga>, String>,
    },
    Detail {
        cache_notice: Option<String>,
        gen: u64,
        detail: Option<Manga>,
        chapters: Result<(Vec<Chapter>, Vec<String>), String>,
    },
    PageSource {
        gen: u64,
        source: Arc<PageSource>,
        ratios: Vec<f32>,
    },
    TilesDecoded {
        gen: u64,
        selected: Vec<(usize, usize)>,
        chunks: Result<Vec<PixBuf>, String>,
    },
    PagesDone {
        gen: u64,
        error: Option<String>,
    },
    DownloadDone {
        chapter_id: String,
        result: Result<store::DownloadInfo, String>,
    },
    Alternatives {
        gen: u64,
        auto_open: bool,
        items: Vec<(Manga, usize)>,
    },
    Badges {
        gen: u64,
        counts: HashMap<String, i64>,
        fresh: Vec<(Manga, Vec<Chapter>)>,
    },
    SourceStatus(Vec<(String, Result<u128, String>)>),
    UpdateChecked(Result<Option<update::Release>, String>),
    UpdateDownloaded(Result<std::path::PathBuf, String>),
}

enum PageSource {
    Local(std::path::PathBuf),
    Spool {
        file: Arc<Mutex<std::fs::File>>,
        start: u64,
        size: usize,
    },
}
impl PageSource {
    fn read(&self) -> Result<Vec<u8>, String> {
        use std::io::{Read, Seek, SeekFrom};
        match self {
            Self::Local(path) => {
                let mut b = Vec::new();
                std::fs::File::open(path)
                    .map_err(|e| e.to_string())?
                    .take(40 * 1024 * 1024 + 1)
                    .read_to_end(&mut b)
                    .map_err(|e| e.to_string())?;
                if b.len() > 40 * 1024 * 1024 {
                    return Err("Страница больше 40 МиБ.".into());
                }
                Ok(b)
            }
            Self::Spool { file, start, size } => {
                let mut f = file.lock().map_err(|_| "Кеш закрыт".to_string())?;
                f.seek(SeekFrom::Start(*start)).map_err(|e| e.to_string())?;
                let mut b = vec![0; *size];
                f.read_exact(&mut b).map_err(|e| e.to_string())?;
                Ok(b)
            }
        }
    }
}

struct ReaderCtx {
    manga: Manga,
    chapters: Vec<Chapter>,
    idx: usize,
    gen: u64,
    pages_done: bool,
    all_pages_valid: bool,
    cancel: Arc<AtomicBool>,
    resume_fraction: f32,
    restore_pending: bool,
    ratios: Vec<f32>,
    // Decoded textures exist only for the visible pages and their neighbours.
    sources: Vec<(Arc<PageSource>, usize)>,
    logical_pages: Vec<i32>,
    source_count: i32,
    journal_positioned: bool,
    live: HashSet<usize>,
    failed_tiles: HashSet<usize>,
    decoding: bool,
    user_toggled_mode: bool,
    auto_checked: bool,
    start_page: i32,
}

struct Core {
    cloud: cloud_ui::Cloud,
    state: State,
    tx: Sender<Msg>,
    background: bool,
    auto_scroll: bool,
    sleep_until: Option<std::time::Instant>,
    last_tick: std::time::Instant,
    last_position_save: std::time::Instant,
    #[cfg(target_os = "android")]
    android_app: Option<slint::android::AndroidApp>,
    catalog_items: Vec<Manga>,
    catalog_all: Vec<Manga>,
    popular_items: Vec<Manga>,
    popular_gen: u64,
    popular_loading: bool,
    hero_manga: Option<Manga>,
    cover_inflight: HashSet<String>,
    last_badge_check: Option<std::time::Instant>,
    strip_bottom_since: Option<std::time::Instant>,
    catalog_gen: u64,
    catalog_page: u32,
    catalog_cursor: Option<String>,
    catalog_query: String,
    home_items: Vec<Manga>,
    home_gen: u64,
    library_items: Vec<Manga>,
    backup_preview: Option<legacy_backup::BackupPreview>,
    export_preview: Option<backup_export::ExportPlan>,
    exporting: bool,
    mark_items: Vec<store::Mark>,
    offline_only: bool,
    shelf_filter: i32,
    library_order: i32,
    inflight_downloads: HashSet<String>,
    wait_downloads: std::collections::VecDeque<(Manga, Chapter)>,
    download_cancel: Option<Arc<AtomicBool>>,
    queued_ok: usize,
    queued_fail: usize,
    library_gen: u64,
    detail: Option<Manga>,
    detail_chapters: Vec<Chapter>,
    detail_teams: Vec<String>,
    picker_pending: bool,
    pending_home_resume: Option<(u64, String, i32)>,
    detail_local_only: bool,
    detail_gen: u64,
    detail_from: i32,
    reader: Option<ReaderCtx>,
    reader_generation: u64,
    session: reading_journal::ReadingSession,
    cover_cache: HashMap<String, PixBuf>,
    catalog_model: Rc<VecModel<MangaItem>>,
    popular_model: Rc<VecModel<MangaItem>>,
    home_model: Rc<VecModel<MangaItem>>,
    library_model: Rc<VecModel<MangaItem>>,
    chapters_model: Rc<VecModel<ChapterItem>>,
    pages_model: Rc<VecModel<PageItem>>,
    catalog_started: bool,
    alt_items: Vec<(Manga, usize)>,
    pending_progress_number: Option<String>,
    new_chapters: HashMap<String, i64>,
    badge_gen: u64,
    genre_idx: i32,
    status_idx: i32,
    sort_idx: i32,
    #[cfg(target_os = "android")]
    volume_armed: bool,
    /// Новые главы, ждущие Wi-Fi для автозагрузки.
    pending_wifi: Vec<(Manga, Chapter)>,
    last_net_check: Option<std::time::Instant>,
    source_status_busy: bool,
    update_offer: Option<update::Release>,
    /// Уже скачанный APK обновления: повторный тап ставит его сразу,
    /// без повторного скачивания (например после выдачи разрешения
    /// на установку или отмены установщика).
    update_ready: Option<std::path::PathBuf>,
    update_busy: bool,
}

const GENRES: [&str; 9] = [
    "", "Экшен", "Комедия", "Драма", "Фэнтези", "Романтика", "Ужасы",
    "Повседневность", "Приключения",
];
const STATUSES: [&str; 3] = ["", "ongoing", "completed"];

fn source_id(idx: i32) -> &'static str {
    api::SOURCES.get(idx as usize).copied().unwrap_or("senkuro")
}

fn source_idx(id: &str) -> i32 {
    api::SOURCES.iter().position(|s| *s == id).unwrap_or(0) as i32
}

/// Тип сети с телефона: wifi | mobile | none | unknown.
/// На десктопе (тесты) считаем, что сеть не ограничивает очередь.
fn network_type(core: &Core) -> String {
    #[cfg(target_os = "android")]
    {
        if let Some(app) = core.android_app.clone() {
            let result = unsafe {
                jni_bridge::network_type(app.vm_as_ptr().cast(), app.activity_as_ptr().cast())
            };
            if let Ok(kind) = result {
                if !kind.is_empty() {
                    return kind;
                }
            }
        }
        "unknown".to_string()
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = core;
        "wifi".to_string()
    }
}

fn android_notify(core: &Core, title: &str, text: &str, id: &str) {
    #[cfg(target_os = "android")]
    if let Some(app) = core.android_app.clone() {
        let _ = unsafe {
            jni_bridge::notify_new(
                app.vm_as_ptr().cast(),
                app.activity_as_ptr().cast(),
                title,
                text,
                id,
            )
        };
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (core, title, text, id);
    }
}

fn android_widget(core: &Core, title: &str, sub: &str) {
    #[cfg(target_os = "android")]
    if let Some(app) = core.android_app.clone() {
        let _ = unsafe {
            jni_bridge::update_widget(
                app.vm_as_ptr().cast(),
                app.activity_as_ptr().cast(),
                title,
                sub,
            )
        };
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (core, title, sub);
    }
}

fn manga_meta(m: &Manga) -> String {
    let mut parts = Vec::new();
    let st = api::status_ru(&m.status);
    if !st.is_empty() {
        parts.push(st.to_string());
    }
    if !m.last_chapter.is_empty() {
        parts.push(format!("{} гл.", m.last_chapter));
    }
    if let Some(year) = m.year {
        parts.push(year.to_string());
    }
    if parts.is_empty() {
        parts.push(api::source_label(&m.source).to_string());
    }
    parts.join(" · ")
}

fn manga_item(core: &Core, m: &Manga) -> MangaItem {
    let cover = core.cover_cache.get(&m.cover);
    let badge = core.new_chapters.get(&m.id).copied().unwrap_or(0);
    MangaItem {
        title: m.title.clone().into(),
        meta: manga_meta(m).into(),
        badge: if badge > 0 {
            format!("+{badge}").into()
        } else {
            "".into()
        },
        cover: cover
            .map(|b| Image::from_rgb8(b.clone()))
            .unwrap_or_default(),
        has_cover: cover.is_some(),
    }
}

fn chapter_item(core: &Core, c: &Chapter) -> ChapterItem {
    let mut label = if c.number.is_empty() {
        "Глава".to_string()
    } else {
        format!("Глава {}", c.number)
    };
    if !c.title.is_empty() {
        label.push_str(&format!(" · {}", c.title));
    }
    let mut sub_parts = Vec::new();
    if !c.lang.is_empty() {
        sub_parts.push(c.lang.to_uppercase());
    }
    if !c.group.is_empty() {
        sub_parts.push(c.group.clone());
    }
    if c.pages > 0 {
        sub_parts.push(format!("{} стр.", c.pages));
    }
    if c.locked {
        sub_parts.push("закрыта на источнике".into());
    }
    if core.state.read_chapters.contains(&c.id) {
        sub_parts.push("прочитано".into());
    }
    ChapterItem {
        label: label.into(),
        sub: sub_parts.join(" · ").into(),
        read: core.state.read_chapters.contains(&c.id),
        downloaded: core.state.downloads.contains_key(&c.id)
            || core.state.imports.contains_key(&c.id),
        locked: c.locked,
    }
}

/// Декодировать картинку, ужать по ширине и нарезать высокую ленту
/// на куски: одна текстура на всю вебтун-главу не влезет в GPU.
fn decode_chunks(bytes: &[u8], max_width: u32, max_chunk_h: u32) -> Vec<(PixBuf, f32)> {
    decode_chunks_filter(bytes, max_width, max_chunk_h, 0)
}

/// filter: 0 нет, 1 сепия, 2 инверсия, 3 контраст. Применяется к пикселям
/// при декодировании видимой страницы, исходные байты не меняются.
fn decode_chunks_filter(
    bytes: &[u8],
    max_width: u32,
    max_chunk_h: u32,
    filter: u8,
) -> Vec<(PixBuf, f32)> {
    let Ok(mut reader) = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()
    else {
        return Vec::new();
    };
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(32768);
    limits.max_image_height = Some(32768);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let Ok(img) = reader.decode() else {
        return Vec::new();
    };
    let img = if img.width() > max_width {
        img.resize(max_width, u32::MAX, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let mut rgb = img.to_rgb8();
    if filter != 0 {
        for px in rgb.pixels_mut() {
            let [r, g, b] = px.0;
            px.0 = match filter {
                1 => {
                    let y = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
                    [
                        (y * 1.07).min(255.0) as u8,
                        (y * 0.88).min(255.0) as u8,
                        (y * 0.62).min(255.0) as u8,
                    ]
                }
                2 => [255 - r, 255 - g, 255 - b],
                _ => {
                    let f = |v: u8| {
                        (((v as f32 - 128.0) * 1.35) + 128.0).clamp(0.0, 255.0) as u8
                    };
                    [f(r), f(g), f(b)]
                }
            };
        }
    }
    let (w, h) = (rgb.width(), rgb.height());
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut y = 0;
    while y < h {
        let chunk_h = max_chunk_h.min(h - y);
        let mut buf = SharedPixelBuffer::<Rgb8Pixel>::new(w, chunk_h);
        let raw = rgb.as_raw();
        let stride = (w * 3) as usize;
        let src = &raw[(y as usize) * stride..((y + chunk_h) as usize) * stride];
        buf.make_mut_bytes().copy_from_slice(src);
        out.push((buf, chunk_h as f32 / w as f32));
        y += chunk_h;
    }
    out
}

/// Пропорции кусков страницы по заголовку картинки, без полного
/// декодирования: видимые страницы декодируются один раз при показе,
/// а не дважды (валидация + показ). Битые пиксели поймает декодирование
/// тайла и пометит главу неполной.
fn image_ratios(bytes: &[u8], max_width: u32, max_chunk_h: u32) -> Vec<f32> {
    let Ok(reader) = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()
    else {
        return Vec::new();
    };
    let Ok((w, h)) = reader.into_dimensions() else {
        return Vec::new();
    };
    if w == 0 || h == 0 || w > 32768 || h > 32768 {
        return Vec::new();
    }
    // Match image::DynamicImage::resize's integer dimensions. A fractional
    // extra pixel at the exact texture limit must not create a nonexistent tile.
    let sw = w.min(max_width).max(1);
    let sh = ((h as f64 * sw as f64 / w as f64).round() as u32).max(1);
    let mut out = Vec::new();
    for y in (0..sh).step_by(max_chunk_h.max(1) as usize) {
        out.push((sh-y).min(max_chunk_h.max(1)) as f32 / sw as f32);
    }
    out
}

fn decode_cover(bytes: &[u8]) -> Option<PixBuf> {
    decode_chunks(bytes, 320, 640)
        .into_iter()
        .next()
        .map(|(b, _)| b)
}

/// Ограничитель параллельных загрузок обложек.
fn semaphore() -> Arc<(Mutex<usize>, Condvar)> {
    static GATE: std::sync::OnceLock<Arc<(Mutex<usize>, Condvar)>> = std::sync::OnceLock::new();
    GATE.get_or_init(|| Arc::new((Mutex::new(4), Condvar::new())))
        .clone()
}

fn spawn_cover(
    tx: Sender<Msg>,
    sem: Arc<(Mutex<usize>, Condvar)>,
    section: i32,
    gen: u64,
    idx: usize,
    manga: Manga,
) {
    if manga.cover.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        {
            let (lock, cvar) = &*sem;
            let mut permits = lock.lock().unwrap();
            while *permits == 0 {
                permits = cvar.wait(permits).unwrap();
            }
            *permits -= 1;
        }
        let buffer = api::get_bytes(&manga.cover)
            .ok()
            .and_then(|bytes| decode_cover(&bytes));
        {
            let (lock, cvar) = &*sem;
            let mut permits = lock.lock().unwrap();
            *permits += 1;
            cvar.notify_one();
        }
        let _ = tx.send(Msg::Cover {
            section,
            gen,
            idx,
            manga_id: manga.id,
            url: manga.cover,
            buffer,
        });
    });
}

fn spawn_covers(core: &mut Core, section: i32, gen: u64, items: &[Manga], offset: usize) {
    let sem = semaphore();
    for (i, m) in items.iter().enumerate() {
        if !m.cover.is_empty()
            && !core.cover_cache.contains_key(&m.cover)
            && core.cover_inflight.insert(m.cover.clone())
        {
            spawn_cover(
                core.tx.clone(),
                sem.clone(),
                section,
                gen,
                offset + i,
                m.clone(),
            );
        }
    }
}

fn refresh_home(core: &mut Core, ui: &AppWindow) {
    let mut progress: Vec<_> = core.state.progress.values().cloned().collect();
    progress.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    // Герой — честное «продолжить» по последнему прогрессу, а не хардкод.
    match progress.first() {
        Some(p) => {
            core.hero_manga = Some(p.manga.clone());
            android_widget(
                core,
                &p.manga.title,
                &format!("Глава {} · стр. {}/{}", p.chapter_number, p.page + 1, p.pages.max(1)),
            );
            ui.set_hero_kicker("ПРОДОЛЖИТЬ ЧТЕНИЕ".into());
            ui.set_hero_title(p.manga.title.clone().into());
            ui.set_hero_sub(
                format!(
                    "Глава {} · стр. {}/{} · {}",
                    p.chapter_number,
                    p.page + 1,
                    p.pages.max(1),
                    api::source_label(&p.manga.source)
                )
                .into(),
            );
            ui.set_hero_progress(if p.pages > 0 {
                ((p.page + 1) as f32 / p.pages as f32).clamp(0.0, 1.0)
            } else {
                0.0
            });
            match core.cover_cache.get(&p.manga.cover) {
                Some(buf) => {
                    ui.set_hero_cover(Image::from_rgb8(buf.clone()));
                    ui.set_hero_has_cover(true);
                }
                None => {
                    ui.set_hero_has_cover(false);
                    if !p.manga.cover.is_empty()
                        && core.cover_inflight.insert(p.manga.cover.clone())
                    {
                        spawn_cover(
                            core.tx.clone(),
                            semaphore(),
                            5,
                            core.home_gen + 1,
                            0,
                            p.manga.clone(),
                        );
                    }
                }
            }
        }
        None => {
            core.hero_manga = None;
            android_widget(core, "Scroll", "Выбери мангу в каталоге");
            ui.set_hero_kicker("НАЧАТЬ ЧТЕНИЕ".into());
            ui.set_hero_title("Выбрать мангу".into());
            ui.set_hero_sub("Открыть каталог · искать по названию".into());
            ui.set_hero_progress(0.0);
            ui.set_hero_has_cover(false);
        }
    }
    // Сетка — новое в библиотеке; если библиотека пуста, прогресс.
    let mut grid = core.state.library_view(None, 0);
    if grid.is_empty() {
        grid = progress.iter().map(|p| p.manga.clone()).collect();
    }
    grid.truncate(6);
    core.home_items = grid;
    core.home_gen += 1;
    let items: Vec<MangaItem> = core
        .home_items
        .iter()
        .map(|m| {
            let mut item = manga_item(core, m);
            if let Some(p) = core.state.progress.get(&m.id) {
                item.meta = format!(
                    "Гл. {} · {}/{}",
                    p.chapter_number,
                    p.page + 1,
                    p.pages.max(1)
                )
                .into();
            }
            item
        })
        .collect();
    core.home_model.set_vec(items);
    ui.set_home_status(
        "Пока пусто. Открой каталог и выбери мангу — прогресс появится здесь.".into(),
    );
    let items = core.home_items.clone();
    spawn_covers(core, 0, core.home_gen, &items, 0);
    load_popular(core);
}

/// «Популярное» на главной — каталог Senkuro, грузится один раз в фоне.
fn load_popular(core: &mut Core) {
    if core.popular_loading || !core.popular_items.is_empty() {
        return;
    }
    core.popular_loading = true;
    core.popular_gen += 1;
    let gen = core.popular_gen;
    let tx = core.tx.clone();
    std::thread::spawn(move || {
        let result = api::catalog("senkuro", "", 1, None).map(|page| {
            let mut items = page.items;
            items.truncate(6);
            items
        });
        let _ = tx.send(Msg::Popular { gen, result });
    });
}

fn local_size_label(bytes: u64) -> String {
    if bytes < 1024 { format!("{bytes} Б") }
    else if bytes < 1024 * 1024 { format!("{:.1} КБ", bytes as f64 / 1024.) }
    else { format!("{:.1} МБ", bytes as f64 / 1_048_576.) }
}

fn refresh_library(core: &mut Core, ui: &AppWindow) {
    core.library_items = if core.offline_only {
        core.state.offline_titles()
    } else {
        let mut items = core.state.library_view(
            store::Shelf::from_index(core.shelf_filter - 1),
            if core.library_order == 3 { 0 } else { core.library_order },
        );
        if core.library_order == 3 {
            // Сначала тайтлы с новыми главами, внутри — по количеству.
            items.sort_by_key(|m| {
                std::cmp::Reverse(core.new_chapters.get(&m.id).copied().unwrap_or(0))
            });
        }
        items
    };
    core.library_gen += 1;
    let items: Vec<MangaItem> = core
        .library_items
        .iter()
        .map(|m| manga_item(core, m))
        .collect();
    core.library_model.set_vec(items);
    ui.set_library_status(
        if core.offline_only {
            if core.library_items.is_empty() {
                "Пока нет скачанных глав. Скачай главу кнопкой в карточке манги.".to_string()
            } else {
                format!(
                    "Глав на устройстве: {} · {} · без сети",
                    core.state.downloads.len() + core.state.imports.len(),
                    local_size_label(core.state.downloads.values().chain(core.state.imports.values())
                        .fold(0u64, |sum, d| sum.saturating_add(d.bytes.max(0) as u64)))
                )
            }
        } else if core.library_items.is_empty() {
            "Библиотека пуста. В карточке манги нажми «В библиотеку».".to_string()
        } else {
            String::new()
        }
        .into(),
    );
    let items = core.library_items.clone();
    if !core.offline_only {
        spawn_covers(core, 2, core.library_gen, &items, 0);
    }
}

fn lang_label(lang: u8) -> &'static str {
    match lang {
        1 => "RU",
        2 => "EN",
        _ => "RU+EN",
    }
}

fn refresh_pref_labels(core: &Core, ui: &AppWindow) {
    ui.set_chapter_lang_label(lang_label(core.state.chapter_lang).into());
    ui.set_detail_lang_label(format!("Язык: {}", lang_label(core.state.chapter_lang)).into());
    let team = core
        .detail
        .as_ref()
        .and_then(|m| core.state.team_prefs.get(&m.id))
        .cloned()
        .unwrap_or_default();
    ui.set_detail_team_label(
        if team.is_empty() {
            "Команда: любая".to_string()
        } else {
            format!("Команда: {team}")
        }
        .into(),
    );
    ui.set_detail_order_label(
        if core.state.chapters_new_first {
            "Сначала новые"
        } else {
            "Сначала первые"
        }
        .into(),
    );
    ui.set_page_filter_label(
        ["нет", "сепия", "инверсия", "контраст"][core.state.page_filter.min(3) as usize].into(),
    );
    ui.set_adult_label(
        if core.state.show_adult {
            "18+ показан"
        } else {
            "18+ скрыт"
        }
        .into(),
    );
    let downloads_label = core
        .detail
        .as_ref()
        .map(|m| core.state.title_download_stats(&m.id))
        .filter(|(count, _)| *count > 0)
        .map(|(count, bytes)| {
            format!("{count} гл. · {:.1} МБ", bytes as f64 / 1_048_576.0)
        })
        .unwrap_or_default();
    ui.set_detail_downloads_label(downloads_label.into());
}

fn refresh_more(core: &Core, ui: &AppWindow) {
    let mb = core.state.downloads_bytes() as f64 / 1_048_576.0;
    ui.set_more_stats(
        format!(
            "В библиотеке: {} · прочитано глав: {} · скачано глав: {} ({:.1} МБ) · время чтения: {} мин",
            core.state.library.len(),
            core.state.read_chapters.len(),
            core.state.downloads.len(),
            mb, core.state.reading_millis / 60_000
        )
        .into(),
    );
    ui.set_auto_next(core.state.auto_next);
    ui.set_volume_keys(core.state.volume_keys);
    ui.set_auto_download_next(core.state.auto_download_next);
    ui.set_notify_new(core.state.notify_new);
    ui.set_wifi_auto_download(core.state.wifi_auto_download);
    ui.set_wifi_only_downloads(core.state.wifi_only_downloads);
    ui.set_auto_cloud_push(core.state.auto_cloud_push);
    ui.set_hide_in_library(core.state.hide_in_library);
    ui.set_right_to_left(core.state.right_to_left);
    ui.set_journal_summary(core.state.journal.summary(store::now_ms()).into());
    let bars = core.state.journal.week_bars(store::now_ms());
    let max_pages = bars.iter().map(|(_, pages, _)| *pages).max().unwrap_or(0);
    ui.set_week_bars(ModelRc::new(VecModel::from(
        bars.into_iter()
            .map(|(label, pages, _minutes)| WeekBar {
                label: label.into(),
                value: if max_pages > 0 {
                    pages as f32 / max_pages as f32
                } else {
                    0.0
                },
                pages: pages.min(i32::MAX as u64) as i32,
            })
            .collect::<Vec<_>>(),
    )));
    let streak = core.state.journal.streak_days(store::now_ms());
    ui.set_journal_streak(
        if streak > 0 {
            format!("Серия чтения: {streak} дн. подряд")
        } else {
            String::new()
        }
        .into(),
    );
    refresh_pref_labels(core, ui);
    ui.set_incognito(core.state.incognito);
    ui.set_theme_index(core.state.theme_index.min(2) as i32);
}

fn catalog_filter(core: &Core) -> api::CatalogFilter {
    api::CatalogFilter {
        genre: GENRES[core.genre_idx as usize % GENRES.len()].to_string(),
        status: STATUSES[core.status_idx as usize % STATUSES.len()].to_string(),
        sort: core.sort_idx,
        adult: core.state.show_adult,
    }
}

fn apply_catalog_filters(core: &Core, items: &mut Vec<Manga>) {
    // Что источник уже применил на сервере — локально повторно не режем,
    // иначе серверная страница усохла бы до случайных совпадений.
    let source = core.state.source.as_str();
    let searching = !core.catalog_query.is_empty();
    let genre = GENRES[core.genre_idx as usize % GENRES.len()];
    let status = STATUSES[core.status_idx as usize % STATUSES.len()];
    items.retain(|m| {
        (api::server_genre(source) || api::genre_matches(&m.tags, genre))
            && (api::server_status(source) || status.is_empty() || m.status == status)
            && (!core.state.hide_in_library || !core.state.in_library(&m.id))
    });
    if !api::server_sort(source, searching) {
        match core.sort_idx {
            1 => items.sort_by(|a, b| {
                b.last_chapter
                    .parse::<f64>()
                    .unwrap_or(0.0)
                    .partial_cmp(&a.last_chapter.parse::<f64>().unwrap_or(0.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            }),
            2 => items.sort_by(|a, b| b.year.cmp(&a.year)),
            3 => items.sort_by(|a, b| a.title.cmp(&b.title)),
            _ => {}
        }
    }
}

/// Честная подпись под фильтрами: что делает источник, что — приложение.
fn catalog_filter_note(core: &Core) -> String {
    let source = core.state.source.as_str();
    let label = api::source_label(source);
    let mut server = vec!["сортировка"];
    if api::server_genre(source) {
        server.push("жанр");
    }
    if source == "mangadex" {
        server.push("статус");
        server.push("18+");
    }
    let mut local = Vec::new();
    if !api::server_genre(source) {
        local.push("жанр по загруженной странице");
    }
    if !api::server_status(source) {
        local.push("статус по загруженной странице");
    }
    if local.is_empty() {
        format!("{label}: фильтры применяет сам источник.")
    } else {
        format!(
            "{label}: {} — на источнике; {} — в приложении.",
            server.join(", "),
            local.join(", ")
        )
    }
}

fn load_catalog(core: &mut Core, ui: &AppWindow, append: bool) {
    if !append {
        core.catalog_gen += 1;
        core.catalog_page = 1;
        core.catalog_cursor = None;
        core.catalog_items.clear();
        core.catalog_all.clear();
        core.catalog_model.set_vec(Vec::new());
    }
    ui.set_catalog_error(false);
    let gen = core.catalog_gen;
    let source = core.state.source.clone();
    let query = core.catalog_query.clone();
    let page = core.catalog_page;
    let cursor = core.catalog_cursor.clone();
    ui.set_catalog_loading(true);
    ui.set_catalog_status(
        if query.is_empty() {
            format!("Загружаю каталог {}…", api::source_label(&source))
        } else {
            format!("Ищу «{query}» в {}…", api::source_label(&source))
        }
        .into(),
    );
    let filter = catalog_filter(core);
    let tx = core.tx.clone();
    std::thread::spawn(move || {
        let dir = store::data_dir().join("metadata");
        let key = format!(
            "catalog:{source}:{}:{page}:{}:{}:{query}",
            query.len(),
            cursor.as_deref().unwrap_or(""),
            filter.cache_key()
        );
        let mut cache_notice = None;
        let result = match api::catalog_filtered(&source, &query, page, cursor.as_deref(), &filter) {
            Ok(fresh) => {
                let _ = catalog_cache::put(&dir, &key, &fresh.items);
                Ok(fresh)
            }
            Err(reason) => match catalog_cache::get::<Vec<Manga>>(&dir, &key) {
                Some(items) => {
                    cache_notice = Some(format!("{reason}. Показана сохранённая копия каталога."));
                    Ok(api::CatalogPage {
                        items,
                        has_next: false,
                        cursor: None,
                    })
                }
                None => Err(reason),
            },
        };
        let _ = tx.send(Msg::Catalog {
            cache_notice,
            gen,
            append,
            result,
        });
    });
}

fn detail_meta(m: &Manga) -> String {
    let mut meta = format!("{} · {}", api::source_label(&m.source), manga_meta(m)).to_uppercase();
    if !m.authors.is_empty() {
        meta.push_str(&format!("\n{}", m.authors.join(", ")));
    }
    meta
}

fn update_detail_read_label(core: &Core, ui: &AppWindow) {
    let label = core
        .detail
        .as_ref()
        .and_then(|m| core.state.progress.get(&m.id))
        .map(|p| format!("Читать с главы {}", p.chapter_number))
        .unwrap_or_else(|| "Читать".to_string());
    ui.set_detail_read_label(label.into());
}

fn open_detail(core: &mut Core, ui: &AppWindow, manga: Manga, from: i32) {
    let local_only = from == 2 && core.offline_only;
    open_detail_with_mode(core, ui, manga, from, local_only);
}

fn open_detail_with_mode(core: &mut Core, ui: &AppWindow, manga: Manga, from: i32, local_only: bool) {
    core.pending_home_resume = None;
    core.detail_local_only = local_only || manga.source == "local";
    core.detail_gen += 1;
    let gen = core.detail_gen;
    core.detail_from = from;
    core.detail_chapters = core.state.offline_chapters(&manga);
    core.detail_teams.clear();
    core.alt_items.clear();
    ui.set_confirm_delete_title(false);
    ui.set_detail_alt_labels(ModelRc::new(VecModel::from(
        Vec::<slint::SharedString>::new(),
    )));
    core.chapters_model.set_vec(Vec::new());
    ui.set_confirm_batch(false);
    ui.set_remote_title(manga.source != "local");
    ui.set_detail_title(manga.title.clone().into());
    ui.set_detail_meta(detail_meta(&manga).into());
    ui.set_detail_desc(
        if manga.desc.is_empty() {
            manga.alt_title.clone()
        } else {
            manga.desc.clone()
        }
        .into(),
    );
    ui.set_detail_tags(manga.tags.join(" · ").into());
    ui.set_detail_in_library(core.state.in_library(&manga.id));
    ui.set_detail_shelf(core.state.shelf(&manga.id).index());
    ui.set_detail_loading(true);
    ui.set_detail_status("".into());
    match core.cover_cache.get(&manga.cover) {
        Some(buf) => {
            ui.set_detail_cover(Image::from_rgb8(buf.clone()));
            ui.set_detail_has_cover(true);
        }
        None => {
            ui.set_detail_has_cover(false);
            if !core.detail_local_only
                && !manga.cover.is_empty()
                && core.cover_inflight.insert(manga.cover.clone())
            {
                spawn_cover(core.tx.clone(), semaphore(), 4, gen, 0, manga.clone());
            }
        }
    }
    core.detail = Some(manga.clone());
    refresh_pref_labels(core, ui);
    update_detail_read_label(core, ui);
    ui.set_screen(4);
    refresh_chapter_items(core);
    if core.detail_local_only {
        ui.set_detail_loading(false);
        ui.set_detail_status("Скачано на этом устройстве.".into());
        return;
    }

    let lang_pref = core.state.chapter_lang.min(2);
    let team_pref = core
        .state
        .team_prefs
        .get(&manga.id)
        .cloned()
        .unwrap_or_default();
    let tx = core.tx.clone();
    std::thread::spawn(move || {
        let dir = store::data_dir().join("metadata");
        let key = format!("detail:{}:{lang_pref}:{team_pref}", manga.id);
        let mut detail = api::title_detail(&manga);
        let mut cache_notice = None;
        let chapters = match api::chapters_with(&manga, lang_pref, &team_pref) {
            Ok(pair) => {
                let _ = catalog_cache::put(&dir, &key, &(&detail, &pair));
                Ok(pair)
            }
            Err(reason) => {
                match catalog_cache::get::<(Option<Manga>, (Vec<Chapter>, Vec<String>))>(
                    &dir, &key,
                ) {
                    Some((old, pair)) => {
                        detail = detail.or(old);
                        cache_notice=Some(format!("{reason}. Карточка и главы из сохранённой копии. Офлайн читаются только скачанные главы."));
                        Ok(pair)
                    }
                    None => Err(reason),
                }
            }
        };
        let _ = tx.send(Msg::Detail {
            cache_notice,
            gen,
            detail,
            chapters,
        });
    });
}

fn refresh_chapter_items(core: &Core) {
    // detail_chapters всегда по возрастанию (читалка ходит по соседям),
    // порядок «сначала новые» — только отображение списка.
    let items: Vec<ChapterItem> = if core.state.chapters_new_first {
        core.detail_chapters
            .iter()
            .rev()
            .map(|c| chapter_item(core, c))
            .collect()
    } else {
        core.detail_chapters
            .iter()
            .map(|c| chapter_item(core, c))
            .collect()
    };
    core.chapters_model.set_vec(items);
}

/// Индекс в показанном списке глав -> индекс в detail_chapters.
fn chapter_real_index(core: &Core, shown: i32) -> Option<usize> {
    let n = core.detail_chapters.len();
    let shown = shown as usize;
    if shown >= n {
        return None;
    }
    Some(if core.state.chapters_new_first {
        n - 1 - shown
    } else {
        shown
    })
}

fn find_alternatives(core: &mut Core, ui: &AppWindow, auto_open: bool) {
    let Some(manga) = core.detail.clone() else { return };
    if manga.source == "local" {
        return;
    }
    let gen = core.detail_gen;
    ui.set_detail_status("Ищу этот тайтл с главами в других источниках…".into());
    let tx = core.tx.clone();
    std::thread::spawn(move || {
        let items = api::find_alternatives(&manga);
        let _ = tx.send(Msg::Alternatives { gen, auto_open, items });
    });
}

fn open_alternative(core: &mut Core, ui: &AppWindow, idx: usize) {
    let Some((manga, _)) = core.alt_items.get(idx).cloned() else { return };
    // Прогресс переносим по номеру главы, чтобы место чтения не терялось.
    if let Some(old) = core.detail.clone() {
        if let Some(p) = core.state.progress.get(&old.id) {
            core.pending_progress_number = Some(p.chapter_number.clone());
        }
        // Библиотека переезжает на рабочий источник.
        if core.state.in_library(&old.id) && !core.state.in_library(&manga.id) {
            let shelf = core.state.shelf(&old.id);
            core.state.toggle_library(&manga);
            core.state.set_shelf(&manga.id, shelf);
            core.state.save();
        }
    }
    let from = core.detail_from;
    open_detail(core, ui, manga, from);
}

fn check_new_chapters(core: &mut Core) {
    if core.state.library.is_empty() {
        return;
    }
    // Не дёргаем все источники при каждом открытии библиотеки.
    if core
        .last_badge_check
        .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(600))
    {
        return;
    }
    core.last_badge_check = Some(std::time::Instant::now());
    core.badge_gen += 1;
    let gen = core.badge_gen;
    let library: Vec<Manga> = core
        .state
        .library
        .iter()
        .filter(|m| m.source != "local")
        .take(40)
        .cloned()
        .collect();
    let progress: HashMap<String, String> = core
        .state
        .progress
        .iter()
        .map(|(id, p)| (id.clone(), p.chapter_number.clone()))
        .collect();
    let lang_pref = core.state.chapter_lang.min(2);
    let team_prefs = core.state.team_prefs.clone();
    let read = core.state.read_chapters.clone();
    let tx = core.tx.clone();
    std::thread::spawn(move || {
        let mut counts: HashMap<String, i64> = HashMap::new();
        let mut fresh_all: Vec<(Manga, Vec<Chapter>)> = Vec::new();
        for manga in library {
            let team = team_prefs.get(&manga.id).map(|t| t.as_str()).unwrap_or("");
            let Ok((chapters, _)) = api::chapters_with(&manga, lang_pref, team) else {
                continue;
            };
            let seen: f64 = progress
                .get(&manga.id)
                .and_then(|n| n.parse().ok())
                .unwrap_or(-1.0);
            let fresh: Vec<Chapter> = chapters
                .into_iter()
                .filter(|c| !c.locked && !read.contains(&c.id))
                .filter(|c| c.number.parse::<f64>().map_or(false, |n| n > seen))
                .collect();
            // Бейдж только если уже читал: иначе вся библиотека «новая».
            if seen >= 0.0 && !fresh.is_empty() {
                counts.insert(manga.id.clone(), fresh.len() as i64);
                fresh_all.push((manga, fresh));
            }
        }
        let _ = tx.send(Msg::Badges {
            gen,
            counts,
            fresh: fresh_all,
        });
    });
}

fn finish_home_resume(core: &mut Core, ui: &AppWindow) {
    let Some((generation, chapter_id, page)) = core.pending_home_resume.take() else { return };
    if generation != core.detail_gen || ui.get_screen() != 4 {
        return;
    }
    let Some(manga) = core.detail.clone() else { return };
    let Some(index) = core.detail_chapters.iter().position(|ch| ch.id == chapter_id) else {
        ui.set_detail_status("Сохранённая глава недоступна. Закладка осталась на месте; выбери другую главу.".into());
        return;
    };
    open_reader(core, ui, manga, core.detail_chapters.clone(), index, page);
}

fn open_reader(
    core: &mut Core,
    ui: &AppWindow,
    manga: Manga,
    chapters: Vec<Chapter>,
    idx: usize,
    start_page: i32,
) {
    core.pending_home_resume = None;
    let Some(chapter) = chapters.get(idx).cloned() else {
        return;
    };
    if chapter.locked {
        ui.set_detail_status("Глава закрыта на источнике (платная или ранний доступ).".into());
        return;
    }
    if let Some(old) = &core.reader {
        old.cancel.store(true, Ordering::Release);
    }
    core.reader_generation = core.reader_generation.wrapping_add(1);
    let gen = core.reader_generation;
    let local = store::local_pages(&core.state, &chapter.id);
    if local.is_none() && core.detail_local_only
    {
        ui.set_detail_status(
            "Скачанная глава повреждена: страницы не найдены. Загрузки из сети не было.".into(),
        );
        return;
    }
    core.pages_model.set_vec(Vec::new());
    ui.set_reader_total_ratio(0.0);
    ui.set_reader_original_pages(0);
    ui.set_reader_title(manga.title.clone().into());
    ui.set_reader_page_key(chapter.id.clone().into());
    ui.set_reader_tools(false);
    ui.set_dim_level(core.state.dim_level.min(3) as i32);
    ui.set_scroll_speed(core.state.scroll_speed.clamp(20, 240) as i32);
    ui.set_note_text(
        core.state
            .notes
            .get(&chapter.id)
            .map(|m| m.text.as_str())
            .unwrap_or("")
            .into(),
    );
    ui.set_reader_sub(
        format!(
            "Глава {}{}",
            chapter.number,
            if chapter.title.is_empty() {
                String::new()
            } else {
                format!(" · {}", chapter.title)
            }
        )
        .into(),
    );
    ui.set_reader_status("Открываю главу…".into());
    ui.set_reader_page(0);
    ui.set_reader_pages_count(0);
    ui.set_reader_chrome(true);
    ui.set_reader_scroll_y(0.0);
    ui.set_reader_mode(if core.state.reader_mode == "strip" {
        1
    } else {
        0
    });
    ui.set_screen(5);
    // Фоновая докачка следующей главы: на работе без связи чтение не оборвётся.
    if core.state.auto_download_next && !core.detail_local_only {
        if let Some(next) = chapters.get(idx + 1).cloned() {
            if enqueue_download(core, manga.clone(), next) {
                run_download_queue(core, ui);
            }
        }
    }

    let resume_fraction = core
        .state
        .progress
        .get(&manga.id)
        .filter(|p| p.chapter_id == chapter.id && p.page == start_page)
        .map_or(0.0, |p| p.within_page);
    let cancel = Arc::new(AtomicBool::new(false));

    if core.reader.is_none() {
        core.session.begin(core.state.incognito);
    } else {
        core.session.suspend();
        core.session.private_if(core.state.incognito);
    }
    core.reader = Some(ReaderCtx {
        manga: manga.clone(),
        chapters,
        idx,
        gen,
        pages_done: false,
        all_pages_valid: false,
        cancel: cancel.clone(),
        ratios: Vec::new(),
        sources: Vec::new(),
        logical_pages: vec![],
        source_count: 0,
        journal_positioned: false,
        live: HashSet::new(),
        failed_tiles: HashSet::new(),
        decoding: false,
        restore_pending: start_page > 0 || resume_fraction > 0.0,
        resume_fraction,
        user_toggled_mode: false,
        auto_checked: false,
        start_page,
    });

    let tx = core.tx.clone();
    std::thread::spawn(move || {
        let result = (|| -> Result<(), String> {
            let publish = |bytes: &[u8], source: PageSource| -> Result<(), String> {
                // Пропорции по заголовку; пиксели декодируются один раз при
                // показе видимой страницы (раньше страница декодировалась
                // дважды — валидация и показ, лишняя работа на слабом CPU).
                let ratios = image_ratios(bytes, 1080, 1800);
                if ratios.is_empty() {
                    return Err("Страница повреждена или слишком велика.".into());
                }
                tx.send(Msg::PageSource {
                    gen,
                    source: Arc::new(source),
                    ratios,
                })
                .map_err(|_| "Читалка закрыта".into())
            };
            if let Some(files) = local {
                for file in files {
                    if cancel.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    let source = PageSource::Local(file);
                    let bytes = source.read()?;
                    publish(&bytes, source)?;
                }
            } else {
                use std::io::{Seek, SeekFrom, Write};
                let urls = api::page_urls(&manga, &chapter)?;
                if urls.is_empty() || urls.len() > 10000 {
                    return Err("Источник вернул недопустимое число страниц.".into());
                }
                let cache = store::data_dir().join("cache");
                std::fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
                let spool = Arc::new(Mutex::new(
                    tempfile::tempfile_in(cache).map_err(|e| e.to_string())?,
                ));
                for url in urls {
                    if cancel.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    let bytes = api::get_bytes(&url)?;
                    let start = {
                        let mut file = spool.lock().map_err(|_| "Кеш закрыт".to_string())?;
                        let pos = file.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
                        if pos + bytes.len() as u64 > 768 * 1024 * 1024 {
                            return Err("Глава превышает предел временного кеша 768 МиБ.".into());
                        }
                        file.write_all(&bytes).map_err(|e| e.to_string())?;
                        pos
                    };
                    publish(
                        &bytes,
                        PageSource::Spool {
                            file: spool.clone(),
                            start,
                            size: bytes.len(),
                        },
                    )?;
                }
            }
            Ok(())
        })();
        let error = result.err();
        let _ = tx.send(Msg::PagesDone { gen, error });
    });
}

fn strip_anchor(ratios: &[f32], position: f32, width: f32) -> (i32, f32) {
    if ratios.is_empty() || width <= 0.0 {
        return (0, 0.0);
    }
    let mut remaining = position.max(0.0) / width;
    for (i, ratio) in ratios.iter().copied().enumerate() {
        if remaining < ratio || i + 1 == ratios.len() {
            return (
                i as i32,
                (remaining / ratio.max(f32::EPSILON)).clamp(0.0, 1.0),
            );
        }
        remaining -= ratio;
    }
    (0, 0.0)
}

fn strip_offset(ratios: &[f32], page: i32, fraction: f32, width: f32) -> f32 {
    if ratios.is_empty() {
        return 0.0;
    }
    let i = (page.max(0) as usize).min(ratios.len() - 1);
    (ratios[..i].iter().sum::<f32>() + ratios[i] * fraction.clamp(0.0, 1.0)) * width
}

fn hydrate_pages(core: &mut Core, ui: &AppWindow) {
    if ui.get_screen() != 5 {
        return;
    }
    let Some(r) = &mut core.reader else { return };
    let n = r.sources.len();
    if n == 0 {
        return;
    }
    let (a, b) = if ui.get_reader_mode() == 0 {
        let i = (ui.get_reader_page().max(0) as usize).min(n - 1);
        // Fit and draw all textures of one source page together.
        let id = r.logical_pages[i];
        (r.logical_pages.partition_point(|p| *p < id), r.logical_pages.partition_point(|p| *p <= id) - 1)
    } else {
        let y = -ui.get_reader_scroll_y();
        let w = ui.get_reader_strip_width().max(1.);
        (
            strip_anchor(&r.ratios, y, w).0 as usize,
            strip_anchor(&r.ratios, y + ui.get_reader_visible_h().max(1.), w).0 as usize,
        )
    };
    let start = a.saturating_sub(1);
    let end = (b + 2).min(n);
    for i in r
        .live
        .iter()
        .copied()
        .filter(|i| *i < start || *i >= end)
        .collect::<Vec<_>>()
    {
        if let Some(mut item) = core.pages_model.row_data(i) {
            item.img = Image::default();
            core.pages_model.set_row_data(i, item);
        }
        r.live.remove(&i);
    }
    if r.decoding {
        return;
    }
    let missing = |i: &usize| !r.live.contains(i) && !r.failed_tiles.contains(i);
    let Some(i) = (a..end).chain(start..a).find(missing) else {
        return;
    };
    let source = r.sources[i].0.clone();
    let gen = r.gen;
    let selected: Vec<_> = (start..end)
        .filter(missing)
        .filter(|i| Arc::ptr_eq(&source, &r.sources[*i].0))
        .map(|i| (i, r.sources[i].1))
        .collect();
    r.decoding = true;
    let page_filter = core.state.page_filter.min(3);
    let tx = core.tx.clone();
    std::thread::spawn(move || {
        let result = source.read().and_then(|bytes| {
            let all = decode_chunks_filter(&bytes, 1080, 1800, page_filter);
            selected
                .iter()
                .map(|(_, i)| {
                    all.get(*i)
                        .map(|p| p.0.clone())
                        .ok_or_else(|| "Страница повреждена.".to_string())
                })
                .collect()
        });
        let _ = tx.send(Msg::TilesDecoded {
            gen,
            selected,
            chunks: result,
        });
    });
}

fn current_mark(core: &Core, ui: &AppWindow) -> Option<store::Mark> {
    let r = core.reader.as_ref()?;
    if r.ratios.is_empty() || r.restore_pending {
        return None;
    }
    let ch = r.chapters.get(r.idx)?;
    let (page, within_page) = if ui.get_reader_mode() == 0 {
        (ui.get_reader_page(), 0.0)
    } else {
        strip_anchor(
            &r.ratios,
            -ui.get_reader_scroll_y(),
            ui.get_reader_strip_width(),
        )
    };
    Some(store::Mark {
        manga: r.manga.clone(),
        chapter: ch.clone(),
        page,
        within_page,
        created_at: store::now_ms(),
        text: String::new(),
    })
}

fn reader_save_progress(core: &mut Core, ui: &AppWindow) {
    core.session.private_if(core.state.incognito);
    if core.session.is_private() {
        return;
    }
    if let Some(r) = &mut core.reader {
        if r.ratios.is_empty() || r.restore_pending {
            return;
        }
        if let Some(chapter) = r.chapters.get(r.idx) {
            let (page, fraction) = if ui.get_reader_mode() == 0 {
                (ui.get_reader_page(), 0.0)
            } else {
                strip_anchor(
                    &r.ratios,
                    -ui.get_reader_scroll_y(),
                    ui.get_reader_strip_width(),
                )
            };
            if page < 0 || !r.live.contains(&(page as usize)) {
                return;
            }
            let old = core.state.progress.get(&r.manga.id);
            let count = ui.get_reader_pages_count();
            if r.journal_positioned
                && old.is_some_and(|p| {
                    p.chapter_id == chapter.id
                        && p.page == page
                        && p.pages == count
                        && (p.within_page - fraction).abs() < 0.001
                })
            {
                return;
            }
            r.journal_positioned = true;
            core.state
                .set_progress(&r.manga, chapter, page, fraction, count);
            if let Some(p) = core.state.progress.get(&r.manga.id) {
                core.session
                    .position(&mut core.state.journal, p, core.state.incognito);
            }
            core.state.save();
        }
    }
}

fn reader_next_chapter(core: &mut Core, ui: &AppWindow, auto: bool) {
    let Some(r) = &core.reader else { return };
    let manga = r.manga.clone();
    let chapters = r.chapters.clone();
    let idx = r.idx;
    if auto && !r.all_pages_valid {
        return;
    }
    if r.all_pages_valid && !core.state.incognito && !core.session.is_private() {
        if let Some(current) = chapters.get(idx) {
            if core.state.read_chapters.insert(current.id.clone()) {
                core.session.completed(
                    &mut core.state.journal,
                    &current.id,
                    store::now_ms(),
                    false,
                );
            }
            core.state.save();
        }
    }
    if idx + 1 < chapters.len() {
        if auto {
            ui.set_reader_status(format!("Следующая глава: {}", chapters[idx + 1].number).into());
        }
        open_reader(core, ui, manga, chapters, idx + 1, 0);
    } else {
        core.state.save();
        ui.set_reader_status("Это последняя доступная глава.".into());
        ui.set_reader_chrome(true);
    }
}

fn strip_turn(core: &mut Core, ui: &AppWindow, forward: bool) {
    let Some(r) = &mut core.reader else {
        return;
    };
    let (width, h) = (ui.get_reader_strip_width(), ui.get_reader_visible_h());
    let bottom = (ui.get_reader_viewport_h() - h).max(0.);
    if h <= 0. || width <= 0. || r.ratios.is_empty() {
        return;
    }
    let y = -ui.get_reader_scroll_y();
    // A user turn takes priority over an old bookmark restore or automatic movement.
    r.restore_pending = false;
    if core.auto_scroll {
        core.auto_scroll = false;
        ui.set_auto_scroll(false);
    }
    if let Some(target) =
        adjacent_strip_stop(&r.ratios, &r.logical_pages, width, h, bottom, y, forward)
    {
        // Update the logical target synchronously for successive button presses;
        // the Flickable instant seek also cancels momentum, including horizontal.
        ui.set_reader_scroll_y(-target);
        ui.set_reader_snap_y(target);
        ui.set_reader_snap_id(ui.get_reader_snap_id().wrapping_add(1));
        return;
    }
    if forward && y >= bottom - 0.25 && core.state.auto_next && r.all_pages_valid {
        reader_next_chapter(core, ui, true);
    } else if !forward && y <= 0.25 && r.idx > 0 {
        let (manga, chapters, idx) = (r.manga.clone(), r.chapters.clone(), r.idx);
        open_reader(core, ui, manga, chapters, idx - 1, i32::MAX / 2);
    }
}

fn reader_next_page(core: &mut Core, ui: &AppWindow) {
    if ui.get_reader_mode() == 1 {
        strip_turn(core, ui, true);
        return;
    }
    let page = ui.get_reader_page();
    let count = ui.get_reader_pages_count();
    let next = core.reader.as_ref().and_then(|r| {
        let id = *r.logical_pages.get(page.max(0) as usize)?;
        Some(r.logical_pages.partition_point(|p| *p <= id) as i32)
    }).unwrap_or(count);
    if next < count {
        ui.set_reader_page(next);
        reader_save_progress(core, ui);
    } else {
        let done = core.reader.as_ref().map(|r| r.pages_done).unwrap_or(false);
        if !done {
            ui.set_reader_status("Загружаю страницы…".into());
        } else if !core.reader.as_ref().is_some_and(|r| r.all_pages_valid) {
            ui.set_reader_status(
                "Глава загружена не полностью. Метка прочтения не изменена.".into(),
            );
        } else if core.state.auto_next {
            reader_next_chapter(core, ui, true);
        } else {
            let current_id = core
                .reader
                .as_ref()
                .and_then(|r| r.chapters.get(r.idx))
                .map(|ch| ch.id.clone());
            if let Some(id) =
                current_id.filter(|_| !core.state.incognito && !core.session.is_private())
            {
                if core.state.read_chapters.insert(id.clone()) {
                    core.session.completed(
                        &mut core.state.journal,
                        &id,
                        store::now_ms(),
                        false,
                    );
                }
                core.state.save();
            }
            ui.set_reader_status("Глава прочитана. Следующая — кнопкой «Глава →».".into());
            ui.set_reader_chrome(true);
        }
    }
}

fn reader_prev_page(core: &mut Core, ui: &AppWindow) {
    if ui.get_reader_mode() == 1 {
        strip_turn(core, ui, false);
        return;
    }
    let page = ui.get_reader_page();
    let previous = core.reader.as_ref().and_then(|r| {
        let id = *r.logical_pages.get(page.max(0) as usize)?;
        (id > 0).then(|| r.logical_pages.partition_point(|p| *p < id - 1) as i32)
    });
    if let Some(previous) = previous {
        ui.set_reader_page(previous);
        reader_save_progress(core, ui);
    } else if let Some(r) = &core.reader {
        if r.idx > 0 {
            let manga = r.manga.clone();
            let chapters = r.chapters.clone();
            let idx = r.idx;
            // Предыдущая глава — с её конца, как листание назад в книге.
            open_reader(core, ui, manga, chapters, idx - 1, i32::MAX / 2);
        }
    }
}

#[cfg(any(test, target_os = "android"))]
fn volume_capture_enabled(core: &Core, ui: &AppWindow) -> bool {
    ui.get_screen() == 5 && !core.background && core.state.volume_keys && !ui.get_reader_tools()
}
#[cfg(any(test, target_os = "android"))]
fn drain_volume_keys(core: &mut Core, ui: &AppWindow, mut poll: impl FnMut(bool) -> Option<i32>) {
    if !volume_capture_enabled(core, ui) {
        poll(false);
        return;
    }
    for _ in 0..16 {
        // queue capacity; avoid one extra 120ms of lag for each rapid tap
        let gen = core.reader_generation;
        match poll(true) {
            Some(1) => reader_next_page(core, ui),
            Some(-1) => reader_prev_page(core, ui),
            _ => break,
        }
        // Do not drain input into a chapter that has not been opened yet.
        if core.reader_generation != gen {
            break;
        }
    }
}

fn close_reader(core: &mut Core, ui: &AppWindow) {
    reader_save_progress(core, ui);
    core.session.suspend();
    if !core.session.is_private() {
        core.state.save();
    }
    if let Some(r) = core.reader.take() {
        r.cancel.store(true, Ordering::Release);
    }
    #[cfg(target_os = "android")]
    if let Some(app) = core.android_app.as_ref() {
        let _ = import_android::take_reader_turn(app, false);
        core.volume_armed = false;
    }
    core.auto_scroll = false;
    core.sleep_until = None;
    ui.set_auto_scroll(false);
    ui.set_sleep_label("Сон: выкл".into());
    ui.set_screen(4);
    refresh_chapter_items(core);
}
fn tick_reader(core: &mut Core, ui: &AppWindow, now: std::time::Instant) {
    let elapsed = now.saturating_duration_since(core.last_tick);
    core.last_tick = now;
    if core.background || ui.get_screen() != 5 {
        core.session.suspend();
        return;
    }
    if core.sleep_until.is_some_and(|t| now >= t) {
        close_reader(core, ui);
        ui.set_detail_status("Таймер сна: чтение остановлено.".into());
        return;
    }
    let elapsed = elapsed.min(std::time::Duration::from_millis(500));
    if core.reader.as_ref().is_some_and(|r| !r.live.is_empty()) {
        let wall = store::now_ms();
        let private = core.state.incognito;
        let r = core.reader.as_ref().unwrap();
        let tile = if ui.get_reader_mode() == 0 {
            ui.get_reader_page()
        } else {
            strip_anchor(
                &r.ratios,
                -ui.get_reader_scroll_y(),
                ui.get_reader_strip_width(),
            )
            .0
        };
        if tile >= 0 && r.live.contains(&(tile as usize)) {
            let ms = core
                .session
                .tick(&mut core.state.journal, now, wall, private);
            core.state.reading_millis = core.state.reading_millis.saturating_add(ms);
            if let (Some(ch), Some(&page)) =
                (r.chapters.get(r.idx), r.logical_pages.get(tile as usize))
            {
                core.session
                    .page(&mut core.state.journal, &ch.id, page, wall, private);
            }
        } else {
            core.session.suspend();
        }
        if core.auto_scroll && ui.get_reader_mode() == 1 && !ui.get_reader_tools() {
            let bottom = (ui.get_reader_viewport_h() - ui.get_reader_visible_h()).max(0.);
            let next = (-ui.get_reader_scroll_y()
                + elapsed.as_secs_f32() * core.state.scroll_speed.clamp(20, 240) as f32)
                .min(bottom);
            ui.set_reader_scroll_y(-next);
        }
        if now.saturating_duration_since(core.last_position_save)
            >= std::time::Duration::from_secs(3)
        {
            core.last_position_save = now;
            if !core.state.incognito {
                reader_save_progress(core, ui);
            }
        }
    } else {
        core.session.suspend();
    }
}
fn enqueue_download(core: &mut Core, manga: Manga, chapter: Chapter) -> bool {
    if chapter.locked
        || manga.source == "local"
        || core.state.downloads.contains_key(&chapter.id)
        || core.state.imports.contains_key(&chapter.id)
        || !core.inflight_downloads.insert(chapter.id.clone())
    {
        return false;
    }
    if core.download_cancel.is_none() && core.wait_downloads.is_empty() {
        core.queued_ok = 0;
        core.queued_fail = 0;
    }
    core.wait_downloads.push_back((manga, chapter));
    true
}

fn start_download(core: &mut Core, ui: &AppWindow, manga: Manga, chapter: Chapter) {
    if !enqueue_download(core, manga, chapter) {
        ui.set_detail_status(
            "Глава уже сохранена, стоит в очереди или недоступна на источнике.".into(),
        );
        return;
    }
    run_download_queue(core, ui);
}

fn run_download_queue(core: &mut Core, ui: &AppWindow) {
    ui.set_queued_count(core.inflight_downloads.len() as i32);
    if core.download_cancel.is_some() {
        return;
    }
    if core.state.wifi_only_downloads
        && !core.wait_downloads.is_empty()
        && network_type(core) != "wifi"
    {
        // Очередь ждёт Wi-Fi; таймер перепроверит сеть и продолжит сам.
        ui.set_download_summary(
            format!(
                "Скачивание ждёт Wi-Fi (в очереди: {}). Мобильный трафик не тратится.",
                core.wait_downloads.len()
            )
            .into(),
        );
        return;
    }
    let Some((manga, chapter)) = core.wait_downloads.pop_front() else {
        return;
    };
    let cancel = Arc::new(AtomicBool::new(false));
    core.download_cancel = Some(cancel.clone());
    ui.set_detail_status(format!("Скачиваю главу {}…", chapter.number).into());
    ui.set_reader_status(format!("Скачиваю главу {}…", chapter.number).into());
    let downloads_dir = core.state.downloads_dir();
    let tx = core.tx.clone();
    std::thread::spawn(move || {
        let result = (|| -> Result<store::DownloadInfo, String> {
            if cancel.load(Ordering::Acquire) {
                return Err("Очередь отменена.".into());
            }
            let urls = api::page_urls(&manga, &chapter)?;
            write_download(
                &downloads_dir,
                &manga,
                &chapter,
                &urls,
                &cancel,
                api::get_bytes,
            )
        })();
        let _ = tx.send(Msg::DownloadDone {
            chapter_id: chapter.id,
            result,
        });
    });
}

fn write_download(
    downloads_dir: &std::path::Path,
    manga: &Manga,
    chapter: &Chapter,
    urls: &[String],
    cancel: &AtomicBool,
    mut fetch: impl FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<store::DownloadInfo, String> {
    if urls.is_empty() || urls.len() > 10000 {
        return Err("Недопустимое количество страниц.".into());
    }
    let dir_name = store::chapter_dir_name(&chapter.id);
    let dir = downloads_dir.join(&dir_name);
    // .part не удаляем при обрыве: следующая попытка докачает недостающие
    // страницы, а не начнёт главу сначала. Скачанное не истекает.
    let tmp = downloads_dir.join(format!("{dir_name}.part"));
    std::fs::create_dir_all(&tmp)
        .map_err(|_| "Не удалось создать папку для скачивания".to_string())?;
    let mut bytes_total: i64 = 0;
    for (i, url) in urls.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Err("Очередь отменена. Уже скачанные страницы сохранены для докачки.".into());
        }
        let file = tmp.join(format!("{i:04}.img"));
        if let Ok(existing) = std::fs::read(&file) {
            if !existing.is_empty() && !decode_chunks(&existing, 64, 64).is_empty() {
                bytes_total += existing.len() as i64;
                continue;
            }
        }
        let bytes = fetch(url)?;
        if decode_chunks(&bytes, 64, 64).is_empty() {
            return Err("Источник отдал страницу не картинкой".into());
        }
        bytes_total += bytes.len() as i64;
        std::fs::write(&file, &bytes)
            .map_err(|_| "Не удалось записать страницу на телефон".to_string())?;
    }
    if cancel.load(Ordering::Acquire) {
        return Err("Очередь отменена. Уже скачанные страницы сохранены для докачки.".into());
    }
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::rename(&tmp, &dir).map_err(|_| "Не удалось завершить скачивание".to_string())?;
    Ok(store::DownloadInfo {
        manga_id: manga.id.clone(),
        manga_title: manga.title.clone(),
        chapter_number: chapter.number.clone(),
        pages: urls.len() as i32,
        bytes: bytes_total,
        dir: dir_name,
        manga: Some(manga.clone()),
        chapter: Some(chapter.clone()),
    })
}

/// Показанный список = фильтр поверх сырого catalog_all; сырой не уничтожаем,
/// чтобы смена фильтра и «Показать ещё» не теряли уже загруженное.
fn refresh_catalog_view(core: &mut Core, ui: &AppWindow, cache_notice: Option<String>) {
    let total = core.catalog_all.len();
    let mut shown = core.catalog_all.clone();
    apply_catalog_filters(core, &mut shown);
    let filtered = shown.len() != total;
    core.catalog_items = shown;
    let items: Vec<MangaItem> = core
        .catalog_items
        .iter()
        .map(|m| manga_item(core, m))
        .collect();
    core.catalog_model.set_vec(items);
    ui.set_catalog_status(
        if total == 0 {
            "Ничего не нашлось. Попробуй другое название или источник.".to_string()
        } else if core.catalog_items.is_empty() {
            "Фильтры отсекли всё загруженное. Сбрось жанр/статус или загрузи ещё.".to_string()
        } else if filtered {
            format!("Показано {} из {} (фильтры жанра/статуса).", core.catalog_items.len(), total)
        } else {
            String::new()
        }
        .into(),
    );
    if let Some(notice) = cache_notice {
        ui.set_catalog_status(notice.into());
    }
    let shown_now = core.catalog_items.clone();
    let gen = core.catalog_gen;
    spawn_covers(core, 1, gen, &shown_now, 0);
}

/// Передать скачанный APK установщику. Java асинхронна и результата не
/// возвращает: если разрешения нет, она сама откроет экран разрешения,
/// а кнопка остаётся «Установить обновление» для повторного тапа.
fn try_install_update(core: &Core, ui: &AppWindow, path: &std::path::Path) {
    #[cfg(target_os = "android")]
    let status = match core.android_app.clone() {
        Some(app) => update::install(&app, path)
            .map(|_| {
                "Передано установщику Android, подтверди установку. Если открылись \
                 настройки — разреши установку и нажми «Установить обновление» ещё раз, \
                 скачивать заново не надо."
                    .to_string()
            })
            .unwrap_or_else(|e| format!("{e} Нажми «Установить обновление» ещё раз.")),
        None => "Приложение не активно, нажми «Установить обновление» ещё раз.".to_string(),
    };
    #[cfg(not(target_os = "android"))]
    let status = {
        let _ = (core, path);
        "Установка доступна только на Android.".to_string()
    };
    ui.set_update_status(status.into());
    ui.set_update_label("Установить обновление".into());
}

fn apply_msg(core: &mut Core, ui: &AppWindow, msg: Msg) {
    match msg {
        Msg::Cloud(cloud) => cloud_ui::receive(core, ui, cloud),
        Msg::ExportDone(result) => {
            core.exporting = false;
            ui.set_export_status(
                result
                    .unwrap_or_else(|e| format!("Экспорт не завершён: {e}"))
                    .into(),
            );
            if ui.get_screen() == 8 {
                ui.set_screen(3);
            }
        }
        Msg::ImportDone(result) => match result {
            Ok(ImportInput::Backup(bytes)) => {
                core.backup_preview = None;
                match legacy_backup::preview_json(&bytes, &core.state) {
                    Ok(preview) => {
                        ui.set_backup_summary(preview.summary().into());
                        ui.set_import_status("Копия прочитана. Изменения пока не применены.".into());
                        core.backup_preview = Some(preview);
                        ui.set_screen(7);
                    }
                    Err(e) => {
                        ui.set_screen(2);
                        ui.set_import_status(format!("Копия не применена: {e}").into());
                    }
                }
            }
            Ok(ImportInput::Book(book)) => {
                let key = format!("local:{}", book.id);
                let manga = Manga {
                    id: key.clone(),
                    title: book.title.clone(),
                    source: "local".into(),
                    ..Manga::default()
                };
                let chapter = Chapter {
                    id: key.clone(),
                    source: "local".into(),
                    number: "1".into(),
                    pages: book.pages.len() as i64,
                    ..Chapter::default()
                };
                let previous = core.state.imports.insert(
                    key.clone(),
                    store::DownloadInfo {
                        manga_id: key.clone(),
                        manga_title: manga.title.clone(),
                        chapter_number: chapter.number.clone(),
                        pages: book.pages.len() as i32,
                        bytes: book.byte_len as i64,
                        dir: book.id,
                        manga: Some(manga.clone()),
                        chapter: Some(chapter),
                    },
                );
                if let Err(e) = core.state.save_checked() {
                    if let Some(old) = previous { core.state.imports.insert(key, old); }
                    else { core.state.imports.remove(&key); }
                    // Do not unlink data after an ambiguous fsync failure: the new index may
                    // already have reached the filesystem. Never claim an unconfirmed import.
                    ui.set_screen(2);
                    ui.set_import_status(format!("Файл скопирован, но сохранение библиотеки не подтверждено: {e}").into());
                    return;
                }
                ui.set_import_status(format!("Добавлено в «Скачано»: {}.", manga.title).into());
                core.offline_only = true;
                ui.set_library_offline(true);
                refresh_library(core, ui);
                open_detail(core, ui, manga, 2);
            }
            Err(error) => {
                ui.set_screen(2);
                ui.set_import_status(format!("Не удалось импортировать: {error}").into());
            }
        },
        Msg::Catalog {
            cache_notice,
            gen,
            append,
            result,
        } => {
            if gen != core.catalog_gen {
                return;
            }
            ui.set_catalog_loading(false);
            match result {
                Ok(page) => {
                    if append {
                        core.catalog_all.extend(page.items.iter().cloned());
                    } else {
                        core.catalog_all = page.items.clone();
                    }
                    core.catalog_cursor = page.cursor;
                    ui.set_catalog_has_next(page.has_next);
                    refresh_catalog_view(core, ui, cache_notice);
                }
                Err(e) => {
                    ui.set_catalog_has_next(false);
                    ui.set_catalog_error(true);
                    ui.set_catalog_status(e.into());
                }
            }
        }
        Msg::Cover {
            section,
            gen,
            idx,
            manga_id,
            url: cover_url,
            buffer,
        } => {
            core.cover_inflight.remove(&cover_url);
            let Some(buffer) = buffer else { return };
            // Кэшируем по URL обложки, чтобы библиотека/главная не качали заново.
            let url = match section {
                0 if gen == core.home_gen => core.home_items.get(idx),
                1 if gen == core.catalog_gen => core.catalog_items.get(idx),
                2 if gen == core.library_gen => core.library_items.get(idx),
                3 if gen == core.popular_gen => core.popular_items.get(idx),
                4 if gen == core.detail_gen => core.detail.as_ref(),
                5 => core.hero_manga.as_ref(),
                _ => None,
            }
            .filter(|m| m.id == manga_id)
            .map(|m| m.cover.clone());
            if url.is_none() {
                return;
            }
            if let Some(url) = url {
                if !url.is_empty() {
                    if core.cover_cache.len() >= 64 && !core.cover_cache.contains_key(&url) {
                        if let Some(evict) = core.cover_cache.keys().next().cloned() {
                            core.cover_cache.remove(&evict);
                        }
                    }
                    core.cover_cache.insert(url, buffer.clone());
                }
            }
            let image = Image::from_rgb8(buffer);
            match section {
                0 if gen == core.home_gen => {
                    if core.home_items.get(idx).map(|m| &m.id) == Some(&manga_id) {
                        if let Some(mut item) = core.home_model.row_data(idx) {
                            item.cover = image;
                            item.has_cover = true;
                            core.home_model.set_row_data(idx, item);
                        }
                    }
                }
                1 if gen == core.catalog_gen => {
                    if core.catalog_items.get(idx).map(|m| &m.id) == Some(&manga_id) {
                        if let Some(mut item) = core.catalog_model.row_data(idx) {
                            item.cover = image;
                            item.has_cover = true;
                            core.catalog_model.set_row_data(idx, item);
                        }
                    }
                }
                2 if gen == core.library_gen => {
                    if core.library_items.get(idx).map(|m| &m.id) == Some(&manga_id) {
                        if let Some(mut item) = core.library_model.row_data(idx) {
                            item.cover = image;
                            item.has_cover = true;
                            core.library_model.set_row_data(idx, item);
                        }
                    }
                }
                3 if gen == core.popular_gen => {
                    if core.popular_items.get(idx).map(|m| &m.id) == Some(&manga_id) {
                        if let Some(mut item) = core.popular_model.row_data(idx) {
                            item.cover = image;
                            item.has_cover = true;
                            core.popular_model.set_row_data(idx, item);
                        }
                    }
                }
                4 if gen == core.detail_gen => {
                    if core.detail.as_ref().map(|m| &m.id) == Some(&manga_id) {
                        ui.set_detail_cover(image);
                        ui.set_detail_has_cover(true);
                    }
                }
                5 => {
                    if core.hero_manga.as_ref().map(|m| &m.id) == Some(&manga_id) {
                        ui.set_hero_cover(image);
                        ui.set_hero_has_cover(true);
                    }
                }
                _ => {}
            }
        }
        Msg::Popular { gen, result } => {
            if gen != core.popular_gen {
                return;
            }
            core.popular_loading = false;
            if let Ok(items) = result {
                core.popular_items = items;
                let model: Vec<MangaItem> = core
                    .popular_items
                    .iter()
                    .map(|m| manga_item(core, m))
                    .collect();
                core.popular_model.set_vec(model);
                let items = core.popular_items.clone();
                spawn_covers(core, 3, gen, &items, 0);
            }
        }
        Msg::Detail {
            cache_notice,
            gen,
            detail,
            chapters,
        } => {
            if gen != core.detail_gen {
                return;
            }
            if let Some(full) = detail {
                if let Some(current) = &core.detail {
                    if full.id == current.id {
                        ui.set_detail_title(full.title.clone().into());
                        ui.set_detail_meta(detail_meta(&full).into());
                        if !full.desc.is_empty() {
                            ui.set_detail_desc(full.desc.clone().into());
                        }
                        if !full.tags.is_empty() {
                            ui.set_detail_tags(full.tags.join(" · ").into());
                        }
                        core.detail = Some(full);
                    }
                }
            }
            ui.set_detail_loading(false);
            match chapters {
                Ok((list, teams)) => {
                    core.detail_teams = teams;
                    if list.is_empty() {
                        ui.set_detail_status(
                            "Читаемых глав нет: источник убрал их, они закрыты или                              нет перевода на выбранном языке. Смени язык кнопкой ниже                              или попробуй другой источник в каталоге."
                                .into(),
                        );
                    } else {
                        ui.set_detail_status("".into());
                    }
                    let mut combined = list;
                    for offline in core.detail_chapters.drain(..) {
                        if !combined.iter().any(|c| c.id == offline.id) {
                            combined.push(offline);
                        }
                    }
                    combined.sort_by(api::chapter_sort);
                    if !combined.is_empty() {
                        ui.set_detail_status("".into());
                    }
                    refresh_pref_labels(core, ui);
                    if let Some(notice) = cache_notice {
                        ui.set_detail_status(notice.into());
                    }
                    let no_remote = combined.iter().all(|c| {
                        core.state.downloads.contains_key(&c.id)
                            || core.state.imports.contains_key(&c.id)
                    });
                    core.detail_chapters = combined;
                    // Перенос прогресса с другого источника по номеру главы.
                    if let (Some(number), Some(manga)) =
                        (core.pending_progress_number.take(), core.detail.clone())
                    {
                        if !core.state.progress.contains_key(&manga.id) {
                            if let Some(ch) = core
                                .detail_chapters
                                .iter()
                                .find(|c| c.number == number)
                                .cloned()
                            {
                                core.state.set_progress(&manga, &ch, 0, 0.0, 0);
                                core.state.save();
                            }
                        }
                    }
                    refresh_chapter_items(core);
                    update_detail_read_label(core, ui);
                    if core.pending_home_resume.is_some() {
                        finish_home_resume(core, ui);
                    } else if no_remote {
                        find_alternatives(core, ui, false);
                    }
                }
                Err(e) => {
                    ui.set_detail_status(
                        if core.detail_chapters.is_empty() {
                            e
                        } else {
                            format!("{e}. Скачанные главы доступны ниже.")
                        }
                        .into(),
                    );
                    if core.pending_home_resume.take().is_none() {
                        find_alternatives(core, ui, false);
                    }
                }
            }
        }
        Msg::PageSource {
            gen,
            source,
            ratios,
        } => {
            let Some(r) = &mut core.reader else { return };
            if r.gen != gen {
                return;
            }
            let first = r.ratios.is_empty();
            let first_ratio = ratios.first().copied().unwrap_or(0.);
            let page_ratio: f32 = ratios.iter().sum();
            let first_tile = r.ratios.len() as i32;
            let tile_count = ratios.len() as i32;
            let mut prefix_ratio = 0.0;
            ui.set_reader_total_ratio(ui.get_reader_total_ratio() + page_ratio);
            for (i, ratio) in ratios.into_iter().enumerate() {
                r.sources.push((source.clone(), i));
                r.logical_pages.push(r.source_count);
                r.ratios.push(ratio);
                core.pages_model.push(PageItem {
                    img: Image::default(), ratio, first_tile, tile_count,
                    ordinal: r.source_count, page_ratio, prefix_ratio,
                });
                prefix_ratio += ratio;
            }
            r.source_count += 1;
            ui.set_reader_original_pages(r.source_count);
            ui.set_reader_pages_count(r.ratios.len() as i32);
            if first {
                if !r.auto_checked && !r.user_toggled_mode && first_ratio > 2.2 {
                    ui.set_reader_mode(1);
                }
                r.auto_checked = true;
            }
        }
        Msg::TilesDecoded {
            gen,
            selected,
            chunks,
        } => {
            let Some(r) = &mut core.reader else { return };
            if r.gen != gen {
                return;
            }
            r.decoding = false;
            match chunks {
                Ok(chunks) => {
                    for ((i, _), buffer) in selected.into_iter().zip(chunks) {
                        if let Some(mut item) = core.pages_model.row_data(i) {
                            item.img = Image::from_rgb8(buffer);
                            core.pages_model.set_row_data(i, item);
                            r.live.insert(i);
                        }
                    }
                    if r.live.len() > 0 && !r.pages_done {
                        ui.set_reader_status("".into());
                    }
                }
                Err(message) => {
                    r.all_pages_valid = false;
                    for (i, _) in selected {
                        r.failed_tiles.insert(i);
                    }
                    ui.set_reader_status(message.into());
                }
            }
        }
        Msg::PagesDone { gen, error } => {
            let Some(r) = &mut core.reader else { return };
            if r.gen != gen {
                return;
            }
            r.pages_done = true;
            r.all_pages_valid =
                error.is_none() && !r.ratios.is_empty() && r.failed_tiles.is_empty();
            let count = core.pages_model.row_count() as i32;
            if count == 0 {
                ui.set_reader_status(error.unwrap_or_else(|| "Страниц нет.".into()).into());
            } else if let Some(e) = error {
                ui.set_reader_status(format!("Глава загрузилась не полностью: {e}").into());
            } else {
                ui.set_reader_status("".into());
            }
            if ui.get_reader_mode() == 0 {
                let original = if r.restore_pending {
                    r.start_page
                } else {
                    ui.get_reader_page()
                };
                ui.set_reader_page(original.clamp(0, (count - 1).max(0)));
                if r.all_pages_valid {
                    r.restore_pending = false;
                }
            }
            reader_save_progress(core, ui);
        }
        Msg::DownloadDone { chapter_id, result } => {
            core.inflight_downloads.remove(&chapter_id);
            let cancelled = core
                .download_cancel
                .take()
                .is_some_and(|c| c.load(Ordering::Acquire));
            match result {
                Ok(info) => {
                    core.queued_ok += 1;
                    let label = format!("Глава {} скачана, читается офлайн.", info.chapter_number);
                    core.state.downloads.insert(chapter_id, info);
                    core.state.save();
                    ui.set_detail_status(label.clone().into());
                    ui.set_reader_status(label.into());
                }
                Err(e) => {
                    if !cancelled {
                        core.queued_fail += 1;
                    }
                    ui.set_detail_status(format!("Не удалось скачать: {e}").into());
                    ui.set_reader_status(format!("Не удалось скачать: {e}").into());
                }
            }
            let summary = format!(
                "{} · готово: {} · ошибок: {} · осталось: {}",
                if cancelled {
                    "Очередь отменена"
                } else {
                    "Скачивания"
                },
                core.queued_ok,
                core.queued_fail,
                core.wait_downloads.len()
            );
            ui.set_download_summary(summary.into());
            run_download_queue(core, ui);
            refresh_chapter_items(core);
            refresh_more(core, ui);
        }
        Msg::Alternatives { gen, auto_open, items } => {
            if gen != core.detail_gen {
                return;
            }
            core.alt_items = items;
            let labels: Vec<slint::SharedString> = core
                .alt_items
                .iter()
                .map(|(m, count)| {
                    format!("{} · {} глав · {}", api::source_label(&m.source), count, m.title)
                        .into()
                })
                .collect();
            ui.set_detail_alt_labels(ModelRc::new(VecModel::from(labels)));
            if core.alt_items.is_empty() {
                ui.set_detail_status(
                    "В других источниках глав тоже не нашлось. Скачанное читается офлайн.".into(),
                );
            } else if auto_open {
                open_alternative(core, ui, 0);
            } else {
                ui.set_detail_status(
                    "Главы есть в других источниках — выбери кнопкой ниже, прогресс сохранится."
                        .into(),
                );
            }
        }
        Msg::Badges { gen, counts, fresh } => {
            if gen != core.badge_gen {
                return;
            }
            core.new_chapters = counts;
            // Уведомления: одно на тайтл, повторно — только когда вышла
            // глава новее той, о которой уже уведомляли.
            if core.state.notify_new {
                let mut changed = false;
                for (manga, chapters) in &fresh {
                    let newest = chapters
                        .iter()
                        .filter_map(|c| c.number.parse::<f64>().ok().map(|n| (n, c.number.clone())))
                        .max_by(|a, b| a.0.total_cmp(&b.0));
                    if let Some((num, label)) = newest {
                        let already = core
                            .state
                            .notified_chapters
                            .get(&manga.id)
                            .and_then(|n| n.parse::<f64>().ok())
                            .unwrap_or(-1.0);
                        if num > already {
                            android_notify(
                                core,
                                &format!("Новая глава: {}", manga.title),
                                &format!(
                                    "Глава {label} уже на {} · всего новых: {}",
                                    api::source_label(&manga.source),
                                    chapters.len()
                                ),
                                &manga.id,
                            );
                            core.state
                                .notified_chapters
                                .insert(manga.id.clone(), label);
                            changed = true;
                        }
                    }
                }
                if changed {
                    core.state.save();
                }
            }
            // Wi-Fi-автозагрузка новых глав: до 3 на тайтл, остальные —
            // по мере чтения докачает обычная докачка следующей.
            if core.state.wifi_auto_download {
                let on_wifi = network_type(core) == "wifi";
                let mut queued = 0usize;
                for (manga, chapters) in &fresh {
                    for chapter in chapters.iter().take(3) {
                        if on_wifi {
                            if enqueue_download(core, manga.clone(), chapter.clone()) {
                                queued += 1;
                            }
                        } else if !core
                            .pending_wifi
                            .iter()
                            .any(|(_, c)| c.id == chapter.id)
                            && !core.state.downloads.contains_key(&chapter.id)
                        {
                            core.pending_wifi.push((manga.clone(), chapter.clone()));
                        }
                    }
                }
                if queued > 0 {
                    ui.set_download_summary(
                        format!("Wi-Fi: качаю новые главы ({queued})…").into(),
                    );
                    run_download_queue(core, ui);
                } else if !core.pending_wifi.is_empty() {
                    ui.set_download_summary(
                        format!(
                            "Новые главы ждут Wi-Fi: {}",
                            core.pending_wifi.len()
                        )
                        .into(),
                    );
                }
            }
            if ui.get_screen() == 2 {
                refresh_library(core, ui);
            }
            if ui.get_screen() == 0 {
                refresh_home(core, ui);
            }
        }
        Msg::SourceStatus(lines) => {
            core.source_status_busy = false;
            let text = lines
                .iter()
                .map(|(label, result)| match result {
                    Ok(ms) => format!("{label}: отвечает · {ms} мс"),
                    Err(reason) => format!("{label}: {reason}"),
                })
                .collect::<Vec<_>>()
                .join("\n");
            ui.set_source_status(text.into());
        }
        Msg::UpdateChecked(result) => {
            core.update_busy = false;
            ui.set_update_busy(false);
            match result {
                Ok(Some(release)) => {
                    ui.set_update_status(
                        format!(
                            "Доступна версия {} (у тебя {}). {}",
                            release.version_name,
                            update::VERSION_NAME,
                            release.notes
                        )
                        .into(),
                    );
                    ui.set_update_label("Скачать и установить".into());
                    core.update_offer = Some(release);
                    // Новая проверка — прежний скачанный файл мог устареть.
                    core.update_ready = None;
                }
                Ok(None) => {
                    core.update_offer = None;
                    core.update_ready = None;
                    ui.set_update_label("Проверить обновление".into());
                    ui.set_update_status(
                        format!("У тебя последняя версия {}.", update::VERSION_NAME).into(),
                    );
                }
                Err(e) => {
                    ui.set_update_label("Проверить обновление".into());
                    ui.set_update_status(e.into());
                }
            }
        }
        Msg::UpdateDownloaded(result) => {
            core.update_busy = false;
            ui.set_update_busy(false);
            match result {
                Ok(path) => {
                    // Offer и готовый файл не сбрасываем: если Android
                    // отправил за разрешением или установка отменена,
                    // повторный тап ставит этот же файл без скачивания.
                    core.update_ready = Some(path.clone());
                    try_install_update(core, ui, &path);
                }
                Err(e) => {
                    core.update_ready = None;
                    ui.set_update_status(e.into());
                    ui.set_update_label("Скачать и установить".into());
                }
            }
        }
    }
}

fn start_import(tx: Sender<Msg>, job: ImportJob) {
    std::thread::spawn(move || {
        let result = job(&store::data_dir().join("imports"));
        let _ = tx.send(Msg::ImportDone(result));
    });
}
fn path_import(path: std::path::PathBuf) -> ImportJob {
    Box::new(move |root| {
        let label = path.file_name().and_then(|s| s.to_str()).unwrap_or("Импорт").to_string();
        let file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
        named_file_import(label, file)(root)
    })
}

fn named_file_import(label: String, file: std::fs::File) -> ImportJob {
    Box::new(move |root| {
        if label.to_ascii_lowercase().ends_with(".json") {
            use std::io::Read;
            let mut bytes = Vec::new();
            file.take(legacy_backup::MAX_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            if bytes.len() > legacy_backup::MAX_BYTES {
                return Err("Резервная копия больше 8 МиБ.".into());
            }
            return Ok(ImportInput::Backup(bytes));
        }
        tush_local_import::import_reader(root, &label, file)
            .map(ImportInput::Book)
            .map_err(|e| e.to_string())
    })
}


/// Фон-сцена макета v3: halftone-облака и острые искры только сверху,
/// книзу растворяются в чистый фон. Рендер один раз в Image-буфер,
/// в UI картинка занимает верхние 360px, ковра из точек нет.
fn halftone_bg(light: bool) -> Image {
    let (w, h) = (540u32, 360u32);
    let mut buf = SharedPixelBuffer::<Rgb8Pixel>::new(w, h);
    // Облака сцены: яркие сверху, как в макете (hero/шапка).
    // Сцена, а не ковёр: облака только у верхнего края, книзу пусто,
    // чтобы заголовки и подписи читались без подложек.
    let clouds = [
        (0.86f32, 0.02f32, 0.42f32, 0.34f32, 0.9f32),
        (0.08, -0.04, 0.36, 0.28, 0.55),
        (0.55, -0.10, 0.34, 0.26, 0.4),
    ];
    // Острые искры-звёзды из референса: четырёхлучевые, рисуются в буфер.
    let sparks = [(0.34f32, 0.22f32, 15.0f32), (0.88, 0.34, 12.0), (0.62, 0.12, 9.0)];
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
            let mut v = 0.0f32;
            for (cx, cy, rx, ry, amp) in clouds {
                let d = ((fx - cx) / rx).powi(2) + ((fy - cy) / ry).powi(2);
                v += amp * (-d * 2.4).exp();
            }
            // Сцена растворяется книзу: ниже 55% высоты точек почти нет.
            let fade = (1.0 - ((fy - 0.16) / 0.5).clamp(0.0, 1.0)).powf(1.6);
            v *= fade * 0.62;
            let cell = 7.5f32;
            let (lx, ly) = ((x as f32 % cell) - cell / 2.0, (y as f32 % cell) - cell / 2.0);
            let dist = (lx * lx + ly * ly).sqrt();
            let radius = v.clamp(0.0, 1.0) * cell * 0.48;
            let mut shade = if dist < radius {
                (34.0 + 175.0 * v.clamp(0.0, 1.0)) as u8
            } else {
                16
            };
            for (sx, sy, size) in sparks {
                let dx = (fx - sx) * w as f32;
                let dy = (fy - sy) * h as f32;
                // Ромб-лучи: |dx|*k + |dy| < size и наоборот.
                if (dx.abs() * 4.0 + dy.abs() < size) || (dy.abs() * 4.0 + dx.abs() < size) {
                    shade = 245;
                }
            }
            // Белая тема — бумага макета: светлый фон, точки темнее фона.
            let shade = if light { 255 - shade.saturating_sub(16) } else { shade };
            buf.make_mut_slice()[(y * w + x) as usize] =
                Rgb8Pixel::new(shade, shade, shade.saturating_add(2));
        }
    }
    Image::from_rgb8(buf)
}

fn share_title(core: &Core, ui: &AppWindow, manga: &Manga, chapter: Option<&Chapter>) {
    let Some(link) = api::share_link(manga, chapter) else {
        let text = "Локальный импорт: ссылки на источник нет.";
        if ui.get_screen() == 5 {
            ui.set_reader_status(text.into());
        } else {
            ui.set_detail_status(text.into());
        }
        return;
    };
    #[cfg(target_os = "android")]
    let title = match chapter {
        Some(ch) => format!("{} — глава {}", manga.title, ch.number),
        None => manga.title.clone(),
    };
    #[cfg(target_os = "android")]
    let text = format!("{title}\n{link}");
    #[cfg(target_os = "android")]
    {
        match core.android_app.clone() {
            Some(app) => {
                let result = unsafe {
                    jni_bridge::share(
                        app.vm_as_ptr().cast(),
                        app.activity_as_ptr().cast(),
                        &title,
                        &text,
                    )
                };
                if let Err(e) = result {
                    ui.set_detail_status(e.into());
                }
            }
            None => ui.set_detail_status(link.into()),
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = core;
        ui.set_detail_status(link.into());
    }
}

/// Файл, выбранный через системный пикер (PickerActivity кладёт копию и
/// маркер в picked/). Проверяется при возврате в приложение и на старте.
fn check_picked_file(core: &mut Core, ui: &AppWindow) {
    let dir = store::data_dir().join("picked");
    let marker = dir.join("import-ready");
    #[derive(serde::Deserialize)]
    struct Receipt { file: String, name: String }
    let Ok(s) = std::fs::read_to_string(&marker) else { return };
    let _ = std::fs::remove_file(&marker);
    // Legacy marker was a single sanitized basename. Preserve any pending selection
    // left by 0.7.1. New markers carry the Unicode display name separately.
    let (basename, name) = match serde_json::from_str::<Receipt>(&s) {
        Ok(r) => (r.file, r.name),
        Err(_) if !s.trim_start().starts_with('{') => (s.trim().into(), s.trim().into()),
        _ => { ui.set_import_status("Не удалось прочитать описание выбранного файла.".into()); return; }
    };
    if basename.is_empty() || basename.len() > 200 || basename == "." || basename == ".."
        || basename == "import-ready" || !basename.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)) {
        ui.set_import_status("Выбранный файл не удалось прочитать.".into()); return;
    }
    let path = dir.join(basename);
    let Ok(file) = std::fs::File::open(&path) else {
        ui.set_import_status("Выбранный файл не удалось прочитать.".into()); return;
    };
    // This is the picker's temporary private copy, not the user's source. The open
    // descriptor remains valid in the worker after unlink on Android/Linux.
    let _ = std::fs::remove_file(path);
    ui.set_screen(2);
    ui.set_import_status(format!("Импортирую «{name}»…").into());
    #[cfg(target_os = "android")]
    if name.to_ascii_lowercase().ends_with(".pdf") {
        if let Some(app) = core.android_app.clone() {
            match import_android::document_from_file(&app, name, file) {
                Ok(doc) => start_import(core.tx.clone(), Box::new(move |root| doc.import(root).map(ImportInput::Book))),
                Err(e) => ui.set_import_status(e.into()),
            }
        } else {
            ui.set_import_status("Android PDF Reader недоступен.".into());
        }
        return;
    }
    start_import(core.tx.clone(), named_file_import(name, file));
}

fn prepare_ui(initial_import: Option<ImportJob>) -> (AppWindow, Rc<RefCell<Core>>, slint::Timer) {
    let ui = AppWindow::new().expect("create window");
    // Build-time defaults contain public connection values only. Returning users
    // restore their existing account configuration from the private session store.
    ui.set_cloud_origin(option_env!("SCROLL_CLOUD_ORIGIN").unwrap_or("").into());
    ui.set_cloud_key(option_env!("SCROLL_CLOUD_PUBLISHABLE_KEY").unwrap_or("").into());
    ui.set_bg_image(halftone_bg(false));
    ui.set_bg_image_light(halftone_bg(true));
    let (tx, rx): (Sender<Msg>, Receiver<Msg>) = channel();

    let catalog_model = Rc::new(VecModel::<MangaItem>::default());
    let popular_model = Rc::new(VecModel::<MangaItem>::default());
    let home_model = Rc::new(VecModel::<MangaItem>::default());
    let library_model = Rc::new(VecModel::<MangaItem>::default());
    let chapters_model = Rc::new(VecModel::<ChapterItem>::default());
    let pages_model = Rc::new(VecModel::<PageItem>::default());
    ui.set_catalog_items(ModelRc::from(catalog_model.clone()));
    ui.set_popular_items(ModelRc::from(popular_model.clone()));
    ui.set_home_items(ModelRc::from(home_model.clone()));
    ui.set_library_items(ModelRc::from(library_model.clone()));
    ui.set_chapters(ModelRc::from(chapters_model.clone()));
    ui.set_pages(ModelRc::from(pages_model.clone()));

    let mut state = State::load();
    state.journal.seed_history(&state.progress);
    ui.set_catalog_source(source_idx(&state.source));
    let core = Rc::new(RefCell::new(Core {
        cloud: Default::default(),
        state,
        tx,
        background: false,
        auto_scroll: false,
        sleep_until: None,
        last_tick: std::time::Instant::now(),
        last_position_save: std::time::Instant::now(),
        #[cfg(target_os = "android")]
        android_app: None,
        catalog_items: Vec::new(),
        catalog_all: Vec::new(),
        popular_items: Vec::new(),
        popular_gen: 0,
        popular_loading: false,
        hero_manga: None,
        cover_inflight: HashSet::new(),
        last_badge_check: None,
        strip_bottom_since: None,
        catalog_gen: 0,
        catalog_page: 1,
        catalog_cursor: None,
        catalog_query: String::new(),
        home_items: Vec::new(),
        home_gen: 0,
        library_items: Vec::new(),
        backup_preview: None,
        export_preview: None,
        exporting: false,
        mark_items: vec![],
        offline_only: false,
        shelf_filter: 0,
        library_order: 0,
        inflight_downloads: HashSet::new(),
        wait_downloads: Default::default(),
        download_cancel: None,
        queued_ok: 0,
        queued_fail: 0,
        library_gen: 0,
        detail: None,
        detail_chapters: Vec::new(),
        detail_teams: Vec::new(),
        picker_pending: false,
        pending_home_resume: None,
        detail_local_only: false,
        detail_gen: 0,
        detail_from: 0,
        reader: None,
        reader_generation: 0,
        session: Default::default(),
        cover_cache: HashMap::new(),
        catalog_model,
        popular_model,
        home_model,
        library_model,
        chapters_model,
        pages_model,
        catalog_started: false,
        alt_items: Vec::new(),
        pending_progress_number: None,
        new_chapters: HashMap::new(),
        badge_gen: 0,
        genre_idx: 0,
        status_idx: 0,
        sort_idx: 0,
        #[cfg(target_os = "android")]
        volume_armed: false,
        pending_wifi: Vec::new(),
        last_net_check: None,
        source_status_busy: false,
        update_offer: None,
        update_ready: None,
        update_busy: false,
    }));

    {
        let mut core = core.borrow_mut();
        ui.set_recent_queries(ModelRc::new(VecModel::from(
            core.state
                .search_history
                .iter()
                .map(|q| slint::SharedString::from(q.as_str()))
                .collect::<Vec<_>>(),
        )));
        ui.set_sort_label(api::sort_labels(&core.state.source)[0].into());
        ui.set_catalog_filter_note(catalog_filter_note(&core).into());
        refresh_home(&mut core, &ui);
        refresh_library(&mut core, &ui);
        refresh_more(&core, &ui);
        cloud_ui::restore_session(&mut core, &ui);
        // Бейджи/уведомления/Wi-Fi-автозагрузка уже при запуске,
        // не только при открытии библиотеки. В тестах сеть не дёргаем.
        #[cfg(not(test))]
        check_new_chapters(&mut core);
    }

    // Таймер: применяем сообщения из фоновых потоков и следим за концом ленты.
    let timer = slint::Timer::default();
    {
        let core = core.clone();
        let ui_weak = ui.as_weak();
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(120),
            move || {
                let Some(ui) = ui_weak.upgrade() else { return };
                let mut core = core.borrow_mut();
                while let Ok(msg) = rx.try_recv() {
                    apply_msg(&mut core, &ui, msg);
                }
                // Сюрикен загрузки страниц: статус с «…» — ещё грузится,
                // финальные сообщения без многоточия его гасят.
                let reader_loading = ui.get_reader_status().as_str().ends_with('…');
                if ui.get_reader_loading() != reader_loading {
                    ui.set_reader_loading(reader_loading);
                }
                // Capture actual keys only on a foreground reader; do not touch the system volume.
                #[cfg(target_os = "android")]
                {
                    let enabled = volume_capture_enabled(&core, &ui);
                    if enabled || core.volume_armed {
                        core.volume_armed = enabled;
                        if let Some(app) = core.android_app.clone() {
                            drain_volume_keys(&mut core, &ui, |on| {
                                import_android::take_reader_turn(&app, on)
                            });
                        }
                    }
                }
                tick_reader(&mut core, &ui, std::time::Instant::now());
                if core.background {
                    return;
                }
                cloud_ui::tick_auto_push(&mut core, &ui);
                // Wi-Fi: очередь «только Wi-Fi» и отложенные новые главы
                // сами стартуют, когда сеть сменится на Wi-Fi.
                let wifi_waiting = !core.pending_wifi.is_empty()
                    || (core.state.wifi_only_downloads
                        && !core.wait_downloads.is_empty()
                        && core.download_cancel.is_none());
                if wifi_waiting
                    && core.last_net_check.is_none_or(|at| {
                        at.elapsed() >= std::time::Duration::from_secs(10)
                    })
                {
                    core.last_net_check = Some(std::time::Instant::now());
                    if network_type(&core) == "wifi" {
                        let pending = std::mem::take(&mut core.pending_wifi);
                        for (manga, chapter) in pending {
                            enqueue_download(&mut core, manga, chapter);
                        }
                        run_download_queue(&mut core, &ui);
                    }
                }
                if std::mem::take(&mut core.picker_pending) {
                    check_picked_file(&mut core, &ui);
                }
                hydrate_pages(&mut core, &ui);
                if ui.get_screen() == 5 && ui.get_reader_mode() == 1 {
                    if let Some(r) = &mut core.reader {
                        if r.all_pages_valid
                            && r.restore_pending
                            && ui.get_reader_strip_width() > 0.0
                            && ui.get_reader_viewport_h() > 0.0
                        {
                            let position = strip_offset(
                                &r.ratios,
                                r.start_page,
                                r.resume_fraction,
                                ui.get_reader_strip_width(),
                            );
                            ui.set_reader_scroll_y(-position.min(
                                (ui.get_reader_viewport_h() - ui.get_reader_visible_h()).max(0.0),
                            ));
                            r.restore_pending = false;
                            return;
                        }
                    }
                }
                if ui.get_screen() == 5 {
                    let progress = if ui.get_reader_mode() == 0 {
                        let count = ui.get_reader_original_pages().max(1);
                        ((ui.get_reader_ordinal() + 1) as f32 / count as f32).clamp(0.0, 1.0)
                    } else {
                        let span = (ui.get_reader_viewport_h() - ui.get_reader_visible_h()).max(1.0);
                        (-ui.get_reader_scroll_y() / span).clamp(0.0, 1.0)
                    };
                    ui.set_reader_progress(progress);
                }
                // Автопереход в конце ленты.
                if ui.get_screen() == 5 && ui.get_reader_mode() == 1 && core.state.auto_next {
                    let viewport = ui.get_reader_viewport_h();
                    let visible = ui.get_reader_visible_h();
                    let y = -ui.get_reader_scroll_y();
                    let at_bottom =
                        viewport > visible + 100.0 && y > 50.0 && y >= viewport - visible - 30.0;
                    if at_bottom {
                        // Пауза ~0.9 c: случайный флинг в конец не уводит
                        // в следующую главу, прокрутка вверх отменяет.
                        let since = *core
                            .strip_bottom_since
                            .get_or_insert_with(std::time::Instant::now);
                        if since.elapsed() >= std::time::Duration::from_millis(900) {
                            core.strip_bottom_since = None;
                            if let Some(r) = &core.reader {
                                if r.all_pages_valid
                                    && !r.restore_pending
                                    && r.idx + 1 < r.chapters.len()
                                {
                                    reader_next_chapter(&mut core, &ui, true);
                                }
                            }
                        }
                    } else {
                        core.strip_bottom_since = None;
                    }
                }
            },
        );
    }

    macro_rules! callback {
        ($name:ident, |$core:ident, $ui:ident $(, $arg:ident)*| $body:block) => {{
            let core = core.clone();
            let ui_weak = ui.as_weak();
            ui.$name(move |$($arg),*| {
                let Some(ui) = ui_weak.upgrade() else { return };
                #[allow(unused_mut)]
                let mut $core = core.borrow_mut();
                let $ui = &ui;
                $body
            });
        }};
    }

    callback!(on_cloud_bind, |core, ui| {
        cloud_ui::bind(&mut core, ui);
    });
    callback!(on_cloud_unbind, |core, ui| {
        cloud_ui::unbind(&mut core, ui);
    });
    callback!(on_cloud_enter, |core, ui| {
        cloud_ui::enter(&mut core, ui);
    });
    callback!(on_cloud_leave, |core, ui| {
        cloud_ui::leave(&mut core, ui);
    });
    callback!(on_cloud_logout, |core, ui| {
        cloud_ui::logout(&mut core, ui);
    });
    callback!(on_cloud_auth, |core, ui, register| {
        cloud_ui::auth(&mut core, ui, register);
    });
    callback!(on_cloud_read, |core, ui| {
        cloud_ui::read(&mut core, ui);
    });
    callback!(on_cloud_decide, |core, ui, direction| {
        cloud_ui::decide(&mut core, ui, direction);
    });
    callback!(on_check_update, |core, ui| {
        if core.update_busy {
            return;
        }
        // Файл уже скачан (разрешение только что выдали или установку
        // отменили): ставим сразу, без повторного скачивания. Busy не
        // ставим — Java асинхронна без результата, повторный тап после
        // отмены должен снова дойти до установщика.
        if let Some(path) = core.update_ready.clone() {
            if path.is_file() {
                try_install_update(&core, ui, &path);
                return;
            }
            // Файл пропал — ниже скачаем заново по сохранённому offer.
            core.update_ready = None;
        }
        core.update_busy = true;
        ui.set_update_busy(true);
        let tx = core.tx.clone();
        if let Some(release) = core.update_offer.clone() {
            ui.set_update_status(format!("Скачиваю версию {}…", release.version_name).into());
            std::thread::spawn(move || {
                let _ = tx.send(Msg::UpdateDownloaded(update::download(&release)));
            });
        } else {
            ui.set_update_status("Проверяю обновление в Drive…".into());
            std::thread::spawn(move || {
                let _ = tx.send(Msg::UpdateChecked(update::check()));
            });
        }
    });

    callback!(on_nav, |core, ui, tab| {
        ui.set_screen(tab);
        match tab {
            0 => {
                refresh_home(&mut core, ui);
                check_new_chapters(&mut core);
            }
            1 => {
                if !core.catalog_started {
                    core.catalog_started = true;
                    load_catalog(&mut core, ui, false);
                }
            }
            2 => {
                refresh_library(&mut core, ui);
                check_new_chapters(&mut core);
            }
            3 => refresh_more(&core, ui),
            _ => {}
        }
    });

    callback!(on_library_offline_filter, |core, ui, offline| {
        core.offline_only = offline;
        ui.set_library_offline(offline);
        refresh_library(&mut core, ui);
    });

    callback!(on_library_shelf_filter, |core, ui, index| {
        if (0..5).contains(&index) {
            core.shelf_filter = index;
            ui.set_shelf_filter(index);
            refresh_library(&mut core, ui);
        }
    });
    callback!(on_library_sort, |core, ui, index| {
        if (0..4).contains(&index) {
            core.library_order = index;
            ui.set_library_order(index);
            refresh_library(&mut core, ui);
        }
    });
    callback!(on_move_shelf, |core, ui, index| {
        if let (Some(m), Some(shelf)) = (core.detail.clone(), store::Shelf::from_index(index)) {
            core.state.set_shelf(&m.id, shelf);
            core.state.save();
            ui.set_detail_shelf(core.state.shelf(&m.id).index());
        }
    });
    callback!(on_toggle_direction, |core, ui| {
        core.state.right_to_left = !core.state.right_to_left;
        core.state.save();
        ui.set_right_to_left(core.state.right_to_left);
    });
    callback!(on_import_path, |core, ui, path| {
        #[cfg(not(target_os = "android"))]
        {
            let path = std::path::PathBuf::from(path.as_str());
            if !path.is_file() {
                ui.set_import_status("Выбери существующий файл.".into());
                return;
            }
            ui.set_import_status("Импортирую файл…".into());
            start_import(core.tx.clone(), path_import(path));
        }
        #[cfg(target_os = "android")]
        {
            let _ = (&core, path);
            ui.set_import_status(
                "Открой файл в приложении «Файлы» → «Открыть с помощью» → «Scroll».".into(),
            );
        }
    });

    callback!(on_change_theme, |core, ui| {
        core.state.theme_index = (core.state.theme_index.min(2) + 1) % 3;
        ui.set_theme_index(core.state.theme_index as i32);
        core.state.save();
    });
    callback!(on_toggle_incognito, |core, ui| {
        core.state.incognito = !core.state.incognito;
        let private = core.state.incognito;
        core.session.private_if(private);
        core.state.save();
        refresh_more(&core, ui);
    });
    callback!(on_save_bookmark, |core, ui| {
        if let Some(mark) = current_mark(&core, ui) {
            let added = core.state.toggle_mark(mark);
            core.state.save();
            ui.set_reader_status(
                if added {
                    "Закладка добавлена."
                } else {
                    "Закладка снята."
                }
                .into(),
            );
            ui.set_reader_tools(false);
        }
    });
    callback!(on_save_chapter_note, |core, ui| {
        if let Some(mut mark) = current_mark(&core, ui) {
            let txt = ui.get_note_text().to_string();
            if txt.chars().count() > 4096 {
                ui.set_reader_status("Заметка не сохранена: не более 4096 символов.".into());
                return;
            }
            mark.text = txt.trim().into();
            let deleted = mark.text.is_empty();
            core.state.set_note(mark);
            core.state.save();
            ui.set_reader_tools(false);
            ui.set_reader_status(
                if deleted {
                    "Заметка удалена."
                } else {
                    "Заметка сохранена."
                }
                .into(),
            );
        }
    });
    callback!(on_show_history, |core, ui| {
        ui.set_confirm_history(false);
        let history = core.state.journal.history().to_vec();
        core.mark_items = history
            .into_iter()
            .map(|p| {
                let chapter = core
                    .state
                    .offline_chapters(&p.manga)
                    .into_iter()
                    .find(|c| c.id == p.chapter_id)
                    .unwrap_or_else(|| Chapter {
                        id: p.chapter_id,
                        source: p.manga.source.clone(),
                        number: p.chapter_number,
                        ..Default::default()
                    });
                store::Mark {
                    manga: p.manga,
                    chapter,
                    page: p.page,
                    within_page: p.within_page,
                    created_at: p.updated_at,
                    text: String::new(),
                }
            })
            .collect();
        let labels = core
            .mark_items
            .iter()
            .map(|m| {
                format!(
                    "{} · гл. {} · стр. {}",
                    m.manga.title,
                    m.chapter.number,
                    m.page + 1
                )
                .into()
            })
            .collect::<Vec<slint::SharedString>>();
        ui.set_marks_list(ModelRc::new(VecModel::from(labels)));
        ui.set_marks_title("История чтения".into());
        ui.set_screen(6);
    });
    callback!(on_clear_history, |core, ui| {
        if ui.get_screen() != 6
            || !ui.get_confirm_history()
            || ui.get_marks_title().as_str() != "История чтения"
        {
            return;
        }
        let mut next = core.state.clone();
        next.journal.clear_history();
        if let Err(e) = next.save_checked() {
            ui.set_confirm_history(false);
            ui.set_marks_title(format!("Не удалось очистить историю: {e}").into());
            return;
        }
        core.state = next;
        core.mark_items.clear();
        ui.set_marks_list(ModelRc::new(VecModel::from(
            Vec::<slint::SharedString>::new(),
        )));
        ui.set_confirm_history(false);
    });
    callback!(on_show_marks, |core, ui, notes| {
        core.mark_items = if notes {
            core.state.notes.values().cloned().collect()
        } else {
            core.state.bookmarks.clone()
        };
        core.mark_items
            .sort_by_key(|m| std::cmp::Reverse(m.created_at));
        let labels = core
            .mark_items
            .iter()
            .map(|m| {
                let preview = if m.text.is_empty() {
                    String::new()
                } else {
                    format!(": {}", m.text.chars().take(80).collect::<String>())
                };
                format!(
                    "{} · гл. {} · стр. {}{}",
                    m.manga.title,
                    m.chapter.number,
                    m.page + 1,
                    preview
                )
                .into()
            })
            .collect::<Vec<slint::SharedString>>();
        ui.set_marks_list(ModelRc::new(VecModel::from(labels)));
        ui.set_marks_title(
            if notes {
                "Заметки"
            } else {
                "Закладки"
            }
            .into(),
        );
        ui.set_screen(6);
    });
    callback!(on_open_mark, |core, ui, index| {
        if let Some(m) = core.mark_items.get(index as usize).cloned() {
            open_detail(&mut core, ui, m.manga.clone(), 6);
            let mut list = core.detail_chapters.clone();
            let index = list
                .iter()
                .position(|c| c.id == m.chapter.id)
                .unwrap_or_else(|| {
                    list.push(m.chapter.clone());
                    list.len() - 1
                });
            open_reader(&mut core, ui, m.manga, list, index, m.page);
            if let Some(r) = &mut core.reader {
                r.resume_fraction = m.within_page;
                r.restore_pending = m.page > 0 || m.within_page > 0.0;
            }
        }
    });
    callback!(on_prepare_export, |core, ui| {
        if core.exporting {
            ui.set_export_status("Сохранение уже выполняется.".into());
            return;
        }
        match backup_export::prepare(&core.state) {
            Ok(plan) => {
                ui.set_export_summary(
                    format!("{}\nФайл: {}", plan.summary(), plan.filename()).into(),
                );
                core.export_preview = Some(plan);
                ui.set_screen(8);
            }
            Err(e) => ui.set_export_status(format!("Не удалось подготовить копию: {e}").into()),
        }
    });
    callback!(on_export_decision, |core, ui, apply| {
        if core.exporting {
            return;
        }
        if !apply {
            core.export_preview = None;
            ui.set_screen(3);
            ui.set_export_status("Экспорт отменён. Файл не создан.".into());
            return;
        }
        #[cfg(not(target_os = "android"))]
        let folder = {
            let folder = std::path::PathBuf::from(ui.get_export_folder().as_str());
            if !folder.is_dir() {
                ui.set_export_summary("Укажи существующую папку или нажми «Отмена».".into());
                return;
            }
            folder
        };
        #[cfg(target_os = "android")]
        let app = match core.android_app.clone() {
            Some(a) => a,
            None => {
                ui.set_export_summary("Нет доступа к Android Activity.".into());
                return;
            }
        };
        let Some(plan) = core.export_preview.take() else {
            return;
        };
        core.exporting = true;
        let tx = core.tx.clone();
        ui.set_export_summary("Сохраняю выбранную копию…".into());
        std::thread::spawn(move || {
            #[cfg(target_os = "android")]
            let result = backup_export::save_android(&app, &plan);
            #[cfg(not(target_os = "android"))]
            let result = backup_export::save_local(&plan, &folder)
                .map(|p| format!("Сохранено: {}", p.display()));
            let _ = tx.send(Msg::ExportDone(result));
        });
    });
    callback!(on_backup_decision, |core, ui, apply| {
        if !apply {
            core.backup_preview = None;
            ui.set_screen(2);
            ui.set_import_status("Импорт отменён. Данные не изменены.".into());
            return;
        }
        let Some(preview) = &core.backup_preview else {
            return;
        };
        match preview.apply(&core.state).and_then(|new| {
            new.save_checked()?;
            Ok(new)
        }) {
            Ok(new) => {
                core.state = new;
                core.backup_preview = None;
                ui.set_screen(2);
                refresh_home(&mut core, ui);
                refresh_library(&mut core, ui);
                refresh_more(&core, ui);
                ui.set_import_status("Данные из резервной копии объединены.".into());
            }
            Err(e) => ui.set_backup_summary(format!("Не удалось применить копию: {e}").into()),
        }
    });
    callback!(on_source_changed, |core, ui, idx| {
        ui.set_catalog_source(idx);
        core.state.source = source_id(idx).to_string();
        core.state.save();
        core.sort_idx = 0;
        ui.set_sort_label(api::sort_labels(&core.state.source)[0].into());
        ui.set_catalog_filter_note(catalog_filter_note(&core).into());
        core.catalog_started = true;
        load_catalog(&mut core, ui, false);
    });

    callback!(on_search, |core, ui, query| {
        core.catalog_query = query.trim().to_string();
        if !core.catalog_query.is_empty() {
            let q = core.catalog_query.clone();
            core.state.search_history.retain(|x| x != &q);
            core.state.search_history.insert(0, q);
            core.state.search_history.truncate(8);
            core.state.save();
            ui.set_recent_queries(ModelRc::new(VecModel::from(
                core.state
                    .search_history
                    .iter()
                    .map(|x| slint::SharedString::from(x.as_str()))
                    .collect::<Vec<_>>(),
            )));
        }
        core.catalog_started = true;
        load_catalog(&mut core, ui, false);
    });

    callback!(on_recent_search, |core, ui, idx| {
        if let Some(q) = core.state.search_history.get(idx as usize).cloned() {
            ui.set_catalog_query(q.clone().into());
            core.catalog_query = q;
            core.catalog_started = true;
            load_catalog(&mut core, ui, false);
        }
    });

    callback!(on_retry_catalog, |core, ui| {
        core.catalog_started = true;
        load_catalog(&mut core, ui, false);
    });

    callback!(on_random_manga, |core, ui| {
        let mut pool: Vec<Manga> = Vec::new();
        pool.extend(core.catalog_all.iter().cloned());
        pool.extend(core.popular_items.iter().cloned());
        if pool.is_empty() {
            ui.set_catalog_status("Случайная манга появится, когда каталог загрузится.".into());
            return;
        }
        let idx = (store::now_ms().unsigned_abs() as usize) % pool.len();
        let manga = pool[idx].clone();
        open_detail(&mut core, ui, manga, 1);
    });

    callback!(on_hero_click, |core, ui| {
        let progress = core.hero_manga.as_ref()
            .and_then(|m| core.state.progress.get(&m.id)).cloned();
        if let Some(p) = progress {
            let cached = core.state.imports.contains_key(&p.chapter_id)
                || core.state.downloads.contains_key(&p.chapter_id);
            open_detail_with_mode(&mut core, ui, p.manga, 0, cached);
            core.pending_home_resume = Some((core.detail_gen, p.chapter_id, p.page));
            if core.detail_local_only {
                finish_home_resume(&mut core, ui);
            }
        } else {
            // Call the underlying action, not another callback while Core is borrowed.
            ui.set_screen(1);
            if !core.catalog_started {
                core.catalog_started = true;
                load_catalog(&mut core, ui, false);
            }
        }
    });

    callback!(on_load_more, |core, ui| {
        if ui.get_catalog_loading() || !ui.get_catalog_has_next() {
            return;
        }
        core.catalog_page += 1;
        load_catalog(&mut core, ui, true);
    });

    callback!(on_quick_svinarnik, |core, ui| {
        core.state.source = "senkuro".into();
        core.state.save();
        ui.set_catalog_source(0);
        ui.set_catalog_query("свинарник".into());
        core.catalog_query = "свинарник".into();
        core.catalog_started = true;
        ui.set_screen(1);
        load_catalog(&mut core, ui, false);
    });

    callback!(on_open_item, |core, ui, section, idx| {
        let manga = match section {
            0 => core.home_items.get(idx as usize).cloned(),
            2 => core.library_items.get(idx as usize).cloned(),
            3 => core.popular_items.get(idx as usize).cloned(),
            _ => core.catalog_items.get(idx as usize).cloned(),
        };
        if let Some(manga) = manga {
            open_detail(&mut core, ui, manga, section);
        }
    });

    callback!(on_detail_back, |core, ui| {
        core.pending_home_resume = None;
        let from = core.detail_from;
        ui.set_screen(from);
        if from == 0 || from == 3 {
            ui.set_screen(0);
            refresh_home(&mut core, ui);
        } else if from == 2 {
            refresh_library(&mut core, ui);
        }
    });

    callback!(on_detail_toggle_library, |core, ui| {
        if let Some(manga) = core.detail.clone() {
            let added = core.state.toggle_library(&manga);
            core.state.save();
            ui.set_detail_in_library(added);
            ui.set_detail_shelf(core.state.shelf(&manga.id).index());
            ui.set_detail_status(if added {
                "Добавлено в библиотеку.".into()
            } else {
                "Убрано из библиотеки.".into()
            });
        }
    });

    callback!(on_detail_read, |core, ui| {
        let Some(manga) = core.detail.clone() else {
            return;
        };
        if core.detail_chapters.is_empty() {
            ui.set_detail_status("Главы ещё загружаются или их нет.".into());
            return;
        }
        let progress = core.state.progress.get(&manga.id).cloned();
        let mut idx = 0usize;
        let mut start_page = 0i32;
        if let Some(p) = progress {
            if let Some(found) = core
                .detail_chapters
                .iter()
                .position(|c| c.id == p.chapter_id)
            {
                idx = found;
                start_page = p.page;
            } else if let Some(found) = core
                .detail_chapters
                .iter()
                .position(|c| c.number == p.chapter_number)
            {
                // Тот же тайтл с другого источника: место по номеру главы.
                idx = found;
                start_page = 0;
            }
        }
        while idx < core.detail_chapters.len() && core.detail_chapters[idx].locked {
            idx += 1;
        }
        if idx >= core.detail_chapters.len() {
            ui.set_detail_status("Открытых глав нет.".into());
            return;
        }
        let chapters = core.detail_chapters.clone();
        open_reader(&mut core, ui, manga, chapters, idx, start_page);
    });

    callback!(on_open_chapter, |core, ui, idx| {
        let Some(manga) = core.detail.clone() else {
            return;
        };
        let Some(real) = chapter_real_index(&core, idx) else {
            return;
        };
        let chapters = core.detail_chapters.clone();
        open_reader(&mut core, ui, manga, chapters, real, 0);
    });

    callback!(on_download_chapter, |core, ui, idx| {
        let Some(manga) = core.detail.clone() else {
            return;
        };
        if let Some(chapter) = chapter_real_index(&core, idx)
            .and_then(|real| core.detail_chapters.get(real).cloned())
        {
            start_download(&mut core, ui, manga, chapter);
        }
    });

    callback!(on_reader_back, |core, ui| {
        close_reader(&mut core, ui);
    });
    callback!(on_change_reader_dim, |core, ui| {
        core.state.dim_level = (core.state.dim_level.min(3) + 1) % 4;
        ui.set_dim_level(core.state.dim_level as i32);
        core.state.save();
    });
    callback!(on_auto_scroll_toggle, |core, ui| {
        core.auto_scroll = !core.auto_scroll;
        ui.set_auto_scroll(core.auto_scroll);
        if core.auto_scroll && ui.get_reader_mode() != 1 {
            let anchor = current_mark(&core, ui);
            ui.set_reader_mode(1);
            if let Some(r) = &mut core.reader {
                r.user_toggled_mode = true;
                if let Some(m) = anchor {
                    r.start_page = m.page;
                    r.resume_fraction = m.within_page;
                    r.restore_pending = true;
                }
            }
        }
        ui.set_reader_tools(false);
    });
    callback!(on_speed_cycle, |core, ui| {
        core.state.scroll_speed = match core.state.scroll_speed {
            0..=30 => 45,
            31..=45 => 60,
            46..=60 => 90,
            61..=90 => 120,
            _ => 30,
        };
        ui.set_scroll_speed(core.state.scroll_speed as i32);
        core.state.save();
    });
    callback!(on_sleep_timer, |core, ui, mins| {
        if matches!(mins, 0 | 15 | 30 | 60) {
            core.sleep_until = if mins == 0 {
                None
            } else {
                Some(std::time::Instant::now() + std::time::Duration::from_secs(mins as u64 * 60))
            };
            ui.set_sleep_label(
                if mins == 0 {
                    "Сон: выкл".to_owned()
                } else {
                    format!("Сон: {mins} мин")
                }
                .into(),
            );
        }
    });
    callback!(on_reader_next_page, |core, ui| { reader_next_page(&mut core, ui);
    });

    callback!(on_reader_prev_page, |core, ui| { reader_prev_page(&mut core, ui);
    });

    callback!(on_reader_toggle_mode, |core, ui| {
        let anchor = current_mark(&core, ui);
        let next = if ui.get_reader_mode() == 1 { 0 } else { 1 };
        ui.set_reader_mode(next);
        core.state.reader_mode = if next == 1 { "strip" } else { "paged" }.into();
        core.state.save();
        if let Some(r) = &mut core.reader {
            r.user_toggled_mode = true;
            if let Some(mark) = anchor {
                if next == 0 {
                    ui.set_reader_page(mark.page);
                    r.restore_pending = false;
                } else {
                    r.start_page = mark.page;
                    r.resume_fraction = mark.within_page;
                    r.restore_pending = true;
                }
            }
        }
        reader_save_progress(&mut core, ui);
    });

    callback!(on_reader_next_chapter, |core, ui| {
        reader_next_chapter(&mut core, ui, false);
    });

    callback!(on_reader_prev_chapter, |core, ui| {
        if let Some(r) = &core.reader {
            if r.idx > 0 {
                let manga = r.manga.clone();
                let chapters = r.chapters.clone();
                let idx = r.idx;
                open_reader(&mut core, ui, manga, chapters, idx - 1, 0);
            } else {
                ui.set_reader_status("Это первая глава.".into());
            }
        }
    });

    callback!(on_reader_download, |core, ui| {
        if let Some(r) = &core.reader {
            let manga = r.manga.clone();
            if let Some(chapter) = r.chapters.get(r.idx).cloned() {
                start_download(&mut core, ui, manga, chapter);
            }
        }
    });

    callback!(on_batch_download, |core, ui, all| {
        let Some(manga) = core.detail.clone() else {
            return;
        };
        if manga.source == "local" {
            return;
        }
        let chapters = core.detail_chapters.clone();
        let start = if all {
            0
        } else {
            core.state
                .progress
                .get(&manga.id)
                .and_then(|p| chapters.iter().position(|c| c.id == p.chapter_id))
                .map_or(0, |i| i + 1)
        };
        let max = if all { usize::MAX } else { 5 };
        let mut added = 0;
        for chapter in chapters.into_iter().skip(start) {
            if enqueue_download(&mut core, manga.clone(), chapter) {
                added += 1;
                if added >= max {
                    break;
                }
            }
        }
        ui.set_detail_status(format!("Добавлено в очередь: {added}.").into());
        ui.set_confirm_batch(false);
        run_download_queue(&mut core, ui);
    });
    callback!(on_cancel_downloads, |core, ui| {
        if let Some(cancel) = &core.download_cancel {
            cancel.store(true, Ordering::Release);
        }
        let pending = std::mem::take(&mut core.wait_downloads);
        for (_, chapter) in pending {
            core.inflight_downloads.remove(&chapter.id);
        }
        ui.set_queued_count(core.inflight_downloads.len() as i32);
        ui.set_download_summary(
            "Очередь отменена. Активный сетевой запрос завершится или истечёт по тайм-ауту.".into(),
        );
    });
    callback!(on_clear_downloads, |core, ui| {
        if !core.inflight_downloads.is_empty() {
            ui.set_more_stats("Дождись завершения текущего скачивания.".into());
            return;
        }
        let dir = core.state.downloads_dir();
        if let Err(e) = std::fs::remove_dir_all(&dir) {
            if e.kind() != std::io::ErrorKind::NotFound {
                ui.set_download_summary(format!("Не удалось удалить главы: {e}").into());
                return;
            }
        }
        core.state.downloads.clear();
        core.state.save();
        ui.set_confirm_clear(false);
        refresh_more(&core, ui);
        refresh_chapter_items(&core);
    });
    callback!(on_find_alt, |core, ui| {
        find_alternatives(&mut core, ui, true);
    });
    callback!(on_open_alt, |core, ui, idx| {
        open_alternative(&mut core, ui, idx as usize);
    });
    callback!(on_catalog_filter, |core, ui, kind| {
        let labels = api::sort_labels(&core.state.source);
        match kind {
            0 => core.genre_idx = (core.genre_idx + 1) % GENRES.len() as i32,
            1 => core.status_idx = (core.status_idx + 1) % STATUSES.len() as i32,
            3 => {
                core.state.show_adult = !core.state.show_adult;
                core.state.save();
                refresh_pref_labels(&core, ui);
            }
            4 => {
                core.state.hide_in_library = !core.state.hide_in_library;
                core.state.save();
                ui.set_hide_in_library(core.state.hide_in_library);
            }
            _ => core.sort_idx = (core.sort_idx + 1) % labels.len() as i32,
        }
        ui.set_genre_label(
            if GENRES[core.genre_idx as usize].is_empty() {
                "Все жанры".to_string()
            } else {
                GENRES[core.genre_idx as usize].to_string()
            }
            .into(),
        );
        ui.set_status_label(
            ["Любой статус", "Выходит", "Завершена"][core.status_idx as usize].into(),
        );
        ui.set_sort_label(labels[core.sort_idx as usize % labels.len()].into());
        ui.set_catalog_filter_note(catalog_filter_note(&core).into());
        core.catalog_started = true;
        // Перезапрашиваем сеть только когда измерение применяет сам
        // источник; локальные фильтры не дёргают плохую связь зря.
        let source = core.state.source.clone();
        let server_side = match kind {
            0 => api::server_genre(&source),
            1 => api::server_status(&source),
            3 => source == "mangadex",
            4 => false,
            _ => api::server_sort(&source, !core.catalog_query.is_empty()),
        };
        if server_side || core.catalog_all.is_empty() {
            load_catalog(&mut core, ui, false);
        } else {
            refresh_catalog_view(&mut core, ui, None);
            if kind == 3 {
                ui.set_catalog_status(
                    "Возрастной фильтр работает в каталоге MangaDex; этот источник рейтинг не отдаёт."
                        .into(),
                );
            }
        }
    });
    callback!(on_toggle_volume_keys, |core, ui| {
        core.state.volume_keys = !core.state.volume_keys;
        core.state.save();
        refresh_more(&core, ui);
    });
    callback!(on_toggle_auto_download, |core, ui| {
        core.state.auto_download_next = !core.state.auto_download_next;
        core.state.save();
        refresh_more(&core, ui);
    });
    callback!(on_toggle_notify_new, |core, ui| {
        core.state.notify_new = !core.state.notify_new;
        core.state.save();
        refresh_more(&core, ui);
        if core.state.notify_new {
            #[cfg(target_os = "android")]
            if let Some(app) = core.android_app.clone() {
                let _ = unsafe {
                    jni_bridge::request_notifications(
                        app.vm_as_ptr().cast(),
                        app.activity_as_ptr().cast(),
                    )
                };
            }
            // Сразу проверяем, чтобы разрешение и бейджи заработали сейчас.
            core.last_badge_check = None;
            check_new_chapters(&mut core);
        }
    });
    callback!(on_toggle_wifi_auto, |core, ui| {
        core.state.wifi_auto_download = !core.state.wifi_auto_download;
        core.state.save();
        refresh_more(&core, ui);
        if core.state.wifi_auto_download {
            core.last_badge_check = None;
            check_new_chapters(&mut core);
        } else {
            core.pending_wifi.clear();
        }
    });
    callback!(on_toggle_wifi_only, |core, ui| {
        core.state.wifi_only_downloads = !core.state.wifi_only_downloads;
        core.state.save();
        refresh_more(&core, ui);
        if !core.state.wifi_only_downloads {
            run_download_queue(&mut core, ui);
        }
    });
    callback!(on_toggle_auto_cloud_push, |core, ui| {
        core.state.auto_cloud_push = !core.state.auto_cloud_push;
        core.state.save();
        refresh_more(&core, ui);
    });
    callback!(on_check_sources, |core, ui| {
        if core.source_status_busy {
            return;
        }
        core.source_status_busy = true;
        ui.set_source_status("Проверяю все 8 источников…".into());
        let tx = core.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Msg::SourceStatus(api::source_status()));
        });
    });
    callback!(on_toggle_auto_next, |core, ui| {
        core.state.auto_next = !core.state.auto_next;
        core.state.save();
        refresh_more(&core, ui);
    });

    callback!(on_cycle_lang, |core, ui| {
        core.state.chapter_lang = (core.state.chapter_lang.min(2) + 1) % 3;
        core.state.save();
        refresh_pref_labels(&core, ui);
        if ui.get_screen() == 4 {
            if let Some(manga) = core.detail.clone() {
                let from = core.detail_from;
                open_detail(&mut core, ui, manga, from);
            }
        }
    });
    callback!(on_cycle_team, |core, ui| {
        let Some(manga) = core.detail.clone() else { return };
        let mut options = vec![String::new()];
        options.extend(core.detail_teams.iter().cloned());
        if options.len() < 2 {
            ui.set_detail_status(
                "Команд перевода у этого источника не видно: глава одна или источник их не отдаёт."
                    .into(),
            );
            return;
        }
        let current = core
            .state
            .team_prefs
            .get(&manga.id)
            .cloned()
            .unwrap_or_default();
        let pos = options.iter().position(|t| *t == current).unwrap_or(0);
        let next = options[(pos + 1) % options.len()].clone();
        if next.is_empty() {
            core.state.team_prefs.remove(&manga.id);
        } else {
            core.state.team_prefs.insert(manga.id.clone(), next);
        }
        core.state.save();
        let from = core.detail_from;
        open_detail(&mut core, ui, manga, from);
    });
    callback!(on_toggle_chapter_order, |core, ui| {
        core.state.chapters_new_first = !core.state.chapters_new_first;
        core.state.save();
        refresh_pref_labels(&core, ui);
        refresh_chapter_items(&core);
    });
    callback!(on_delete_title_downloads, |core, ui| {
        let Some(manga) = core.detail.clone() else { return };
        if !core.inflight_downloads.is_empty() {
            ui.set_detail_status("Дождись завершения текущего скачивания.".into());
            return;
        }
        let (count, bytes) = core.state.delete_title_downloads(&manga.id);
        core.state.save();
        ui.set_confirm_delete_title(false);
        refresh_pref_labels(&core, ui);
        refresh_chapter_items(&core);
        refresh_library(&mut core, ui);
        refresh_more(&core, ui);
        ui.set_detail_status(
            format!(
                "Удалено скачанного по тайтлу: {count} гл. ({:.1} МБ). Библиотека и прогресс не тронуты.",
                bytes as f64 / 1_048_576.0
            )
            .into(),
        );
    });
    callback!(on_share_detail, |core, ui| {
        if let Some(manga) = core.detail.clone() {
            share_title(&core, ui, &manga, None);
        }
    });
    callback!(on_share_reader, |core, ui| {
        let target = core.reader.as_ref().and_then(|r| {
            r.chapters
                .get(r.idx)
                .cloned()
                .map(|ch| (r.manga.clone(), ch))
        });
        if let Some((manga, chapter)) = target {
            share_title(&core, ui, &manga, Some(&chapter));
        }
    });
    callback!(on_pick_file, |core, ui| {
        #[cfg(target_os = "android")]
        {
            match core.android_app.clone() {
                Some(app) => {
                    let result = unsafe {
                        jni_bridge::pick_file(
                            app.vm_as_ptr().cast(),
                            app.activity_as_ptr().cast(),
                        )
                    };
                    match result {
                        Ok(()) => {
                            // PickerActivity publishes before finishing. Resume consumes its result once.
                            ui.set_import_status("Выбери файл CBZ, ZIP, PDF или картинку…".into());
                        }
                        Err(e) => ui.set_import_status(e.into()),
                    }
                }
                None => ui.set_import_status("Нет доступа к Android Activity.".into()),
            }
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = &core;
            ui.set_import_status("Укажи путь к файлу выше.".into());
        }
    });
    callback!(on_cycle_page_filter, |core, ui| {
        core.state.page_filter = (core.state.page_filter.min(3) + 1) % 4;
        core.state.save();
        refresh_pref_labels(&core, ui);
        // Видимые страницы передекодируются с новым фильтром.
        if let Some(r) = &mut core.reader {
            r.live.clear();
            r.failed_tiles.clear();
        }
        for i in 0..core.pages_model.row_count() {
            if let Some(mut item) = core.pages_model.row_data(i) {
                item.img = Image::default();
                core.pages_model.set_row_data(i, item);
            }
        }
        hydrate_pages(&mut core, ui);
    });
    callback!(on_reader_jump, |core, ui, fraction| {
        let fraction = fraction.clamp(0.0, 1.0);
        if ui.get_reader_mode() == 0 {
            let count = ui.get_reader_original_pages();
            if let Some(r) = core.reader.as_ref().filter(|_| count > 0) {
                let ordinal = (fraction * (count - 1) as f32).round() as i32;
                let tile = r.logical_pages.partition_point(|p| *p < ordinal) as i32;
                ui.set_reader_page(tile);
                reader_save_progress(&mut core, ui);
                hydrate_pages(&mut core, ui);
            }
        } else {
            let span = (ui.get_reader_viewport_h() - ui.get_reader_visible_h()).max(0.0);
            ui.set_reader_scroll_y(-fraction * span);
        }
    });

    ui.set_android_ui(cfg!(target_os = "android"));
    if store::state_read_only() {
        ui.set_screen(2);
        ui.set_import_status(
            "Не удалось прочитать state.json. Запись отключена; исходный файл сохранён.".into(),
        );
    }
    if let Some(job) = initial_import {
        ui.set_screen(2);
        ui.set_import_status("Импортирую файл…".into());
        start_import(core.borrow().tx.clone(), job);
    } else {
        #[cfg(not(target_os = "android"))]
        check_picked_file(&mut core.borrow_mut(), &ui);
    }
    (ui, core, timer)
}

fn run_with_import(initial: Option<ImportJob>) {
    let (ui, _core, _timer) = prepare_ui(initial);
    ui.run().expect("run ui");
}

pub fn run() {
    #[cfg(not(target_os = "android"))]
    let job = std::env::args_os().nth(1).map(|p| path_import(p.into()));
    #[cfg(target_os = "android")]
    let job = None;
    run_with_import(job);
}

/// Skia внутри Slint 1.19 собрана более новым libc++, чем в NDK r27, и
/// тянет символ std::__ndk1::__hash_memory, которого нет ни в системе,
/// ни в libc++_shared из NDK: приложение падает с UnsatisfiedLinkError
/// ещё до android_main (эта зависимость нужна загрузчику Android).
/// Даём свой детерминированный хэш под тем же именем — для unordered_map
/// внутри Skia важна только согласованность в процессе.
#[cfg(target_os = "android")]
#[export_name = "_ZNSt6__ndk113__hash_memoryEPKvm"]
pub extern "C" fn hash_memory_shim(ptr: *const u8, len: usize) -> usize {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    if !ptr.is_null() {
        for i in 0..len {
            hash ^= unsafe { *ptr.add(i) } as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash ^= hash >> 30;
    hash = hash.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    hash ^= hash >> 27;
    hash = hash.wrapping_mul(0x94d0_49bb_1331_11eb);
    hash ^= hash >> 31;
    hash as usize
}

#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: slint::android::AndroidApp) {
    if let Some(dir) = app.internal_data_path() {
        store::set_data_dir(dir.clone());
        // Паника не должна быть тихой: пишем crash.log в каталог приложения.
        std::panic::set_hook(Box::new(move |info| {
            let _ = std::fs::write(dir.join("crash.log"), format!("{info}"));
        }));
    }
    let job: Option<ImportJob> = match import_android::take_launch_document(&app) {
        Ok(Some(doc)) => Some(Box::new(move |root| {
            if doc.is_backup() {
                doc.read_backup().map(ImportInput::Backup)
            } else {
                doc.import(root).map(ImportInput::Book)
            }
        })),
        Ok(None) => None,
        Err(message) => Some(Box::new(move |_| Err(message))),
    };
    let app_for_export = app.clone();
    type Handles = (slint::Weak<AppWindow>, std::rc::Weak<RefCell<Core>>);
    let handles = Rc::new(RefCell::new(None::<Handles>));
    let events = handles.clone();
    slint::android::init_with_event_listener(app, move |event| {
        use slint::android::android_activity::{MainEvent, PollEvent};
        let slot = events.borrow();
        let Some((uw, cw)) = slot.as_ref() else {
            return;
        };
        let (Some(ui), Some(core)) = (uw.upgrade(), cw.upgrade()) else {
            return;
        };
        let Ok(mut core) = core.try_borrow_mut() else {
            return;
        };
        match event {
            PollEvent::Main(
                MainEvent::Pause
                | MainEvent::SaveState { .. }
                | MainEvent::Stop
                | MainEvent::Destroy,
            ) => {
                if !core.background && ui.get_screen() == 5 {
                    reader_save_progress(&mut core, &ui);
                    core.state.save();
                }
                core.session.suspend();
                core.background = true;
            }
            PollEvent::Main(MainEvent::Resume { .. }) => {
                core.picker_pending = true; // also handles a late receipt after process recreation
                core.background = false;
                core.last_tick = std::time::Instant::now();
            }
            _ => {}
        }
    })
    .expect("slint android init");
    let inspect_receipt = job.is_none();
    let (ui, core, _timer) = prepare_ui(job);
    core.borrow_mut().android_app = Some(app_for_export);
    if inspect_receipt {
        check_picked_file(&mut core.borrow_mut(), &ui);
    }
    // Виджет «Продолжить» получает актуальный тайтл уже при запуске.
    refresh_home(&mut core.borrow_mut(), &ui);
    *handles.borrow_mut() = Some((ui.as_weak(), Rc::downgrade(&core)));
    ui.run().expect("run ui");
}

#[cfg(all(test, not(target_os = "android")))]
mod flow_tests;
