//! The top bar.

use std::time::Duration;

use fliks_core::focus::Key;
use slint::{ComponentHandle, ModelRc, SharedString, TimerMode, VecModel};

use super::{App, with};
use crate::draw::clock;
use crate::pages::Section;
use crate::{Failure, Title, Ui};

/// The icons on the right, after the tabs.
const TOOLS: [Section; 3] = [Section::Search, Section::Settings, Section::Account];
/// How long focus rests on a tab before its page comes.
const REST: Duration = Duration::from_millis(200);

impl App {
    /// Everything the bar leads to, from left to right.
    pub(super) fn sections(&self) -> Vec<Section> {
        let libraries = self.cx.libraries.iter().map(|l| Section::Library(l.id));
        let live = self.cx.live.iter().map(|_| Section::LiveTv);
        let playing = self.cx.music.iter().map(|_| Section::Playing);
        let queue = self.has_queued().then_some(Section::Queue);
        let parties = self.cx.party.available.then_some(Section::Parties);
        std::iter::once(Section::Home).chain(libraries).chain(live).chain(playing).chain(queue).chain(parties).chain(TOOLS).collect()
    }

    /// How many of them are names on the left.
    fn tabs(&self) -> usize {
        1 + self.cx.libraries.len() + usize::from(self.cx.live.is_some())
    }

    fn position(&self, section: Section) -> Option<usize> {
        self.sections().iter().position(|&s| s == section)
    }

    /// Where the page on screen is in the bar.
    fn place(&self) -> Option<usize> {
        self.position(self.nav.root()?.page.section()?)
    }

    pub(super) fn open_bar(&mut self) {
        self.bar = self.place().map(|at| self.sections()[at]);
    }

    pub(super) fn bar_key(&mut self, focus: Section, key: Key) {
        let sections = self.sections();
        let (count, tabs) = (sections.len(), self.tabs());
        // A library or a music that is gone leaves the focus on Home.
        let at = self.position(focus).unwrap_or(0);
        match key {
            Key::Left | Key::Right => {
                let to = if key == Key::Left { (at + count - 1) % count } else { (at + 1) % count };
                // A held arrow stops at the ends.
                if self.cx.running && at.abs_diff(to) > 1 {
                    return;
                }
                self.bar = Some(sections[to]);
                if to < tabs {
                    self.tab_timer.start(TimerMode::SingleShot, REST, || with(App::follow_tab));
                } else if at < tabs {
                    self.tab_timer.stop();
                    self.section(sections[at]);
                }
            }
            Key::Down | Key::Menu | Key::Ok if at < tabs => {
                self.bar = None;
                self.tab_timer.stop();
                self.section(sections[at]);
            }
            Key::Ok | Key::Down if sections[at] == Section::Playing => self.show_playing(),
            Key::Ok | Key::Down if sections[at] == Section::Queue => self.open_queue(None),
            // Who goes down from the account wants the page, not "Who is watching?".
            Key::Down if sections[at] == Section::Account => self.bar = None,
            // Down opens what it points at, as on a tab.
            Key::Ok | Key::Down => {
                self.bar = None;
                self.section(sections[at]);
            }
            Key::Menu => self.bar = None,
            Key::Back if self.place() == Some(0) && at == 0 => self.bar = None,
            Key::Back => {
                self.bar = Some(Section::Home);
                self.section(Section::Home);
            }
            _ => {}
        }
    }

    fn follow_tab(&mut self) {
        if let Some(section) = self.bar.filter(|s| !matches!(s, Section::Playing | Section::Parties) && !TOOLS.contains(s)) {
            self.section(section);
        }
    }

    pub(super) fn show_bar(&self, ui: &Ui) {
        let place = self.place();
        let top = self.nav.top().filter(|e| place.is_some() && e.page.section().is_some());
        ui.set_bar_shown(top.is_some_and(|e| self.bar.is_some() || e.failure != Failure::None || e.page.at_top()));
        ui.set_account(self.cx.client.user().map(|u| u.name).unwrap_or_default().into());
        let names = std::iter::once("").chain(self.cx.libraries.iter().map(|l| l.name.as_str()));
        let live = self.cx.live.as_ref().map(|_| SharedString::from(self.cx.title_text(Title::LiveTv)));
        let tabs: Vec<SharedString> = names.map(SharedString::from).chain(live).collect();
        let count = tabs.len();
        // Rebuilt only when the libraries change: the tabs keep living.
        if !slint::Model::iter(&ui.get_tabs()).eq(tabs.iter().cloned()) {
            ui.set_tabs(ModelRc::new(VecModel::from(tabs)));
        }
        let playing = usize::from(self.cx.music.is_some());
        let queued = self.has_queued();
        ui.set_queue_button(queued);
        ui.set_queue_focus(self.bar == Some(Section::Queue));
        let parties = self.cx.party.available;
        ui.set_party_button(parties);
        ui.set_party_here(place == self.position(Section::Parties) && place.is_some());
        ui.set_party_focus(self.bar == Some(Section::Parties));
        let split = |at: Option<usize>| {
            let tab = at.filter(|&at| at < count).map_or(-1, |at| at as i32);
            let tool =
                at.and_then(|at| at.checked_sub(count + playing + usize::from(queued) + usize::from(parties))).map_or(-1, |at| at as i32);
            (tab, tool)
        };
        let (tab, tool) = split(place);
        ui.set_tab(tab);
        ui.set_tool(tool);
        let (tab, tool) = split(self.bar.map(|s| self.position(s).unwrap_or(0)));
        ui.set_tab_focus(tab);
        ui.set_tool_focus(tool);
    }

    pub(super) fn start_clock(&mut self) {
        let window = self.cx.window.clone();
        let tell = move || {
            if let Some(window) = window.upgrade() {
                window.global::<Ui>().set_clock(clock(0.0).into());
            }
        };
        tell();
        self.clock.start(TimerMode::Repeated, Duration::from_secs(2), tell);
    }
}
