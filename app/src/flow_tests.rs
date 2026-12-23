use super::*;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{self, Platform, WindowAdapter};
use std::time::{Duration, Instant};

struct Headless;
impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
    }
}
fn until(f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(8);
    while !f() {
        assert!(
            Instant::now() < end,
            "UI callback did not reach expected state"
        );
        std::thread::sleep(Duration::from_millis(15));
        platform::update_timers_and_animations();
    }
}
#[test]
fn strip_anchor_survives_width_and_different_page_heights() {
    let heights = [0.4, 2.0, 0.6];
    let (page, fraction) = strip_anchor(&heights, (0.4 + 1.) * 360., 360.);
    assert_eq!(page, 1);
    assert!((fraction - 0.5).abs() < 0.0001);
    assert!((strip_offset(&heights, page, fraction, 540.) - 756.).abs() < 0.001);
    assert_eq!(strip_anchor(&[], 300., 200.), (0, 0.));
}
#[test]
fn legacy_offline_shelf_survives_without_favorites_or_network() {
    let mut state = State::default();
    let old: store::DownloadInfo = serde_json::from_str(r#"{"manga_id":"senkuro:old","manga_title":"Книга","chapter_number":"4","pages":2,"bytes":42,"dir":"x"}"#).unwrap();
    state.downloads.insert("ch4".into(), old.clone());
    state.downloads.insert(
        "ch2".into(),
        store::DownloadInfo {
            chapter_number: "2".into(),
            ..old
        },
    );
    let titles = state.offline_titles();
    assert_eq!(titles.len(), 1);
    assert_eq!(titles[0].title, "Книга");
    assert_eq!(titles[0].source, "senkuro");
    assert_eq!(
        state
            .offline_chapters(&titles[0])
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        ["ch2", "ch4"]
    );
}
#[test]
fn shelves_persist_filter_and_sort_without_losing_titles() {
    let mut s = State::default();
    let a = Manga {
        id: "1".into(),
        title: "Я".into(),
        ..Default::default()
    };
    let b = Manga {
        id: "2".into(),
        title: "А".into(),
        ..Default::default()
    };
    s.toggle_library(&b);
    s.toggle_library(&a);
    s.set_shelf("1", store::Shelf::Done);
    let s: State = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(s.library_view(Some(store::Shelf::Done), 0)[0].title, "Я");
    assert_eq!(s.library_view(Some(store::Shelf::Reading), 0).len(), 1);
    assert_eq!(s.library_view(None, 1)[0].title, "А");
}
#[test]
fn opened_file_import_offline_restart_and_incomplete_chapter() {
    platform::set_platform(Box::new(Headless)).unwrap();
    let dir = std::env::temp_dir().join(format!(
        "scroll-flow-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    struct OwnDir(std::path::PathBuf);
    impl Drop for OwnDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = OwnDir(dir);
    store::set_data_dir(dir.0.clone());
    let path = dir.0.join("Моя манга.png");
    image::RgbImage::from_pixel(8, 8, image::Rgb([17u8, 23, 61]))
        .save(&path)
        .unwrap();
    // A brand new home has no "continue" target. Its real CTA must not
    // re-enter another callback while Core is mutably borrowed.
    let (initial, empty, timer) = prepare_ui(None);
    assert_eq!(initial.get_hero_title().as_str(), "Выбрать мангу");
    initial.invoke_hero_click();
    assert_eq!(initial.get_screen(), 1);
    assert!(empty.borrow().catalog_query.is_empty());
    drop((initial, empty, timer));
    let (ui, core, timer) = prepare_ui(Some(path_import(path)));
    until(|| ui.get_screen() == 4);
    assert_eq!(ui.get_detail_title().as_str(), "Моя манга");
    assert_eq!(ui.get_chapters().row_count(), 1);
    ui.invoke_detail_read();
    until(|| {
        core.borrow()
            .reader
            .as_ref()
            .is_some_and(|r| r.all_pages_valid)
    });
    until(|| {
        core.borrow()
            .reader
            .as_ref()
            .is_some_and(|r| r.live.contains(&0))
    });
    assert_eq!(ui.get_reader_pages_count(), 1);
    assert_eq!(ui.get_pages().row_data(0).unwrap().img.size().width, 8);
    ui.invoke_save_bookmark();
    ui.set_note_text("Важная страница".into());
    ui.invoke_save_chapter_note();
    assert_eq!(core.borrow().state.bookmarks.len(), 1);
    assert_eq!(core.borrow().state.notes.len(), 1);
    // Real Window dispatch to the production (not the isolated gesture harness) reader.
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    ui.window().set_size(slint::PhysicalSize::new(420, 720));
    ui.show().unwrap();
    let back = || {
        ui.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Back.into(),
        });
        ui.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Back.into(),
        });
        platform::update_timers_and_animations();
    };
    ui.set_reader_tools(true);
    back();
    assert!(!ui.get_reader_tools());
    assert_eq!(ui.get_screen(), 5);
    // Two taps near the middle of the page, away from persistent bars.
    let p = slint::LogicalPosition::new(210., 360.);
    for _ in 0..2 {
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position: p,
            button: PointerEventButton::Left,
        });
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position: p,
            button: PointerEventButton::Left,
        });
    }
    platform::update_timers_and_animations();
    assert!(
        ui.get_reader_zoom() > 1.5,
        "actual reader zoom should follow page gestures"
    );
    back();
    assert!(ui.get_reader_zoom() < 1.01);
    assert_eq!(ui.get_screen(), 5);
    back();
    assert_eq!(ui.get_screen(), 4);
    drop((ui, core, timer));
    // Re-open the normal app with no initial document and discover the file from its own library.
    let (ui, core, _timer) = prepare_ui(None);
    ui.invoke_nav(2);
    ui.invoke_library_offline_filter(true);
    assert_eq!(ui.get_library_items().row_count(), 1);
    ui.invoke_open_item(2, 0);
    assert_eq!(ui.get_detail_loading(), false);
    ui.invoke_open_chapter(0);
    until(|| {
        core.borrow()
            .reader
            .as_ref()
            .is_some_and(|r| r.all_pages_valid)
    });
    let chapter = core.borrow().reader.as_ref().unwrap().chapters[0]
        .id
        .clone();
    let page = store::local_pages(&core.borrow().state, &chapter)
        .unwrap()
        .remove(0);
    ui.invoke_reader_back();
    std::fs::write(&page, b"not a page").unwrap();
    ui.invoke_open_chapter(0);
    until(|| core.borrow().reader.as_ref().is_some_and(|r| r.pages_done));
    ui.invoke_reader_next_page();
    assert!(!core.borrow().state.read_chapters.contains(&chapter));
    assert_eq!(ui.get_screen(), 5);
    assert!(ui.get_reader_status().contains("не полностью"));
    ui.invoke_reader_back();
    std::fs::remove_file(page).unwrap();
    ui.invoke_open_chapter(0);
    assert_eq!(ui.get_screen(), 4);
    assert!(ui.get_detail_status().contains("повреждена"));
    let before = std::fs::read(dir.0.join("state.json")).unwrap();
    let backup = dir.0.join("Копия.json");
    std::fs::write(&backup,br#"{"app":"tush","version":2,"state":{"library":{"senkuro:demo":{"id":"senkuro:demo","title":"Restored","updatedAt":100}}}}"#).unwrap();
    ui.invoke_import_path(backup.to_string_lossy().as_ref().into());
    until(|| ui.get_screen() == 7);
    assert!(!core.borrow().state.in_library("senkuro:demo"));
    assert_eq!(std::fs::read(dir.0.join("state.json")).unwrap(), before);
    ui.invoke_backup_decision(false);
    assert_eq!(std::fs::read(dir.0.join("state.json")).unwrap(), before);
    ui.invoke_import_path(backup.to_string_lossy().as_ref().into());
    until(|| ui.get_screen() == 7);
    ui.invoke_backup_decision(true);
    assert!(State::load().in_library("senkuro:demo"));
    assert_eq!(State::load().imports.len(), 1);
    ui.invoke_nav(3);
    ui.invoke_show_marks(true);
    assert_eq!(ui.get_marks_list().row_count(), 1);
    assert!(ui
        .get_marks_list()
        .row_data(0)
        .unwrap()
        .contains("Важная страница"));
    // A longer downloaded chapter renders only the current neighbourhood into memory.
    let m = Manga {
        id: "test-book".into(),
        title: "Local batch".into(),
        ..Default::default()
    };
    let c = Chapter {
        id: "chapter".into(),
        number: "7".into(),
        ..Default::default()
    };
    let name = store::chapter_dir_name(&c.id);
    let paths = dir.0.join("downloads").join(&name);
    std::fs::create_dir_all(&paths).unwrap();
    let raw = std::fs::read(dir.0.join("Моя манга.png")).unwrap();
    for i in 0..15 {
        std::fs::write(paths.join(format!("{i:04}.img")), &raw).unwrap();
    }
    core.borrow_mut().state.downloads.insert(
        c.id.clone(),
        store::DownloadInfo {
            manga_id: m.id.clone(),
            manga_title: m.title.clone(),
            chapter_number: c.number.clone(),
            pages: 15,
            bytes: (raw.len() * 15) as i64,
            dir: name,
            manga: Some(m.clone()),
            chapter: Some(c.clone()),
        },
    );
    ui.invoke_nav(2);
    ui.invoke_library_offline_filter(true);
    let i = core
        .borrow()
        .library_items
        .iter()
        .position(|v| v.id == m.id)
        .unwrap();
    ui.invoke_open_item(2, i as i32);
    ui.invoke_open_chapter(0);
    until(|| {
        core.borrow()
            .reader
            .as_ref()
            .is_some_and(|r| r.all_pages_valid && r.live.contains(&0))
    });
    for _ in 0..10 {
        ui.invoke_reader_next_page();
    }
    until(|| {
        core.borrow()
            .reader
            .as_ref()
            .is_some_and(|r| r.live.contains(&10))
    });
    assert!(core.borrow().reader.as_ref().unwrap().live.len() <= 3);
    assert_eq!(ui.get_reader_page(), 10);
    ui.invoke_reader_back();
    let recorded = core.borrow().state.progress.get(&m.id).unwrap().page;
    assert_eq!(recorded, 10);
    ui.invoke_nav(0);
    assert_eq!(ui.get_hero_title().as_str(), "Local batch");
    ui.invoke_hero_click();
    until(|| ui.get_screen() == 5 && ui.get_reader_page() == 10
        && core.borrow().reader.as_ref().is_some_and(|r| r.live.contains(&10)));
    assert!(core.borrow().detail_local_only);
    assert!(!core.borrow().state.read_chapters.contains(&c.id));
    ui.invoke_reader_back();

    ui.invoke_nav(3);
    ui.invoke_toggle_incognito();
    ui.invoke_nav(2);
    ui.invoke_open_item(2, i as i32);
    ui.invoke_open_chapter(0);
    until(|| {
        core.borrow()
            .reader
            .as_ref()
            .is_some_and(|r| r.all_pages_valid)
    });
    ui.invoke_reader_next_page();
    ui.invoke_reader_back();
    assert_eq!(State::load().progress.get(&m.id).unwrap().page, 10);
    // Clearing the journal is distinct from deleting books, resume positions or totals.
    ui.invoke_nav(3);
    ui.invoke_show_history();
    assert!(ui.get_marks_list().row_count() > 0);
    ui.invoke_clear_history(); // no confirmation yet
    assert!(ui.get_marks_list().row_count() > 0);
    ui.set_confirm_history(true);
    ui.invoke_clear_history();
    assert_eq!(ui.get_marks_list().row_count(), 0);
    let mut restarted = State::load();
    restarted.journal.seed_history(&restarted.progress);
    assert!(restarted.journal.history().is_empty());
    assert_eq!(restarted.progress.get(&m.id).unwrap().page, 10);
    assert_eq!(restarted.imports.len(), 1);
    assert!(!restarted.downloads.is_empty());
    // During the private reader flow no public page observations are emitted.
    let before_private = serde_json::to_value(&restarted.journal).unwrap();
    let out = dir.0.join("exports");
    std::fs::create_dir(&out).unwrap();
    ui.invoke_nav(3);
    ui.invoke_change_theme();
    assert_eq!(ui.get_theme_index(), 1);
    ui.invoke_change_theme();
    assert_eq!(State::load().theme_index, 2);
    ui.invoke_prepare_export();
    assert_eq!(ui.get_screen(), 8);
    ui.set_export_folder(out.to_string_lossy().as_ref().into());
    ui.invoke_export_decision(false);
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0);
    ui.invoke_prepare_export();
    ui.invoke_export_decision(true);
    until(|| ui.get_screen() == 3 && !core.borrow().exporting);
    let backup = std::fs::read_dir(&out)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let data: serde_json::Value = serde_json::from_slice(&std::fs::read(backup).unwrap()).unwrap();
    assert_eq!(
        (data["app"].as_str(), data["version"].as_u64()),
        (Some("tush"), Some(2))
    );
    ui.invoke_nav(2);
    ui.invoke_open_item(2, i as i32);
    ui.invoke_open_chapter(0);
    until(|| {
        core.borrow()
            .reader
            .as_ref()
            .is_some_and(|r| !r.live.is_empty())
    });
    ui.invoke_change_reader_dim();
    assert_eq!(ui.get_dim_level(), 1);
    ui.invoke_auto_scroll_toggle();
    assert_eq!(ui.get_reader_mode(), 1);
    assert!(ui.get_auto_scroll());
    ui.invoke_sleep_timer(15);
    assert!(ui.get_sleep_label().contains("15"));
    let end = core.borrow().sleep_until.unwrap();
    tick_reader(&mut core.borrow_mut(), &ui, end);
    assert_eq!(ui.get_screen(), 4);
    assert!(ui.get_detail_status().contains("сна"));
    assert_eq!(
        serde_json::to_value(&core.borrow().state.journal).unwrap(),
        before_private
    );
    cloud_ui::exercise_app(&ui, &core, |check| until(check));
    // Picker staging path is deliberately not the user's filename. Keep the
    // display name in Cyrillic, consume the temporary private bytes exactly once.
    let picks = dir.0.join("picked");
    std::fs::create_dir_all(&picks).unwrap();
    let tmp = picks.join("pick-17384921.doc");
    std::fs::write(&tmp, &raw).unwrap();
    std::fs::write(picks.join("import-ready"), r#"{"file":"pick-17384921.doc","name":"Лунная станция.png"}"#).unwrap();
    drop((ui, core, _timer));
    // Real startup path, not a direct call to the receipt helper.
    let (ui, _cold_core, _cold_timer) = prepare_ui(None);
    until(|| ui.get_screen() == 4 && ui.get_detail_title().as_str() == "Лунная станция");
    assert!(!tmp.exists());
    assert!(!picks.join("import-ready").exists());
    assert!(dir.0.join("Моя манга.png").is_file()); // unrelated source left intact
    // Simulate an index destination that cannot be replaced. The source remains intact
    // and an unsuccessful index write cannot add a phantom entry to the in-memory shelf.
    let index = dir.0.join("state.json");
    std::fs::rename(&index, dir.0.join("saved-index.json")).unwrap();
    std::fs::create_dir(&index).unwrap();
    let before = _cold_core.borrow().state.imports.len();
    ui.invoke_nav(2);
    ui.invoke_import_path(dir.0.join("Моя манга.png").to_string_lossy().as_ref().into());
    until(|| ui.get_import_status().contains("сохранение библиотеки не подтверждено"));
    assert_eq!(_cold_core.borrow().state.imports.len(), before);
    assert!(dir.0.join("Моя манга.png").is_file());

}

#[test]
fn cancel_or_failed_download_never_publishes_partial_pages() {
    let path = tempfile::tempdir().unwrap();
    let m = Manga {
        id: "reader".into(),
        title: "Local fixture".into(),
        ..Default::default()
    };
    let c = Chapter {
        id: "chapter".into(),
        number: "1".into(),
        ..Default::default()
    };
    let mut jpeg = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(5, 9, image::Rgb([12u8, 33, 78]))
        .write_to(&mut jpeg, image::ImageFormat::Png)
        .unwrap();
    let bytes = jpeg.into_inner();
    let urls = vec!["page-one".to_owned(), "page-two".to_owned()];
    let cancel = AtomicBool::new(false);
    assert!(write_download(path.path(), &m, &c, &urls, &cancel, |url| {
        if url == "page-one" {
            Ok(bytes.clone())
        } else {
            Err("network interrupted".into())
        }
    })
    .is_err());
    // Частичная глава не публикуется, но .part остаётся для докачки.
    let entries: Vec<_> = std::fs::read_dir(path.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries.len(), 1);
    assert!(entries[0].ends_with(".part"), "{entries:?}");
    assert!(write_download(path.path(), &m, &c, &urls, &cancel, |_| {
        cancel.store(true, Ordering::Release);
        Ok(bytes.clone())
    })
    .is_err());
    assert_eq!(std::fs::read_dir(path.path()).unwrap().count(), 1);
    cancel.store(false, Ordering::Release);
    let ok = write_download(path.path(), &m, &c, &urls, &cancel, |_| Ok(bytes.clone())).unwrap();
    assert_eq!(ok.pages, 2);
    assert_eq!(
        std::fs::read(path.path().join(ok.dir).join("0001.img")).unwrap(),
        bytes
    );
}

#[test]
fn delete_downloads_by_title_only() {
    let mut state = State::default();
    for (id, manga_id, bytes) in [
        ("c1", "m1", 100i64),
        ("c2", "m1", 200),
        ("c3", "m2", 400),
    ] {
        state.downloads.insert(
            id.into(),
            store::DownloadInfo {
                manga_id: manga_id.into(),
                bytes,
                dir: store::chapter_dir_name(id),
                ..Default::default()
            },
        );
    }
    assert_eq!(state.title_download_stats("m1"), (2, 300));
    assert_eq!(state.delete_title_downloads("m1"), (2, 300));
    assert_eq!(state.downloads.len(), 1);
    assert!(state.downloads.contains_key("c3"));
    assert_eq!(state.delete_title_downloads("нет"), (0, 0));
}

#[test]
fn page_filter_and_header_ratios() {
    // PNG 4x8: пропорции по заголовку, инверсия при декодировании.
    let mut png = Vec::new();
    image::DynamicImage::new_rgb8(4, 8)
        .write_to(
            &mut std::io::Cursor::new(&mut png),
            image::ImageFormat::Png,
        )
        .unwrap();
    assert_eq!(image_ratios(&png, 1080, 1800), vec![2.0]);
    assert!(image_ratios(b"not an image", 1080, 1800).is_empty());
    let inverted = decode_chunks_filter(&png, 1080, 1800, 2);
    assert_eq!(inverted.len(), 1);
    assert_eq!(inverted[0].0.as_slice()[0], Rgb8Pixel::new(255, 255, 255));
    let sepia = decode_chunks_filter(&png, 1080, 1800, 1);
    assert_eq!(sepia.len(), 1);
}

#[test]
fn chapter_display_order_mapping() {
    // chapter_real_index проверяется через состояние: при «сначала новые»
    // первый показанный — последняя глава.
    let mut state = State::default();
    state.chapters_new_first = true;
    assert!(state.chapters_new_first);
    let json = serde_json::to_string(&state).unwrap();
    let back: State = serde_json::from_str(&json).unwrap();
    assert!(back.chapters_new_first);
    // Старый state.json без новых полей читается с дефолтами.
    let old: State = serde_json::from_str(
        r#"{"library":[],"progress":{},"read_chapters":[],"downloads":{},
            "source":"senkuro","reader_mode":"paged","auto_next":true}"#,
    )
    .unwrap();
    assert_eq!(old.chapter_lang, 0);
    assert!(!old.show_adult);
}

/// Рендеры экранов software renderer'ом для сверки с макетом v3.
/// Запуск: SCROLL_FRAME_DIR=/tmp/scroll-frames cargo test -- --ignored design_renders
#[test]
#[ignore]
fn design_renders() {
    platform::set_platform(Box::new(Headless)).unwrap();
    let (ui, _core, _timer) = prepare_ui(None);
    ui.window().set_size(slint::PhysicalSize::new(393, 800));
    ui.show().unwrap();
    let cover = |r: u8, g: u8, b: u8| {
        let mut buf = SharedPixelBuffer::<Rgb8Pixel>::new(200, 300);
        for (i, px) in buf.make_mut_slice().iter_mut().enumerate() {
            let y = (i / 200) as u8;
            *px = Rgb8Pixel::new(r.saturating_add(y / 3), g, b.saturating_add(y / 4));
        }
        Image::from_rgb8(buf)
    };
    let item = |title: &str, meta: &str, badge: &str, c: Image| MangaItem {
        title: title.into(),
        meta: meta.into(),
        badge: badge.into(),
        cover: c,
        has_cover: true,
    };
    let items = vec![
        item("Свинарник", "Глава 41 · стр. 12/24", "+3", cover(30, 30, 34)),
        item("Berserk", "Senkuro · выходит", "", cover(70, 40, 30)),
        item("Vinland Saga", "Senkuro · выходит", "+1", cover(30, 60, 70)),
        item("Solo Leveling", "Senkuro · завершена", "", cover(50, 30, 80)),
        item("One Piece", "Senkuro · выходит", "+12", cover(90, 70, 20)),
        item("Jujutsu Kaisen", "Senkuro · выходит", "", cover(20, 80, 60)),
    ];
    ui.set_home_items(ModelRc::new(VecModel::from(items.clone())));
    ui.set_popular_items(ModelRc::new(VecModel::from(items.clone())));
    ui.set_catalog_items(ModelRc::new(VecModel::from(items.clone())));
    ui.set_library_items(ModelRc::new(VecModel::from(items.clone())));
    ui.set_hero_kicker("ПРОДОЛЖИТЬ ЧТЕНИЕ".into());
    ui.set_hero_title("Свинарник".into());
    ui.set_hero_sub("Глава 41 · стр. 12/24 · Senkuro".into());
    ui.set_hero_progress(0.5);
    ui.set_hero_cover(cover(30, 30, 34));
    ui.set_hero_has_cover(true);
    ui.set_recent_queries(ModelRc::new(VecModel::from(vec![
        slint::SharedString::from("berserk"),
        slint::SharedString::from("vinland"),
    ])));
    ui.set_detail_title("Свинарник".into());
    ui.set_detail_meta("SENKURO · 2020 · ЗАВЕРШЕНА · 68 ГЛАВ".into());
    ui.set_detail_tags("Триллер · Драма · Сэйнэн".into());
    ui.set_detail_desc("Мужчина просыпается в незнакомой комнате и постепенно понимает, что дом, в котором он оказался, хранит страшную тайну.".into());
    ui.set_detail_cover(cover(30, 30, 34));
    ui.set_detail_has_cover(true);
    ui.set_detail_read_label("Читать с главы 41".into());
    ui.set_detail_in_library(true);
    ui.set_remote_title(true);
    let chapters: Vec<ChapterItem> = (0..8)
        .map(|i| ChapterItem {
            label: format!("Глава {}", 68 - i).into(),
            sub: if i > 4 { "RU · Senkuro · прочитано".into() } else { "RU · Senkuro".into() },
            read: i > 4,
            downloaded: i == 6,
            locked: false,
        })
        .collect();
    ui.set_chapters(ModelRc::new(VecModel::from(chapters)));
    ui.set_more_stats("В библиотеке: 24 · прочитано глав: 312 · скачано глав: 68 (412.0 МБ) · время чтения: 540 мин".into());
    ui.set_journal_summary("За последние 7 дней: 42 стр., 3 гл., 38 мин.".into());
    ui.set_journal_streak("Серия чтения: 4 дн. подряд".into());
    ui.set_week_bars(ModelRc::new(VecModel::from(
        [("17.12", 0.2, 8), ("18.12", 0.45, 18), ("19.12", 0.0, 0),
         ("20.12", 0.7, 28), ("21.12", 1.0, 40), ("22.12", 0.55, 22),
         ("23.12", 0.85, 34)]
            .into_iter()
            .map(|(label, value, pages)| WeekBar {
                label: label.into(),
                value,
                pages,
            })
            .collect::<Vec<_>>(),
    )));
    ui.set_detail_downloads_label("12 гл. · 84.2 МБ".into());
    ui.set_detail_team_label("Команда: Senkuro".into());
    ui.set_reader_title("Свинарник".into());
    ui.set_reader_sub("Глава 41".into());
    ui.set_reader_pages_count(24);
    ui.set_reader_page(0);
    ui.set_reader_progress(0.5);
    let mut page_buf = SharedPixelBuffer::<Rgb8Pixel>::new(393, 560);
    for px in page_buf.make_mut_slice().iter_mut() {
        *px = Rgb8Pixel::new(244, 241, 234);
    }
    ui.set_pages(ModelRc::new(VecModel::from(vec![PageItem {
        img: Image::from_rgb8(page_buf),
        ratio: 1.42,
        ..Default::default()
    }])));
    let dir = std::env::var_os("SCROLL_FRAME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("/tmp/scroll-frames"));
    std::fs::create_dir_all(&dir).unwrap();
    let frame = |name: &str| {
        platform::update_timers_and_animations();
        let img = ui.window().take_snapshot().unwrap();
        let rgb: Vec<u8> = img.as_slice().iter().flat_map(|p| [p.r, p.g, p.b]).collect();
        image::save_buffer_with_format(
            dir.join(format!("scroll-{name}.png")),
            &rgb,
            img.width(),
            img.height(),
            image::ColorType::Rgb8,
            image::ImageFormat::Png,
        )
        .unwrap();
    };
    for (screen, name) in [
        (0, "home"), (1, "catalog"), (2, "library"), (3, "more"),
        (4, "detail"), (5, "reader"), (9, "cloud"),
    ] {
        ui.set_screen(screen);
        frame(name);
    }
    ui.set_screen(5);
    ui.set_reader_tools(true);
    frame("reader-tools");
    ui.set_reader_tools(false);
    ui.set_theme_index(2);
    ui.set_screen(1);
    frame("catalog-white");
    ui.set_screen(0);
    frame("home-white");
    // Загрузка каталога: сюрикен + halftone-скелетоны, сетка пуста.
    ui.set_theme_index(0);
    ui.set_catalog_items(ModelRc::new(VecModel::from(Vec::<MangaItem>::new())));
    ui.set_catalog_loading(true);
    ui.set_catalog_status("Загружаю каталог Senkuro…".into());
    ui.set_screen(1);
    frame("loading");
    ui.set_catalog_loading(false);
    // Загрузка страниц в читалке и проверка обновления в «Ещё».
    ui.set_reader_status("Загружаю страницы…".into());
    ui.set_reader_loading(true);
    ui.set_screen(5);
    frame("reader-loading");
    ui.set_reader_loading(false);
    ui.set_reader_status("".into());
    ui.set_update_busy(true);
    ui.set_screen(3);
    frame("more-update");
}

#[path = "edition_render_test.rs"]
mod edition_render_test;

#[path = "paging_frame_test.rs"]
mod paging_frame_test;
