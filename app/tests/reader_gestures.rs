use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{self, Key, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, PhysicalSize};
use std::{rc::Rc, time::Duration};
slint::slint! {
    #[edition = "1.19"]
    import { ReaderPage } from "../ui/reader-page.slint";
    import { ReaderInput } from "../ui/reader-input.slint";
    export component GestureHarness inherits Window {
        forward-focus: keys; in-out property<int> index; in-out property<int> screen: 5;
        in-out property<bool> rtl; in-out property<bool> tools; in-out property<bool> strip;
        in-out property<int> advances; in-out property<int> retreats; in-out property<int> chrome;
        in-out property<int> backs; in-out property<int> scrolled;
        in property<image> image; out property<float> zoom: page.zoom; out property<length> px: page.pan-x; out property<length> py: page.pan-y;
        keys := ReaderInput { width: 100%; height: 100%; screen: root.screen; tools-open:root.tools; rtl:root.rtl; strip:root.strip;
            back-request => { root.backs += 1; } next-page=>{root.advances+=1;} previous-page=>{root.retreats+=1;}
            scroll-step(down)=>{root.scrolled += down ? 1 : -1;}
            page := ReaderPage {width:100%;height:100%;page-image:root.image;page-index:root.index;right-to-left:root.rtl;
                next-page=>{root.advances+=1;} previous-page=>{root.retreats+=1;} toggle-chrome=>{root.chrome+=1;}
            }
        }
    }
}
struct TestPlatform(Rc<MinimalSoftwareWindow>);
impl platform::Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}
fn tick() {
    platform::update_timers_and_animations();
}
fn pointer(ui: &GestureHarness, phase: u8, x: f32, y: f32) {
    let p = LogicalPosition::new(x, y);
    let b = PointerEventButton::Left;
    ui.window().dispatch_event(match phase {
        0 => WindowEvent::PointerPressed {
            position: p,
            button: b,
        },
        1 => WindowEvent::PointerMoved { position: p },
        _ => WindowEvent::PointerReleased {
            position: p,
            button: b,
        },
    });
    tick()
}
fn tap(ui: &GestureHarness, x: f32, y: f32) {
    pointer(ui, 0, x, y);
    pointer(ui, 2, x, y)
}
fn finger(ui: &GestureHarness, id: i32, x: f32, y: f32, phase: i_slint_core::input::TouchPhase) {
    ui.window().dispatch_event(WindowEvent::internal(
        slint::platform::InternalEvent::Touch {
            id,
            position: i_slint_core::lengths::LogicalPoint::new(x, y),
            phase,
            event_time: None,
            history: Default::default(),
        },
    ));
    tick();
}
fn wait_tap() {
    std::thread::sleep(Duration::from_millis(330));
    tick()
}
fn key(ui: &GestureHarness, k: Key) {
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: k.into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: k.into() });
    tick()
}
#[test]
fn paged_reader_gestures_and_keys() {
    let win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(TestPlatform(win.clone()))).unwrap();
    let ui = GestureHarness::new().unwrap();
    ui.set_image(slint::Image::from_rgb8(slint::SharedPixelBuffer::<
        slint::Rgb8Pixel,
    >::new(80, 100)));
    ui.show().unwrap();
    win.set_size(PhysicalSize::new(400, 500));
    tick();
    tap(&ui, 370., 250.);
    wait_tap();
    assert_eq!(ui.get_advances(), 1, "right edge");
    tap(&ui, 65., 220.);
    tap(&ui, 65., 220.);
    wait_tap();
    assert!((ui.get_zoom() - 2.2).abs() < 0.01, "double tap zoom");
    assert_eq!(ui.get_retreats(), 0, "no first tap leak");
    pointer(&ui, 0, 200., 200.);
    pointer(&ui, 1, 1., 1.);
    pointer(&ui, 2, 1., 1.);
    assert!(ui.get_px() < 0. && ui.get_py() < 0., "pan");
    assert_eq!(ui.get_advances(), 1);
    win.set_size(PhysicalSize::new(550, 250));
    tick();
    assert!(ui.get_px().abs() < 1., "letterbox axis clamped on resize");
    ui.set_index(1);
    tick();
    assert_eq!(ui.get_zoom(), 1.);
    assert_eq!(ui.get_py(), 0.);
    win.set_size(PhysicalSize::new(400, 500));
    tick();
    pointer(&ui, 0, 300., 180.);
    pointer(&ui, 1, 180., 181.);
    pointer(&ui, 2, 100., 182.);
    assert_eq!(ui.get_advances(), 2, "swipe forward");
    ui.set_rtl(true);
    pointer(&ui, 0, 90., 180.);
    pointer(&ui, 1, 165., 180.);
    pointer(&ui, 2, 300., 180.);
    assert_eq!(ui.get_advances(), 3, "RTL swipe");
    use i_slint_core::input::TouchPhase::{Cancelled, Ended, Moved, Started};
    finger(&ui, 10, 140., 250., Started);
    finger(&ui, 20, 260., 250., Started);
    finger(&ui, 20, 280., 250., Moved);
    finger(&ui, 10, 85., 250., Moved);
    finger(&ui, 20, 335., 250., Moved);
    assert!(
        ui.get_zoom() > 1.4 && ui.get_zoom() <= 4.,
        "genuine two-contact Slint pinch: {}",
        ui.get_zoom()
    );
    finger(&ui, 20, 335., 250., Ended);
    finger(&ui, 10, 85., 250., Ended);
    wait_tap();
    assert_eq!(
        (ui.get_advances(), ui.get_retreats()),
        (3, 0),
        "pinch must not turn a page"
    );
    ui.set_index(2);
    tick();
    assert_eq!(ui.get_zoom(), 1.);
    // Close initial contacts, then spread to more than four times their distance.
    finger(&ui, 7, 190., 250., Started);
    finger(&ui, 9, 210., 250., Started);
    finger(&ui, 9, 235., 250., Moved);
    finger(&ui, 7, 10., 250., Moved);
    finger(&ui, 9, 390., 250., Moved);
    assert!(
        (ui.get_zoom() - 4.).abs() < 0.01,
        "hard memory-bounded 4x presentation limit"
    );
    finger(&ui, 7, 10., 250., Cancelled);
    finger(&ui, 9, 390., 250., Cancelled);
    wait_tap();
    assert_eq!(ui.get_advances(), 3, "cancel interrupts page turn");
    ui.set_index(3);
    tick();
    // A delayed edge tap belongs to one page and never navigates the next.
    tap(&ui, 30., 250.);
    ui.set_index(4);
    tick();
    wait_tap();
    assert_eq!(ui.get_advances(), 3, "stale page tap");
    key(&ui, Key::LeftArrow);
    assert_eq!(ui.get_advances(), 4, "RTL keyboard");
    key(&ui, Key::PageUp);
    assert_eq!(ui.get_retreats(), 1);
    ui.set_tools(true);
    key(&ui, Key::RightArrow);
    assert_eq!(ui.get_retreats(), 1, "tools do not turn page");
    key(&ui, Key::Back);
    assert_eq!(ui.get_backs(), 1);
    ui.set_tools(false);
    ui.set_strip(true);
    key(&ui, Key::PageDown);
    assert_eq!(ui.get_scrolled(), 1);
    ui.set_screen(0);
    key(&ui, Key::Back);
    assert_eq!(ui.get_backs(), 1, "root Back not swallowed");
    ui.hide().unwrap();
}
