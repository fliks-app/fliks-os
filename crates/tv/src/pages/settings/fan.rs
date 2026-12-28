//! The pin the fan is on, and right under the one in use, a test of it.

use fliks_core::focus::Key;
use fliks_system::fan;

use crate::pages::{ChoicePage, Cmd, Cx, Page};
use crate::sheet::row;
use crate::{AppWindow, Board, Message, Row, Screen, Title};

/// No fan first, then every pin.
pub fn fans(pins: &[u8], current: Option<u8>) -> Vec<Row> {
    let none = Row { title: Title::NoFan, check: current.is_none(), ..row() };
    let pin = |&p: &u8| Row { text: format!("GPIO {p}").into(), check: current == Some(p), ..row() };
    std::iter::once(none).chain(pins.iter().map(pin)).collect()
}

/// The one drawn, from the name its device tree gives.
fn board(model: &str) -> Board {
    match model {
        m if m.starts_with("Raspberry Pi 3 Model B") => Board::Pi3,
        m if m.starts_with("Raspberry Pi 4 Model B") => Board::Pi4,
        _ => Board::Other,
    }
}

/// Answers `Cmd::Chosen` with an index in `fans`.
pub struct FanPage {
    list: ChoicePage,
    /// The row of the test; none without a fan.
    test: Option<usize>,
}

impl FanPage {
    pub fn new(pins: &[u8], current: Option<u8>, model: &str) -> Self {
        let mut rows = fans(pins, current);
        let mut places: Vec<u8> = std::iter::once(0).chain(pins.iter().map(|&p| fan::place(p))).collect();
        let used = rows.iter().position(|r| r.check).filter(|&at| at > 0);
        if let Some(at) = used {
            rows.insert(at + 1, Row { title: Title::TestFan, ..row() });
            places.insert(at + 1, places[at]);
        }
        let test = used.map(|at| at + 1);
        let mut list = ChoicePage::new(Title::Fan, rows).with_board(board(model), places);
        if let Some(at) = test {
            // In sight with the pin above it: under the focus, it would be out of the screen.
            list = list.with_focus(at);
        }
        Self { list, test }
    }

    /// The choice a row stands for; none for the test.
    fn choice(&self, at: usize) -> Option<usize> {
        match self.test {
            Some(test) if at == test => None,
            Some(test) if at > test => Some(at - 1),
            _ => Some(at),
        }
    }
}

impl Page for FanPage {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        let Some(at) = self.list.current().filter(|_| key == Key::Ok) else { return self.list.key(key, cx) };
        cx.cmds.push(match self.choice(at) {
            Some(index) => Cmd::Chosen(index),
            None if cx.sys.fan().test().is_ok() => Cmd::Toast(Message::FanTest),
            None => Cmd::ActionFailed,
        });
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        self.list.render(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_choice_is_no_fan() {
        assert!(fans(&[4, 18], None)[0].check);
        let rows = fans(&[4, 18], Some(18));
        assert!(rows[2].check && !rows[0].check && rows[2].text == "GPIO 18");
    }

    #[test]
    fn the_test_is_under_the_pin_in_use_and_moves_no_choice() {
        let choices = |current| {
            let page = FanPage::new(&[4, 18], current, "");
            (0..4).map(|at| page.choice(at)).collect::<Vec<_>>()
        };
        assert_eq!(choices(Some(4)), [Some(0), Some(1), None, Some(2)]);
        assert_eq!(choices(None)[..3], [Some(0), Some(1), Some(2)]);
        assert_eq!(FanPage::new(&[4, 18], Some(4), "").list.current(), Some(2));
    }
}
