//! Asks `fliks-find`, which alone listens to what the network says.

use std::io::{Read, Write};
use std::net::Ipv4Addr;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use serde_json::{Value, json};

fn ask(question: Value) -> Option<Value> {
    let mut socket = UnixStream::connect("/run/fliks-find.sock").ok()?;
    socket.set_read_timeout(Some(Duration::from_secs(30))).ok()?;
    socket.write_all(format!("{question}\n").as_bytes()).ok()?;
    let mut answer = String::new();
    socket.take(256 * 1024).read_to_string(&mut answer).ok()?;
    serde_json::from_str(&answer).ok()
}

/// A `.local` name, which only multicast knows.
pub fn resolve(name: &str) -> Option<Ipv4Addr> {
    ask(json!({"resolve": {"name": name}}))?["address"].as_str()?.parse().ok()
}

/// A machine that shares folders, and the name it announces.
pub struct Machine {
    pub address: String,
    pub name: String,
}

pub fn machines() -> Vec<Machine> {
    let found = ask(json!("machines")).unwrap_or_default();
    let all = found["machines"].as_array().into_iter().flatten();
    all.filter_map(|m| Some(Machine { address: m["address"].as_str()?.into(), name: m["name"].as_str().unwrap_or_default().into() }))
        .collect()
}
