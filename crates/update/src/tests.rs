//! Against a local HTTP server, with real keys and bundles (openssl, tar, sha256sum).

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use crate::fetch::{Config, Kind, Now, SERVER_MODEL, probe, step};

#[derive(Clone)]
enum Answer {
    Body(Vec<u8>),
    /// Announces the whole body, sends the first bytes and drops the line: once.
    Cut(Vec<u8>, usize),
    Redirect(String),
    /// A 503 with this `Retry-After`.
    Busy(u64),
}

#[derive(Default)]
struct Site {
    routes: HashMap<String, Answer>,
    /// Path and headers of each request.
    seen: Vec<(String, String)>,
}

fn serve() -> (String, Arc<Mutex<Site>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let site = Arc::new(Mutex::new(Site::default()));
    let shared = site.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut first, mut headers) = (String::new(), String::new());
            reader.read_line(&mut first).unwrap();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) <= 2 {
                    break;
                }
                headers += &line.to_ascii_lowercase();
            }
            let path = first.split(' ').nth(1).unwrap_or_default().to_string();
            let mut site = shared.lock().unwrap();
            site.seen.push((path.clone(), headers.clone()));
            let from = headers.lines().find_map(|l| l.strip_prefix("range: bytes=")?.strip_suffix('-')?.parse::<usize>().ok());
            let answer = site.routes.get(&path).cloned();
            let head = |status: &str, length: usize| format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n");
            let (head, body) = match answer {
                None => (head("404 Not Found", 0), vec![]),
                Some(Answer::Redirect(to)) => {
                    (format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"), vec![])
                }
                Some(Answer::Busy(wait)) => {
                    (head("503 Service Unavailable", 0).replace("\r\n\r\n", &format!("\r\nRetry-After: {wait}\r\n\r\n")), vec![])
                }
                Some(Answer::Cut(body, sent)) => {
                    site.routes.insert(path, Answer::Body(body.clone()));
                    (head("200 OK", body.len()), body[..sent].to_vec())
                }
                Some(Answer::Body(body)) => match from {
                    Some(from) if from < body.len() => (head("206 Partial Content", body.len() - from), body[from..].to_vec()),
                    Some(_) => (head("416 Range Not Satisfiable", 0), vec![]),
                    None => (head("200 OK", body.len()), body),
                },
            };
            let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(&body));
        }
    });
    (base, site)
}

fn sh(dir: &Path, command: &str) {
    assert!(Command::new("sh").args(["-ec", command]).current_dir(dir).status().unwrap().success(), "{command}");
}

/// A box on 1.0.0, idle, and a place where 1.1.0 is published.
struct Bench {
    dir: PathBuf,
    cfg: Config,
    base: String,
    site: Arc<Mutex<Site>>,
    uptime: u64,
    time: u64,
    app_failed: bool,
}

/// What differs from a good release.
struct Release {
    key: &'static str,
    model: &'static str,
    variant: &'static str,
    version: &'static str,
    kind: &'static str,
    extra: &'static str,
    size: Option<u64>,
}

const GOOD: Release = Release { key: "main", model: "pi4", variant: "release", version: "1.1.0", kind: "os", extra: "", size: None };

impl Bench {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("fliks-fetch-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for d in ["etc/fliks", "data/update", "data/config/fliks-tv", "app", "build"] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        for key in ["main", "spare", "other"] {
            sh(
                &dir,
                &format!(
                    "openssl ecparam -name prime256v1 -genkey -noout -out {key}.key && openssl ec -in {key}.key -pubout -out {key}.pub 2>/dev/null"
                ),
            );
        }
        sh(&dir, "cp main.pub etc/fliks/update.pub; cp spare.pub etc/fliks/update-spare.pub");
        fs::write(dir.join("etc/fliks-device"), "model=pi4\nname=Fliks Box\n").unwrap();
        fs::write(dir.join("etc/fliks/release"), "VERSION=1.0.0\nVARIANT=release\n").unwrap();
        fs::write(dir.join("app/idle"), "").unwrap();
        let (base, site) = serve();
        let cfg = Config {
            kind: Kind::System,
            etc: dir.join("etc"),
            data: dir.join("data"),
            update: dir.join("data/update"),
            server: dir.join("server"),
            result: dir.join("state"),
            run: dir.join("run"),
            app_run: dir.join("app"),
            damaged: dir.join("fliks-data.state"),
            installing: dir.join("fliks-update.installing"),
            synced: dir.join("synchronized"),
            url: base.clone(),
            own: "http://127.0.0.1:4848".into(),
        };
        Self { dir, cfg, base, site, uptime: 600, time: 1_000_000, app_failed: false }
    }

    /// Manifest, signature and bundle.
    fn release(&self, r: &Release) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let build = self.dir.join("build");
        sh(&build, "head -c 300000 /dev/urandom > root.squashfs; head -c 1000 /dev/urandom > boot.vfat.gz");
        let manifest = |size: u64| {
            sh(
                &build,
                &format!(
                    "printf 'format=1\\nkind={}\\nvariant={}\\nmodel={}\\nversion={}\\n{}url={}/bundle\\nsize={size}\\n' > manifest
                 sha256sum boot.vfat.gz root.squashfs >> manifest
                 openssl dgst -sha256 -sign ../{}.key -out manifest.sig manifest
                 tar -cf bundle.tar manifest manifest.sig boot.vfat.gz root.squashfs",
                    r.kind, r.variant, r.model, r.version, r.extra, self.base, r.key
                ),
            );
            fs::metadata(build.join("bundle.tar")).unwrap().len()
        };
        let size = manifest(r.size.unwrap_or(100_000));
        if r.size.is_none() {
            assert_eq!(manifest(size), size);
        }
        let file = |n: &str| fs::read(build.join(n)).unwrap();
        (file("manifest"), file("manifest.sig"), file("bundle.tar"))
    }

    fn route(&self, path: &str, answer: Answer) {
        self.site.lock().unwrap().routes.insert(path.into(), answer);
    }

    fn publish(&self, r: &Release) -> Vec<u8> {
        let (manifest, sig, bundle) = self.release(r);
        // Where this box looks, whatever the release says it is for.
        let model = if self.cfg.kind == Kind::Server { SERVER_MODEL } else { "pi4" };
        self.route(&format!("/v1/{model}/stable/manifest"), Answer::Body(manifest));
        self.route(&format!("/v1/{model}/stable/manifest.sig"), Answer::Body(sig));
        self.route("/bundle", Answer::Body(bundle.clone()));
        bundle
    }

    fn step(&mut self) {
        step(&self.cfg, &Now { uptime: self.uptime, time: self.time, app_failed: self.app_failed }).unwrap();
    }

    fn later(&mut self, seconds: u64) {
        self.uptime += seconds;
        self.step();
    }

    fn status(&self) -> String {
        fs::read_to_string(self.cfg.run.join("status")).unwrap_or_default()
    }

    fn flag(&self, name: &str) {
        fs::create_dir_all(&self.cfg.update).unwrap();
        fs::write(self.cfg.update.join(name), "").unwrap();
    }

    fn file(&self, name: &str) -> Option<Vec<u8>> {
        fs::read(self.cfg.update.join(name)).ok()
    }

    fn asked(&self, path: &str) -> usize {
        self.site.lock().unwrap().seen.iter().filter(|s| s.0 == path).count()
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn downloads_then_installs_after_two_idle_hours() {
    let mut b = Bench::new("idle");
    let bundle = b.publish(&GOOD);
    b.step();
    assert_eq!(b.status(), "state=ready\nversion=1.1.0\n");
    assert_eq!(b.file("bundle.part"), Some(bundle.clone()));
    b.later(2 * 3600 - 1);
    assert_eq!(b.file("bundle.tar"), None);
    b.later(1);
    assert_eq!(b.file("bundle.tar"), Some(bundle));
    assert_eq!(b.file("bundle.part"), None);
    // The updater has it: nothing else moves.
    let requests = b.site.lock().unwrap().seen.len();
    b.later(7 * 3600);
    assert_eq!(b.site.lock().unwrap().seen.len(), requests);
    // Nothing about the box.
    let seen = &b.site.lock().unwrap().seen;
    assert!(seen.iter().all(|s| s.1.contains("user-agent: fliks\r\n") && !s.1.contains("x-") && !s.0.contains('?')), "{seen:?}");
}

#[test]
fn a_key_press_restarts_the_two_hours_and_playing_holds_the_download() {
    let mut b = Bench::new("playing");
    b.publish(&GOOD);
    fs::remove_file(b.cfg.app_run.join("idle")).unwrap();
    b.step();
    assert_eq!((b.asked("/bundle"), b.file("bundle.part")), (0, None));
    b.flag("now");
    b.later(60);
    assert_eq!(b.asked("/bundle"), 0);

    fs::write(b.cfg.app_run.join("idle"), "").unwrap();
    b.later(60);
    assert_eq!(b.status(), "state=ready\nversion=1.1.0\n");
    b.later(3600);
    let file = fs::File::options().write(true).open(b.cfg.app_run.join("idle")).unwrap();
    file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(9)).unwrap();
    b.later(3600);
    b.later(3600);
    assert_eq!(b.file("bundle.tar"), None);
    b.flag("now");
    b.later(60);
    assert!(b.file("bundle.tar").is_some());
}

#[test]
fn nothing_moves_while_an_update_is_installed() {
    let mut b = Bench::new("installing");
    b.publish(&GOOD);
    fs::write(&b.cfg.installing, "").unwrap();
    b.step();
    assert_eq!((b.asked("/v1/pi4/stable/manifest"), b.file("bundle.part")), (0, None));
}

#[test]
fn an_app_that_gave_up_gets_the_fix_at_once() {
    let mut b = Bench::new("crashed");
    b.publish(&GOOD);
    fs::remove_file(b.cfg.app_run.join("idle")).unwrap();
    b.app_failed = true;
    b.step();
    assert!(b.file("bundle.tar").is_some());
}

#[test]
fn a_damaged_data_partition_fetches_nothing() {
    let mut b = Bench::new("damaged");
    b.publish(&GOOD);
    fs::write(&b.cfg.damaged, "state=damaged\n").unwrap();
    b.flag("check");
    b.step();
    assert_eq!((b.asked("/v1/pi4/stable/manifest"), b.file("bundle.part"), b.file("check")), (0, None, None));
}

#[test]
fn refuses_what_is_not_for_the_box() {
    let cases = [
        ("key", Release { key: "other", ..GOOD }, "state=error\nreason=refused\n"),
        ("model", Release { model: "rk3576", ..GOOD }, "state=error\nreason=refused\n"),
        ("dev", Release { variant: "dev", ..GOOD }, "state=error\nreason=refused\n"),
        ("older", Release { version: "0.9.0", ..GOOD }, "state=idle\n"),
        ("same", Release { version: "1.0.0", ..GOOD }, "state=idle\n"),
    ];
    for (name, release, status) in cases {
        let mut b = Bench::new(name);
        b.publish(&release);
        b.flag("now");
        b.step();
        assert_eq!((b.status(), b.asked("/bundle"), b.file("bundle.part")), (status.into(), 0, None), "{name}");
    }
}

#[test]
fn takes_the_spare_key_and_the_beta_channel() {
    let mut b = Bench::new("spare");
    let (manifest, sig, bundle) = b.release(&Release { key: "spare", ..GOOD });
    b.route("/v1/pi4/beta/manifest", Answer::Body(manifest));
    b.route("/v1/pi4/beta/manifest.sig", Answer::Body(sig));
    b.route("/bundle", Answer::Body(bundle));
    b.step();
    assert_eq!(b.status(), "state=error\nreason=unpublished\n");
    assert!(!probe(&b.cfg));
    fs::write(b.cfg.data.join("update/channel"), "beta\n").unwrap();
    b.flag("check");
    b.step();
    assert_eq!(b.status(), "state=ready\nversion=1.1.0\n");
    assert!(probe(&b.cfg));
}

#[test]
fn a_cut_download_resumes() {
    let mut b = Bench::new("cut");
    let bundle = b.publish(&GOOD);
    b.route("/bundle", Answer::Cut(bundle.clone(), 4000));
    b.step();
    assert_eq!(b.status(), "state=error\nversion=1.1.0\nreason=download\n");
    assert_eq!(b.file("bundle.part").map(|p| p.len()), Some(4000));
    b.later(60);
    assert_eq!(b.file("bundle.part"), Some(bundle));
    assert!(b.site.lock().unwrap().seen.last().unwrap().1.contains("range: bytes=4000-"));
}

#[test]
fn follows_a_redirect_and_resumes_through_it() {
    let mut b = Bench::new("redirect");
    let bundle = b.publish(&GOOD);
    b.route("/asset", Answer::Body(bundle.clone()));
    b.route("/bundle", Answer::Redirect(format!("{}/asset", b.base)));
    // A part is only kept beside the manifest it belongs to.
    b.flag("off");
    b.step();
    fs::write(b.cfg.data.join("update/bundle.part"), &bundle[..4000]).unwrap();
    fs::remove_file(b.cfg.data.join("update/off")).unwrap();
    b.later(60);
    assert_eq!(b.file("bundle.part"), Some(bundle));
    assert!(b.site.lock().unwrap().seen.iter().any(|s| s.0 == "/asset" && s.1.contains("range: bytes=4000-")));
}

#[test]
fn never_keeps_a_wrong_bundle() {
    // The release signs the bundle's size.
    type Change = fn(Vec<u8>) -> Vec<u8>;
    let cases: [(&str, Change, &str); 3] = [
        (
            "truncated",
            |mut b| {
                b.truncate(b.len() / 2);
                b
            },
            "download",
        ),
        (
            "oversized",
            |mut b| {
                b.extend([0; 100_000]);
                b
            },
            "oversized",
        ),
        (
            "altered",
            |mut b| {
                let at = b.len() / 2;
                b[at] ^= 1;
                b
            },
            "corrupted",
        ),
    ];
    for (name, change, reason) in cases {
        let mut b = Bench::new(name);
        let bundle = b.publish(&GOOD);
        b.route("/bundle", Answer::Body(change(bundle)));
        b.flag("now");
        b.step();
        assert_eq!(b.status(), format!("state=error\nversion=1.1.0\nreason={reason}\n"), "{name}");
        assert_eq!(b.file("bundle.tar"), None);
        if name != "truncated" {
            assert_eq!((b.file("bundle.part"), b.file("manifest").is_some()), (None, true), "{name}");
            b.later(60);
            assert_eq!(b.asked("/bundle"), 1, "{name}: fetched again at once");
            b.later(8 * 3600);
            assert_eq!(b.asked("/bundle"), 2, "{name}: not tried at the next check");
        } else {
            // What grew is resumed at once, what did not waits an hour.
            b.later(60);
            let requests = b.asked("/bundle");
            b.later(60);
            assert_eq!(b.asked("/bundle"), requests);
        }
    }
}

#[test]
fn refuses_a_bundle_larger_than_the_free_space() {
    let mut b = Bench::new("space");
    b.publish(&Release { size: Some(u64::MAX / 4), ..GOOD });
    b.step();
    assert_eq!((b.status(), b.asked("/bundle")), ("state=error\nversion=1.1.0\nreason=space\n".into(), 0));
}

#[test]
fn skips_a_version_that_failed_three_times_until_try_again() {
    let mut b = Bench::new("tries");
    b.publish(&GOOD);
    fs::write(&b.cfg.result, "result=returned\nversion=1.1.0\ntries=2\n").unwrap();
    b.step();
    assert_eq!(b.status(), "state=ready\nversion=1.1.0\n");
    fs::write(&b.cfg.result, "result=failed\nversion=1.1.0\ntries=3\n").unwrap();
    b.flag("check");
    b.later(60);
    assert_eq!((b.status(), b.file("bundle.part")), ("state=idle\nversion=1.1.0\nreason=failed\n".into(), None));
    b.flag("retry");
    b.later(60);
    assert_eq!(b.status(), "state=ready\nversion=1.1.0\n");
    fs::write(&b.cfg.result, "result=failed\nversion=1.1.0\ntries=6\n").unwrap();
    b.flag("check");
    b.later(60);
    assert_eq!(b.status(), "state=idle\nversion=1.1.0\nreason=failed\n");
}

#[test]
fn checks_again_after_six_to_seven_hours() {
    let mut b = Bench::new("rhythm");
    b.step();
    b.later(6 * 3600 - 1);
    assert_eq!(b.asked("/v1/pi4/stable/manifest"), 1);
    b.later(3601);
    assert_eq!(b.asked("/v1/pi4/stable/manifest"), 2);
}

#[test]
fn an_app_that_gave_up_is_repaired_with_automatic_updates_off() {
    let mut b = Bench::new("crashed-off");
    b.publish(&GOOD);
    fs::remove_file(b.cfg.app_run.join("idle")).unwrap();
    b.flag("off");
    b.app_failed = true;
    b.step();
    assert!(b.file("bundle.tar").is_some());
}

#[test]
fn automatic_off_waits_for_update_now() {
    let mut b = Bench::new("off");
    b.publish(&GOOD);
    b.flag("off");
    b.step();
    assert_eq!((b.status(), b.asked("/bundle")), ("state=idle\nversion=1.1.0\n".into(), 0));
    b.flag("now");
    b.later(60);
    assert!(b.file("bundle.tar").is_some());
}

#[test]
fn takes_the_bridge_release_for_an_unknown_key_only() {
    let mut b = Bench::new("bridge");
    b.flag("off");
    let publish = |b: &Bench, folder: &str, r: &Release| {
        let (manifest, sig, _) = b.release(r);
        b.route(&format!("/v1/pi4/{folder}/manifest"), Answer::Body(manifest));
        b.route(&format!("/v1/pi4/{folder}/manifest.sig"), Answer::Body(sig));
    };
    // A wrong model is refused as it is.
    publish(&b, "stable", &Release { model: "rk3576", ..GOOD });
    b.step();
    assert_eq!((b.status(), b.asked("/v1/pi4/bridge/manifest")), ("state=error\nreason=refused\n".into(), 0));

    publish(&b, "stable", &Release { key: "other", version: "1.3.0", ..GOOD });
    b.flag("check");
    b.later(60);
    assert_eq!(b.status(), "state=error\nreason=refused\n");
    publish(&b, "bridge", &Release { version: "1.2.0", ..GOOD });
    b.flag("check");
    b.later(60);
    assert_eq!(b.status(), "state=idle\nversion=1.2.0\n");
    // Never an older one, which would say the box is up to date.
    publish(&b, "bridge", &Release { version: "1.0.0", ..GOOD });
    b.flag("check");
    b.later(60);
    assert_eq!(b.status(), "state=error\nreason=refused\n");

    publish(&b, "stable", &GOOD);
    let before = b.asked("/v1/pi4/bridge/manifest");
    b.flag("check");
    b.later(60);
    assert_eq!((b.status(), b.asked("/v1/pi4/bridge/manifest")), ("state=idle\nversion=1.1.0\n".into(), before));
}

/// `openssl s_server` on the files of a folder, with a certificate nobody signed.
struct Https(std::process::Child, String);

impl Drop for Https {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn self_signed(dir: &Path) -> Https {
    sh(
        dir,
        "openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout tls.key -out tls.crt -days 1 -subj /CN=127.0.0.1 2>/dev/null",
    );
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let child = Command::new("openssl")
        .args(["s_server", "-quiet", "-WWW", "-cert", "tls.crt", "-key", "tls.key", "-accept", &format!("127.0.0.1:{port}")])
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let site = Https(child, format!("https://127.0.0.1:{port}"));
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    site
}

#[test]
fn checks_the_certificate_once_the_clock_is_right() {
    let mut b = Bench::new("certificate");
    let folder = b.dir.join("build/site");
    fs::create_dir_all(folder.join("v1/pi4/stable")).unwrap();
    let (manifest, sig, _) = b.release(&GOOD);
    fs::write(folder.join("v1/pi4/stable/manifest"), manifest).unwrap();
    fs::write(folder.join("v1/pi4/stable/manifest.sig"), sig).unwrap();
    let site = self_signed(&folder);
    b.cfg.url = site.1.clone();
    b.flag("off");
    b.step();
    assert_eq!(b.status(), "state=idle\nversion=1.1.0\n");

    fs::write(&b.cfg.synced, "").unwrap();
    b.flag("check");
    b.later(60);
    assert_eq!(b.status(), "state=error\nreason=no_source\n");

    // Days of failures: the box must still get out.
    let mark = b.cfg.update.join("uncertified");
    let since: u64 = fs::read_to_string(&mark).unwrap().parse().unwrap();
    fs::write(&mark, (since - 8 * 86400).to_string()).unwrap();
    b.flag("check");
    b.later(60);
    assert_eq!(b.status(), "state=idle\nversion=1.1.0\n");
}

#[test]
fn the_day_a_version_was_first_seen_stays() {
    let mut b = Bench::new("seen");
    b.flag("off");
    b.publish(&GOOD);
    // Forty minutes of power a day: every start forgets `/run`, the day is kept.
    for day in 0..4 {
        let _ = fs::remove_dir_all(&b.cfg.run);
        (b.uptime, b.time) = (600, 1_000_000 + day * 86400);
        b.step();
    }
    assert_eq!(b.file("seen"), Some(b"1.1.0 1000000".to_vec()));
    b.publish(&Release { version: "1.2.0", ..GOOD });
    let _ = fs::remove_dir_all(&b.cfg.run);
    b.step();
    assert_eq!(b.file("seen"), Some(format!("1.2.0 {}", b.time).into_bytes()));
}

/// Signed in to a server, with the Internet closed.
fn signed_in(b: &mut Bench) -> (String, Arc<Mutex<Site>>) {
    let (server, site) = serve();
    let session = format!(r#"{{"device_id":"d","server":"{server}","tokens":{{"accessToken":"a","refreshToken":"r"}}}}"#);
    fs::write(b.cfg.data.join("config/fliks-tv/session.json"), session).unwrap();
    b.cfg.url = "http://127.0.0.1:1".into();
    (server, site)
}

/// Publishes on the server's relay; the manifest's address is on the closed side too.
fn relay(b: &Bench, server: &Mutex<Site>) -> Vec<u8> {
    let (manifest, ..) = b.release(&GOOD);
    let text = String::from_utf8(manifest).unwrap().replace(&b.base, "http://127.0.0.1:1");
    let build = b.dir.join("build");
    fs::write(build.join("manifest"), &text).unwrap();
    sh(
        &build,
        "openssl dgst -sha256 -sign ../main.key -out manifest.sig manifest; tar -cf bundle.tar manifest manifest.sig boot.vfat.gz root.squashfs",
    );
    let file = |n: &str| fs::read(build.join(n)).unwrap();
    let mut site = server.lock().unwrap();
    for (name, body) in
        [("manifest", text.into_bytes()), ("manifest.sig", file("manifest.sig")), ("bundle?version=1.1.0", file("bundle.tar"))]
    {
        site.routes.insert(format!("/api/box/update/pi4/stable/{name}"), Answer::Body(body));
    }
    file("bundle.tar")
}

#[test]
fn waits_without_an_error_while_the_server_prepares() {
    let mut b = Bench::new("preparing");
    let (_, server) = signed_in(&mut b);
    let bundle = relay(&b, &server);
    let path = "/api/box/update/pi4/stable/bundle?version=1.1.0";
    let asked = || server.lock().unwrap().seen.iter().filter(|s| s.0 == path).count();
    server.lock().unwrap().routes.insert(path.into(), Answer::Busy(7200));
    b.step();
    assert_eq!(b.status(), "state=checking\nversion=1.1.0\n");
    b.later(15 * 60 - 1);
    assert_eq!(asked(), 1);
    server.lock().unwrap().routes.insert(path.into(), Answer::Body(bundle));
    b.later(1);
    assert_eq!((asked(), b.status()), (2, "state=ready\nversion=1.1.0\n".into()));
}

#[test]
fn falls_back_to_the_server_without_internet() {
    let mut b = Bench::new("server");
    let (_, server) = signed_in(&mut b);
    // The server has no such route yet: no source.
    b.step();
    assert_eq!(b.status(), "state=error\nreason=no_source\n");
    relay(&b, &server);
    assert!(probe(&b.cfg));
    b.flag("check");
    b.later(60);
    assert_eq!(b.status(), "state=ready\nversion=1.1.0\n");
    let seen = &server.lock().unwrap().seen;
    assert!(seen.iter().all(|s| s.1.contains("authorization: bearer a")));
}

#[test]
fn an_old_answer_from_the_internet_does_not_hide_a_newer_release() {
    let mut b = Bench::new("held");
    let url = b.cfg.url.clone();
    let (_, server) = signed_in(&mut b);
    b.cfg.url = url;
    let bundle = relay(&b, &server);
    server.lock().unwrap().routes.insert("/api/box/update/pi4/stable/bundle?version=1.1.0".into(), Answer::Body(bundle));
    b.publish(&Release { version: "1.0.0", ..GOOD });
    b.step();
    assert_eq!(b.status(), "state=ready\nversion=1.1.0\n");
}

#[test]
fn the_box_own_server_is_no_source_of_the_system() {
    let mut b = Bench::new("own");
    let (own, server) = signed_in(&mut b);
    relay(&b, &server);
    assert!(probe(&b.cfg));
    b.cfg.own = own;
    assert!(!probe(&b.cfg));
}

#[test]
fn waits_for_an_old_server_but_not_for_one_that_is_off() {
    let mut b = Bench::new("min-server");
    b.publish(&Release { extra: "min_server=9.0.0\\n", ..GOOD });
    let url = b.cfg.url.clone();
    let (_, server) = signed_in(&mut b);
    b.cfg.url = url;
    let version = |v: &str| Answer::Body(format!(r#"{{"version":"{v}"}}"#).into_bytes());
    server.lock().unwrap().routes.insert("/api/system/version".into(), version("8.9.0"));
    b.step();
    assert_eq!((b.status(), b.asked("/bundle")), ("state=idle\nversion=1.1.0\nreason=server_old\n".into(), 0));
    server.lock().unwrap().routes.insert("/api/system/version".into(), Answer::Redirect("http://127.0.0.1:1".into()));
    b.flag("check");
    b.later(60);
    assert_eq!(b.status(), "state=idle\nversion=1.1.0\nreason=server_away\n");
    server.lock().unwrap().routes.insert("/api/system/version".into(), version("9.0.0"));
    b.flag("check");
    b.later(60);
    assert_eq!(b.status(), "state=ready\nversion=1.1.0\n");
}

const SERVER: Release = Release { kind: "server", model: SERVER_MODEL, version: "7.1.0", ..GOOD };

/// A box that was never asked to host.
fn server_bench(name: &str) -> Bench {
    let mut b = Bench::new(name);
    b.cfg.kind = Kind::Server;
    b.cfg.update = b.dir.join("data/server");
    b
}

fn hosts(b: &Bench, version: &str) {
    fs::create_dir_all(&b.cfg.server).unwrap();
    std::os::unix::fs::symlink(format!("images/{version}.squashfs"), b.cfg.server.join("current.squashfs")).unwrap();
    fs::write(b.cfg.server.join("on"), "").unwrap();
}

#[test]
fn a_server_that_does_not_answer_is_not_said_unwatched() {
    let b = server_bench("server-silent");
    assert_eq!(super::fetch::ask(&b.cfg.server, "watched"), None);
}

#[test]
fn films_live_tv_and_recordings_all_count_as_watched() {
    let b = server_bench("server-watched");
    fs::create_dir_all(b.cfg.server.join("app/conf")).unwrap();
    fs::write(b.cfg.server.join("app/conf/.engine-token"), "t\n").unwrap();
    let (engine, site) = serve();
    // Sessions, live, recordings: `-` is a 503, an empty text a 404.
    let said = |lists: [&str; 3]| {
        let mut site = site.lock().unwrap();
        site.routes.clear();
        for (path, list) in ["/v1/sessions", "/v1/live", "/v1/live/recordings"].into_iter().zip(lists) {
            match list {
                "" => continue,
                "-" => site.routes.insert(path.into(), Answer::Busy(1)),
                list => site.routes.insert(path.into(), Answer::Body(list.into())),
            };
        }
        drop(site);
        super::fetch::watched(&b.cfg.server, &engine)
    };
    let one = r#"[{"sessionId":"a"}]"#;
    let recording = |state: &str| format!(r#"[{{"recordingId":"a","state":"ended"}},{{"recordingId":"b","state":"{state}"}}]"#);
    assert_eq!(said(["[]", "[]", "[]"]), Some(false));
    for lists in [[one, "[]", "[]"], ["[]", one, "[]"], ["[]", "[]", &recording("recording")], ["[]", "[]", &recording("retrying")]] {
        assert_eq!(said(lists), Some(true), "{lists:?}");
    }
    assert_eq!(said(["[]", "[]", &recording("ended")]), Some(false));
    // A server from before live TV holds nothing back.
    assert_eq!(said(["[]", "", ""]), Some(false));
    // One that is silent hides no yes, and is no "no".
    for lists in [["-", one, "[]"], ["-", "[]", &recording("recording")], [one, "-", "-"]] {
        assert_eq!(said(lists), Some(true), "{lists:?}");
    }
    for lists in [["-", "[]", "[]"], ["[]", "-", "[]"], ["[]", "[]", "-"], ["", "", ""], ["{}", "[]", "[]"]] {
        assert_eq!(said(lists), None, "{lists:?}");
    }
}

#[test]
fn a_server_is_brought_only_where_it_is_wanted() {
    let mut b = server_bench("server-first");
    let bundle = b.publish(&SERVER);
    b.step();
    assert!(b.site.lock().unwrap().seen.is_empty());
    b.flag("now");
    b.step();
    assert_eq!(b.file("bundle.tar"), Some(bundle));
}

#[test]
fn a_server_turned_off_stays_as_it_is() {
    let mut b = server_bench("server-resting");
    hosts(&b, "7.0.0");
    fs::remove_file(b.cfg.server.join("on")).unwrap();
    b.publish(&SERVER);
    b.flag("now");
    b.step();
    assert_eq!((b.site.lock().unwrap().seen.len(), b.file("now"), b.file("bundle.tar")), (0, None, None));
}

#[test]
fn a_server_follows_its_own_version() {
    for (name, version, status) in [("server-old", "7.0.0", "state=ready\nversion=7.1.0\n"), ("server-same", "7.1.0", "state=idle\n")] {
        let mut b = server_bench(name);
        hosts(&b, version);
        b.publish(&SERVER);
        b.step();
        assert_eq!(b.status(), status, "{name}");
    }
}

#[test]
fn a_server_waits_for_the_system_it_needs() {
    for (name, extra, status) in [
        ("server-min-os", "min_os=1.0.1\\n", "state=idle\nversion=7.1.0\nreason=system_old\n"),
        ("server-os-ok", "min_os=1.0.0\\n", "state=ready\nversion=7.1.0\n"),
    ] {
        let mut b = server_bench(name);
        hosts(&b, "7.0.0");
        b.publish(&Release { extra, ..SERVER });
        b.step();
        assert_eq!(b.status(), status, "{name}");
    }
}

#[test]
fn a_system_and_a_server_are_never_mixed_up() {
    let mut b = server_bench("server-kind");
    hosts(&b, "7.0.0");
    b.publish(&Release { kind: "os", ..SERVER });
    b.step();
    assert_eq!(b.status(), "state=error\nreason=refused\n");
    let mut b = Bench::new("os-kind");
    b.publish(&Release { kind: "server", ..GOOD });
    b.step();
    assert_eq!(b.status(), "state=error\nreason=refused\n");
}

#[test]
fn turned_off_in_the_settings_holds_the_server_too() {
    let mut b = server_bench("server-off");
    hosts(&b, "7.0.0");
    b.publish(&SERVER);
    fs::write(b.cfg.data.join("update/off"), "").unwrap();
    b.step();
    assert_eq!((b.status(), b.asked("/bundle")), ("state=idle\nversion=7.1.0\n".into(), 0));
}
