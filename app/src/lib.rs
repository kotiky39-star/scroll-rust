mod api;
mod backup_export;
mod catalog_cache;
mod cloud_merge;
mod cloud_transport;
mod cloud_ui;
#[cfg(target_os = "android")]
mod import_android;
mod legacy_backup;
mod reading_journal;
mod store;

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
        section: i32, // 0 home, 1 catalog, 2 library, 4 detail
        gen: u64,
        idx: usize,
        manga_id: String,
        buffer: Option<PixBuf>,
    },
    Detail {
        cache_notice: Option<String>,
        gen: u64,
        detail: Option<Manga>,
        chapters: Result<Vec<Chapter>, String>,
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
    detail_gen: u64,
    detail_from: i32,
    reader: Option<ReaderCtx>,
    reader_generation: u64,
    session: reading_journal::ReadingSession,
    cover_cache: HashMap<String, PixBuf>,
    catalog_model: Rc<VecModel<MangaItem>>,
    home_model: Rc<VecModel<MangaItem>>,
    library_model: Rc<VecModel<MangaItem>>,
    chapters_model: Rc<VecModel<ChapterItem>>,
    pages_model: Rc<VecModel<PageItem>>,
    catalog_started: bool,
}

fn source_id(idx: i32) -> &'static str {
    match idx {
        1 => "mangadex",
        2 => "mangalib",
        _ => "senkuro",
    }
}

fn source_idx(id: &str) -> i32 {
    match id {
        "mangadex" => 1,
        "mangalib" => 2,
        _ => 0,
    }
}

fn manga_meta(m: &Manga) -> String {
    let mut parts = vec![api::source_label(&m.source).to_string()];
    if let Some(year) = m.year {
        parts.push(year.to_string());
    }
    let st = api::status_ru(&m.status);
    if !st.is_empty() {
        parts.push(st.to_string());
    }
    if !m.last_chapter.is_empty() {
        parts.push(format!("{} глав", m.last_chapter));
    }
    parts.join(" · ")
}

fn manga_item(core: &Core, m: &Manga) -> MangaItem {
    let cover = core.cover_cache.get(&m.cover);
    MangaItem {
        title: m.title.clone().into(),
        meta: manga_meta(m).into(),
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
    let rgb = img.to_rgb8();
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
            buffer,
        });
    });
}

fn spawn_covers(core: &Core, section: i32, gen: u64, items: &[Manga], offset: usize) {
    let sem = semaphore();
    for (i, m) in items.iter().enumerate() {
        if !core.cover_cache.contains_key(&m.cover) {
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
    progress.truncate(9);
    core.home_items = progress.iter().map(|p| p.manga.clone()).collect();
    core.home_gen += 1;
    let items: Vec<MangaItem> = progress
        .iter()
        .map(|p| {
            let mut item = manga_item(core, &p.manga);
            item.meta = format!(
                "Глава {} · стр. {}/{} · {}",
                p.chapter_number,
                p.page + 1,
                p.pages.max(1),
                api::source_label(&p.manga.source)
            )
            .into();
            item
        })
        .collect();
    core.home_model.set_vec(items);
    ui.set_home_status(
        "Пока пусто. Открой каталог и выбери мангу — прогресс появится здесь.".into(),
    );
    let items = core.home_items.clone();
    spawn_covers(core, 0, core.home_gen, &items, 0);
}

fn refresh_library(core: &mut Core, ui: &AppWindow) {
    core.library_items = if core.offline_only {
        core.state.offline_titles()
    } else {
        core.state.library_view(
            store::Shelf::from_index(core.shelf_filter - 1),
            core.library_order,
        )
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
            "Пока нет скачанных глав."
        } else {
            "Библиотека пуста. В карточке манги нажми «В библиотеку»."
        }
        .into(),
    );
    let items = core.library_items.clone();
    if !core.offline_only {
        spawn_covers(core, 2, core.library_gen, &items, 0);
    }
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
    ui.set_right_to_left(core.state.right_to_left);
    ui.set_journal_summary(core.state.journal.summary(store::now_ms()).into());
    ui.set_incognito(core.state.incognito);
    ui.set_theme_index(core.state.theme_index.min(2) as i32);
}

fn load_catalog(core: &mut Core, ui: &AppWindow, append: bool) {
    if !append {
        core.catalog_gen += 1;
        core.catalog_page = 1;
        core.catalog_cursor = None;
        core.catalog_items.clear();
        core.catalog_model.set_vec(Vec::new());
    }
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
    let tx = core.tx.clone();
    std::thread::spawn(move || {
        let dir = store::data_dir().join("metadata");
        let key = format!(
            "catalog:{source}:{}:{page}:{}:{query}",
            query.len(),
            cursor.as_deref().unwrap_or("")
        );
        let mut cache_notice = None;
        let result = match api::catalog(&source, &query, page, cursor.as_deref()) {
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

fn open_detail(core: &mut Core, ui: &AppWindow, manga: Manga, from: i32) {
    core.detail_gen += 1;
    let gen = core.detail_gen;
    core.detail_from = from;
    core.detail_chapters = core.state.offline_chapters(&manga);
    core.chapters_model.set_vec(Vec::new());
    ui.set_confirm_batch(false);
    ui.set_remote_title(manga.source != "local");
    ui.set_detail_title(manga.title.clone().into());
    ui.set_detail_meta(manga_meta(&manga).into());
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
            if !(from == 2 && core.offline_only) {
                spawn_cover(core.tx.clone(), semaphore(), 4, gen, 0, manga.clone());
            }
        }
    }
    core.detail = Some(manga.clone());
    ui.set_screen(4);
    refresh_chapter_items(core);
    if manga.source == "local" || (from == 2 && core.offline_only) {
        ui.set_detail_loading(false);
        ui.set_detail_status("Скачано на этом устройстве.".into());
        return;
    }

    let tx = core.tx.clone();
    std::thread::spawn(move || {
        let dir = store::data_dir().join("metadata");
        let key = format!("detail:{}", manga.id);
        let mut detail = api::title_detail(&manga);
        let mut cache_notice = None;
        let chapters = match api::chapters(&manga) {
            Ok(list) => {
                let _ = catalog_cache::put(&dir, &key, &(&detail, &list));
                Ok(list)
            }
            Err(reason) => match catalog_cache::get::<(Option<Manga>, Vec<Chapter>)>(&dir, &key) {
                Some((old, list)) => {
                    detail = detail.or(old);
                    cache_notice=Some(format!("{reason}. Карточка и главы из сохранённой копии. Офлайн читаются только скачанные главы."));
                    Ok(list)
                }
                None => Err(reason),
            },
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
    let items: Vec<ChapterItem> = core
        .detail_chapters
        .iter()
        .map(|c| chapter_item(core, c))
        .collect();
    core.chapters_model.set_vec(items);
}

fn open_reader(
    core: &mut Core,
    ui: &AppWindow,
    manga: Manga,
    chapters: Vec<Chapter>,
    idx: usize,
    start_page: i32,
) {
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
    if local.is_none() && (manga.source == "local" || (core.detail_from == 2 && core.offline_only))
    {
        ui.set_detail_status(
            "Скачанная глава повреждена: страницы не найдены. Загрузки из сети не было.".into(),
        );
        return;
    }
    core.pages_model.set_vec(Vec::new());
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
                // Validate the complete file once, before it counts towards chapter completion.
                // Keep only dimensions in the growing list; dispatch pixels later on demand.
                let chunks = decode_chunks(bytes, 1080, 1800);
                if chunks.is_empty() {
                    return Err("Страница повреждена или слишком велика.".into());
                }
                let ratios = chunks.into_iter().map(|(_, ratio)| ratio).collect();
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
        (i, i)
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
    let tx = core.tx.clone();
    std::thread::spawn(move || {
        let result = source.read().and_then(|bytes| {
            let all = decode_chunks(&bytes, 1080, 1800);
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

fn close_reader(core: &mut Core, ui: &AppWindow) {
    reader_save_progress(core, ui);
    core.session.suspend();
    if !core.session.is_private() {
        core.state.save();
    }
    if let Some(r) = core.reader.take() {
        r.cancel.store(true, Ordering::Release);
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
            >= std::time::Duration::from_secs(8)
        {
            core.last_position_save = now;
            if !core.state.incognito {
                reader_save_progress(core, ui);
                core.state.save();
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
    let tmp = downloads_dir.join(format!("{dir_name}.part"));
    let _ = std::fs::remove_dir_all(&tmp);
    struct PartialDir(std::path::PathBuf);
    impl Drop for PartialDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    std::fs::create_dir_all(&tmp)
        .map_err(|_| "Не удалось создать папку для скачивания".to_string())?;
    let _partial = PartialDir(tmp.clone());
    let mut bytes_total: i64 = 0;
    for (i, url) in urls.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Err("Очередь отменена.".into());
        }
        let bytes = fetch(url)?;
        if decode_chunks(&bytes, 64, 64).is_empty() {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err("Источник отдал страницу не картинкой".into());
        }
        bytes_total += bytes.len() as i64;
        std::fs::write(tmp.join(format!("{i:04}.img")), &bytes)
            .map_err(|_| "Не удалось записать страницу на телефон".to_string())?;
    }
    if cancel.load(Ordering::Acquire) {
        return Err("Очередь отменена.".into());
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
                core.state.imports.insert(
                    key.clone(),
                    store::DownloadInfo {
                        manga_id: key,
                        manga_title: manga.title.clone(),
                        chapter_number: chapter.number.clone(),
                        pages: book.pages.len() as i32,
                        bytes: book.byte_len as i64,
                        dir: book.id,
                        manga: Some(manga.clone()),
                        chapter: Some(chapter),
                    },
                );
                core.state.save();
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
                    let offset = if append { core.catalog_items.len() } else { 0 };
                    let new_items = page.items;
                    if append {
                        core.catalog_items.extend(new_items.iter().cloned());
                    } else {
                        core.catalog_items = new_items.clone();
                    }
                    core.catalog_cursor = page.cursor;
                    ui.set_catalog_has_next(page.has_next);
                    let items: Vec<MangaItem> = core
                        .catalog_items
                        .iter()
                        .map(|m| manga_item(core, m))
                        .collect();
                    core.catalog_model.set_vec(items);
                    ui.set_catalog_status(if core.catalog_items.is_empty() {
                        "Ничего не нашлось. Попробуй другое название или источник.".into()
                    } else {
                        "".into()
                    });
                    if let Some(notice) = cache_notice {
                        ui.set_catalog_status(notice.into());
                    } else {
                        spawn_covers(core, 1, gen, &new_items, offset);
                    }
                }
                Err(e) => {
                    ui.set_catalog_has_next(false);
                    ui.set_catalog_status(e.into());
                }
            }
        }
        Msg::Cover {
            section,
            gen,
            idx,
            manga_id,
            buffer,
        } => {
            let Some(buffer) = buffer else { return };
            // Кэшируем по URL обложки, чтобы библиотека/главная не качали заново.
            let url = match section {
                0 if gen == core.home_gen => core.home_items.get(idx),
                1 if gen == core.catalog_gen => core.catalog_items.get(idx),
                2 if gen == core.library_gen => core.library_items.get(idx),
                4 if gen == core.detail_gen => core.detail.as_ref(),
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
                4 if gen == core.detail_gen => {
                    if core.detail.as_ref().map(|m| &m.id) == Some(&manga_id) {
                        ui.set_detail_cover(image);
                        ui.set_detail_has_cover(true);
                    }
                }
                _ => {}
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
                        ui.set_detail_meta(manga_meta(&full).into());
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
                Ok(list) => {
                    if list.is_empty() {
                        ui.set_detail_status(
                            "Читаемых глав нет: источник убрал их или они закрыты. \
                             Попробуй другой источник в каталоге."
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
                    if let Some(notice) = cache_notice {
                        ui.set_detail_status(notice.into());
                    }
                    core.detail_chapters = combined;
                    refresh_chapter_items(core);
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
            for (i, ratio) in ratios.into_iter().enumerate() {
                r.sources.push((source.clone(), i));
                r.logical_pages.push(r.source_count);
                r.ratios.push(ratio);
                core.pages_model.push(PageItem {
                    img: Image::default(),
                    ratio,
                });
            }
            r.source_count += 1;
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
    }
}

fn start_import(tx: Sender<Msg>, job: ImportJob) {
    std::thread::spawn(move || {
        let result = job(&store::data_dir().join("imports"));
        let _ = tx.send(Msg::ImportDone(result));
    });
}
#[cfg(not(target_os = "android"))]
fn path_import(path: std::path::PathBuf) -> ImportJob {
    Box::new(move |root| {
        let label = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Импорт");
        let file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
        if path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("json"))
        {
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
        tush_local_import::import_reader(root, label, file)
            .map(ImportInput::Book)
            .map_err(|e| e.to_string())
    })
}

fn prepare_ui(initial_import: Option<ImportJob>) -> (AppWindow, Rc<RefCell<Core>>, slint::Timer) {
    let ui = AppWindow::new().expect("create window");
    let (tx, rx): (Sender<Msg>, Receiver<Msg>) = channel();

    let catalog_model = Rc::new(VecModel::<MangaItem>::default());
    let home_model = Rc::new(VecModel::<MangaItem>::default());
    let library_model = Rc::new(VecModel::<MangaItem>::default());
    let chapters_model = Rc::new(VecModel::<ChapterItem>::default());
    let pages_model = Rc::new(VecModel::<PageItem>::default());
    ui.set_catalog_items(ModelRc::from(catalog_model.clone()));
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
        detail_gen: 0,
        detail_from: 0,
        reader: None,
        reader_generation: 0,
        session: Default::default(),
        cover_cache: HashMap::new(),
        catalog_model,
        home_model,
        library_model,
        chapters_model,
        pages_model,
        catalog_started: false,
    }));

    {
        let mut core = core.borrow_mut();
        refresh_home(&mut core, &ui);
        refresh_library(&mut core, &ui);
        refresh_more(&core, &ui);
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
                tick_reader(&mut core, &ui, std::time::Instant::now());
                if core.background {
                    return;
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
                // Автопереход в конце ленты.
                if ui.get_screen() == 5 && ui.get_reader_mode() == 1 && core.state.auto_next {
                    let viewport = ui.get_reader_viewport_h();
                    let visible = ui.get_reader_visible_h();
                    let y = -ui.get_reader_scroll_y();
                    let at_bottom =
                        viewport > visible + 100.0 && y > 50.0 && y >= viewport - visible - 30.0;
                    if at_bottom {
                        if let Some(r) = &core.reader {
                            if r.all_pages_valid
                                && !r.restore_pending
                                && r.idx + 1 < r.chapters.len()
                            {
                                reader_next_chapter(&mut core, &ui, true);
                            }
                        }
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
    callback!(on_nav, |core, ui, tab| {
        ui.set_screen(tab);
        match tab {
            0 => refresh_home(&mut core, ui),
            1 => {
                if !core.catalog_started {
                    core.catalog_started = true;
                    load_catalog(&mut core, ui, false);
                }
            }
            2 => refresh_library(&mut core, ui),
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
        if (0..3).contains(&index) {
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
                "Открой файл в приложении «Файлы» → «Открыть с помощью» → «Тушь Rust».".into(),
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
        core.catalog_started = true;
        load_catalog(&mut core, ui, false);
    });

    callback!(on_search, |core, ui, query| {
        core.catalog_query = query.to_string();
        core.catalog_started = true;
        load_catalog(&mut core, ui, false);
    });

    callback!(on_load_more, |core, ui| {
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
            _ => core.catalog_items.get(idx as usize).cloned(),
        };
        if let Some(manga) = manga {
            open_detail(&mut core, ui, manga, section);
        }
    });

    callback!(on_detail_back, |core, ui| {
        let from = core.detail_from;
        ui.set_screen(from);
        if from == 0 {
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
        let chapters = core.detail_chapters.clone();
        open_reader(&mut core, ui, manga, chapters, idx as usize, 0);
    });

    callback!(on_download_chapter, |core, ui, idx| {
        let Some(manga) = core.detail.clone() else {
            return;
        };
        if let Some(chapter) = core.detail_chapters.get(idx as usize).cloned() {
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
            0..=29 => 60,
            30..=59 => 60,
            60..=89 => 90,
            90..=119 => 120,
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
    callback!(on_reader_next_page, |core, ui| {
        let page = ui.get_reader_page();
        let count = ui.get_reader_pages_count();
        if page + 1 < count {
            ui.set_reader_page(page + 1);
            reader_save_progress(&mut core, ui);
        } else {
            let done = core.reader.as_ref().map(|r| r.pages_done).unwrap_or(false);
            if !done {
                ui.set_reader_status("Загружаю страницы…".into());
            } else if !core.reader.as_ref().is_some_and(|r| r.all_pages_valid) {
                ui.set_reader_status(
                    "Глава загружена не полностью. Метка прочтения не изменена.".into(),
                );
            } else if core.state.auto_next {
                reader_next_chapter(&mut core, ui, true);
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
                        let core = &mut *core;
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
    });

    callback!(on_reader_prev_page, |core, ui| {
        let page = ui.get_reader_page();
        if page > 0 {
            ui.set_reader_page(page - 1);
            reader_save_progress(&mut core, ui);
        } else if let Some(r) = &core.reader {
            if r.idx > 0 {
                let manga = r.manga.clone();
                let chapters = r.chapters.clone();
                let idx = r.idx;
                open_reader(&mut core, ui, manga, chapters, idx - 1, 0);
            }
        }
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
    callback!(on_toggle_auto_next, |core, ui| {
        core.state.auto_next = !core.state.auto_next;
        core.state.save();
        refresh_more(&core, ui);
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
/// ещё до android_main (проверено на «Штабе» v1.0 на телефоне Максима).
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
                core.background = false;
                core.last_tick = std::time::Instant::now();
            }
            _ => {}
        }
    })
    .expect("slint android init");
    let (ui, core, _timer) = prepare_ui(job);
    core.borrow_mut().android_app = Some(app_for_export);
    *handles.borrow_mut() = Some((ui.as_weak(), Rc::downgrade(&core)));
    ui.run().expect("run ui");
}

#[cfg(all(test, not(target_os = "android")))]
mod flow_tests;
