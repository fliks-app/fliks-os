//! A fading element is drawn into a layer as large as its bounds: they must hold what sticks out.

use std::rc::Rc;

use i_slint_core::item_rendering::item_children_bounding_rect;
use i_slint_core::item_tree::ItemRc;
use i_slint_core::window::WindowInner;
use slint::ComponentHandle;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};

slint::slint! {
    #[edition = "1.19"]
    export component Probe inherits Window {
        // A focused card: moved to its place, then scaled about its middle.
        Rectangle {
            x: 100px; y: 200px; width: 100px; height: 100px;
            Rectangle { background: red; transform-scale: 1.5; }
        }
    }
}

struct Headless(Rc<MinimalSoftwareWindow>);

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

/// A window nothing shows, for the tests of this thread.
pub fn headless() -> Rc<MinimalSoftwareWindow> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
    window
}

#[test]
fn a_scaled_card_is_whole_in_its_layer() {
    headless();
    let probe = Probe::new().unwrap();
    probe.show().unwrap();
    let inner = WindowInner::from_pub(probe.window());
    let bounds = item_children_bounding_rect(&ItemRc::new_root(inner.component()), &inner.window_adapter());
    // `vendor/slint-core.patches` makes it so.
    assert_eq!((bounds.min_x(), bounds.min_y(), bounds.max_x(), bounds.max_y()), (75.0, 175.0, 225.0, 325.0));
}
