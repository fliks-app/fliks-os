//! The machines `fliks-find` sees on the network.

use fliks_files::ask_find;
use serde_json::json;

/// A machine that shares folders, and the name it announces.
pub struct Machine {
    pub address: String,
    pub name: String,
}

pub fn machines() -> Vec<Machine> {
    let found = ask_find(&json!("machines")).unwrap_or_default();
    let all = found["machines"].as_array().into_iter().flatten();
    all.filter_map(|m| Some(Machine { address: m["address"].as_str()?.into(), name: m["name"].as_str().unwrap_or_default().into() }))
        .collect()
}
