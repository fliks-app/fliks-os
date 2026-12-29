//! The apps of a Samsung TV of 2023 or later: opened over the home network, with the box's remote sent along.
//! Samsung documents none of it. The TV never says that an app was closed: only the box's Home button comes back.

use std::net::{Ipv4Addr, Shutdown};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fliks_core::focus::Key;
use rustix::event::{PollFd, PollFlags, poll};
use serde_json::{Value, json};

use crate::tvs::{ACCEPT, ANSWER, Brand, Line, Order, Problem, Relay, Result, STEADY, Screen, Tv, TvApp, dial, get, wire};

const PORT: u16 = 8002;
/// Where it says what it is, to anyone.
const CARD_PORT: u16 = 8001;
/// The second is also the one of speakers and of other brands.
pub(crate) const SERVICES: [&str; 2] =
    ["urn:samsung.com:device:RemoteControlReceiver:1", "urn:schemas-upnp-org:service:RenderingControl:1"];
const REMOTE: &str = "samsung.remote.control";
/// Its home page's own, which asks nobody's leave.
const HOME_PAGE: &str = "com.samsung.tv.mobilebff";
const HOME_PAGE_EVENT: &str = "/sec/tv/appdata/mobilebff";
/// "Fliks", the name in the question on the TV.
const NAME: &str = "Rmxpa3M=";
/// Some have no list of inputs, and the app is waiting.
const INPUTS: Duration = Duration::from_secs(2);
const LATE: Duration = Duration::from_secs(1);

/// The TV at this address, if it is one.
pub(crate) fn known(ip: Ipv4Addr) -> Option<Tv> {
    let told = get(&mut dial(ip, CARD_PORT).ok()?, ip, "/api/v2/")?;
    let (id, name) = card(&serde_json::from_slice(&told).ok()?)?;
    Some(Tv { brand: Brand::Samsung, id, name, address: ip.to_string(), ..Tv::default() })
}

fn card(said: &Value) -> Option<(String, String)> {
    let text = |key: &str| said["device"][key].as_str().unwrap_or_default().trim();
    // Its speakers answer too.
    if text("type") != "Samsung SmartTV" {
        return None;
    }
    // Its other id was seen to change with an update.
    let id = [text("wifiMac"), text("id")].into_iter().find(|id| !id.is_empty())?.to_ascii_lowercase();
    let name = text("name");
    let name = name.strip_prefix("[TV] ").unwrap_or(name);
    Some((id, if name.is_empty() { "Samsung".into() } else { name.into() }))
}

/// Connects to a channel of the TV; its key is sent only to the TV it came from.
fn join(tv: &mut Tv, channel: &str, limit: Duration, wanted: &dyn Fn() -> bool) -> Result<Line> {
    let ip = tv.ip()?;
    let (stream, raw) = wire(ip, PORT, true)?;
    tv.check()?;
    let key = if channel == REMOTE && !tv.key.is_empty() { format!("&token={}", tv.key) } else { String::new() };
    let mut line = Line::shake(stream, raw, &format!("wss://{ip}:{PORT}/api/v2/channels/{channel}?name={NAME}{key}"))?;
    if let Some(key) = welcomed(&mut line, limit, wanted)?.filter(|_| channel == REMOTE) {
        tv.key = key;
    }
    Ok(line)
}

/// Waits to be let in; the key, when the TV gives one.
fn welcomed(line: &mut Line, limit: Duration, wanted: &dyn Fn() -> bool) -> Result<Option<String>> {
    let start = Instant::now();
    let _ = line.raw.set_read_timeout(Some(Duration::from_secs(1)));
    while start.elapsed() < limit && wanted() {
        let Some(said) = line.next()? else { continue };
        match said["event"].as_str() {
            Some("ms.channel.connect") => {
                let _ = line.raw.set_read_timeout(Some(ANSWER));
                let token = &said["data"]["token"];
                let token = token.as_str().map(String::from).or_else(|| token.as_u64().map(|t| t.to_string()));
                // It goes into an address.
                return Ok(token.filter(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric())));
            }
            Some("ms.channel.unauthorized" | "ms.channel.timeOut") => return Err(Problem::Refused),
            Some("ms.error") => return Err(Problem::Failed),
            _ => {}
        }
    }
    Err(Problem::Refused)
}

/// Asks who may use the remote each time, or once, as its owner chose: whoever opens an app is in front of it.
fn remote(tv: &mut Tv) -> Result<Line> {
    join(tv, REMOTE, ACCEPT, &|| true)
}

fn home_page(tv: &mut Tv) -> Result<Line> {
    join(tv, HOME_PAGE, ANSWER, &|| true).map_err(|p| if p == Problem::Refused { Problem::Unsupported } else { p })
}

/// `None` when the TV did not answer in time; it talks about other things meanwhile.
fn ask(line: &mut Line, what: &str, params: Value, limit: Duration) -> Result<Option<Value>> {
    let start = Instant::now();
    let question = json!({ "version": "0.2", "id": what, "seqId": what, "params": params }).to_string();
    line.send(&json!({
        "method": "ms.channel.emit",
        "params": { "event": HOME_PAGE_EVENT, "to": "host", "data": question },
    }))?;
    while let Some(left) = limit.checked_sub(start.elapsed()).filter(|left| !left.is_zero()) {
        let _ = line.raw.set_read_timeout(Some(left));
        let Some(mut said) = line.next()? else { break };
        if said["event"] != HOME_PAGE_EVENT {
            continue;
        }
        let mut data = match said["data"].take() {
            Value::String(text) => serde_json::from_str(&text).unwrap_or_default(),
            data => data,
        };
        if data["seqId"] == what {
            return Ok(Some(data["response"].take()));
        }
    }
    Ok(None)
}

/// Asks to be let in: someone accepts it on the TV, within a minute and while it is `wanted`.
pub(crate) fn pair(tv: &Tv, wanted: &dyn Fn() -> bool) -> Result<(Tv, Vec<TvApp>)> {
    let mut tv = Tv { key: String::new(), mac: String::new(), ..tv.clone() };
    // First: nobody accepts anything for a TV that has nothing to open.
    let apps = list(&mut home_page(&mut tv)?)?;
    join(&mut tv, REMOTE, ACCEPT, wanted)?;
    Ok((tv, apps))
}

pub(crate) fn apps(tv: &Tv) -> Result<(Tv, Vec<TvApp>)> {
    let mut tv = tv.clone();
    let apps = list(&mut tv.reach(home_page)?)?;
    Ok((tv, apps))
}

fn list(line: &mut Line) -> Result<Vec<TvApp>> {
    let apps = installed(&ask(line, "get.apptiles", json!({}), ANSWER)?.ok_or(Problem::Unsupported)?);
    // It was seen with none for a while after it came on.
    if apps.is_empty() { Err(Problem::Failed) } else { Ok(apps) }
}

/// Its home page also has its inputs and tools, left out, and its free channels.
fn installed(tiles: &Value) -> Vec<TvApp> {
    let text = |tile: &Value, key: &str| tile[key].as_str().unwrap_or_default().to_string();
    let app =
        |tile: &Value| TvApp { id: text(tile, "appId"), title: text(tile, "title"), color: String::new(), icon: text(tile, "iconPath") };
    let kept = |app: &TvApp| (app.id.starts_with("d/") || app.id == "s/livetv@TVPLUS") && !app.title.is_empty();
    tiles.as_array().into_iter().flatten().map(app).filter(kept).collect()
}

pub(crate) fn icon(tv: &Tv, app: &TvApp) -> Option<Vec<u8>> {
    if app.icon.is_empty() {
        return None;
    }
    let mut line = home_page(&mut tv.clone()).ok()?;
    let said = ask(&mut line, "get.icon", json!({ "requestId": app.icon }), ANSWER).ok()??;
    let icon: String = said["base64"].as_str()?.split_ascii_whitespace().collect();
    STANDARD.decode(icon).ok().filter(|icon| !icon.is_empty())
}

/// The input on screen, when it is one and the TV tells.
fn input(line: &mut Line) -> Result<String> {
    let said = ask(line, "get.extsources", json!({}), INPUTS)?.unwrap_or_default();
    let shown = |source: &&Value| source["currentSource"] == true || source["currentSource"] == "true";
    let shown = said.as_array().into_iter().flatten().find(shown).and_then(|source| source["sourceId"].as_str());
    Ok(shown.filter(|id| id.contains("@HDMI")).unwrap_or_default().into())
}

fn show(line: &mut Line, what: &str, id: &str) -> Result<()> {
    let said = ask(line, what, json!({ "requestId": id }), ANSWER)?.unwrap_or_default();
    if said["status"] == "ok" { Ok(()) } else { Err(Problem::Failed) }
}

pub(crate) fn open(tv: &Tv, app: &str, ended: impl FnOnce() + Send + 'static) -> Result<Relay> {
    let mut tv = tv.clone();
    let line = tv.reach(remote)?;
    let home = {
        let mut page = home_page(&mut tv)?;
        let home = input(&mut page)?;
        show(&mut page, "launch.app", app)?;
        home
    };
    let buttons = Arc::new(Buttons { line: Mutex::new(line), over: AtomicBool::new(false) });
    let (orders, todo) = channel();
    let screen = Screen::default();
    screen.away.store(true, Ordering::SeqCst);
    let (heard, known, shown) = (buttons.clone(), tv.clone(), screen.away.clone());
    thread::spawn(move || {
        heard.listen(known);
        shown.store(false, Ordering::SeqCst);
        ended();
    });
    let (known, shown) = (tv.clone(), screen.away.clone());
    thread::spawn(move || {
        obey(&buttons, known, &home, &shown, &todo);
        buttons.let_go();
    });
    Ok(Relay::new(tv, orders, screen, None))
}

/// The remote's connection: one thread presses, the other listens and learns that the TV went away.
struct Buttons {
    line: Mutex<Line>,
    /// Nobody presses any more.
    over: AtomicBool,
}

impl Buttons {
    fn line(&self) -> MutexGuard<'_, Line> {
        self.line.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn let_go(&self) {
        let line = self.line();
        self.over.store(true, Ordering::SeqCst);
        let _ = line.raw.shutdown(Shutdown::Both);
    }

    fn press(&self, name: &str) -> Result<()> {
        self.line().send(&json!({
            "method": "ms.remote.control",
            "params": { "Cmd": "Click", "DataOfCmd": name, "Option": "false", "TypeOfRemote": "SendRemoteKey" },
        }))
    }

    /// Returns once the TV went off or away, or nobody presses any more.
    fn listen(&self, mut tv: Tv) {
        loop {
            let since = Instant::now();
            let Ok(raw) = self.line().raw.try_clone() else { return };
            // Waits for it to say something, without keeping the one who presses waiting.
            while still_there(&mut self.line()) && poll(&mut [PollFd::new(&raw, PollFlags::IN)], None).is_ok() {}
            // Lost after a while: the network, maybe. At once: the TV wants none of it.
            if since.elapsed() < STEADY || self.over.load(Ordering::SeqCst) {
                return;
            }
            let Ok(again) = join(&mut tv, REMOTE, ANSWER, &|| !self.over.load(Ordering::SeqCst)) else { return };
            let mut line = self.line();
            if self.over.load(Ordering::SeqCst) {
                return;
            }
            *line = again;
        }
    }
}

/// Reads all it said, which also answers its pings; false once it hung up.
fn still_there(line: &mut Line) -> bool {
    let _ = line.raw.set_read_timeout(Some(Duration::from_millis(20)));
    loop {
        match line.next() {
            Ok(Some(_)) => {}
            Ok(None) => return true,
            Err(_) => return false,
        }
    }
}

fn obey(buttons: &Buttons, mut tv: Tv, home: &str, away: &AtomicBool, todo: &Receiver<Order>) {
    for order in todo {
        let done = match order {
            // Late: it would be for something else by now.
            Order::Press(_, at) if at.elapsed() > LATE || !away.load(Ordering::SeqCst) => Ok(()),
            Order::Press(key, _) => button(key).map_or(Ok(()), |name| buttons.press(name)),
            // Without its name, the box takes the screen over HDMI alone.
            Order::Back if home.is_empty() => Ok(()),
            Order::Back => home_page(&mut tv).and_then(|mut page| show(&mut page, "launch.extsource", home)),
            Order::Off => buttons.press("KEY_POWER"),
        };
        if let Err(problem) = done {
            eprintln!("Samsung TV: {problem:?}");
        }
    }
}

fn button(key: Key) -> Option<&'static str> {
    Some(match key {
        Key::Up => "KEY_UP",
        Key::Down => "KEY_DOWN",
        Key::Left => "KEY_LEFT",
        Key::Right => "KEY_RIGHT",
        Key::Ok => "KEY_ENTER",
        Key::Back => "KEY_RETURN",
        Key::Menu => "KEY_MENU",
        Key::Play => "KEY_PLAY",
        Key::Pause => "KEY_PAUSE",
        Key::Stop => "KEY_STOP",
        Key::Rewind => "KEY_REWIND",
        Key::Forward => "KEY_FF",
        Key::VolumeUp => "KEY_VOLUP",
        Key::VolumeDown => "KEY_VOLDOWN",
        Key::Mute => "KEY_MUTE",
        Key::PlayPause | Key::Home | Key::Power | Key::Channels => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::net::{TcpListener, TcpStream};

    use tungstenite::{Message, WebSocket};

    use super::*;

    /// A TV that runs `script` for the one that connects.
    fn tv(script: impl FnOnce(WebSocket<TcpStream>) + Send + 'static) -> Line {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || script(tungstenite::accept(listener.accept().unwrap().0).unwrap()));
        let stream = dial(Ipv4Addr::LOCALHOST, port).unwrap();
        let raw = stream.try_clone().unwrap();
        Line::shake(Box::new(stream), raw, &format!("ws://127.0.0.1:{port}/")).unwrap()
    }

    fn heard(socket: &mut WebSocket<TcpStream>) -> Value {
        serde_json::from_str(socket.read().unwrap().to_text().unwrap()).unwrap()
    }

    fn say(socket: &mut WebSocket<TcpStream>, value: Value) {
        socket.send(Message::text(value.to_string())).unwrap();
    }

    /// Answers `with`, as text or not, after a word about something else.
    fn answer(socket: &mut WebSocket<TcpStream>, with: Value, as_text: bool) -> Value {
        let asked = heard(socket)["params"].take();
        assert_eq!((&asked["event"], &asked["to"]), (&json!(HOME_PAGE_EVENT), &json!("host")));
        let question: Value = serde_json::from_str(asked["data"].as_str().unwrap()).unwrap();
        say(socket, json!({ "event": HOME_PAGE_EVENT, "data": { "id": "notify.update", "seqId": "0" } }));
        let data = json!({ "id": question["id"], "seqId": question["seqId"], "response": with });
        say(socket, json!({ "event": HOME_PAGE_EVENT, "data": if as_text { json!(data.to_string()) } else { data } }));
        question
    }

    #[test]
    fn a_key_comes_once_accepted_on_the_tv() {
        let welcome = |events: Vec<Value>, wanted: bool| {
            let mut line = tv(move |mut s| {
                events.into_iter().for_each(|e| say(&mut s, e));
                let _ = s.read();
            });
            welcomed(&mut line, ANSWER, &|| wanted)
        };
        let connect = |data: Value| json!({ "event": "ms.channel.connect", "data": data });
        assert_eq!(welcome(vec![json!({ "event": "other" }), connect(json!({ "token": "12345678" }))], true), Ok(Some("12345678".into())));
        assert_eq!(welcome(vec![connect(json!({}))], true), Ok(None), "the key it already has stays good");
        assert_eq!(welcome(vec![connect(json!({ "token": "1&x=2" }))], true), Ok(None));
        assert_eq!(welcome(vec![json!({ "event": "ms.channel.unauthorized" })], true), Err(Problem::Refused));
        assert_eq!(welcome(vec![json!({ "event": "ms.channel.timeOut" })], true), Err(Problem::Refused));
        assert_eq!(welcome(vec![], false), Err(Problem::Refused), "nobody waits for it any more");
    }

    #[test]
    fn its_inputs_and_tools_are_no_apps() {
        let tiles = json!([
            { "appId": "d/webapp@3201907018807", "title": "Netflix", "iconPath": "/opt/netflix.png" },
            { "appId": "s/livetv@TVPLUS", "title": "Samsung TV Plus" },
            { "appId": "s/source.layer.hdmi@HDMI1/1", "title": "PC" },
            { "appId": "d/webapp@1" },
        ]);
        let mut line = tv(move |mut s| drop(answer(&mut s, tiles, true)));
        let apps = list(&mut line).unwrap();
        assert_eq!(apps.iter().map(|a| a.title.as_str()).collect::<Vec<_>>(), ["Netflix", "Samsung TV Plus"]);
        assert_eq!(apps[0].icon, "/opt/netflix.png");
        assert_eq!(list(&mut tv(|mut s| drop(answer(&mut s, json!([]), false)))), Err(Problem::Failed));
    }

    #[test]
    fn a_tv_that_never_answers_does_not_hold_the_box() {
        let mut line = tv(|mut s| {
            // Always something to say, never the answer.
            while s.send(Message::text(json!({ "event": HOME_PAGE_EVENT, "data": {} }).to_string())).is_ok() {
                thread::sleep(Duration::from_millis(5));
            }
        });
        assert_eq!(ask(&mut line, "get.apptiles", json!({}), Duration::from_millis(100)), Ok(None));
    }

    #[test]
    fn the_input_of_the_box_is_kept_and_an_app_opened() {
        let mut line = tv(|mut s| {
            let sources = json!([
                { "sourceId": "s/source.layer.tv@TV", "currentSource": "false" },
                { "sourceId": "s/source.layer.hdmi@HDMI3", "currentSource": "true" },
            ]);
            assert_eq!(answer(&mut s, sources, false)["id"], "get.extsources");
            let asked = answer(&mut s, json!({ "status": "ok" }), false);
            assert_eq!((&asked["id"], &asked["params"]["requestId"]), (&json!("launch.app"), &json!("d/webapp@1")));
            answer(&mut s, json!({ "status": "fail" }), false);
        });
        assert_eq!(input(&mut line), Ok("s/source.layer.hdmi@HDMI3".into()));
        assert_eq!(show(&mut line, "launch.app", "d/webapp@1"), Ok(()));
        assert_eq!(show(&mut line, "launch.app", "d/webapp@2"), Err(Problem::Failed));
    }

    #[test]
    fn a_button_is_sent_unless_it_is_late_or_the_app_is_gone() {
        let (tell, told) = channel();
        let line = tv(move |mut s| {
            say(&mut s, json!({ "event": "ms.channel.clientConnect" }));
            while let Ok(Message::Text(text)) = s.read() {
                let said: Value = serde_json::from_str(&text).unwrap();
                tell.send(said["params"]["DataOfCmd"].as_str().unwrap().to_string()).unwrap();
            }
        });
        let (orders, todo) = channel();
        let away = AtomicBool::new(true);
        let now = Instant::now();
        orders.send(Order::Press(Key::Back, now)).unwrap();
        orders.send(Order::Press(Key::Up, now - 2 * LATE)).unwrap();
        orders.send(Order::Press(Key::Home, now)).unwrap();
        orders.send(Order::Back).unwrap();
        orders.send(Order::Off).unwrap();
        drop(orders);
        let buttons = Arc::new(Buttons { line: Mutex::new(line), over: AtomicBool::new(false) });
        let heard = buttons.clone();
        let listens = thread::spawn(move || heard.listen(Tv::default()));
        obey(&buttons, Tv::default(), "", &away, &todo);
        buttons.let_go();
        listens.join().unwrap();
        assert_eq!(told.iter().collect::<Vec<_>>(), ["KEY_RETURN", "KEY_POWER"]);
    }

    #[test]
    fn it_ends_when_the_tv_hangs_up_and_its_pings_are_answered() {
        let (tell, told) = channel();
        let line = tv(move |mut s| {
            s.send(Message::text("no json")).unwrap();
            s.send(Message::Ping("a".into())).unwrap();
            tell.send(s.read().unwrap()).unwrap();
        });
        Buttons { line: Mutex::new(line), over: AtomicBool::new(false) }.listen(Tv::default());
        assert_eq!(told.recv().unwrap(), Message::Pong("a".into()));
    }

    #[test]
    fn a_samsung_tv_is_told_from_a_speaker() {
        let said = |kind: &str| json!({ "device": { "type": kind, "name": "[TV] Salon", "wifiMac": "AA:BB:CC:00:11:22", "id": "uuid:1" } });
        assert_eq!(card(&said("Samsung SmartTV")), Some(("aa:bb:cc:00:11:22".into(), "Salon".into())));
        assert_eq!(card(&said("Samsung Speaker")), None);
        assert_eq!(card(&json!({})), None);
    }
}
