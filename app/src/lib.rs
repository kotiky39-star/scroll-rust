mod api;
mod store;

use api::{Chapter, Manga};
use slint::{Image, Model, ModelRc, Rgb8Pixel, SharedPixelBuffer, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use store::State;

slint::include_modules!();

type PixBuf = SharedPixelBuffer<Rgb8Pixel>;

enum Msg {
    Catalog {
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
        gen: u64,
        detail: Option<Manga>,
        chapters: Result<Vec<Chapter>, String>,
    },
    PageChunk {
        gen: u64,
        buffer: PixBuf,
        ratio: f32,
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

struct ReaderCtx {
    manga: Manga,
    chapters: Vec<Chapter>,
    idx: usize,
    gen: u64,
    pages_done: bool,
    user_toggled_mode: bool,
    auto_checked: bool,
    start_page: i32,
}

struct Core {
    state: State,
    tx: Sender<Msg>,
    catalog_items: Vec<Manga>,
    catalog_gen: u64,
    catalog_page: u32,
    catalog_cursor: Option<String>,
    catalog_query: String,
    home_items: Vec<Manga>,
    home_gen: u64,
    library_items: Vec<Manga>,
    library_gen: u64,
    detail: Option<Manga>,
    detail_chapters: Vec<Chapter>,
    detail_gen: u64,
    detail_from: i32,
    reader: Option<ReaderCtx>,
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
        cover: cover.map(|b| Image::from_rgb8(b.clone())).unwrap_or_default(),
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
        downloaded: core.state.downloads.contains_key(&c.id),
        locked: c.locked,
    }
}

/// Декодировать картинку, ужать по ширине и нарезать высокую ленту
/// на куски: одна текстура на всю вебтун-главу не влезет в GPU.
fn decode_chunks(bytes: &[u8], max_width: u32, max_chunk_h: u32) -> Vec<(PixBuf, f32)> {
    let Ok(img) = image::load_from_memory(bytes) else {
        return Vec::new();
    };
    let img = if img.width() > max_width {
        img.resize(
            max_width,
            u32::MAX,
            image::imageops::FilterType::Triangle,
        )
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
    decode_chunks(bytes, 320, 640).into_iter().next().map(|(b, _)| b)
}

/// Ограничитель параллельных загрузок обложек.
fn semaphore() -> Arc<(Mutex<usize>, Condvar)> {
    Arc::new((Mutex::new(6), Condvar::new()))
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
    core.library_items = core.state.library.clone();
    core.library_gen += 1;
    let items: Vec<MangaItem> =
        core.library_items.iter().map(|m| manga_item(core, m)).collect();
    core.library_model.set_vec(items);
    ui.set_library_status(
        "Библиотека пуста. В карточке манги нажми «В библиотеку».".into(),
    );
    let items = core.library_items.clone();
    spawn_covers(core, 2, core.library_gen, &items, 0);
}

fn refresh_more(core: &Core, ui: &AppWindow) {
    let mb = core.state.downloads_bytes() as f64 / 1_048_576.0;
    ui.set_more_stats(
        format!(
            "В библиотеке: {} · прочитано глав: {} · скачано глав: {} ({:.1} МБ)",
            core.state.library.len(),
            core.state.read_chapters.len(),
            core.state.downloads.len(),
            mb
        )
        .into(),
    );
    ui.set_auto_next(core.state.auto_next);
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
        let result = api::catalog(&source, &query, page, cursor.as_deref());
        let _ = tx.send(Msg::Catalog { gen, append, result });
    });
}

fn open_detail(core: &mut Core, ui: &AppWindow, manga: Manga, from: i32) {
    core.detail_gen += 1;
    let gen = core.detail_gen;
    core.detail_from = from;
    core.detail_chapters.clear();
    core.chapters_model.set_vec(Vec::new());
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
    ui.set_detail_loading(true);
    ui.set_detail_status("".into());
    match core.cover_cache.get(&manga.cover) {
        Some(buf) => {
            ui.set_detail_cover(Image::from_rgb8(buf.clone()));
            ui.set_detail_has_cover(true);
        }
        None => {
            ui.set_detail_has_cover(false);
            spawn_cover(core.tx.clone(), semaphore(), 4, gen, 0, manga.clone());
        }
    }
    core.detail = Some(manga.clone());
    ui.set_screen(4);

    let tx = core.tx.clone();
    std::thread::spawn(move || {
        let detail = api::title_detail(&manga);
        let chapters = api::chapters(&manga);
        let _ = tx.send(Msg::Detail {
            gen,
            detail,
            chapters,
        });
    });
}

fn refresh_chapter_items(core: &Core) {
    let items: Vec<ChapterItem> =
        core.detail_chapters.iter().map(|c| chapter_item(core, c)).collect();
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
        ui.set_detail_status(
            "Глава закрыта на источнике (платная или ранний доступ).".into(),
        );
        return;
    }
    let gen = core.reader.as_ref().map(|r| r.gen + 1).unwrap_or(1);
    core.pages_model.set_vec(Vec::new());
    ui.set_reader_title(manga.title.clone().into());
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
    ui.set_reader_mode(if core.state.reader_mode == "strip" { 1 } else { 0 });
    ui.set_screen(5);

    core.state.set_progress(&manga, &chapter, start_page, 0);
    core.state.save();

    let local = store::local_pages(&core.state, &chapter.id);
    core.reader = Some(ReaderCtx {
        manga: manga.clone(),
        chapters,
        idx,
        gen,
        pages_done: false,
        user_toggled_mode: false,
        auto_checked: false,
        start_page,
    });

    let tx = core.tx.clone();
    std::thread::spawn(move || {
        let mut error: Option<String> = None;
        if let Some(files) = local {
            for file in files {
                match std::fs::read(&file) {
                    Ok(bytes) => {
                        for (buffer, ratio) in decode_chunks(&bytes, 1080, 1800) {
                            let _ = tx.send(Msg::PageChunk { gen, buffer, ratio });
                        }
                    }
                    Err(_) => {
                        error = Some("Скачанная глава повреждена, скачай её заново.".into());
                        break;
                    }
                }
            }
        } else {
            match api::page_urls(&manga, &chapter) {
                Ok(urls) => {
                    for url in urls {
                        match api::get_bytes(&url) {
                            Ok(bytes) => {
                                let chunks = decode_chunks(&bytes, 1080, 1800);
                                if chunks.is_empty() {
                                    error = Some(
                                        "Источник отдал страницу не картинкой.".into(),
                                    );
                                    break;
                                }
                                for (buffer, ratio) in chunks {
                                    let _ =
                                        tx.send(Msg::PageChunk { gen, buffer, ratio });
                                }
                            }
                            Err(e) => {
                                error = Some(e);
                                break;
                            }
                        }
                    }
                }
                Err(e) => error = Some(e),
            }
        }
        let _ = tx.send(Msg::PagesDone { gen, error });
    });
}

fn reader_save_progress(core: &mut Core, ui: &AppWindow) {
    if let Some(r) = &core.reader {
        if let Some(chapter) = r.chapters.get(r.idx) {
            let page = if ui.get_reader_mode() == 0 {
                ui.get_reader_page()
            } else {
                0
            };
            let manga = r.manga.clone();
            let chapter = chapter.clone();
            core.state
                .set_progress(&manga, &chapter, page, ui.get_reader_pages_count());
            core.state.save();
        }
    }
}

fn reader_next_chapter(core: &mut Core, ui: &AppWindow, auto: bool) {
    let Some(r) = &core.reader else { return };
    let manga = r.manga.clone();
    let chapters = r.chapters.clone();
    let idx = r.idx;
    if let Some(current) = chapters.get(idx) {
        core.state.read_chapters.insert(current.id.clone());
    }
    if idx + 1 < chapters.len() {
        if auto {
            ui.set_reader_status(
                format!("Следующая глава: {}", chapters[idx + 1].number).into(),
            );
        }
        open_reader(core, ui, manga, chapters, idx + 1, 0);
    } else {
        core.state.save();
        ui.set_reader_status("Это последняя доступная глава.".into());
        ui.set_reader_chrome(true);
    }
}

fn start_download(core: &mut Core, ui: &AppWindow, manga: Manga, chapter: Chapter) {
    if core.state.downloads.contains_key(&chapter.id) {
        ui.set_detail_status("Глава уже скачана.".into());
        return;
    }
    if chapter.locked {
        ui.set_detail_status("Закрытую главу скачать нельзя.".into());
        return;
    }
    ui.set_detail_status(format!("Скачиваю главу {}…", chapter.number).into());
    ui.set_reader_status(format!("Скачиваю главу {}…", chapter.number).into());
    let downloads_dir = core.state.downloads_dir();
    let tx = core.tx.clone();
    std::thread::spawn(move || {
        let result = (|| -> Result<store::DownloadInfo, String> {
            let urls = api::page_urls(&manga, &chapter)?;
            let dir_name = store::chapter_dir_name(&chapter.id);
            let dir = downloads_dir.join(&dir_name);
            let tmp = downloads_dir.join(format!("{dir_name}.part"));
            let _ = std::fs::remove_dir_all(&tmp);
            std::fs::create_dir_all(&tmp)
                .map_err(|_| "Не удалось создать папку для скачивания".to_string())?;
            let mut bytes_total: i64 = 0;
            for (i, url) in urls.iter().enumerate() {
                let bytes = api::get_bytes(url)?;
                if decode_chunks(&bytes, 64, 64).is_empty() {
                    let _ = std::fs::remove_dir_all(&tmp);
                    return Err("Источник отдал страницу не картинкой".into());
                }
                bytes_total += bytes.len() as i64;
                std::fs::write(tmp.join(format!("{i:04}.img")), &bytes)
                    .map_err(|_| "Не удалось записать страницу на телефон".to_string())?;
            }
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::rename(&tmp, &dir)
                .map_err(|_| "Не удалось завершить скачивание".to_string())?;
            Ok(store::DownloadInfo {
                manga_id: manga.id.clone(),
                manga_title: manga.title.clone(),
                chapter_number: chapter.number.clone(),
                pages: urls.len() as i32,
                bytes: bytes_total,
                dir: dir_name,
            })
        })();
        let _ = tx.send(Msg::DownloadDone {
            chapter_id: chapter.id,
            result,
        });
    });
}

fn apply_msg(core: &mut Core, ui: &AppWindow, msg: Msg) {
    match msg {
        Msg::Catalog { gen, append, result } => {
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
                    ui.set_catalog_status(
                        if core.catalog_items.is_empty() {
                            "Ничего не нашлось. Попробуй другое название или источник."
                                .into()
                        } else {
                            "".into()
                        },
                    );
                    spawn_covers(core, 1, gen, &new_items, offset);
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
                0 => core.home_items.get(idx).map(|m| m.cover.clone()),
                1 => core.catalog_items.get(idx).map(|m| m.cover.clone()),
                2 => core.library_items.get(idx).map(|m| m.cover.clone()),
                4 => core.detail.as_ref().map(|m| m.cover.clone()),
                _ => None,
            };
            if let Some(url) = url {
                if !url.is_empty() {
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
                    core.detail_chapters = list;
                    refresh_chapter_items(core);
                }
                Err(e) => {
                    ui.set_detail_status(e.into());
                }
            }
        }
        Msg::PageChunk { gen, buffer, ratio } => {
            let Some(r) = &mut core.reader else { return };
            if r.gen != gen {
                return;
            }
            let first = core.pages_model.row_count() == 0;
            core.pages_model.push(PageItem {
                img: Image::from_rgb8(buffer),
                ratio,
            });
            ui.set_reader_pages_count(core.pages_model.row_count() as i32);
            if first {
                ui.set_reader_status("".into());
                // Длинная вебтун-лента сама переключается в прокрутку вниз.
                if !r.auto_checked && !r.user_toggled_mode && ratio > 2.2 {
                    ui.set_reader_mode(1);
                }
                r.auto_checked = true;
                if ui.get_reader_mode() == 0 && r.start_page > 0 {
                    ui.set_reader_page(r.start_page);
                }
            }
        }
        Msg::PagesDone { gen, error } => {
            let Some(r) = &mut core.reader else { return };
            if r.gen != gen {
                return;
            }
            r.pages_done = true;
            let count = core.pages_model.row_count() as i32;
            if count == 0 {
                ui.set_reader_status(
                    error
                        .unwrap_or_else(|| "Страниц нет.".into())
                        .into(),
                );
            } else if let Some(e) = error {
                ui.set_reader_status(format!("Глава загрузилась не полностью: {e}").into());
            } else {
                ui.set_reader_status("".into());
            }
            if ui.get_reader_mode() == 0 {
                let page = ui.get_reader_page().min((count - 1).max(0));
                ui.set_reader_page(page);
            }
            reader_save_progress(core, ui);
        }
        Msg::DownloadDone { chapter_id, result } => {
            match result {
                Ok(info) => {
                    let label = format!(
                        "Глава {} скачана, читается офлайн.",
                        info.chapter_number
                    );
                    core.state.downloads.insert(chapter_id, info);
                    core.state.save();
                    ui.set_detail_status(label.clone().into());
                    ui.set_reader_status(label.into());
                }
                Err(e) => {
                    ui.set_detail_status(format!("Не удалось скачать: {e}").into());
                    ui.set_reader_status(format!("Не удалось скачать: {e}").into());
                }
            }
            refresh_chapter_items(core);
            refresh_more(core, ui);
        }
    }
}

pub fn run() {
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

    let state = State::load();
    ui.set_catalog_source(source_idx(&state.source));
    let core = Rc::new(RefCell::new(Core {
        state,
        tx,
        catalog_items: Vec::new(),
        catalog_gen: 0,
        catalog_page: 1,
        catalog_cursor: None,
        catalog_query: String::new(),
        home_items: Vec::new(),
        home_gen: 0,
        library_items: Vec::new(),
        library_gen: 0,
        detail: None,
        detail_chapters: Vec::new(),
        detail_gen: 0,
        detail_from: 0,
        reader: None,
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
                // Автопереход в конце ленты.
                if ui.get_screen() == 5
                    && ui.get_reader_mode() == 1
                    && core.state.auto_next
                {
                    let viewport = ui.get_reader_viewport_h();
                    let visible = ui.get_reader_visible_h();
                    let y = -ui.get_reader_scroll_y();
                    let at_bottom = viewport > visible + 100.0
                        && y > 50.0
                        && y >= viewport - visible - 30.0;
                    if at_bottom {
                        if let Some(r) = &core.reader {
                            if r.pages_done && r.idx + 1 < r.chapters.len() {
                                reader_next_chapter(&mut core, &ui, true);
                            }
                        }
                    }
                }
            },
        );
    }
    // Таймер должен жить весь сеанс.
    Box::leak(Box::new(timer));

    macro_rules! callback {
        ($name:ident, |$core:ident, $ui:ident $(, $arg:ident)*| $body:block) => {{
            let core = core.clone();
            let ui_weak = ui.as_weak();
            ui.$name(move |$($arg),*| {
                let Some(ui) = ui_weak.upgrade() else { return };
                let mut $core = core.borrow_mut();
                let $ui = &ui;
                $body
            });
        }};
    }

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
            ui.set_detail_status(
                if added {
                    "Добавлено в библиотеку.".into()
                } else {
                    "Убрано из библиотеки.".into()
                },
            );
        }
    });

    callback!(on_detail_read, |core, ui| {
        let Some(manga) = core.detail.clone() else { return };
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
        let Some(manga) = core.detail.clone() else { return };
        let chapters = core.detail_chapters.clone();
        open_reader(&mut core, ui, manga, chapters, idx as usize, 0);
    });

    callback!(on_download_chapter, |core, ui, idx| {
        let Some(manga) = core.detail.clone() else { return };
        if let Some(chapter) = core.detail_chapters.get(idx as usize).cloned() {
            start_download(&mut core, ui, manga, chapter);
        }
    });

    callback!(on_reader_back, |core, ui| {
        reader_save_progress(&mut core, ui);
        ui.set_screen(4);
        refresh_chapter_items(&core);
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
            } else if core.state.auto_next {
                reader_next_chapter(&mut core, ui, true);
            } else {
                let current_id = core
                    .reader
                    .as_ref()
                    .and_then(|r| r.chapters.get(r.idx))
                    .map(|ch| ch.id.clone());
                if let Some(id) = current_id {
                    core.state.read_chapters.insert(id);
                    core.state.save();
                }
                ui.set_reader_status(
                    "Глава прочитана. Следующая — кнопкой «Глава →».".into(),
                );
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
        let next = if ui.get_reader_mode() == 1 { 0 } else { 1 };
        ui.set_reader_mode(next);
        core.state.reader_mode = if next == 1 { "strip" } else { "paged" }.into();
        core.state.save();
        if let Some(r) = &mut core.reader {
            r.user_toggled_mode = true;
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

    callback!(on_clear_downloads, |core, ui| {
        let dir = core.state.downloads_dir();
        let _ = std::fs::remove_dir_all(&dir);
        core.state.downloads.clear();
        core.state.save();
        refresh_more(&core, ui);
        refresh_chapter_items(&core);
    });

    callback!(on_toggle_auto_next, |core, ui| {
        core.state.auto_next = !core.state.auto_next;
        core.state.save();
        refresh_more(&core, ui);
    });

    ui.run().expect("run ui");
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
    slint::android::init(app).expect("slint android init");
    run();
}
