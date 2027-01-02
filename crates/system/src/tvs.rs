//! The TVs the box drives over the home network: what LG, Samsung and Fire TV have in common.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use fliks_core::focus::Key;
use fliks_files::mac_of;
#[cfg(target_os = "linux")]
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
#[cfg(target_os = "linux")]
use rustls::crypto::aws_lc_rs;
#[cfg(target_os = "linux")]
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
#[cfg(target_os = "linux")]
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(target_os = "linux")]
use socket2::{SockRef, TcpKeepalive};
#[cfg(target_os = "linux")]
use tungstenite::{Error, Message, WebSocket};

#[cfg(target_os = "linux")]
use crate::{firetv, tizen, webos};

pub(crate) const ANSWER: Duration = Duration::from_secs(8);
/// How long the question stays on the TV.
pub(crate) const ACCEPT: Duration = Duration::from_secs(60);
#[cfg(target_os = "linux")]
const SEARCH: Duration = Duration::from_secs(3);
/// A connection that lasted this long is worth making again.
pub(crate) const STEADY: Duration = Duration::from_secs(10);
/// An app list, or a picture.
#[cfg(target_os = "linux")]
const MOST: usize = 4 << 20;
/// Another TV may still name the box while it opens the app.
const OPENING: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    Unreachable,
    /// Not accepted on the TV, or no longer.
    Refused,
    /// It answered, but could not do it.
    Failed,
    /// It does not share its apps.
    Unsupported,
    /// A Fire TV whose owner has not turned ADB debugging on.
    Closed,
}

pub type Result<T> = std::result::Result<T, Problem>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Brand {
    #[default]
    Lg,
    Samsung,
    Fire,
}

/// What of a TV the home page shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Offer {
    #[default]
    Apps,
    Channels,
}

/// The guide, among the channels of a TV; no app has a space in its id.
pub const GUIDE: &str = "fliks guide";
/// The channel last watched.
pub const LAST: &str = "fliks last channel";

#[cfg(target_os = "linux")]
impl Brand {
    /// What its TVs answer to in a search.
    fn services(self) -> &'static [&'static str] {
        match self {
            Self::Lg => &[webos::SERVICE],
            Self::Samsung => &tizen::SERVICES,
            Self::Fire => &[firetv::SERVICE],
        }
    }
}

/// A TV on the network.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tv {
    pub brand: Brand,
    /// Its own; the address changes.
    pub id: String,
    pub name: String,
    pub address: String,
    /// Given by the TV once accepted there.
    pub key: String,
    /// An LG paired on the plain port of the TVs of before 2018; never set for another.
    pub plain: bool,
    /// Its hardware address: what proves it is still the same at another address.
    pub mac: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TvApp {
    pub id: String,
    pub title: String,
    /// Of a channel, on its tile.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub number: String,
    /// Behind its icon, such as `#000000`.
    pub color: String,
    /// Where the TV keeps it.
    #[serde(skip)]
    pub icon: String,
}

impl Tv {
    /// Its id is public: only a TV whose hardware address can be checked is tried at a new address.
    fn may_be(&self, found: &Tv) -> bool {
        !self.mac.is_empty() && found.brand == self.brand && found.id == self.id
    }

    pub(crate) fn ip(&self) -> Result<Ipv4Addr> {
        self.address.parse().map_err(|_| Problem::Unreachable)
    }

    /// Asked once connected and before its key is sent: the one at this address is the one paired.
    pub(crate) fn check(&mut self) -> Result<()> {
        let mac = mac_of(self.ip()?).unwrap_or_default();
        if !self.mac.is_empty() && mac != self.mac {
            return Err(Problem::Unreachable);
        }
        self.mac = mac;
        Ok(())
    }

    /// `open`, wherever the TV is now.
    #[cfg(target_os = "linux")]
    pub(crate) fn reach<T>(&mut self, open: impl Fn(&mut Self) -> Result<T>) -> Result<T> {
        match open(self) {
            Err(Problem::Unreachable) => {
                let now = search(&[self.brand]).into_iter().find(|t| self.may_be(t)).ok_or(Problem::Unreachable)?;
                self.address = now.address;
                let ip = self.ip()?;
                match open(self) {
                    // Its id on other hardware (cable to Wi-Fi): only the user can trust it again.
                    Err(Problem::Unreachable) if mac_of(ip).is_some_and(|mac| mac != self.mac) => Err(Problem::Refused),
                    other => other,
                }
            }
            other => other,
        }
    }
}

/// The TVs that are on and may have it. Takes a few seconds.
#[cfg(target_os = "linux")]
pub fn find(offer: Offer) -> Vec<Tv> {
    search(match offer {
        Offer::Apps => &[Brand::Lg, Brand::Samsung, Brand::Fire],
        Offer::Channels => &[Brand::Fire],
    })
}

#[cfg(target_os = "linux")]
fn search(brands: &[Brand]) -> Vec<Tv> {
    let mut found: Vec<(Ipv4Addr, Brand, Card)> = Vec::new();
    let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else { return Vec::new() };
    let _ = socket.set_read_timeout(Some(Duration::from_millis(200)));
    let (start, mut asked, mut buffer) = (Instant::now(), 0, [0; 2048]);
    while start.elapsed() < SEARCH {
        // Twice: a packet to everyone is easily lost over Wi-Fi.
        if start.elapsed() >= SEARCH / 3 * asked && asked < 2 {
            for service in brands.iter().flat_map(|brand| brand.services()) {
                let ask = format!(
                    "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {service}\r\n\r\n"
                );
                let _ = socket.send_to(ask.as_bytes(), (Ipv4Addr::new(239, 255, 255, 250), 1900));
            }
            asked += 1;
        }
        let Ok((size, SocketAddr::V4(from))) = socket.recv_from(&mut buffer) else { continue };
        if let Some((brand, card)) = said(&String::from_utf8_lossy(&buffer[..size]))
            && brands.contains(&brand)
            && found.len() < 16
            // A Samsung answers once for each service.
            && !found.iter().any(|(ip, b, c)| *b == brand && if brand == Brand::Samsung { ip == from.ip() } else { c.id == card.id })
        {
            found.push((*from.ip(), brand, card));
        }
    }
    let known = |(ip, brand, card): (Ipv4Addr, Brand, Card)| match brand {
        Brand::Lg => Some(webos::known(ip, card)),
        Brand::Samsung => tizen::known(ip),
        Brand::Fire => firetv::known(ip, card),
    };
    found.into_iter().filter_map(known).collect()
}

/// Where a TV tells its name.
#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Card {
    pub id: String,
    pub port: u16,
    pub path: String,
}

/// Who answered a search: the address it gives for its card counts for nothing.
#[cfg(target_os = "linux")]
fn said(answer: &str) -> Option<(Brand, Card)> {
    let header = |name: &str| {
        answer.lines().filter_map(|l| l.split_once(':')).find(|(n, _)| n.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim())
    };
    let service = header("ST")?;
    let brand = if service == webos::SERVICE {
        Brand::Lg
    } else if service == firetv::SERVICE {
        Brand::Fire
    } else if tizen::SERVICES.contains(&service) && header("SERVER")?.to_ascii_lowercase().contains("samsung") {
        Brand::Samsung
    } else {
        return None;
    };
    let id = header("USN")?.strip_prefix("uuid:")?.split("::").next()?;
    let (host, path) = header("LOCATION")?.strip_prefix("http://")?.split_once('/')?;
    let port = host.rsplit_once(':').map_or(Some(80), |(_, p)| p.parse().ok())?;
    if brand == Brand::Fire && port != firetv::CARD_PORT {
        return None;
    }
    let plain = |s: &str| s.chars().all(|c| c.is_ascii_graphic());
    (!id.is_empty() && plain(id) && plain(path)).then(|| (brand, Card { id: id.into(), port, path: format!("/{path}") }))
}

/// Asks to be let in: someone accepts it on the TV, within a minute and while it is `wanted`.
#[cfg(target_os = "linux")]
pub fn pair(tv: &Tv, offer: Offer, wanted: &dyn Fn() -> bool) -> Result<(Tv, Vec<TvApp>)> {
    match tv.brand {
        Brand::Lg => webos::pair(tv, wanted),
        Brand::Samsung => tizen::pair(tv, wanted),
        Brand::Fire => firetv::pair(tv, offer, wanted),
    }
}

/// Its apps or its channels, and the TV as it now is.
#[cfg(target_os = "linux")]
pub fn apps(tv: &Tv, offer: Offer) -> Result<(Tv, Vec<TvApp>)> {
    match tv.brand {
        Brand::Lg => webos::apps(tv),
        Brand::Samsung => tizen::apps(tv),
        Brand::Fire => firetv::offered(tv, offer),
    }
}

/// The picture of an app, as the TV has it.
#[cfg(target_os = "linux")]
pub fn icon(tv: &Tv, app: &TvApp) -> Option<Vec<u8>> {
    match tv.brand {
        Brand::Lg => webos::icon(tv, app),
        Brand::Samsung => tizen::icon(tv, app),
        Brand::Fire => firetv::icon(tv, app),
    }
}

/// Opens an app or a channel; `ended` runs once it is no longer driven.
#[cfg(target_os = "linux")]
pub fn open(tv: &Tv, app: &str, ended: impl FnOnce() + Send + 'static) -> Result<Relay> {
    match tv.brand {
        Brand::Lg => webos::open(tv, app, ended),
        Brand::Samsung => tizen::open(tv, app, ended),
        Brand::Fire => firetv::open(tv, app, ended),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn dial(ip: Ipv4Addr, port: u16) -> Result<TcpStream> {
    let stream = TcpStream::connect_timeout(&SocketAddrV4::new(ip, port).into(), Duration::from_secs(3));
    let stream = stream.map_err(|_| Problem::Unreachable)?;
    let set = stream.set_nodelay(true).and_then(|()| stream.set_read_timeout(Some(ANSWER)));
    // A TV that loses its power says nothing: without this, the one who only listens would wait for ever.
    let alive = TcpKeepalive::new().with_time(Duration::from_secs(10)).with_interval(Duration::from_secs(5)).with_retries(3);
    let set = set.and_then(|()| SockRef::from(&stream).set_tcp_keepalive(&alive));
    set.and_then(|()| stream.set_write_timeout(Some(ANSWER))).map_err(|_| Problem::Failed)?;
    Ok(stream)
}

#[cfg(target_os = "linux")]
pub(crate) trait Wire: Read + Write + Send {}
#[cfg(target_os = "linux")]
impl<T: Read + Write + Send> Wire for T {}

/// The connection, and its socket to set or cut.
#[cfg(target_os = "linux")]
pub(crate) fn wire(ip: Ipv4Addr, port: u16, secure: bool) -> Result<(Box<dyn Wire>, TcpStream)> {
    let stream = dial(ip, port)?;
    let socket = stream.try_clone().map_err(|_| Problem::Failed)?;
    if !secure {
        return Ok((Box::new(stream), socket));
    }
    let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()));
    let config = config.with_safe_default_protocol_versions().map_err(|_| Problem::Failed)?;
    let config = config.dangerous().with_custom_certificate_verifier(Arc::new(AnyTv)).with_no_client_auth();
    let tls = ClientConnection::new(Arc::new(config), ServerName::IpAddress(ip.into())).map_err(|_| Problem::Failed)?;
    Ok((Box::new(StreamOwned::new(tls, stream)), socket))
}

/// The makers sign every TV with their own authority and one name: nothing tells one TV from another.
#[cfg(target_os = "linux")]
#[derive(Debug)]
struct AnyTv;

#[cfg(target_os = "linux")]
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

/// As long as it said it would be.
#[cfg(target_os = "linux")]
fn whole(answer: &[u8]) -> bool {
    let Some(end) = answer.windows(4).position(|w| w == b"\r\n\r\n") else { return false };
    let head = String::from_utf8_lossy(&answer[..end]);
    let length = head.lines().filter_map(|l| l.split_once(':')).find(|(name, _)| name.eq_ignore_ascii_case("content-length"));
    length.and_then(|(_, length)| length.trim().parse::<usize>().ok()).is_some_and(|length| answer.len() - end - 4 >= length)
}

#[cfg(target_os = "linux")]
pub(crate) fn get(stream: &mut dyn Wire, ip: Ipv4Addr, path: &str) -> Option<Vec<u8>> {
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
        // Some keep the connection open.
        if whole(&all) {
            break;
        }
    }
    let end = all.windows(4).position(|w| w == b"\r\n\r\n")?;
    let ok = all.starts_with(b"HTTP/1.") && all.get(9..12) == Some(b"200");
    ok.then(|| all.split_off(end + 4))
}

/// A connection that carries messages, and its socket to set or cut.
#[cfg(target_os = "linux")]
pub(crate) struct Line {
    pub socket: WebSocket<Box<dyn Wire>>,
    pub raw: TcpStream,
}

#[cfg(target_os = "linux")]
impl Line {
    pub fn shake(stream: Box<dyn Wire>, raw: TcpStream, url: &str) -> Result<Self> {
        let config = tungstenite::protocol::WebSocketConfig::default().max_message_size(Some(MOST));
        let (socket, _) = tungstenite::client::client_with_config(url, stream, Some(config)).map_err(|_| Problem::Unreachable)?;
        Ok(Self { socket, raw })
    }

    pub fn send(&mut self, message: &Value) -> Result<()> {
        self.socket.send(Message::text(message.to_string())).map_err(|_| Problem::Unreachable)
    }

    /// `None` when nothing came in time; what is no message counts for nothing.
    pub fn next(&mut self) -> Result<Option<Value>> {
        let (start, limit) = (Instant::now(), self.raw.read_timeout().ok().flatten());
        loop {
            match self.socket.read() {
                Ok(Message::Close(_)) => return Err(Problem::Unreachable),
                Ok(Message::Text(text)) => {
                    if let Ok(said) = serde_json::from_str(&text) {
                        return Ok(Some(said));
                    }
                }
                Ok(_) => {}
                Err(Error::Io(e)) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => return Ok(None),
                Err(_) => return Err(Problem::Unreachable),
            }
            if limit.is_some_and(|limit| start.elapsed() >= limit) {
                return Ok(None);
            }
        }
    }
}

pub(crate) enum Order {
    /// Dropped once [`late`].
    Press(Key, Instant),
    Back,
    Off,
}

pub(crate) const LATE: Duration = Duration::from_secs(1);

/// A press that waited this long would be for something else by now.
pub(crate) fn late(at: Instant) -> bool {
    at.elapsed() > LATE
}

/// The TV shows an app opened from here. Dropped, it lets go of the TV.
pub struct Relay {
    /// As it now is, to keep.
    pub tv: Tv,
    orders: Sender<Order>,
    screen: Screen,
    /// Cut with it: the one who listens to an LG.
    watched: Option<Arc<Watched>>,
    paused: bool,
    opened: Instant,
}

/// What the buttons and the one who watches the TV share.
#[derive(Clone, Default)]
pub(crate) struct Screen {
    /// The app is on screen: before and after, its buttons would come back through the HDMI cable.
    pub away: Arc<AtomicBool>,
    pub pressed: Arc<Mutex<Option<Instant>>>,
}

impl Screen {
    pub fn pressed_lately(&self, within: Duration) -> bool {
        self.pressed.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|at| at.elapsed() < within)
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.watched.iter().for_each(|w| w.cut());
    }
}

/// Has the Home button of a TV's own remote until dropped.
pub struct HomeButton(Arc<Watched>);

impl Drop for HomeButton {
    fn drop(&mut self) {
        self.0.cut();
    }
}

/// The TV no longer opens its home page: `pressed` runs instead. Only a Fire TV lets that be done.
#[cfg(target_os = "linux")]
pub fn home_button(tv: &Tv, pressed: impl Fn() + Send + 'static) -> Option<HomeButton> {
    if tv.brand != Brand::Fire {
        return None;
    }
    let (tv, watched) = (tv.clone(), Arc::new(Watched::default()));
    let listening = watched.clone();
    thread::spawn(move || firetv::listen(tv, &listening, &pressed));
    Some(HomeButton(watched))
}

#[derive(Default)]
struct Kept {
    socket: Option<TcpStream>,
    over: bool,
}

/// The connection of the one who listens to the TV.
#[derive(Default)]
pub(crate) struct Watched(Mutex<Kept>);

impl Watched {
    pub fn new(socket: &TcpStream) -> Result<Arc<Self>> {
        let watched = Arc::new(Self::default());
        if watched.renew(socket) { Ok(watched) } else { Err(Problem::Failed) }
    }

    pub fn cut(&self) {
        let mut kept = self.0.lock().unwrap_or_else(|e| e.into_inner());
        kept.over = true;
        if let Some(socket) = kept.socket.take() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    pub fn over(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).over
    }

    /// False when it was let go meanwhile.
    pub fn renew(&self, socket: &TcpStream) -> bool {
        let mut kept = self.0.lock().unwrap_or_else(|e| e.into_inner());
        kept.socket = if kept.over { None } else { socket.try_clone().ok() };
        kept.socket.is_some()
    }
}

impl Relay {
    pub(crate) fn new(tv: Tv, orders: Sender<Order>, screen: Screen, watched: Option<Arc<Watched>>) -> Self {
        Self { tv, orders, screen, watched, paused: false, opened: Instant::now() }
    }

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
        let _ = self.orders.send(Order::Press(key, Instant::now()));
    }

    /// Heard over HDMI: the TV shows the box. True when that ends it: an LG tells more, and by itself.
    pub fn shows_box(&self) -> bool {
        self.tv.brand != Brand::Lg && self.opened.elapsed() >= OPENING
    }

    /// Shows the box again.
    pub fn back(self) {
        let _ = self.orders.send(Order::Back);
    }

    pub fn turn_off(self) {
        let _ = self.orders.send(Order::Off);
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::sync::mpsc::channel;
    use std::thread;

    use super::*;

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
        assert!(!whole(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhell"));
        assert!(whole(b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhello"), "a TV may never hang up");
        assert_eq!(page(b"HTTP/1.1 404 Not Found\r\n\r\nno"), None);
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
    fn a_search_answer_counts_only_for_a_tv_the_box_knows() {
        let answer = |st: &str, server: &str| {
            format!(
                "HTTP/1.1 200 OK\r\nLocation: http://192.0.2.9:1298/\r\nSERVER: {server}\r\nUSN: uuid:0000-01::{st}\r\nST: {st}\r\n\r\n"
            )
        };
        let card = || Card { id: "0000-01".into(), port: 1298, path: "/".into() };
        assert_eq!(said(&answer(webos::SERVICE, "WebOS/4.1")), Some((Brand::Lg, card())));
        assert_eq!(said(&answer(tizen::SERVICES[1], "SHP, UPnP/1.0, Samsung UPnP SDK/1.0")), Some((Brand::Samsung, card())));
        assert_eq!(said(&answer(tizen::SERVICES[1], "Linux UPnP/1.0 Sonos")), None, "any speaker offers that service");
        assert_eq!(said(&answer("upnp:rootdevice", "Samsung")), None);
        let fire = answer(firetv::SERVICE, "Linux/2.6 UPnP/1.1 quick_ssdp/1.1");
        assert_eq!(said(&fire), None, "a stick of another brand");
        assert_eq!(said(&fire.replace("1298", "60000")).map(|(brand, _)| brand), Some(Brand::Fire));
        assert_eq!(said("HTTP/1.1 200 OK"), None);
    }

    #[test]
    fn a_tv_kept_before_there_were_brands_is_an_lg() {
        let tv: Tv = serde_json::from_str(r#"{"id":"a","key":"k"}"#).unwrap();
        assert_eq!((tv.brand, tv.key.as_str()), (Brand::Lg, "k"));
    }

    #[test]
    fn no_button_goes_to_a_tv_that_still_shows_the_box() {
        let (orders, sent) = channel();
        let screen = Screen::default();
        let mut relay = Relay::new(Tv::default(), orders, screen.clone(), None);
        relay.press(Key::Down);
        assert!(sent.try_recv().is_err());
        screen.away.store(true, Ordering::SeqCst);
        for (key, told) in [(Key::Down, Key::Down), (Key::PlayPause, Key::Pause), (Key::PlayPause, Key::Play), (Key::Ok, Key::Ok)] {
            relay.press(key);
            assert!(matches!(sent.try_recv(), Ok(Order::Press(k, _)) if k == told));
        }
    }

    #[test]
    fn a_tv_that_had_time_to_open_the_app_is_believed_over_hdmi_but_an_lg() {
        let relay = |brand, since: u64| {
            let mut relay = Relay::new(Tv { brand, ..Tv::default() }, channel().0, Screen::default(), None);
            relay.opened = Instant::now() - Duration::from_secs(since);
            relay.shows_box()
        };
        assert!(relay(Brand::Samsung, 6) && relay(Brand::Fire, 6));
        assert!(!relay(Brand::Samsung, 1) && !relay(Brand::Lg, 6));
    }
}
