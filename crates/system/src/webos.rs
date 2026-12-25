//! The apps of an LG TV: opened over the home network, with the box's remote sent along.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use fliks_core::focus::Key;
use fliks_files::mac_of;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use socket2::{SockRef, TcpKeepalive};
use tungstenite::{Error, Message, WebSocket};

const PORT: u16 = 3001;
/// The one of the TVs of before 2018.
const PLAIN_PORT: u16 = 3000;
const SERVICE: &str = "urn:lge-com:service:webos-second-screen:1";
const HDMI: &str = "com.webos.app.hdmi";
const ANSWER: Duration = Duration::from_secs(8);
/// How long the question stays on the TV.
const ACCEPT: Duration = Duration::from_secs(60);
const SEARCH: Duration = Duration::from_secs(3);
const LG_HOME: &str = "com.webos.app.home";
/// An app takes this long at most to close after the button that quits it.
const QUITTING: Duration = Duration::from_secs(8);
/// What stays on screen this long is there to stay.
const SETTLED: Duration = Duration::from_secs(2);
/// A connection that lasted this long is worth making again.
const STEADY: Duration = Duration::from_secs(10);
/// An app list, or a picture.
const MOST: usize = 4 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    Unreachable,
    /// Not accepted on the TV, or no longer.
    Refused,
    /// It answered, but could not do it.
    Failed,
}

pub type Result<T> = std::result::Result<T, Problem>;

/// A TV on the network.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tv {
    /// Its own; the address changes.
    pub id: String,
    pub name: String,
    pub address: String,
    /// Given by the TV once accepted there.
    pub key: String,
    /// Paired on the plain port of the TVs of before 2018; never set for another.
    pub plain: bool,
    /// Its hardware address: what proves it is still the same at another address.
    pub mac: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TvApp {
    pub id: String,
    pub title: String,
    /// Behind its icon, such as `#000000`.
    pub color: String,
    /// Where the TV keeps it.
    #[serde(skip)]
    pub icon: String,
}

impl Tv {
    /// Its id is public: only a TV whose hardware address can be checked is tried at a new address.
    fn may_be(&self, found: &Tv) -> bool {
        !self.mac.is_empty() && found.id == self.id
    }

    /// The port it was paired on: the key never goes out another way.
    fn port(&self) -> u16 {
        if self.plain { PLAIN_PORT } else { PORT }
    }

    fn ip(&self) -> Result<Ipv4Addr> {
        self.address.parse().map_err(|_| Problem::Unreachable)
    }
}

/// The LG TVs that are on. Takes a few seconds.
pub fn find() -> Vec<Tv> {
    let mut found: Vec<(Ipv4Addr, String, u16, String)> = Vec::new();
    let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else { return Vec::new() };
    let _ = socket.set_read_timeout(Some(Duration::from_millis(200)));
    let ask = format!("M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {SERVICE}\r\n\r\n");
    let (start, mut asked, mut buffer) = (Instant::now(), 0, [0; 2048]);
    while start.elapsed() < SEARCH {
        // Twice: a packet to everyone is easily lost over Wi-Fi.
        if start.elapsed() >= SEARCH / 3 * asked && asked < 2 {
            let _ = socket.send_to(ask.as_bytes(), (Ipv4Addr::new(239, 255, 255, 250), 1900));
            asked += 1;
        }
        let Ok((size, SocketAddr::V4(from))) = socket.recv_from(&mut buffer) else { continue };
        if let Some((id, port, path)) = said(&String::from_utf8_lossy(&buffer[..size]))
            && found.len() < 16
            && !found.iter().any(|f| f.1 == id)
        {
            found.push((*from.ip(), id, port, path));
        }
    }
    let named = |(ip, id, port, path): (Ipv4Addr, String, u16, String)| {
        let card = dial(ip, port).ok().and_then(|mut s| get(&mut s, ip, &path));
        let name = card.map(|c| name(&String::from_utf8_lossy(&c))).unwrap_or_default();
        let name = if name.is_empty() { "LG".into() } else { name };
        Tv { id, name, address: ip.to_string(), ..Tv::default() }
    };
    found.into_iter().map(named).collect()
}

/// Who answered a search, and the port and path of its card: the address it gives for it counts for nothing.
fn said(answer: &str) -> Option<(String, u16, String)> {
    let header = |name: &str| {
        answer.lines().filter_map(|l| l.split_once(':')).find(|(n, _)| n.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim())
    };
    if header("ST")? != SERVICE {
        return None;
    }
    let id = header("USN")?.strip_prefix("uuid:")?.split("::").next()?;
    let (host, path) = header("LOCATION")?.strip_prefix("http://")?.split_once('/')?;
    let port = host.rsplit_once(':').map_or(Some(80), |(_, p)| p.parse().ok())?;
    let plain = |s: &str| s.chars().all(|c| c.is_ascii_graphic());
    (!id.is_empty() && plain(id) && plain(path)).then(|| (id.into(), port, format!("/{path}")))
}

fn name(card: &str) -> String {
    let name = card.split_once("<friendlyName>").and_then(|(_, rest)| rest.split_once("</")).map_or("", |(name, _)| name);
    let name = name.replace("&amp;", "&");
    name.trim().strip_prefix("[LG] webOS TV ").map_or(name.trim().into(), |model| format!("LG {model}"))
}

fn dial(ip: Ipv4Addr, port: u16) -> Result<TcpStream> {
    let stream = TcpStream::connect_timeout(&SocketAddrV4::new(ip, port).into(), Duration::from_secs(3));
    let stream = stream.map_err(|_| Problem::Unreachable)?;
    let set = stream.set_nodelay(true).and_then(|()| stream.set_read_timeout(Some(ANSWER)));
    // A TV that loses its power says nothing: without this, the one who only listens would wait for ever.
    let alive = TcpKeepalive::new().with_time(Duration::from_secs(10)).with_interval(Duration::from_secs(5)).with_retries(3);
    let set = set.and_then(|()| SockRef::from(&stream).set_tcp_keepalive(&alive));
    set.and_then(|()| stream.set_write_timeout(Some(ANSWER))).map_err(|_| Problem::Failed)?;
    Ok(stream)
}

trait Wire: Read + Write + Send {}
impl<T: Read + Write + Send> Wire for T {}

/// The connection, and its socket to set or cut.
fn wire(ip: Ipv4Addr, port: u16) -> Result<(Box<dyn Wire>, TcpStream)> {
    let stream = dial(ip, port)?;
    let socket = stream.try_clone().map_err(|_| Problem::Failed)?;
    if port == PLAIN_PORT {
        return Ok((Box::new(stream), socket));
    }
    let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()));
    let config = config.with_safe_default_protocol_versions().map_err(|_| Problem::Failed)?;
    let config = config.dangerous().with_custom_certificate_verifier(Arc::new(AnyTv)).with_no_client_auth();
    let tls = ClientConnection::new(Arc::new(config), ServerName::IpAddress(ip.into())).map_err(|_| Problem::Failed)?;
    Ok((Box::new(StreamOwned::new(tls, stream)), socket))
}

/// LG signs every TV with its own authority and one name: nothing tells one TV from another.
#[derive(Debug)]
struct AnyTv;

impl ServerCertVerifier for AnyTv {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        aws_lc_rs::default_provider().signature_verification_algorithms.supported_schemes()
    }
}

fn get(stream: &mut dyn Wire, ip: Ipv4Addr, path: &str) -> Option<Vec<u8>> {
    stream.write_all(format!("GET {path} HTTP/1.0\r\nHost: {ip}\r\nConnection: close\r\n\r\n").as_bytes()).ok()?;
    stream.flush().ok()?;
    let (start, mut all, mut part) = (Instant::now(), Vec::new(), [0; 16 * 1024]);
    loop {
        match stream.read(&mut part) {
            Ok(0) => break,
            Ok(size) => all.extend_from_slice(&part[..size]),
            // A TV that cuts without a goodbye has still said it all.
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(_) => return None,
        }
        if all.len() > MOST || start.elapsed() > ANSWER {
            return None;
        }
    }
    let end = all.windows(4).position(|w| w == b"\r\n\r\n")?;
    let ok = all.starts_with(b"HTTP/1.") && all.get(9..12) == Some(b"200");
    ok.then(|| all.split_off(end + 4))
}

/// The picture of an app, as the TV has it.
pub fn icon(tv: &Tv, app: &TvApp) -> Option<Vec<u8>> {
    let (scheme, rest) = app.icon.split_once("://")?;
    // Asked from the TV itself, whatever address it gives.
    let path = format!("/{}", rest.split_once('/')?.1);
    let port = if scheme == "https" { PORT } else { PLAIN_PORT };
    let ip = tv.ip().ok()?;
    let (mut stream, _) = wire(ip, port).ok()?;
    get(stream.as_mut(), ip, &path).filter(|_| path.chars().all(|c| c.is_ascii_graphic()))
}

struct Session {
    socket: WebSocket<Box<dyn Wire>>,
    raw: TcpStream,
    last: u32,
}

impl Session {
    fn connect(ip: Ipv4Addr, port: u16) -> Result<Self> {
        let (stream, raw) = wire(ip, port)?;
        let scheme = if port == PLAIN_PORT { "ws" } else { "wss" };
        Self::shake(stream, raw, &format!("{scheme}://{ip}:{port}/"))
    }

    fn shake(stream: Box<dyn Wire>, raw: TcpStream, url: &str) -> Result<Self> {
        let config = tungstenite::protocol::WebSocketConfig::default().max_message_size(Some(MOST));
        let (socket, _) = tungstenite::client::client_with_config(url, stream, Some(config)).map_err(|_| Problem::Unreachable)?;
        Ok(Self { socket, raw, last: 0 })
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
        Self::open_on(tv, tv.port())
    }

    fn open_on(tv: &mut Tv, port: u16) -> Result<Self> {
        let ip = tv.ip()?;
        let mut session = Self::connect(ip, port)?;
        let mac = mac_of(ip).unwrap_or_default();
        if !tv.mac.is_empty() && mac != tv.mac {
            return Err(Problem::Unreachable);
        }
        if tv.mac.is_empty() {
            tv.mac = mac;
        }
        tv.key = session.register(&tv.key, &|| true)?;
        Ok(session)
    }

    /// `open`, wherever the TV is now.
    fn reach(tv: &mut Tv) -> Result<Self> {
        match Self::open(tv) {
            Err(Problem::Unreachable) => {
                let now = find().into_iter().find(|t| tv.may_be(t)).ok_or(Problem::Unreachable)?;
                tv.address = now.address;
                let ip = tv.ip()?;
                match Self::open(tv) {
                    // Its id on other hardware (cable to Wi-Fi): only the user can trust it again.
                    Err(Problem::Unreachable) if mac_of(ip).is_some_and(|mac| mac != tv.mac) => Err(Problem::Refused),
                    other => other,
                }
            }
            other => other,
        }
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
        self.send(&json!({ "type": "register", "id": "register", "payload": payload }))?;
        let mut asked: Option<Instant> = None;
        loop {
            let said = match self.next()? {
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
                    let _ = self.raw.set_read_timeout(Some(Duration::from_secs(1)));
                }
            }
        }
    }

    fn send(&mut self, message: &Value) -> Result<()> {
        self.socket.send(Message::text(message.to_string())).map_err(|_| Problem::Unreachable)
    }

    /// `None` when nothing came in time.
    fn next(&mut self) -> Result<Option<Value>> {
        loop {
            match self.socket.read() {
                Ok(Message::Text(text)) => return serde_json::from_str(&text).map(Some).map_err(|_| Problem::Failed),
                Err(Error::Io(e)) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => return Ok(None),
                Ok(Message::Close(_)) | Err(_) => return Err(Problem::Unreachable),
                Ok(_) => {}
            }
        }
    }

    fn read(&mut self) -> Result<Value> {
        self.next()?.ok_or(Problem::Unreachable)
    }

    fn ask(&mut self, kind: &str, uri: &str, payload: Value) -> Result<Value> {
        self.last += 1;
        let id = self.last.to_string();
        self.send(&json!({ "type": kind, "id": id, "uri": format!("ssap://{uri}"), "payload": payload }))?;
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
            let _ =
                self.send(&json!({ "type": "request", "id": "show", "uri": "ssap://system.launcher/launch", "payload": { "id": app } }));
        }
    }

    /// The remote's own connection.
    fn buttons(&mut self) -> Result<Self> {
        let said = self.request("com.webos.service.networkinput/getPointerInputSocket", json!({}))?;
        let url = said["socketPath"].as_str().ok_or(Problem::Failed)?;
        let (scheme, rest) = url.split_once("://").ok_or(Problem::Failed)?;
        let path = rest.split_once('/').map_or("", |(_, path)| path);
        let Ok(SocketAddr::V4(tv)) = self.raw.peer_addr() else { return Err(Problem::Unreachable) };
        let tv_port = tv.port();
        // Never from the secure connection to a plain one, whatever the TV names.
        let (port, scheme) = if tv_port == PORT { (PORT, "wss") } else { (tv_port, scheme) };
        let (stream, raw) = wire(*tv.ip(), port)?;
        Self::shake(stream, raw, &format!("{scheme}://{}:{port}/{path}", tv.ip()))
    }
}

/// Asks to be let in: someone accepts it on the TV, within a minute and while it is `wanted`.
pub fn pair(tv: &Tv, wanted: &dyn Fn() -> bool) -> Result<(Tv, Vec<TvApp>)> {
    let mut tv = Tv { key: String::new(), ..tv.clone() };
    let mut session = Session::pair_while(&mut tv, wanted)?;
    let _ = session.raw.set_read_timeout(Some(ANSWER));
    Ok((tv, list(&mut session)?))
}

/// Its apps, and the TV as it now is.
pub fn apps(tv: &Tv) -> Result<(Tv, Vec<TvApp>)> {
    let mut tv = tv.clone();
    let mut session = Session::reach(&mut tv)?;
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
        TvApp { id: text(p, "id"), title: text(p, "title"), color, icon }
    };
    kept.map(app).filter(|a| !a.id.is_empty() && !a.title.is_empty()).collect()
}

enum Order {
    Press(&'static str),
    Back,
    Off,
}

/// The TV shows an app opened from here. Dropped, it lets go of the TV.
pub struct Relay {
    /// As it now is, to keep.
    pub tv: Tv,
    orders: Sender<Order>,
    screen: Screen,
    watched: Arc<Watched>,
    paused: bool,
}

/// What the buttons and the one who watches the TV share.
#[derive(Clone, Default)]
struct Screen {
    /// The app is on screen: before and after, its buttons would come back through the HDMI cable.
    away: Arc<AtomicBool>,
    pressed: Arc<Mutex<Option<Instant>>>,
}

impl Screen {
    fn pressed_lately(&self) -> bool {
        self.pressed.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|at| at.elapsed() < QUITTING)
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.watched.cut();
    }
}

/// The connection that says what is on screen; none once let go.
struct Watched(Mutex<Option<TcpStream>>);

impl Watched {
    fn cut(&self) {
        if let Some(socket) = self.0.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    /// False when it was let go meanwhile.
    fn renew(&self, session: &Session) -> bool {
        let mut kept = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let renewed = kept.is_some().then(|| session.raw.try_clone().ok()).flatten();
        *kept = renewed;
        kept.is_some()
    }
}

/// Opens an app; `ended` runs once it is no longer driven.
pub fn open(tv: &Tv, app: &str, ended: impl FnOnce() + Send + 'static) -> Result<Relay> {
    let mut tv = tv.clone();
    let mut session = Session::reach(&mut tv)?;
    let before = session.request("com.webos.applicationManager/getForegroundAppInfo", json!({}))?;
    let home = before["appId"].as_str().filter(|id| id.starts_with(HDMI)).unwrap_or_default().to_string();
    let buttons = session.buttons()?;
    session.launch(app)?;
    let watched = Arc::new(Watched(Mutex::new(Some(session.raw.try_clone().map_err(|_| Problem::Failed)?))));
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
    Ok(Relay { tv, orders, screen, watched, paused: false })
}

/// Returns once the TV shows the box again, or no longer answers.
fn watch(mut session: Session, mut tv: Tv, home: &str, screen: &Screen, watched: &Watched) {
    let mut left = false;
    // Set once the app is quit from here, until the box is back for good.
    let mut quit: Option<Instant> = None;
    let mut back = false;
    loop {
        let since = Instant::now();
        let _ = session.raw.set_read_timeout(quit.map(|_| SETTLED));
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
                    let _ = session.raw.set_read_timeout(None);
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
                Some(Some("" | LG_HOME)) if quit.is_some() || left && screen.pressed_lately() => {
                    back = false;
                    if quit.is_none() {
                        quit = Some(Instant::now());
                        screen.away.store(false, Ordering::SeqCst);
                        let _ = session.raw.set_read_timeout(Some(SETTLED));
                        session.show(home);
                    }
                }
                Some(Some("")) => {}
                Some(Some(_)) => {
                    (left, quit) = (true, None);
                    screen.away.store(true, Ordering::SeqCst);
                    let _ = session.raw.set_read_timeout(None);
                }
            }
            said = session.next().map(|said| said.map(|said| said["payload"].clone()));
        }
        // Lost after a while: the network, maybe. At once: the TV wants none of it.
        if since.elapsed() < STEADY || !watched.renew(&session) {
            return;
        }
        let Ok(again) = Session::open(&mut tv) else { return };
        if !watched.renew(&again) {
            return;
        }
        session = again;
    }
}

fn obey(buttons: Session, mut tv: Tv, home: &str, away: &AtomicBool, todo: &Receiver<Order>) {
    let mut buttons = Some(buttons);
    for order in todo {
        let done = match order {
            // Late: it would be for something else by now.
            Order::Press(_) if !away.load(Ordering::SeqCst) => Ok(()),
            Order::Press(name) => {
                let press = Message::text(format!("type:button\nname:{name}\n\n"));
                let sent = buttons.as_mut().is_some_and(|b| b.socket.send(press.clone()).is_ok());
                if sent {
                    continue;
                }
                buttons = Session::open(&mut tv).and_then(|mut s| s.buttons()).ok();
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

impl Relay {
    pub fn on_screen(&self) -> bool {
        self.screen.away.load(Ordering::SeqCst)
    }

    pub fn press(&mut self, key: Key) {
        if !self.on_screen() {
            return;
        }
        // The apps know Play and Pause, not one button for both.
        let key = if key == Key::PlayPause { if self.paused { Key::Play } else { Key::Pause } } else { key };
        self.paused = match key {
            Key::Pause => true,
            Key::Play | Key::Ok => false,
            _ => self.paused,
        };
        *self.screen.pressed.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        let _ = button(key).map(|name| self.orders.send(Order::Press(name)));
    }

    /// Shows the box again.
    pub fn back(self) {
        let _ = self.orders.send(Order::Back);
    }

    pub fn turn_off(self) {
        let _ = self.orders.send(Order::Off);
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
        Key::PlayPause | Key::Home | Key::Power => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    /// A TV that runs `script` for the one that connects.
    fn tv(script: impl FnOnce(WebSocket<TcpStream>) + Send + 'static) -> Session {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || script(tungstenite::accept(listener.accept().unwrap().0).unwrap()));
        let stream = dial(Ipv4Addr::LOCALHOST, port).unwrap();
        let raw = stream.try_clone().unwrap();
        Session::shake(Box::new(stream), raw, &format!("ws://127.0.0.1:{port}/")).unwrap()
    }

    fn heard(socket: &mut WebSocket<TcpStream>) -> Value {
        serde_json::from_str(socket.read().unwrap().to_text().unwrap()).unwrap()
    }

    fn say(socket: &mut WebSocket<TcpStream>, value: Value) {
        socket.send(Message::text(value.to_string())).unwrap();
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
        let watched = Watched(Mutex::new(Some(session.raw.try_clone().unwrap())));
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
            let watched = Watched(Mutex::new(Some(session.raw.try_clone().unwrap())));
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
    fn no_button_goes_to_a_tv_that_still_shows_the_box() {
        let session = tv(|mut s| drop(s.read()));
        let (orders, sent) = channel();
        let screen = Screen::default();
        let away = screen.away.clone();
        let watched = Arc::new(Watched(Mutex::new(Some(session.raw.try_clone().unwrap()))));
        let mut relay = Relay { tv: Tv::default(), orders, screen, watched, paused: false };
        relay.press(Key::Down);
        assert!(sent.try_recv().is_err());
        away.store(true, Ordering::SeqCst);
        for (key, name) in [(Key::Down, "DOWN"), (Key::PlayPause, "PAUSE"), (Key::PlayPause, "PLAY"), (Key::Ok, "ENTER")] {
            relay.press(key);
            assert!(matches!(sent.try_recv(), Ok(Order::Press(n)) if n == name));
        }
        relay.press(Key::Home);
        assert!(sent.try_recv().is_err());
    }

    #[test]
    fn a_search_answer_counts_only_for_an_lg_tv() {
        let answer =
            |st: &str| format!("HTTP/1.1 200 OK\r\nLocation: http://192.0.2.9:1298/\r\nUSN: uuid:0000-01::{st}\r\nST: {st}\r\n\r\n");
        assert_eq!(said(&answer(SERVICE)), Some(("0000-01".into(), 1298, "/".into())));
        assert_eq!(said(&answer("upnp:rootdevice")), None);
        assert_eq!(said("HTTP/1.1 200 OK"), None);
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
    fn a_page_is_read_only_when_the_tv_has_it() {
        let page = |answer: &'static [u8]| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            thread::spawn(move || {
                let mut stream = listener.accept().unwrap().0;
                let _ = stream.read(&mut [0; 512]);
                stream.write_all(answer).unwrap();
            });
            get(&mut dial(Ipv4Addr::LOCALHOST, port).unwrap(), Ipv4Addr::LOCALHOST, "/")
        };
        assert_eq!(page(b"HTTP/1.1 200 OK\r\nA: b\r\n\r\nhello"), Some(b"hello".to_vec()));
        assert_eq!(page(b"HTTP/1.1 404 Not Found\r\n\r\nno"), None);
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
    fn only_a_tv_that_can_be_checked_is_followed() {
        let tv = Tv { id: "a".into(), address: "192.0.2.8".into(), mac: "aa".into(), ..Tv::default() };
        let there = Tv { address: "192.0.2.9".into(), mac: String::new(), ..tv.clone() };
        assert!(tv.may_be(&there));
        assert!(!Tv { mac: String::new(), ..tv.clone() }.may_be(&there));
        assert!(!tv.may_be(&Tv { id: "b".into(), ..there }));
    }

    #[test]
    fn a_tv_is_opened_on_the_port_it_was_paired_on() {
        assert_eq!(Tv::default().port(), PORT);
        assert_eq!(Tv { plain: true, ..Tv::default() }.port(), PLAIN_PORT);
    }
}
