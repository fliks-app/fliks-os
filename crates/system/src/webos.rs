//! The apps of an LG TV: opened over the home network, with the box's remote sent along.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use fliks_core::focus::Key;
use fliks_files::mac_of;
use serde_json::{Value, json};
use tungstenite::Message;

use crate::tvs::{ACCEPT, ANSWER, Card, Line, Order, Problem, Relay, Result, STEADY, Screen, Tv, TvApp, Watched, dial, get, late, wire};

const PORT: u16 = 3001;
/// The one of the TVs of before 2018.
const PLAIN_PORT: u16 = 3000;
pub(crate) const SERVICE: &str = "urn:lge-com:service:webos-second-screen:1";
const HDMI: &str = "com.webos.app.hdmi";
const LG_HOME: &str = "com.webos.app.home";
/// An app takes this long at most to close after the button that quits it.
const QUITTING: Duration = Duration::from_secs(8);
/// What stays on screen this long is there to stay.
const SETTLED: Duration = Duration::from_secs(2);

/// The one who answered the search, by its name.
pub(crate) fn known(ip: Ipv4Addr, card: Card) -> Tv {
    let told = dial(ip, card.port).ok().and_then(|mut s| get(&mut s, ip, &card.path));
    let name = told.map(|c| name(&String::from_utf8_lossy(&c))).unwrap_or_default();
    let name = if name.is_empty() { "LG".into() } else { name };
    Tv { id: card.id, name, address: ip.to_string(), ..Tv::default() }
}

/// The port it was paired on: the key never goes out another way.
fn port(tv: &Tv) -> u16 {
    if tv.plain { PLAIN_PORT } else { PORT }
}

fn name(card: &str) -> String {
    let name = card.split_once("<friendlyName>").and_then(|(_, rest)| rest.split_once("</")).map_or("", |(name, _)| name);
    let name = name.replace("&amp;", "&");
    name.trim().strip_prefix("[LG] webOS TV ").map_or(name.trim().into(), |model| format!("LG {model}"))
}

/// The picture of an app, as the TV has it.
pub fn icon(tv: &Tv, app: &TvApp) -> Option<Vec<u8>> {
    let (scheme, rest) = app.icon.split_once("://")?;
    // Asked from the TV itself, whatever address it gives.
    let path = format!("/{}", rest.split_once('/')?.1);
    let port = if scheme == "https" { PORT } else { PLAIN_PORT };
    let ip = tv.ip().ok()?;
    let (mut stream, _) = wire(ip, port, port == PORT).ok()?;
    get(stream.as_mut(), ip, &path).filter(|_| path.chars().all(|c| c.is_ascii_graphic()))
}

struct Session {
    line: Line,
    last: u32,
}

impl Session {
    fn connect(ip: Ipv4Addr, port: u16) -> Result<Self> {
        let (stream, raw) = wire(ip, port, port == PORT)?;
        let scheme = if port == PLAIN_PORT { "ws" } else { "wss" };
        Ok(Self { line: Line::shake(stream, raw, &format!("{scheme}://{ip}:{port}/"))?, last: 0 })
    }

    /// Pairs on the port that answers, and remembers which.
    fn pair_while(tv: &mut Tv, wanted: &dyn Fn() -> bool) -> Result<Self> {
        let ip = tv.ip()?;
        let (mut session, plain) = match Self::connect(ip, PORT) {
            Ok(session) => (session, false),
            Err(_) => (Self::connect(ip, PLAIN_PORT)?, true),
        };
        (tv.plain, tv.mac) = (plain, mac_of(ip).unwrap_or_default());
        tv.key = session.register(&tv.key, wanted)?;
        Ok(session)
    }

    /// Signs in with the key of `tv`, on the port it was paired on and to that TV only.
    fn open(tv: &mut Tv) -> Result<Self> {
        Self::open_on(tv, port(tv))
    }

    fn open_on(tv: &mut Tv, port: u16) -> Result<Self> {
        let ip = tv.ip()?;
        let mut session = Self::connect(ip, port)?;
        tv.check()?;
        tv.key = session.register(&tv.key, &|| true)?;
        Ok(session)
    }

    fn register(&mut self, key: &str, wanted: &dyn Fn() -> bool) -> Result<String> {
        let permissions =
            ["LAUNCH", "CONTROL_AUDIO", "CONTROL_POWER", "CONTROL_MOUSE_AND_KEYBOARD", "READ_INSTALLED_APPS", "READ_RUNNING_APPS"];
        let mut payload = json!({
            "forcePairing": false,
            "pairingType": "PROMPT",
            "manifest": { "manifestVersion": 1, "appVersion": "1.0", "permissions": permissions },
        });
        if !key.is_empty() {
            payload["client-key"] = key.into();
        }
        self.line.send(&json!({ "type": "register", "id": "register", "payload": payload }))?;
        let mut asked: Option<Instant> = None;
        loop {
            let said = match self.line.next()? {
                Some(said) => said,
                None if asked.is_some_and(|at| at.elapsed() < ACCEPT) && wanted() => continue,
                None => return Err(if asked.is_some() { Problem::Refused } else { Problem::Unreachable }),
            };
            match said["type"].as_str() {
                Some("registered") => return Ok(said["payload"]["client-key"].as_str().unwrap_or(key).into()),
                Some("error") => return Err(Problem::Refused),
                // Someone who only opens an app must not find a question on the TV.
                _ if !key.is_empty() => return Err(Problem::Refused),
                _ => {
                    asked = Some(Instant::now());
                    let _ = self.line.raw.set_read_timeout(Some(Duration::from_secs(1)));
                }
            }
        }
    }

    fn read(&mut self) -> Result<Value> {
        self.line.next()?.ok_or(Problem::Unreachable)
    }

    fn ask(&mut self, kind: &str, uri: &str, payload: Value) -> Result<Value> {
        self.last += 1;
        let id = self.last.to_string();
        self.line.send(&json!({ "type": kind, "id": id, "uri": format!("ssap://{uri}"), "payload": payload }))?;
        loop {
            let mut said = self.read()?;
            if said["id"] == id.as_str() {
                let done = said["type"] != "error" && said["payload"]["returnValue"] != false;
                return if done { Ok(said["payload"].take()) } else { Err(Problem::Failed) };
            }
        }
    }

    fn request(&mut self, uri: &str, payload: Value) -> Result<Value> {
        self.ask("request", uri, payload)
    }

    fn launch(&mut self, app: &str) -> Result<()> {
        self.request("system.launcher/launch", json!({ "id": app })).map(drop)
    }

    /// `launch`, for who reads the answers itself.
    fn show(&mut self, app: &str) {
        if !app.is_empty() {
            let _ = self
                .line
                .send(&json!({ "type": "request", "id": "show", "uri": "ssap://system.launcher/launch", "payload": { "id": app } }));
        }
    }

    /// The remote's own connection.
    fn buttons(&mut self) -> Result<Line> {
        let said = self.request("com.webos.service.networkinput/getPointerInputSocket", json!({}))?;
        let url = said["socketPath"].as_str().ok_or(Problem::Failed)?;
        let (scheme, rest) = url.split_once("://").ok_or(Problem::Failed)?;
        let path = rest.split_once('/').map_or("", |(_, path)| path);
        let Ok(SocketAddr::V4(tv)) = self.line.raw.peer_addr() else { return Err(Problem::Unreachable) };
        let tv_port = tv.port();
        // Never from the secure connection to a plain one, whatever the TV names.
        let (port, scheme) = if tv_port == PORT { (PORT, "wss") } else { (tv_port, scheme) };
        let (stream, raw) = wire(*tv.ip(), port, port == PORT)?;
        Line::shake(stream, raw, &format!("{scheme}://{}:{port}/{path}", tv.ip()))
    }
}

/// Asks to be let in: someone accepts it on the TV, within a minute and while it is `wanted`.
pub fn pair(tv: &Tv, wanted: &dyn Fn() -> bool) -> Result<(Tv, Vec<TvApp>)> {
    let mut tv = Tv { key: String::new(), ..tv.clone() };
    let mut session = Session::pair_while(&mut tv, wanted)?;
    let _ = session.line.raw.set_read_timeout(Some(ANSWER));
    Ok((tv, list(&mut session)?))
}

/// Its apps, and the TV as it now is.
pub fn apps(tv: &Tv) -> Result<(Tv, Vec<TvApp>)> {
    let mut tv = tv.clone();
    let mut session = tv.reach(Session::open)?;
    Ok((tv, list(&mut session)?))
}

fn list(session: &mut Session) -> Result<Vec<TvApp>> {
    Ok(installed(&session.request("com.webos.applicationManager/listLaunchPoints", json!({}))?))
}

/// The TV's own tools are left out, but not its free channels.
fn installed(said: &Value) -> Vec<TvApp> {
    let text = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
    let points = said["launchPoints"].as_array().map(Vec::as_slice).unwrap_or_default();
    let kept = points.iter().filter(|p| p["systemApp"] != true || p["id"] == "com.webos.app.lgchannels");
    let app = |p: &Value| {
        let color = [text(p, "iconColor"), text(p, "bgColor")].into_iter().find(|c| !c.is_empty()).unwrap_or_default();
        let icon = [text(p, "largeIcon"), text(p, "icon")].into_iter().find(|i| i.contains("://")).unwrap_or_default();
        TvApp { id: text(p, "id"), title: text(p, "title"), color, icon, ..TvApp::default() }
    };
    kept.map(app).filter(|a| !a.id.is_empty() && !a.title.is_empty()).collect()
}

/// Opens an app; `ended` runs once it is no longer driven.
pub fn open(tv: &Tv, app: &str, ended: impl FnOnce() + Send + 'static) -> Result<Relay> {
    let mut tv = tv.clone();
    let mut session = tv.reach(Session::open)?;
    let before = session.request("com.webos.applicationManager/getForegroundAppInfo", json!({}))?;
    let home = before["appId"].as_str().filter(|id| id.starts_with(HDMI)).unwrap_or_default().to_string();
    let buttons = session.buttons()?;
    session.launch(app)?;
    let watched = Watched::new(&session.line.raw)?;
    let (orders, todo) = channel();
    let screen = Screen::default();
    let (shown, watching, known, back) = (screen.clone(), watched.clone(), tv.clone(), home.clone());
    thread::spawn(move || {
        watch(session, known, &back, &shown, &watching);
        shown.away.store(false, Ordering::SeqCst);
        ended();
    });
    let (known, shown) = (tv.clone(), screen.away.clone());
    thread::spawn(move || obey(buttons, known, &home, &shown, &todo));
    Ok(Relay::new(tv, orders, screen, Some(watched)))
}

/// Returns once the TV shows the box again, or no longer answers.
fn watch(mut session: Session, mut tv: Tv, home: &str, screen: &Screen, watched: &Watched) {
    let mut left = false;
    // Set once the app is quit from here, until the box is back for good.
    let mut quit: Option<Instant> = None;
    let mut back = false;
    loop {
        let since = Instant::now();
        let _ = session.line.raw.set_read_timeout(quit.map(|_| SETTLED));
        let mut said = session.ask("subscribe", "com.webos.applicationManager/getForegroundAppInfo", json!({})).map(Some);
        while let Ok(now) = said {
            match now.as_ref().map(|now| now["appId"].as_str()) {
                // Nothing moves any more.
                None if back => return,
                None if quit.is_some_and(|at| at.elapsed() < QUITTING) => session.show(home),
                None => {
                    // The TV's home page stayed after all: the remote drives that, rather than nothing in sight.
                    quit = None;
                    screen.away.store(true, Ordering::SeqCst);
                    let _ = session.line.raw.set_read_timeout(None);
                }
                Some(None) => {}
                Some(Some(id)) if id == home || home.is_empty() && id.starts_with(HDMI) => {
                    if left && quit.is_none() {
                        return;
                    }
                    back = true;
                }
                // Asked as soon as the app closes, the box comes before the TV's home page; asked later, they take turns.
                // With no button from here just before, it is the TV's own remote: someone wants that page.
                Some(Some("" | LG_HOME)) if quit.is_some() || left && screen.pressed_lately(QUITTING) => {
                    back = false;
                    if quit.is_none() {
                        quit = Some(Instant::now());
                        screen.away.store(false, Ordering::SeqCst);
                        let _ = session.line.raw.set_read_timeout(Some(SETTLED));
                        session.show(home);
                    }
                }
                Some(Some("")) => {}
                Some(Some(_)) => {
                    (left, quit) = (true, None);
                    screen.away.store(true, Ordering::SeqCst);
                    let _ = session.line.raw.set_read_timeout(None);
                }
            }
            said = session.line.next().map(|said| said.map(|said| said["payload"].clone()));
        }
        // Lost after a while: the network, maybe. At once: the TV wants none of it.
        if since.elapsed() < STEADY || !watched.renew(&session.line.raw) {
            return;
        }
        let Ok(again) = Session::open(&mut tv) else { return };
        if !watched.renew(&again.line.raw) {
            return;
        }
        session = again;
    }
}

fn obey(buttons: Line, mut tv: Tv, home: &str, away: &AtomicBool, todo: &Receiver<Order>) {
    let mut buttons = Some(buttons);
    for order in todo {
        let done = match order {
            Order::Press(_, at) if late(at) || !away.load(Ordering::SeqCst) => Ok(()),
            Order::Press(key, at) => {
                let Some(name) = button(key) else { continue };
                let press = Message::text(format!("type:button\nname:{name}\n\n"));
                let sent = buttons.as_mut().is_some_and(|b| b.socket.send(press.clone()).is_ok());
                if sent {
                    continue;
                }
                buttons = Session::open(&mut tv).and_then(|mut s| s.buttons()).ok();
                // The reconnect took its time too.
                if buttons.is_some() && late(at) {
                    continue;
                }
                buttons.as_mut().ok_or(Problem::Unreachable).and_then(|b| b.socket.send(press).map_err(|_| Problem::Unreachable))
            }
            Order::Back if home.is_empty() => Ok(()),
            Order::Back => Session::open(&mut tv).and_then(|mut s| s.launch(home)),
            Order::Off => Session::open(&mut tv).and_then(|mut s| s.request("system/turnOff", json!({})).map(drop)),
        };
        if let Err(problem) = done {
            eprintln!("LG TV: {problem:?}");
        }
    }
}

fn button(key: Key) -> Option<&'static str> {
    Some(match key {
        Key::Up => "UP",
        Key::Down => "DOWN",
        Key::Left => "LEFT",
        Key::Right => "RIGHT",
        Key::Ok => "ENTER",
        Key::Back => "BACK",
        Key::Menu => "MENU",
        Key::Play => "PLAY",
        Key::Pause => "PAUSE",
        Key::Stop => "STOP",
        Key::Rewind => "REWIND",
        Key::Forward => "FASTFORWARD",
        Key::VolumeUp => "VOLUMEUP",
        Key::VolumeDown => "VOLUMEDOWN",
        Key::Mute => "MUTE",
        Key::PlayPause | Key::Home | Key::Power | Key::Channels => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::net::{TcpListener, TcpStream};

    use tungstenite::WebSocket;

    use super::*;
    use crate::tvs::LATE;

    /// A TV that runs `script` for the one that connects.
    fn tv(script: impl FnOnce(WebSocket<TcpStream>) + Send + 'static) -> Session {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || script(tungstenite::accept(listener.accept().unwrap().0).unwrap()));
        let stream = dial(Ipv4Addr::LOCALHOST, port).unwrap();
        let raw = stream.try_clone().unwrap();
        Session { line: Line::shake(Box::new(stream), raw, &format!("ws://127.0.0.1:{port}/")).unwrap(), last: 0 }
    }

    fn heard(socket: &mut WebSocket<TcpStream>) -> Value {
        serde_json::from_str(socket.read().unwrap().to_text().unwrap()).unwrap()
    }

    fn say(socket: &mut WebSocket<TcpStream>, value: Value) {
        socket.send(Message::text(value.to_string())).unwrap();
    }

    #[test]
    fn a_press_that_waited_too_long_is_not_sent() {
        let (said, heard) = std::sync::mpsc::channel();
        let line = tv(move |mut s| said.send(s.read().unwrap().to_text().unwrap().to_owned()).unwrap()).line;
        let (orders, todo) = std::sync::mpsc::channel();
        orders.send(Order::Press(Key::Up, Instant::now() - 2 * LATE)).unwrap();
        orders.send(Order::Press(Key::Down, Instant::now())).unwrap();
        drop(orders);
        obey(line, Tv::default(), "", &AtomicBool::new(true), &todo);
        assert_eq!(heard.recv().unwrap(), "type:button\nname:DOWN\n\n");
    }

    #[test]
    fn a_key_comes_once_accepted_on_the_tv() {
        let mut session = tv(|mut s| {
            assert!(heard(&mut s)["payload"].get("client-key").is_none());
            say(&mut s, json!({ "type": "response", "id": "register", "payload": { "pairingType": "PROMPT" } }));
            say(&mut s, json!({ "type": "registered", "id": "register", "payload": { "client-key": "k" } }));
        });
        assert_eq!(session.register("", &|| true), Ok("k".into()));
        let mut refused = tv(|mut s| {
            heard(&mut s);
            say(&mut s, json!({ "type": "error", "id": "register", "error": "403 cancelled" }));
        });
        assert_eq!(refused.register("", &|| true), Err(Problem::Refused));
        let mut left = tv(|mut s| {
            heard(&mut s);
            say(&mut s, json!({ "type": "response", "id": "register", "payload": { "pairingType": "PROMPT" } }));
            let _ = s.read();
        });
        assert_eq!(left.register("", &|| false), Err(Problem::Refused), "nobody waits for it any more");
    }

    #[test]
    fn a_forgotten_key_never_waits_for_an_answer_on_the_tv() {
        let mut session = tv(|mut s| {
            assert_eq!(heard(&mut s)["payload"]["client-key"], "old");
            say(&mut s, json!({ "type": "response", "id": "register", "payload": { "pairingType": "PROMPT" } }));
            let _ = s.read();
        });
        assert_eq!(session.register("old", &|| true), Err(Problem::Refused));
    }

    #[test]
    fn it_ends_when_the_tv_is_back_on_the_box_and_not_before_it_left() {
        let screen = Screen::default();
        let seen = screen.away.clone();
        let session = tv(move |mut s| {
            let id = heard(&mut s)["id"].clone();
            say(&mut s, json!({ "type": "response", "id": id, "payload": { "appId": "" } }));
            say(&mut s, json!(["not", "an", "answer"]));
            let mut show = |app: &str| say(&mut s, json!({ "type": "response", "id": id, "payload": { "appId": app } }));
            show("com.webos.app.hdmi2");
            show("canalplus");
            show("");
            while !seen.load(Ordering::SeqCst) {
                thread::yield_now();
            }
            show("com.webos.app.hdmi2");
            let _ = s.read();
        });
        let watched = Watched::new(&session.line.raw).unwrap();
        watch(session, Tv::default(), "com.webos.app.hdmi2", &screen, &watched);
        assert!(screen.away.load(Ordering::SeqCst));
    }

    #[test]
    fn an_app_quit_from_here_leads_back_to_the_box() {
        let quit = |pressed: bool, shows: &'static [&'static str]| {
            let (tell, asked) = channel();
            let session = tv(move |mut s| {
                let id = heard(&mut s)["id"].clone();
                for app in ["canalplus"].iter().chain(shows) {
                    say(&mut s, json!({ "type": "response", "id": id, "payload": { "appId": app } }));
                }
                while let Ok(Message::Text(text)) = s.read() {
                    let _ = tell.send(text.contains("launch"));
                    say(&mut s, json!({ "type": "response", "id": "show", "payload": { "returnValue": true } }));
                    if shows.last() == Some(&LG_HOME) {
                        say(&mut s, json!({ "type": "response", "id": id, "payload": { "appId": "com.webos.app.hdmi2" } }));
                    }
                }
            });
            let watched = Watched::new(&session.line.raw).unwrap();
            let screen = Screen::default();
            *screen.pressed.lock().unwrap() = pressed.then(Instant::now);
            watch(session, Tv::default(), "com.webos.app.hdmi2", &screen, &watched);
            drop(watched);
            (asked.iter().filter(|&launch| launch).count(), screen.away.load(Ordering::SeqCst))
        };
        assert_eq!(quit(true, &["", "com.webos.app.hdmi2"]), (1, false));
        assert_eq!(quit(true, &["", "com.webos.app.hdmi2", LG_HOME, "com.webos.app.hdmi2"]), (1, false), "they never take turns");
        assert_eq!(quit(true, &[LG_HOME]), (1, false));
        assert_eq!(quit(false, &["", LG_HOME, "com.webos.app.hdmi2"]).0, 0, "the TV's own Home button leads where it should");
    }

    #[test]
    fn a_tv_keeps_the_name_its_owner_gave() {
        assert_eq!(name("<friendlyName>[LG] webOS TV OLED48</friendlyName>"), "LG OLED48");
        assert_eq!(name("<friendlyName>Salon &amp; cuisine</friendlyName>"), "Salon & cuisine");
        assert_eq!(name("<root/>"), "");
    }

    #[test]
    fn the_tools_of_the_tv_are_no_apps() {
        let point = |id: &str, system: bool| json!({ "id": id, "title": id, "systemApp": system, "iconColor": "#000000", "largeIcon": "https://tv/a.png" });
        let list = json!({ "launchPoints": [
            point("canalplus", false), point("com.webos.app.browser", true), point("com.webos.app.lgchannels", true), { "id": "untitled" },
        ] });
        let apps = installed(&list);
        assert_eq!(apps.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["canalplus", "com.webos.app.lgchannels"]);
        assert_eq!((apps[0].color.as_str(), apps[0].icon.as_str()), ("#000000", "https://tv/a.png"));
    }

    #[test]
    fn a_tv_paired_securely_never_hears_its_key_in_clear() {
        // Only the plain port answers.
        let plain = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        plain.set_nonblocking(true).unwrap();
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut tv = Tv { address: "127.0.0.1".into(), key: "secret".into(), ..Tv::default() };
        assert!(Session::open_on(&mut tv, closed).is_err());
        assert!(!tv.plain && plain.accept().is_err(), "nothing was asked of the plain port");
    }

    #[test]
    fn a_tv_is_opened_on_the_port_it_was_paired_on() {
        assert_eq!(port(&Tv::default()), PORT);
        assert_eq!(port(&Tv { plain: true, ..Tv::default() }), PLAIN_PORT);
    }
}
