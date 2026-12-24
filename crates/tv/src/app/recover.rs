//! Holding Back brings back a picture every screen takes, for when nothing can be seen.

use std::time::Duration;

use fliks_system::input::Action;
use fliks_system::remotes::DeviceId;
use slint::TimerMode;

use super::App;

const HOLD: Duration = Duration::from_secs(10);

/// A button of one remote.
pub type Button = (DeviceId, u16);

/// What an event does to the wait for a held Back.
#[derive(Debug, PartialEq)]
enum Wait {
    Start,
    Stop,
    Leave,
}

/// A remote that never says a button is held releases it at once, so it cannot fire by accident.
fn wait(held: Option<Button>, button: Button, back: bool, action: Action) -> Wait {
    match action {
        Action::Press if back => Wait::Start,
        Action::Release if held == Some(button) => Wait::Stop,
        _ => Wait::Leave,
    }
}

impl App {
    /// Sees every button, whatever the screen shows or does with it.
    pub(super) fn hold_back(&mut self, button: Button, back: bool, action: Action) {
        let (held, timer) = &mut self.back_held;
        match wait(*held, button, back, action) {
            Wait::Start => {
                *held = Some(button);
                timer.start(TimerMode::SingleShot, HOLD, || super::with(App::recover_picture));
            }
            Wait::Stop => {
                *held = None;
                timer.stop();
            }
            Wait::Leave => {}
        }
    }

    /// Forgets what was kept for this TV; no other TV's choice is touched.
    fn recover_picture(&mut self) {
        let Some(screen) = self.cx.screen.clone() else { return };
        // A trial ends first: its page puts the old choice back, which is forgotten next.
        screen.revert();
        self.update();
        let tv = screen.tv();
        let safe = screen.recover();
        let settings = &mut self.cx.prefs.settings;
        // Kept on a screen where automatic would bring back what could not be seen.
        settings.resolution = safe.or(settings.resolution.filter(|c| Some(c.0) != tv));
        settings.hdr = settings.hdr.filter(|&hdr| Some(hdr) != tv);
        self.cx.save_prefs();
        self.update();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_back_held_down_counts() {
        let remote = DeviceId { vendor: 1, product: 2 };
        let (back, other) = ((remote, 158), (remote, 28));
        assert_eq!(wait(None, back, true, Action::Press), Wait::Start);
        assert_eq!(wait(Some(back), back, true, Action::Repeat), Wait::Leave);
        assert_eq!(wait(Some(back), other, false, Action::Release), Wait::Leave);
        assert_eq!(wait(Some(back), back, true, Action::Release), Wait::Stop);
        assert_eq!(wait(None, other, false, Action::Press), Wait::Leave);
    }
}
