//! The apps of a Fire TV, and its channels when it has a tuner: opened over the home network through its debugging port (ADB),
//! which its owner turns on in its settings and accepts once for the box.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant};

use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::KeyPair as _;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fliks_core::focus::Key;

use crate::tvs::{ACCEPT, ANSWER, Brand, Card, GUIDE, LAST, Offer, Order, Problem, Relay, Result, Screen, Tv, TvApp, Watched, dial, get};

const PORT: u16 = 5555;
/// Also the one of other brands: only a Fire TV has its card on this port.
pub(crate) const SERVICE: &str = "urn:dial-multiscreen-org:service:dial:1";
pub(crate) const CARD_PORT: u16 = 60000;

const CONNECT: u32 = u32::from_le_bytes(*b"CNXN");
const AUTH: u32 = u32::from_le_bytes(*b"AUTH");
const OPEN: u32 = u32::from_le_bytes(*b"OPEN");
const READY: u32 = u32::from_le_bytes(*b"OKAY");
const WRITE: u32 = u32::from_le_bytes(*b"WRTE");
const CLOSE: u32 = u32::from_le_bytes(*b"CLSE");
const VERSION: u32 = 0x0100_0000;
const TOKEN: u32 = 1;
const SIGNATURE: u32 = 2;
const PUBLIC_KEY: u32 = 3;
const MOST: u32 = 256 << 10;
const LATE: Duration = Duration::from_secs(1);
/// Built from `firetv/`: the TV's own tools neither give the names and icons of its apps nor hold its home page back.
const HELPERS: &[u8] = include_bytes!("../firetv/helpers.dex");
/// How often `Home` is told the box is still there.
const BEAT: Duration = Duration::from_secs(3);
/// Before a TV that went away is tried again, twice as long each time up to `RARELY`.
const AGAIN: Duration = Duration::from_secs(10);
const RARELY: Duration = Duration::from_secs(60);
/// How often a TV nobody presses anything on is looked at.
const LOOK: Duration = Duration::from_secs(2);

/// The free channels in France, by number: the TV keeps its own list to itself.
const FRANCE: [&str; 25] = [
    "TF1",
    "France 2",
    "France 3",
    "France 4",
    "France 5",
    "M6",
    "Arte",
    "LCP",
    "W9",
    "TMC",
    "TFX",
    "Gulli",
    "BFM TV",
    "CNews",
    "LCI",
    "franceinfo",
    "CStar",
    "T18",
    "Novo19",
    "TF1 Séries Films",
    "L’Équipe",
    "6ter",
    "RMC Story",
    "RMC Découverte",
    "RMC Life",
];

pub(crate) fn known(ip: Ipv4Addr, card: Card) -> Option<Tv> {
    let told = get(&mut dial(ip, card.port).ok()?, ip, &card.path)?;
    Some(Tv { brand: Brand::Fire, id: card.id, name: name(&String::from_utf8_lossy(&told)), address: ip.to_string(), ..Tv::default() })
}

fn name(card: &str) -> String {
    let name = card.split_once("<friendlyName>").and_then(|(_, rest)| rest.split_once("</")).map_or("", |(name, _)| name);
    let name = name.replace("&apos;", "'").replace("&amp;", "&").split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() { "Fire TV".into() } else { name }
}

struct Said {
    what: u32,
    from: u32,
    to: u32,
    data: Vec<u8>,
}

struct Door {
    stream: TcpStream,
    last: u32,
}

impl Door {
    fn say(&mut self, what: u32, from: u32, to: u32, data: &[u8]) -> Result<()> {
        let sum = data.iter().map(|b| u32::from(*b)).sum();
        let head = [what, from, to, data.len() as u32, sum, !what].map(u32::to_le_bytes).concat();
        self.stream.write_all(&[&head, data].concat()).map_err(|_| Problem::Unreachable)
    }

    fn hear(&mut self) -> Result<Said> {
        let mut head = [0; 24];
        self.stream.read_exact(&mut head).map_err(|_| Problem::Unreachable)?;
        let word = |at: usize| u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
        let (what, size) = (word(0), word(12));
        if word(20) != !what || size > MOST {
            return Err(Problem::Failed);
        }
        let mut data = vec![0; size as usize];
        self.stream.read_exact(&mut data).map_err(|_| Problem::Unreachable)?;
        Ok(Said { what, from: word(4), to: word(8), data })
    }

    /// Whether it says something within `limit`; an error once it hung up.
    fn talks(&self, limit: Duration) -> Result<bool> {
        let _ = self.stream.set_read_timeout(Some(limit));
        let talks = match self.stream.peek(&mut [0]) {
            Ok(0) => Err(Problem::Unreachable),
            Ok(_) => Ok(true),
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => Ok(false),
            Err(_) => Err(Problem::Unreachable),
        };
        let _ = self.stream.set_read_timeout(Some(ANSWER));
        talks
    }

    /// Gets in with `key`. One the TV does not know is shown to it when `asks`: someone accepts it there.
    fn enter(&mut self, key: &[u8], asks: bool, limit: Duration, wanted: &dyn Fn() -> bool) -> Result<()> {
        let pair = KeyPair::from_pkcs8(key).map_err(|_| Problem::Refused)?;
        self.say(CONNECT, VERSION, MOST, b"host::\0")?;
        let (start, mut tried) = (Instant::now(), 0);
        while start.elapsed() < limit && wanted() {
            // Refused there, some TVs only hang up.
            let hung_up = |p| if tried > 1 { Problem::Refused } else { p };
            if !self.talks(Duration::from_millis(500)).map_err(hung_up)? {
                continue;
            }
            let said = self.hear().map_err(hung_up)?;
            match (said.what, tried) {
                (CONNECT, _) => return Ok(()),
                (AUTH, 0) if said.from == TOKEN => self.say(AUTH, SIGNATURE, 0, &sign(key, &said.data).ok_or(Problem::Failed)?)?,
                (AUTH, 1) if asks => {
                    let modulus = modulus(pair.public_key().as_ref()).ok_or(Problem::Failed)?;
                    self.say(AUTH, PUBLIC_KEY, 0, &shown(modulus))?;
                }
                (AUTH, _) => return Err(Problem::Refused),
                _ => return Err(Problem::Unsupported),
            }
            tried += 1;
        }
        Err(Problem::Refused)
    }

    /// Runs `pressed` each time the TV would open its home page, which it no longer does, until the connection is cut.
    fn goes_home(&mut self, pressed: &dyn Fn()) -> Result<()> {
        self.last += 1;
        let (own, mut its, mut told) = (self.last, 0, Vec::new());
        self.say(OPEN, own, 0, format!("shell:{}\0", helper("Home")).as_bytes())?;
        loop {
            if !self.talks(BEAT)? {
                self.say(WRITE, own, its, b"\n")?;
                continue;
            }
            let said = self.hear()?;
            match said.what {
                READY => its = said.from,
                WRITE => {
                    self.say(READY, own, said.from, &[])?;
                    told.extend(said.data);
                    // The errors of the TV's shell come the same way.
                    while let Some(end) = told.iter().position(|b| *b == b'\n') {
                        if told.drain(..=end).as_slice().trim_ascii() == b"home" {
                            pressed();
                        }
                    }
                }
                CLOSE => return Err(Problem::Unsupported),
                _ => {}
            }
        }
    }

    /// Runs a command on the TV and gives what it printed.
    fn run(&mut self, command: &str) -> Result<String> {
        self.last += 1;
        let own = self.last;
        self.say(OPEN, own, 0, format!("shell:{command}\0").as_bytes())?;
        let (start, mut told) = (Instant::now(), Vec::new());
        while start.elapsed() < ANSWER && told.len() < MOST as usize {
            let said = self.hear()?;
            match said.what {
                _ if said.to != own => {}
                WRITE => {
                    told.extend(said.data);
                    self.say(READY, own, said.from, &[])?;
                }
                CLOSE => return Ok(String::from_utf8_lossy(&told).into()),
                _ => {}
            }
        }
        Err(Problem::Failed)
    }
}

/// The TV's token stands for a SHA-1: `aws-lc-rs` signs no such digest, the library under it does.
fn sign(pkcs8: &[u8], token: &[u8]) -> Option<Vec<u8>> {
    use aws_lc_sys::{CBS, CBS_init, EVP_PKEY_free, EVP_PKEY_get0_RSA, EVP_parse_private_key, NID_sha1, RSA_sign, RSA_size};
    if token.len() != 20 {
        return None;
    }
    let mut data = std::mem::MaybeUninit::<CBS>::uninit();
    // SAFETY: `pkcs8` outlives the reader, `out` is as long as the key, and the key is freed once, after its last use.
    unsafe {
        CBS_init(data.as_mut_ptr(), pkcs8.as_ptr(), pkcs8.len());
        let key = EVP_parse_private_key(data.as_mut_ptr());
        if key.is_null() {
            return None;
        }
        let rsa = EVP_PKEY_get0_RSA(key);
        let signed = (!rsa.is_null()).then(|| {
            let (mut out, mut size) = (vec![0; RSA_size(rsa) as usize], 0);
            let done = RSA_sign(NID_sha1, token.as_ptr(), token.len(), out.as_mut_ptr(), &mut size, rsa) == 1;
            out.truncate(size as usize);
            done.then_some(out)
        });
        EVP_PKEY_free(key);
        signed.flatten()
    }
}

/// What a 2048-bit public key written in DER has before its exponent, 65537.
fn modulus(public: &[u8]) -> Option<&[u8; 256]> {
    public.strip_suffix(&[2, 3, 1, 0, 1])?.last_chunk()
}

/// The public key as Android keeps it: its size in words, -1/n mod 2^32, n, 2^4096 mod n and the exponent.
fn shown(modulus: &[u8]) -> Vec<u8> {
    let n: Vec<u32> = modulus.rchunks(4).map(|w| w.iter().fold(0, |all, b| all << 8 | u32::from(*b))).collect();
    let inverse = (0..5).fold(1_u32, |x, _| x.wrapping_mul(2_u32.wrapping_sub(n[0].wrapping_mul(x))));
    let mut square = vec![0_u32; n.len()];
    square[0] = 1;
    for _ in 0..2 * 32 * n.len() {
        let mut carry = 0;
        for word in &mut square {
            (*word, carry) = (*word << 1 | carry, *word >> 31);
        }
        if carry == 1 || square.iter().rev().ge(n.iter().rev()) {
            let mut borrow = false;
            for (word, less) in square.iter_mut().zip(&n) {
                let (first, under) = word.overflowing_sub(*less);
                let (second, again) = first.overflowing_sub(u32::from(borrow));
                (*word, borrow) = (second, under || again);
            }
        }
    }
    let words = [&[n.len() as u32, inverse.wrapping_neg()], n.as_slice(), &square, &[65537]].concat();
    let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    format!("{} fliks\0", STANDARD.encode(bytes)).into_bytes()
}

fn reach(tv: &mut Tv, asks: bool, limit: Duration, wanted: &dyn Fn() -> bool) -> Result<Door> {
    let ip = tv.ip()?;
    let stream = dial(ip, PORT).map_err(|problem| {
        let closed = TcpStream::connect_timeout(&SocketAddrV4::new(ip, PORT).into(), LATE)
            .is_err_and(|e| e.kind() == io::ErrorKind::ConnectionRefused);
        if closed && tv.check().is_ok() { Problem::Closed } else { problem }
    })?;
    tv.check()?;
    let key = STANDARD.decode(&tv.key).map_err(|_| Problem::Refused)?;
    let mut door = Door { stream, last: 0 };
    door.enter(&key, asks, limit, wanted)?;
    Ok(door)
}

pub(crate) fn pair(tv: &Tv, offer: Offer, wanted: &dyn Fn() -> bool) -> Result<(Tv, Vec<TvApp>)> {
    let mut tv = Tv { mac: String::new(), ..tv.clone() };
    let key = KeyPair::generate(KeySize::Rsa2048).map_err(|_| Problem::Failed)?;
    let key: Pkcs8V1Der = key.as_der().map_err(|_| Problem::Failed)?;
    tv.key = STANDARD.encode(key.as_ref());
    let mut door = reach(&mut tv, true, ACCEPT, wanted)?;
    if !is_screen(&door.run("getprop ro.hdmi.device_type")?) {
        return Err(Problem::Unsupported);
    }
    match list(&mut door, offer) {
        // Without a tuner, it still has its apps and its Home button.
        Err(Problem::Unsupported) => Ok((tv, Vec::new())),
        offered => Ok((tv, offered?)),
    }
}

pub(crate) fn offered(tv: &Tv, offer: Offer) -> Result<(Tv, Vec<TvApp>)> {
    let mut tv = tv.clone();
    let offered = list(&mut tv.reach(|tv| reach(tv, false, ANSWER, &|| true))?, offer)?;
    Ok((tv, offered))
}

/// Not a stick or a set-top box, which the box is not plugged into: Android's HDMI role, 0 for a TV.
fn is_screen(roles: &str) -> bool {
    roles.trim().is_empty() || roles.trim().split(',').any(|role| role.trim() == "0")
}

/// Has the TV run `Apps`, which stays there only for that time.
fn helped(door: &mut Door, component: &str) -> Result<String> {
    door.run(&helper(&format!("Apps {component}")))
}

fn helper(class: &str) -> String {
    let dex = STANDARD.encode(HELPERS);
    format!("f=/data/local/tmp/fliks-$$.dex; echo {dex} | base64 -d > $f; CLASSPATH=$f app_process / {class} 2>/dev/null; rm -f $f")
}

/// Goes into a command, between quotes.
fn component(id: &str) -> Option<String> {
    let plain = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || "._$".contains(c));
    let (package, activity) = id.split_once('/')?;
    (plain(package) && plain(activity)).then(|| format!("'{id}'"))
}

/// One line for each: its component, then its name. The first of an app counts, the others are its settings or shortcuts.
fn installed(told: &str) -> Vec<TvApp> {
    let mut apps: Vec<TvApp> = Vec::new();
    for (id, title) in told.lines().filter_map(|l| l.split_once('\t')) {
        let package = id.split('/').next();
        if component(id).is_some() && !title.trim().is_empty() && !apps.iter().any(|a| a.id.split('/').next() == package) {
            apps.push(TvApp { id: id.into(), title: title.trim().into(), ..TvApp::default() });
        }
    }
    apps
}

pub(crate) fn icon(tv: &Tv, app: &TvApp) -> Option<Vec<u8>> {
    let told = helped(&mut reach(&mut tv.clone(), false, ANSWER, &|| true).ok()?, &component(&app.id)?).ok()?;
    STANDARD.decode(told.trim()).ok().filter(|icon| !icon.is_empty())
}

fn list(door: &mut Door, offer: Offer) -> Result<Vec<TvApp>> {
    if offer == Offer::Apps {
        let apps = installed(&helped(door, "")?);
        return if apps.is_empty() { Err(Problem::Failed) } else { Ok(apps) };
    }
    // Some TVs have none.
    if !door.run("pm list features")?.lines().any(|l| l.trim() == "feature:android.hardware.tv.tuner") {
        return Err(Problem::Unsupported);
    }
    Ok(numbered(door.run("getprop persist.sys.timezone")?.trim()))
}

fn numbered(zone: &str) -> Vec<TvApp> {
    let app = |id: String, title: &str| TvApp { id, title: title.into(), ..TvApp::default() };
    let name = |n: usize| if zone == "Europe/Paris" { FRANCE.get(n - 1).map(|name| (*name).into()) } else { Some(n.to_string()) };
    let channels = (1..=30).map_while(|n| name(n).map(|name: String| app(format!("channel/{n}"), &name)));
    std::iter::once(app(GUIDE.into(), "Guide")).chain(channels).collect()
}

/// What has the TV show it; only a number or a component goes into the command.
fn command(id: &str) -> Option<String> {
    const VIEW: &str = "am start -a android.intent.action.VIEW";
    const PLAYER: &str = "com.amazon.tv.livetv/.TvChannelsPlayerActivityAlias";
    if id == GUIDE {
        return Some(format!("{VIEW} -n com.amazon.tv.livetv/.GuideWrapperActivity -d livetv://showGuideButtonContent"));
    }
    // The TV button of any Android remote.
    if id == LAST {
        return Some("input keyevent 170".into());
    }
    if let Some(component) = component(id).filter(|_| !id.starts_with("channel/")) {
        return Some(format!("am start -a android.intent.action.MAIN -c android.intent.category.LEANBACK_LAUNCHER -n {component}"));
    }
    // ponytail: the TV's own index, which is the number as long as its scan left no gap; its real list is closed to ADB.
    let number: u16 = id.strip_prefix("channel/")?.parse().ok()?;
    // Its public address, `content://android.media.tv/channel/`, is tuned to again over each channel its remote asks for next.
    Some(format!("{VIEW} -n {PLAYER} -d 'livetv://tuneByProvider?provider=local.tifid&providerId={number}&source=TIF_CHANNEL_ID'"))
}

pub(crate) fn open(tv: &Tv, id: &str, ended: impl FnOnce() + Send + 'static) -> Result<Relay> {
    let command = command(id).ok_or(Problem::Failed)?;
    let mut tv = tv.clone();
    let mut door = tv.reach(|tv| reach(tv, true, ACCEPT, &|| true))?;
    let told = door.run(&command)?;
    if told.contains("Error") || told.contains("Exception") {
        return Err(Problem::Failed);
    }
    let (orders, todo) = channel();
    let screen = Screen::default();
    screen.away.store(true, Ordering::SeqCst);
    let shown = screen.away.clone();
    let live = [GUIDE, LAST].contains(&id) || id.starts_with("channel/");
    thread::spawn(move || {
        obey(&mut door, live, &shown, &todo);
        shown.store(false, Ordering::SeqCst);
        ended();
    });
    Ok(Relay::new(tv, orders, screen, None))
}

/// Has the Home button of the TV's own remote until `watched` is cut, wherever the TV is and each time it comes back.
pub(crate) fn listen(mut tv: Tv, watched: &Watched, pressed: &dyn Fn()) {
    let mut wait = AGAIN;
    while !watched.over() {
        let start = Instant::now();
        if let Ok(mut door) = tv.reach(|tv| reach(tv, false, ANSWER, &|| true)) {
            if !watched.renew(&door.stream) {
                return;
            }
            if let Err(problem) = door.goes_home(pressed) {
                eprintln!("Fire TV, Home button: {problem:?}");
            }
        }
        if start.elapsed() > RARELY {
            wait = AGAIN;
        }
        if !watched.over() {
            thread::sleep(wait);
            wait = (wait * 2).min(RARELY);
        }
    }
}

/// Returns once the TV went away, or nobody presses any more.
fn obey(door: &mut Door, live: bool, away: &AtomicBool, todo: &Receiver<Order>) {
    loop {
        let done = match todo.recv_timeout(LOOK) {
            // Late: it would be for something else by now.
            Ok(Order::Press(_, at)) if at.elapsed() > LATE || !away.load(Ordering::SeqCst) => Ok(()),
            Ok(Order::Press(key, _)) => button(key, live).map_or(Ok(()), |code| door.run(&format!("input keyevent {code}")).map(drop)),
            // The box takes the screen over HDMI.
            Ok(Order::Back) => Ok(()),
            Ok(Order::Off) => door.run("input keyevent 223").map(drop),
            Err(RecvTimeoutError::Timeout) => {
                door.talks(Duration::from_millis(1)).and_then(|talks| if talks { door.hear().map(drop) } else { Ok(()) })
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if let Err(problem) = done {
            eprintln!("Fire TV: {problem:?}");
            return;
        }
    }
}

/// On a `live` channel, which cannot be wound, Forward and Rewind go to the next and the one before.
fn button(key: Key, live: bool) -> Option<u8> {
    Some(match key {
        Key::Forward if live => 166,
        Key::Rewind if live => 167,
        Key::Up => 19,
        Key::Down => 20,
        Key::Left => 21,
        Key::Right => 22,
        Key::Ok => 23,
        Key::Back => 4,
        Key::Menu => 82,
        Key::Play => 126,
        Key::Pause => 127,
        Key::Stop => 86,
        Key::Rewind => 89,
        Key::Forward => 90,
        Key::VolumeUp => 24,
        Key::VolumeDown => 25,
        Key::Mute => 164,
        Key::PlayPause | Key::Home | Key::Power | Key::Channels => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use aws_lc_rs::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
    use aws_lc_rs::signature::{RSA_PKCS1_2048_8192_SHA1_FOR_LEGACY_USE_ONLY, UnparsedPublicKey};

    use super::*;

    fn key() -> (Vec<u8>, KeyPair) {
        let pair = KeyPair::generate(KeySize::Rsa2048).unwrap();
        let der: Pkcs8V1Der = pair.as_der().unwrap();
        (der.as_ref().to_vec(), pair)
    }

    /// A TV that runs `script` for the one that connects.
    fn tv(script: impl FnOnce(Door) + Send + 'static) -> Door {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || script(Door { stream: listener.accept().unwrap().0, last: 0 }));
        Door { stream: dial(Ipv4Addr::LOCALHOST, port).unwrap(), last: 0 }
    }

    /// Answers one command, after a word for another one; gives the command.
    fn answer(door: &mut Door, with: &str) -> String {
        let asked = door.hear().unwrap();
        assert_eq!(asked.what, OPEN);
        door.say(WRITE, 9, asked.from + 7, b"other").unwrap();
        door.say(READY, 9, asked.from, &[]).unwrap();
        door.say(WRITE, 9, asked.from, with.as_bytes()).unwrap();
        assert_eq!(door.hear().unwrap().what, READY);
        door.say(CLOSE, 9, asked.from, &[]).unwrap();
        String::from_utf8(asked.data).unwrap()
    }

    #[test]
    fn the_tv_knows_the_box_by_its_signature() {
        let (der, pair) = key();
        let public = pair.public_key().as_ref().to_vec();
        let mut door = tv(move |mut tv| {
            assert_eq!(tv.hear().unwrap().what, CONNECT);
            tv.say(AUTH, TOKEN, 0, digest(&SHA1_FOR_LEGACY_USE_ONLY, b"token").as_ref()).unwrap();
            let said = tv.hear().unwrap();
            assert_eq!((said.what, said.from), (AUTH, SIGNATURE));
            UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA1_FOR_LEGACY_USE_ONLY, public).verify(b"token", &said.data).unwrap();
            tv.say(CONNECT, VERSION, MOST, b"device::").unwrap();
        });
        assert_eq!(door.enter(&der, false, ANSWER, &|| true), Ok(()));
    }

    #[test]
    fn an_unknown_box_shows_its_key_only_to_pair() {
        let (der, _) = key();
        let enter = |asks, accepted: bool| {
            let mut door = tv(move |mut tv| {
                tv.hear().unwrap();
                for _ in 0..2 {
                    tv.say(AUTH, TOKEN, 0, &[7; 20]).unwrap();
                    let Ok(said) = tv.hear() else { return };
                    if said.from == PUBLIC_KEY {
                        assert!(said.data.ends_with(b" fliks\0"));
                        if accepted {
                            tv.say(CONNECT, VERSION, MOST, b"device::").unwrap();
                        }
                    }
                }
            });
            door.enter(&der, asks, ANSWER, &|| true)
        };
        assert_eq!(enter(false, true), Err(Problem::Refused));
        assert_eq!(enter(true, true), Ok(()));
        assert_eq!(enter(true, false), Err(Problem::Refused), "it hung up");
    }

    #[test]
    fn the_key_is_shown_as_android_writes_it() {
        let modulus = modulus(key().1.public_key().as_ref()).unwrap().to_vec();
        let shown = String::from_utf8(shown(&modulus)).unwrap();
        let bytes = STANDARD.decode(shown.strip_suffix(" fliks\0").unwrap()).unwrap();
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        assert_eq!((bytes.len(), word(0), word(520)), (524, 64, 65537));
        assert!(bytes[8..264].iter().rev().eq(&modulus));
        assert_eq!(word(8).wrapping_mul(word(4)), u32::MAX, "-1/n");
        assert!(bytes[264..520].iter().rev().lt(modulus.iter()));
    }

    #[test]
    fn only_a_tv_with_a_tuner_has_channels() {
        let mut door = tv(|mut tv| {
            answer(&mut tv, "feature:amazon.hardware.fire_tv\r\nfeature:android.hardware.tv.tuner\r\n");
            assert_eq!(answer(&mut tv, "Europe/Paris\n"), "shell:getprop persist.sys.timezone\0");
            answer(&mut tv, "feature:amazon.hardware.fire_tv\n");
        });
        let channels = list(&mut door, Offer::Channels).unwrap();
        assert_eq!((channels.len(), channels[0].id.as_str()), (26, GUIDE));
        assert_eq!((channels[16].id.as_str(), channels[16].title.as_str()), ("channel/16", "franceinfo"));
        assert_eq!(list(&mut door, Offer::Channels), Err(Problem::Unsupported));
        assert_eq!(numbered("Europe/Berlin").last().unwrap().title, "30");
    }

    #[test]
    fn an_app_counts_once_by_its_name_on_the_tv() {
        let told =
            "com.a/.Main\tFilms\r\ncom.a/.Settings\tFilms\ncom.b/com.c.Main$1\tMusic\ncom.d/.Main;reboot\tBad\ncom.e/.Main\t \nerror\n";
        let mut door = tv(move |mut tv| {
            assert!(answer(&mut tv, told).contains("app_process / Apps  2>"));
        });
        let apps = list(&mut door, Offer::Apps).unwrap();
        assert_eq!(
            apps.iter().map(|a| (a.id.as_str(), a.title.as_str())).collect::<Vec<_>>(),
            [("com.a/.Main", "Films"), ("com.b/com.c.Main$1", "Music")]
        );
        assert!(command("com.b/com.c.Main$1").unwrap().ends_with("-n 'com.b/com.c.Main$1'"));
    }

    #[test]
    fn only_a_number_goes_into_the_command() {
        assert!(command("channel/16").unwrap().contains("&providerId=16&"));
        assert!(command(GUIDE).is_some() && command(LAST).is_some());
        assert_eq!(command("channel/1;reboot"), None);
        assert_eq!(command("com.app"), None);
    }

    #[test]
    fn a_button_is_sent_unless_it_is_late_and_it_ends_when_the_tv_hangs_up() {
        let (tell, told) = channel();
        let mut door = tv(move |mut tv| {
            for _ in 0..3 {
                tell.send(answer(&mut tv, "")).unwrap();
            }
        });
        let (orders, todo) = channel();
        let now = Instant::now();
        orders.send(Order::Press(Key::Up, now - 2 * LATE)).unwrap();
        orders.send(Order::Press(Key::Home, now)).unwrap();
        orders.send(Order::Press(Key::Down, now)).unwrap();
        orders.send(Order::Press(Key::Forward, now)).unwrap();
        orders.send(Order::Off).unwrap();
        obey(&mut door, true, &AtomicBool::new(true), &todo);
        assert_eq!(button(Key::Forward, false), Some(90));
        assert_eq!(
            told.iter().collect::<Vec<_>>(),
            ["shell:input keyevent 20\0", "shell:input keyevent 166\0", "shell:input keyevent 223\0"]
        );
    }

    #[test]
    fn the_home_button_of_the_tv_is_heard_each_time_until_the_connection_is_cut() {
        let mut door = tv(|mut tv| {
            let asked = tv.hear().unwrap();
            tv.say(READY, 9, asked.from, &[]).unwrap();
            for said in ["sh: base64: not found\nho", "me\nhome\n"] {
                tv.say(WRITE, 9, asked.from, said.as_bytes()).unwrap();
                assert_eq!(tv.hear().unwrap().what, READY);
            }
            let beat = tv.hear().unwrap();
            assert_eq!((beat.what, beat.to), (WRITE, 9), "the TV takes its button back from a box that says nothing");
        });
        let times = std::cell::Cell::new(0);
        assert!(door.goes_home(&|| times.set(times.get() + 1)).is_err());
        assert_eq!(times.get(), 2);
        let watched = Watched::new(&door.stream).unwrap();
        watched.cut();
        assert!(watched.over() && !watched.renew(&door.stream), "it is not taken up again");
    }

    #[test]
    fn a_stick_is_not_the_screen_the_box_is_plugged_into() {
        assert!(is_screen("0\n") && is_screen("0,5\n") && is_screen("\n"), "one that does not say is taken");
        assert!(!is_screen("4\n") && !is_screen("4,5\n"));
    }

    #[test]
    fn its_name_is_the_one_its_owner_gave() {
        assert_eq!(name("<friendlyName>Fire TV  - Salon &amp; co</friendlyName>"), "Fire TV - Salon & co");
        assert_eq!(name(""), "Fire TV");
    }
}
