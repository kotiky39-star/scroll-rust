//! Exercise the full app window and its saved local pages. Run standalone because
//! the platform and private data directory may be selected only once per process.
use super::*;
use slint::platform::{Key, PointerEventButton, WindowEvent};
struct Display(Rc<MinimalSoftwareWindow>);
impl Platform for Display {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}
fn key(ui: &AppWindow, k: Key) {
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: k.into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: k.into() });
    platform::update_timers_and_animations();
}
fn tap(ui: &AppWindow, x: f32, y: f32) {
    let pos = slint::LogicalPosition::new(x, y);
    let b = PointerEventButton::Left;
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: pos,
        button: b,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: pos,
        button: b,
    });
    platform::update_timers_and_animations();
}
fn frame(
    ui: &AppWindow,
    win: &Rc<MinimalSoftwareWindow>,
    w: u32,
    h: u32,
    rgb: [u8; 3],
) -> (usize, usize, usize, usize) {
    platform::update_timers_and_animations();
    ui.window().request_redraw();
    let mut px = vec![slint::Rgb8Pixel::default(); (w * h) as usize];
    assert!(win.draw_if_needed(|r| {
        r.render(&mut px, w as usize);
    }));
    let (mut x0, mut x1, mut y0, mut y1) = (w as usize, 0, h as usize, 0);
    for (i, p) in px.iter().enumerate() {
        if [p.r, p.g, p.b] == rgb {
            x0 = x0.min(i % w as usize);
            x1 = x1.max(i % w as usize);
            y0 = y0.min(i / w as usize);
            y1 = y1.max(i / w as usize);
        }
    }
    assert!(x0 <= x1 && y0 <= y1, "expected page RGB {rgb:?}");
    (x0, x1, y0, y1)
}
#[test]
#[ignore = "full-window software framebuffer; run standalone, no network"]
fn canonical_page_turn_frames() {
    let win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Display(win.clone()))).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    store::set_data_dir(tmp.path().join("store"));
    let (ui, c, _timer) = prepare_ui(None);
    ui.show().unwrap();
    let manga = Manga {
        id: "test-book".into(),
        title: "Local geometry".into(),
        ..Default::default()
    };
    let chapters: Vec<Chapter> = (0..2)
        .map(|i| Chapter {
            id: format!("test-ch{i}"),
            number: i.to_string(),
            ..Default::default()
        })
        .collect();
    let heights = [300, 100, 700, 160, 400, 260];
    let colors = [
        [200, 22, 55],
        [14, 175, 25],
        [30, 40, 220],
        [200, 140, 12],
        [180, 70, 230],
        [20, 170, 170],
    ];
    for ch in &chapters {
        let dir = store::chapter_dir_name(&ch.id);
        let path = store::data_dir().join("downloads").join(&dir);
        std::fs::create_dir_all(&path).unwrap();
        for (i, &height) in heights.iter().enumerate() {
            image::RgbImage::from_pixel(200, height, image::Rgb(colors[i]))
                .save_with_format(path.join(format!("{i:04}.img")), image::ImageFormat::Png)
                .unwrap();
        }
        c.borrow_mut().state.downloads.insert(
            ch.id.clone(),
            store::DownloadInfo {
                manga_id: manga.id.clone(),
                manga_title: manga.title.clone(),
                chapter_number: ch.number.clone(),
                pages: heights.len() as i32,
                dir,
                manga: Some(manga.clone()),
                chapter: Some(ch.clone()),
                ..Default::default()
            },
        );
    }
    c.borrow_mut().detail_local_only = true;
    c.borrow_mut().state.auto_next = true;
    for (w, h) in [(400, 700), (700, 400)] {
        ui.window().set_size(slint::PhysicalSize::new(w, h));
        for rtl in [false, true] {
            ui.set_right_to_left(rtl);
            c.borrow_mut().state.reader_mode = "paged".into();
            open_reader(
                &mut c.borrow_mut(),
                &ui,
                manga.clone(),
                chapters.clone(),
                0,
                0,
            );
            until(|| {
                c.borrow()
                    .reader
                    .as_ref()
                    .is_some_and(|r| r.all_pages_valid && r.live.contains(&0))
            });
            ui.set_reader_chrome(false);
            tap(&ui, w as f32 * 0.7, h as f32 * 0.45);
            tap(&ui, w as f32 * 0.7, h as f32 * 0.45);
            assert!(ui.get_reader_zoom() > 1.);
            let center = slint::LogicalPosition::new(w as f32 * 0.7, h as f32 * 0.45);
            ui.window().dispatch_event(WindowEvent::PointerPressed {
                position: center,
                button: PointerEventButton::Left,
            });
            ui.window().dispatch_event(WindowEvent::PointerMoved {
                position: slint::LogicalPosition::new(center.x - 84., center.y + 77.),
            });
            ui.window().dispatch_event(WindowEvent::PointerReleased {
                position: slint::LogicalPosition::new(center.x - 84., center.y + 77.),
                button: PointerEventButton::Left,
            });
            for (page, forward) in [
                (1, true),
                (2, true),
                (1, false),
                (2, true),
                (3, true),
                (4, true),
                (3, false),
            ] {
                if page == 1 {
                    let mut turns = [Some(if forward { 1 } else { -1 }), Some(0)].into_iter();
                    drain_volume_keys(&mut c.borrow_mut(), &ui, |on| {
                        assert!(on);
                        turns.next().flatten()
                    });
                } else {
                    key(&ui, if forward { Key::PageDown } else { Key::PageUp });
                }
                until(|| c.borrow().reader.as_ref().unwrap().live.contains(&page));
                assert_eq!(ui.get_reader_page(), page as i32);
                let (x0, x1, y0, y1) = frame(&ui, &win, w, h, colors[page]);
                assert!(
                    ((x0 + x1) as isize - (w as isize - 1)).abs() <= 2,
                    "paged X {w} {page} {x0} {x1}"
                );
                assert!(
                    ((y0 + y1) as isize - (h as isize - 1)).abs() <= 2,
                    "paged Y {h} {page} {y0} {y1}"
                );
                assert_eq!(ui.get_reader_zoom(), 1.);
            }
            // Rotate the very same open page, not a separately reopened instance.
            ui.window().set_size(slint::PhysicalSize::new(h, w));
            let (rx0, rx1, ry0, ry1) = frame(&ui, &win, h, w, colors[3]);
            assert_eq!(ui.get_reader_page(), 3);
            assert!(((rx0 + rx1) as isize - (h as isize - 1)).abs() <= 2);
            assert!(((ry0 + ry1) as isize - (w as isize - 1)).abs() <= 2);
            ui.window().set_size(slint::PhysicalSize::new(w, h));
            key(&ui, Key::PageDown);
            key(&ui, Key::PageDown);
            key(&ui, Key::PageDown);
            until(|| {
                c.borrow()
                    .reader
                    .as_ref()
                    .is_some_and(|r| r.idx == 1 && r.all_pages_valid && r.live.contains(&0))
            });
            key(&ui, Key::PageUp);
            until(|| {
                c.borrow()
                    .reader
                    .as_ref()
                    .is_some_and(|r| r.idx == 0 && r.all_pages_valid && r.live.contains(&5))
            });
            assert_eq!(ui.get_reader_page(), 5);
        }
        c.borrow_mut().state.reader_mode = "strip".into();
        open_reader(
            &mut c.borrow_mut(),
            &ui,
            manga.clone(),
            chapters.clone(),
            0,
            0,
        );
        until(|| {
            c.borrow()
                .reader
                .as_ref()
                .is_some_and(|r| r.all_pages_valid && r.live.contains(&0))
        });
        ui.set_reader_chrome(false);
        let (x0, x1, _, _) = frame(&ui, &win, w, h, colors[0]);
        platform::update_timers_and_animations();
        let width = ui.get_reader_strip_width();
        let visible = ui.get_reader_visible_h();
        assert!(
            width > 0. && visible > 0.,
            "zero viewport {width} {visible}"
        );
        // Independent expected coordinates: enumerate original image tops,
        // full-view screens, and the final full window touching each image bottom.
        let mut anchors: Vec<f32> = vec![0.];
        let mut start = 0.;
        let end = (ui.get_reader_viewport_h() - visible).max(0.);
        for ph in heights {
            let image_h = ph as f32 / 200. * width;
            let tail = (start + image_h - visible).max(start);
            let mut y = start;
            while y < tail {
                anchors.push(y.min(end));
                y += visible;
            }
            anchors.push(tail.min(end));
            start += image_h;
            anchors.push(start.min(end));
        }
        anchors.push(end);
        anchors.sort_by(f32::total_cmp);
        anchors.dedup_by(|a, b| (*a - *b).abs() < 0.25);
        assert!(anchors.len() > 4);
        for (&want, forward) in anchors
            .iter()
            .skip(1)
            .map(|p| (p, true))
            .chain(anchors.iter().rev().skip(1).map(|p| (p, false)))
        {
            let mut turns = [Some(if forward { 1 } else { -1 }), Some(0)].into_iter();
            drain_volume_keys(&mut c.borrow_mut(), &ui, |on| {
                assert!(on);
                turns.next().flatten()
            });
            platform::update_timers_and_animations();
            assert!(
                (-ui.get_reader_scroll_y() - want).abs() < 1.0,
                "strip {w}x{h}: wanted {want}, got {}",
                -ui.get_reader_scroll_y()
            );
            let mut edge = 0.;
            let at = heights
                .iter()
                .position(|v| {
                    edge += *v as f32 / 200. * width;
                    want + 0.5 < edge
                })
                .unwrap_or(5);
            until(|| c.borrow().reader.as_ref().unwrap().live.contains(&at));
            let (left, right, top, _) = frame(&ui, &win, w, h, colors[at]);
            assert_eq!(
                (left, right),
                (0, w as usize - 1),
                "X drift, strip stop {want}"
            );
            assert!(
                top <= 1,
                "expected page at top of viewport: {at} offset {want} top {top}"
            );
        }
        // Three taps between event-loop ticks stay in order; an OS-held repeat is
        // excluded separately at the actual Java producer.
        let mut burst = [1, 1, -1, 0].into_iter();
        drain_volume_keys(&mut c.borrow_mut(), &ui, |on| {
            assert!(on);
            burst.next()
        });
        assert!((-ui.get_reader_scroll_y() - anchors[1]).abs() < 1.);
        // Interrupt an in-flight diagonal wheel movement: the explicit seek must
        // cancel kinetic motion on both axes rather than allowing a stale target.
        ui.window().dispatch_event(WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(175., 196.),
            delta_x: -92.,
            delta_y: -41.,
        });
        platform::update_timers_and_animations();
        key(&ui, Key::PageDown);
        let snapped = -ui.get_reader_scroll_y();
        assert!(anchors.iter().any(|v| (v - snapped).abs() < 1.));
        std::thread::sleep(Duration::from_millis(365));
        platform::update_timers_and_animations();
        assert!((-ui.get_reader_scroll_y() - snapped).abs() < 1.);
        ui.set_reader_tools(true);
        assert!(!volume_capture_enabled(&c.borrow(), &ui));
        drain_volume_keys(&mut c.borrow_mut(), &ui, |on| {
            assert!(!on);
            None
        });
        ui.set_reader_tools(false);
        c.borrow_mut().background = true;
        assert!(!volume_capture_enabled(&c.borrow(), &ui));
        c.borrow_mut().background = false;
        c.borrow_mut().state.volume_keys = false;
        assert!(!volume_capture_enabled(&c.borrow(), &ui));
        c.borrow_mut().state.volume_keys = true;
        eprintln!(
            "strip {w}x{h}: {} canonical anchors, forward/back; X={x0}..{x1}",
            anchors.len()
        );
        close_reader(&mut c.borrow_mut(), &ui);
        assert!(!volume_capture_enabled(&c.borrow(), &ui));
    }
    // A long original page is split into GPU tiles. Its last band must still be
    // visible in paged mode before a single press selects the next original.
    let ch = &chapters[0];
    let path = store::data_dir()
        .join("downloads")
        .join(store::chapter_dir_name(&ch.id))
        .join("0001.img");
    let top_color = [91, 201, 57];
    let tail_color = [221, 17, 89];
    image::RgbImage::from_fn(200, 2100, |_, y| {
        image::Rgb(if y < 1800 { top_color } else { tail_color })
    })
    .save_with_format(path, image::ImageFormat::Png)
    .unwrap();
    c.borrow_mut().state.reader_mode = "paged".into();
    ui.window().set_size(slint::PhysicalSize::new(400, 700));
    open_reader(&mut c.borrow_mut(), &ui, manga.clone(), chapters, 0, 0);
    until(|| {
        c.borrow()
            .reader
            .as_ref()
            .is_some_and(|r| r.all_pages_valid && r.live.contains(&0))
    });
    ui.set_reader_chrome(false);
    assert_eq!(ui.get_reader_original_pages(), 6);
    assert_eq!(ui.get_reader_pages_count(), 7);
    for forwards in [true, true, false] {
        let expected = if forwards && ui.get_reader_ordinal() == 1 {
            2
        } else {
            1
        };
        let mut turns = [if forwards { 1 } else { -1 }, 0].into_iter();
        drain_volume_keys(&mut c.borrow_mut(), &ui, |_| turns.next());
        assert_eq!(
            ui.get_reader_ordinal(),
            expected,
            "turn by original, not tile"
        );
        if expected == 1 {
            until(|| {
                c.borrow()
                    .reader
                    .as_ref()
                    .is_some_and(|r| r.live.contains(&1) && r.live.contains(&2))
            });
            let (x0, x1, y0, y1) = frame(&ui, &win, 400, 700, top_color);
            let (xx0, xx1, yy0, yy1) = frame(&ui, &win, 400, 700, tail_color);
            assert!(((x0 + x1) as isize - 399).abs() <= 2);
            assert_eq!((x0, x1), (xx0, xx1));
            assert!(
                y0 <= 1 && yy1 >= 698 && (yy0 as isize - y1 as isize - 1).abs() <= 1,
                "whole original needs continuous pixels top..tail: {y0}..{y1} {yy0}..{yy1}"
            );
        } else {
            until(|| c.borrow().reader.as_ref().unwrap().live.contains(&3));
            frame(&ui, &win, 400, 700, colors[2]);
        }
    }
    eprintln!("single 200x2100 scan / two textures: both bands rendered as one centred page, one key to next and back");
}
