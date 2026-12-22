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
    assert_eq!(std::fs::read_dir(path.path()).unwrap().count(), 0);
    assert!(write_download(path.path(), &m, &c, &urls, &cancel, |_| {
        cancel.store(true, Ordering::Release);
        Ok(bytes.clone())
    })
    .is_err());
    assert_eq!(std::fs::read_dir(path.path()).unwrap().count(), 0);
    cancel.store(false, Ordering::Release);
    let ok = write_download(path.path(), &m, &c, &urls, &cancel, |_| Ok(bytes.clone())).unwrap();
    assert_eq!(ok.pages, 2);
    assert_eq!(
        std::fs::read(path.path().join(ok.dir).join("0001.img")).unwrap(),
        bytes
    );
}
