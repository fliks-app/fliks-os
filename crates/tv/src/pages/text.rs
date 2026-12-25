//! A long text shown a screenful at a time: the licences, the problem report, what leaves the home.

use std::rc::Rc;
use std::time::Duration;

use fliks_core::api::Error;
use fliks_core::boxes::fitted;
use fliks_core::focus::Key;
use fliks_core::redact;
use fliks_system::health::Card;
use fliks_system::updates::{Outcome, Update, Why};
use fliks_system::{device, health};
use slint::{ComponentHandle, SharedString, VecModel};

use super::{Cmd, Cx, Page};
use crate::draw::sync;
use crate::system::System;
use crate::{AppWindow, Note, Screen, TextData, Title};

const LICENCES: &str = "/usr/share/fliks/licenses.txt";
/// Lines on screen, and characters on a line.
const SHOWN: usize = 24;
const WIDE: usize = 120;

#[derive(Clone, Copy, Default, PartialEq)]
enum Send {
    #[default]
    Not,
    Offered,
    Sending,
    Sent,
}

pub struct TextPage {
    title: Title,
    lines: Option<Vec<String>>,
    top: usize,
    /// The report's button: none, to send, or sent.
    send: Send,
    /// The report as it will be sent, which is the text shown.
    report: Option<String>,
    note: Note,
    shown: Rc<VecModel<SharedString>>,
}

/// The report as it leaves the box: what names the home or what is watched is taken out.
fn leaving(sys: &dyn System, report: &[String]) -> String {
    // In range or saved.
    let networks = sys.nearby().unwrap_or_default().into_iter().map(|n| String::from_utf8_lossy(&n.ssid).into_owned());
    let shares = sys.shares().into_iter().flat_map(|s| [s.name, s.path, s.host]);
    let devices = sys.bluetooth().map(|s| s.devices).unwrap_or_default().into_iter().map(|d| d.name);
    let disks = sys.disks().into_iter().flat_map(|d| [d.name, d.label]);
    let names: Vec<String> = networks.chain(shares).chain(devices).chain(disks).collect();
    fitted(&report.iter().map(|l| redact::line(l, &names)).collect::<Vec<_>>().join("\n"))
}

/// The address of the server, as the button names it.
fn named(server: &str) -> &str {
    server.split_once("://").map_or(server, |(_, host)| host).trim_end_matches('/')
}

/// Cuts long lines, so that only what is on screen reaches the interface.
fn wrap(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for line in text.lines() {
        let chars: Vec<char> = line.chars().collect();
        lines.extend(chars.chunks(WIDE).map(|c| c.iter().collect()));
        if chars.is_empty() {
            lines.push(String::new());
        }
    }
    lines
}

fn since(french: bool, up: Duration) -> String {
    let (days, hours, minutes) = (up.as_secs() / 86400, up.as_secs() / 3600 % 24, up.as_secs() / 60 % 60);
    match (days, hours) {
        (0, 0) => format!("{minutes} min"),
        (0, _) => format!("{hours} h {minutes} min"),
        _ => format!("{days} {} {hours} h", if french { "j" } else { "d" }),
    }
}

fn ended(french: bool, clean: bool) -> &'static str {
    match (french, clean) {
        (true, true) => "arrêt demandé",
        (true, false) => "coupure ou blocage",
        (false, true) => "stopped on request",
        (false, false) => "cut off or frozen",
    }
}

fn outcome(french: bool, outcome: Outcome) -> String {
    let (word, why) = match outcome {
        Outcome::Installed => (["installed", "installée"], None),
        Outcome::Failed => (["failed", "échouée"], None),
        Outcome::Returned(why) => (["undone", "annulée"], why),
    };
    let why = why.map(|why| match why {
        Why::App => ["the app did not start", "l'app n'a pas démarré"],
        Why::Storage => ["memory card", "carte mémoire"],
        Why::Network => ["no network", "pas de réseau"],
        Why::Source => ["update site out of reach", "site de mise à jour injoignable"],
        Why::Server => ["the box's server did not start", "le serveur de la box n'a pas démarré"],
    });
    let language = usize::from(french);
    why.map_or_else(|| word[language].into(), |why| format!("{} ({})", word[language], why[language]))
}

/// What the box is and what happened to it, ahead of its log.
fn header(french: bool, device: &str, update: &Update, card: Card, up: Option<Duration>, previous: Option<bool>) -> Vec<String> {
    let say = |en: &str, fr: &str| if french { fr.to_string() } else { en.to_string() };
    let colon = say(":", " :");
    let mut lines = vec![device.to_string()];
    let (system, app) = (say("System", "Système"), say("app", "application"));
    lines.push(format!("{system} {} · {app} {}", update.installed, env!("CARGO_PKG_VERSION")));
    lines.extend(up.map(|up| format!("{} {}", say("On for", "Allumée depuis"), since(french, up))));
    lines.extend(previous.map(|clean| format!("{}{colon} {}", say("Previous start", "Démarrage précédent"), ended(french, clean))));
    if let Some(tried) = &update.tried {
        let label = say("Last update", "Dernière mise à jour");
        lines.push(format!("{label}{colon} {}, {}", tried.version, outcome(french, tried.outcome)));
    }
    let state = match card {
        Card::Ok => None,
        Card::Worn => Some(say("worn", "usée")),
        Card::ReadOnly => Some(say("read-only", "en lecture seule")),
    };
    lines.extend(state.map(|state| format!("{}{colon} {state}", say("Memory card", "Carte mémoire"))));
    lines
}

/// The problem report: what matters after a restart first, this start's log last.
fn report(french: bool, sys: &dyn System) -> Vec<String> {
    let product = device::product().unwrap_or_else(|| sys.product().into());
    let device = device::model().map_or(product.clone(), |model| format!("{product} ({model})"));
    let update = sys.updates().read();
    let earlier = health::earlier_starts();
    let mut lines = header(french, &device, &update, health::card(), health::uptime(), earlier.last().map(|s| s.clean));
    let mut section = |title: &str, of: &[String]| {
        if !of.is_empty() {
            lines.push(String::new());
            lines.push(format!("— {title} —"));
            lines.extend_from_slice(of);
        }
    };
    let say = |en: &'static str, fr: &'static str| if french { fr } else { en };
    for start in &earlier {
        let title = format!("{}, {}", say("Earlier start", "Démarrage d'avant"), ended(french, start.clean));
        section(&title, &start.lines);
    }
    if update.went_back().is_some() {
        section(say("Update undone", "Mise à jour annulée"), &health::went_back_log());
    }
    section(say("This start", "Ce démarrage"), &sys.log());
    lines
}

/// Every address the box calls by itself: a new one is added here.
fn leaves(french: bool) -> &'static str {
    if french {
        "L'heure : ptbtime1.ptb.de (Allemagne) et ntp.netnod.se (Suède).
Nécessaire aux connexions sécurisées, sans réglage pour le couper.

Les mises à jour : os.fliks.media, puis GitHub pour les télécharger.
Vérifiées toutes les 6 heures environ, même avec les mises à jour automatiques coupées.
La demande indique le modèle de la box, et stable ou bêta.

Les pages de connexion d'hôtel : nmcheck.gnome.org.
À l'installation, et quand une page ne charge pas en Wi-Fi.

Votre serveur Fliks : ce que vous lisez, pour le diffuser et le reprendre,
l'état de la box, et un rapport de problème quand vous l'envoyez.
Une box qui héberge le serveur appelle aussi les services d'affiches, de résumés,
de paroles et de sous-titres, et ceux des notifications.

Chaque adresse appelée voit l'adresse Internet de chez vous.
Sans serveur hébergé, la box n'en appelle pas d'autre d'elle-même."
    } else {
        "The time: ptbtime1.ptb.de (Germany) and ntp.netnod.se (Sweden).
Needed for secure connections, with no setting to turn it off.

Updates: os.fliks.media, then GitHub to download them.
Asked about every 6 hours, even with automatic updates off.
The request names the box's model, and stable or beta.

Hotel sign-in pages: nmcheck.gnome.org.
During setup, and when a page does not load on Wi-Fi.

Your Fliks server: what you play, to stream and resume it,
the box's health, and a problem report when you send it.
A box that hosts the server also calls the services for posters, summaries,
lyrics and subtitles, and those of the notifications.

Each address called sees your home's Internet address.
With no server hosted, the box calls no other one by itself."
    }
}

fn scrolled(top: usize, key: Key, lines: usize) -> usize {
    let to = match key {
        Key::Up => top.saturating_sub(4),
        Key::Down => top + 4,
        Key::Left | Key::Rewind => top.saturating_sub(SHOWN),
        Key::Right | Key::Forward => top + SHOWN,
        _ => top,
    };
    to.min(lines.saturating_sub(SHOWN))
}

impl TextPage {
    fn new(title: Title) -> Self {
        Self { title, lines: None, top: 0, send: Send::Not, report: None, note: Note::None, shown: Rc::default() }
    }

    pub fn licences() -> Self {
        Self::new(Title::Licences)
    }

    pub fn report() -> Self {
        Self::new(Title::Report)
    }

    pub fn leaves() -> Self {
        Self::new(Title::Leaves)
    }
}

impl TextPage {
    fn send(&mut self, cx: &mut Cx) {
        let Some(text) = self.report.clone() else { return };
        (self.send, self.note) = (Send::Sending, Note::PleaseWait);
        let client = cx.client.clone();
        cx.run(
            move || client.send_report(&text),
            |page: &mut Self, _, sent: Result<(), Error>| {
                (page.send, page.note) = match sent {
                    Ok(()) => (Send::Sent, Note::None),
                    // An older server: the button goes, without a word.
                    Err(Error::Status(404)) => (Send::Not, Note::None),
                    Err(Error::Status(429)) => (Send::Offered, Note::TooMany),
                    Err(_) => (Send::Offered, Note::Failed),
                };
            },
        );
    }
}

impl Page for TextPage {
    fn screen(&self) -> Screen {
        Screen::Text
    }

    fn load(&mut self, cx: &mut Cx) {
        let (title, french, sys) = (self.title, cx.prefs.french(), cx.sys.clone());
        if title == Title::Report && cx.client.takes_reports() {
            self.send = Send::Offered;
        }
        let offered = self.send == Send::Offered;
        cx.run(
            move || {
                let read = match title {
                    Title::Licences => std::fs::read_to_string(LICENCES).unwrap_or_default(),
                    Title::Leaves => leaves(french).into(),
                    _ => {
                        let report = report(french, sys.as_ref());
                        if !offered {
                            return (wrap(&report.join("\n")), None);
                        }
                        // What can be sent is shown as it leaves.
                        let text = leaving(sys.as_ref(), &report);
                        return (wrap(&text), Some(text));
                    }
                };
                (wrap(&read), None)
            },
            |page: &mut Self, _, (lines, report)| (page.lines, page.report) = (Some(lines), report),
        );
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Ok if self.send == Send::Offered => self.send(cx),
            key => self.top = scrolled(self.top, key, self.lines.as_ref().map_or(0, Vec::len)),
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let data = window.global::<TextData>();
        data.set_server(named(&cx.client.server().unwrap_or_default()).into());
        let lines = self.lines.as_deref().unwrap_or_default();
        sync(&self.shown, lines.iter().skip(self.top).take(SHOWN).map(|l| l.as_str().into()).collect());
        data.set_title(self.title);
        data.set_lines(self.shown.clone().into());
        data.set_waiting(self.lines.is_none());
        data.set_empty(self.lines.as_ref().is_some_and(Vec::is_empty));
        data.set_more(self.top + SHOWN < lines.len());
        data.set_send(match self.send {
            Send::Not => 0,
            Send::Offered | Send::Sending => 1,
            Send::Sent => 2,
        });
        data.set_note(self.note);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_starts_with_what_happened() {
        use fliks_system::updates::Tried;
        let tried = Some(Tried { version: "1.3.0".into(), outcome: Outcome::Returned(Some(Why::Network)) });
        let update = Update { installed: "1.2.0".into(), tried, ..Update::default() };
        let lines = header(true, "Fliks Box (pi4)", &update, Card::Worn, Some(Duration::from_secs(90_000)), Some(false));
        let app = env!("CARGO_PKG_VERSION");
        assert_eq!(
            lines,
            [
                "Fliks Box (pi4)".to_string(),
                format!("Système 1.2.0 · application {app}"),
                "Allumée depuis 1 j 1 h".into(),
                "Démarrage précédent : coupure ou blocage".into(),
                "Dernière mise à jour : 1.3.0, annulée (pas de réseau)".into(),
                "Carte mémoire : usée".into(),
            ]
        );
        assert_eq!(header(false, "Fliks Box", &Update::default(), Card::Ok, None, None).len(), 2);
        assert_eq!(since(false, Duration::from_secs(3900)), "1 h 5 min");
    }

    #[test]
    fn every_address_the_box_calls_is_on_the_page() {
        let time = include_str!("../../../../os/board/common/rootfs/etc/systemd/timesyncd.conf.d/fliks.conf");
        let time = time.lines().find_map(|l| l.strip_prefix("NTP=")).unwrap();
        let portal = fliks_core::portal::CHECK.split('/').nth(2).unwrap();
        let updates = fliks_core::UPDATE_SITE.split('/').nth(2).unwrap();
        for french in [true, false] {
            let page = leaves(french);
            // The downloads are where the site's manifest sends the box: GitHub, not an address of the updater.
            assert!(time.split(' ').chain([portal, updates, "GitHub"]).all(|host| page.contains(host)));
            assert!(wrap(page).len() <= SHOWN, "read without scrolling");
        }
    }

    #[test]
    fn long_texts_are_cut_and_scrolled_within_their_ends() {
        assert_eq!(wrap(&format!("a\n\n{}", "b".repeat(WIDE + 1))).len(), 4);
        assert_eq!(scrolled(0, Key::Up, 100), 0);
        assert_eq!(scrolled(0, Key::Right, 100), SHOWN);
        assert_eq!(scrolled(75, Key::Down, 100), 100 - SHOWN);
        assert_eq!(scrolled(0, Key::Down, 3), 0);
    }
}
