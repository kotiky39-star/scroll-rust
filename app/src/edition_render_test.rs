//! Run this case in a fresh process so Scroll's private store is never shared
//! with another UI test. Optional supplied pages must be local, nonprivate PNGs.
use super::*;
struct Window(Rc<MinimalSoftwareWindow>);
impl Platform for Window {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}
#[test]
#[ignore = "exclusive private store: run standalone as documented"]
fn render_local_library_and_reader() {
    let win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Window(win.clone()))).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    store::set_data_dir(tmp.path().join("store"));
    let names = ["Линия горизонта", "Ботанический лист", "Атлас ночного неба"];
    let pages = std::env::var_os("SCROLL_EXAMPLE_PAGES")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            for (i, name) in names.iter().enumerate() {
                let img = image::RgbImage::from_fn(160, 245, |x, y| {
                    let v = ((x / 8 + y / 8 + i as u32 * 7) % 29) as u8;
                    image::Rgb([57 + v * 2, 72 + v, 95 + v])
                });
                img.save(tmp.path().join(format!("{name}.png"))).unwrap();
            }
            tmp.path().to_owned()
        });
    let out = std::env::var_os("SCROLL_CAPTURE_OUT").map(std::path::PathBuf::from);
    if let Some(ref out) = out {
        std::fs::create_dir_all(out).unwrap();
    }
    let (ui, core, _timer) = prepare_ui(None);
    ui.window().set_size(slint::PhysicalSize::new(400, 800));
    ui.show().unwrap();
    let capture = |name: &str, width: u32, height: u32| {
        ui.window()
            .set_size(slint::PhysicalSize::new(width, height));
        for _ in 0..8 {
            platform::update_timers_and_animations();
            std::thread::sleep(Duration::from_millis(15));
        }
        ui.window().request_redraw();
        let mut pixels = vec![slint::Rgb8Pixel::default(); (width * height) as usize];
        assert!(win.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, width as usize);
        }));
        assert!(pixels.iter().any(|p| p != &pixels[0]));
        if let Some(ref out) = out {
            let buf: Vec<u8> = pixels.into_iter().flat_map(|p| [p.r, p.g, p.b]).collect();
            image::save_buffer(
                out.join(format!("{name}.png")),
                &buf,
                width,
                height,
                image::ColorType::Rgb8,
            )
            .unwrap();
        }
    };
    for name in names {
        ui.invoke_nav(2);
        ui.invoke_import_path(
            pages
                .join(format!("{name}.png"))
                .to_string_lossy()
                .as_ref()
                .into(),
        );
        until(|| ui.get_screen() == 4 && ui.get_detail_title().as_str() == name);
        assert!(ui.get_import_status().contains("Добавлено"));
        if !ui.get_detail_in_library() { ui.invoke_detail_toggle_library(); }
        assert!(ui.get_detail_in_library());
    }
    ui.invoke_nav(2);
    ui.invoke_library_offline_filter(true);
    assert_eq!(ui.get_library_items().row_count(), 3);
    let local_bytes: u64 = names.iter().map(|name|
        std::fs::metadata(pages.join(format!("{name}.png"))).unwrap().len()).sum();
    assert!(local_bytes > 0);
    assert!(ui.get_library_status().contains(&local_size_label(local_bytes)));
    capture("Scroll-Library", 400, 800);
    capture("Scroll-Library-320", 320, 640);
    capture("Scroll-Library-landscape", 720, 360);
    ui.invoke_library_offline_filter(false);
    capture("Scroll-Shelf", 400, 800);
    let index = core
        .borrow()
        .library_items
        .iter()
        .position(|v| v.title == names[2])
        .unwrap();
    ui.invoke_open_item(2, index as i32);
    ui.invoke_detail_read();
    until(|| {
        core.borrow()
            .reader
            .as_ref()
            .is_some_and(|r| r.live.contains(&0))
    });
    assert_eq!(ui.get_screen(), 5);
    capture("Scroll-Reader", 400, 800);
    capture("Scroll-Reader-landscape", 640, 360);
}
