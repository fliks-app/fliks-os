//! Finds the machines of the home network that share folders, and lists those folders.
//! One question on standard input, one answer, then it ends. Everything heard is untrusted.

mod dns;
mod lan;
mod nfs;
mod smb;
mod wsd;

use std::collections::BTreeMap;
use std::io::{self, BufRead, Read, Write};
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

const MACHINES: usize = 32;
const FOLDERS: usize = 64;

/// No `Debug`: a password never reaches a log.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Question {
    Machines,
    Folders {
        address: Ipv4Addr,
        #[serde(default)]
        user: String,
        #[serde(default)]
        password: String,
    },
    /// A `.local` name.
    Resolve {
        name: String,
    },
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Answer {
    Machines(Vec<Machine>),
    Folders(Vec<Folder>),
    Address(Ipv4Addr),
    Problem(Problem),
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Problem {
    Denied,
    Unreachable,
    Failed,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
struct Machine {
    address: String,
    name: String,
    kind: Kind,
}

#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Nas,
    Computer,
    #[default]
    Unknown,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
struct Folder {
    /// `smb` or `nfs`.
    kind: &'static str,
    path: String,
}

/// What a machine calls itself, safe to draw: short, without control nor invisible characters.
fn clean(name: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff0}'..='\u{ffff}' | '\u{e0000}'..)
    };
    let kept: String = name.chars().filter(|c| !hidden(*c)).take(64).collect();
    kept.trim().to_string()
}

/// A folder is mounted by its exact name: one that `clean` would change is left out, like a whole disk, which has none.
fn folders(kind: &'static str, paths: impl IntoIterator<Item = String>) -> Vec<Folder> {
    let mut seen = std::collections::BTreeSet::new();
    let sound = |p: &String| !p.trim_matches('/').is_empty() && !p.starts_with('.') && !p.ends_with('$') && p.len() < 256 && clean(p) == *p;
    paths.into_iter().filter(sound).filter(|p| seen.insert(p.clone())).take(FOLDERS).map(|path| Folder { kind, path }).collect()
}

fn machines() -> Vec<Machine> {
    let mut found: BTreeMap<Ipv4Addr, Machine> = lan::ask();
    found.retain(|_, m| !m.name.is_empty());
    found.into_iter().take(MACHINES).map(|(address, m)| Machine { address: address.to_string(), ..m }).collect()
}

fn answer(question: Question) -> Answer {
    match question {
        Question::Machines => Answer::Machines(machines()),
        Question::Resolve { name } => lan::resolve(&name).map_or(Answer::Problem(Problem::Unreachable), Answer::Address),
        // The password goes to a machine of this network or nowhere.
        Question::Folders { address, .. } if !lan::here(address) => Answer::Problem(Problem::Unreachable),
        Question::Folders { address, user, password } => match smb::list(address, &user, &password) {
            Ok(names) => Answer::Folders(folders("smb", names)),
            Err(Problem::Unreachable) => match nfs::list(address) {
                Ok(paths) => Answer::Folders(folders("nfs", paths)),
                Err(_) => Answer::Problem(Problem::Unreachable),
            },
            Err(problem) => Answer::Problem(problem),
        },
    }
}

fn main() -> io::Result<()> {
    let mut line = String::new();
    io::stdin().lock().take(4096).read_line(&mut line)?;
    let Ok(question) = serde_json::from_str(&line) else {
        eprintln!("not a question");
        std::process::exit(1);
    };
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &answer(question))?;
    out.write_all(b"\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_short_and_shows_what_it_is() {
        assert_eq!(clean(" NAS du salon \n"), "NAS du salon");
        assert_eq!(clean("abc\u{202e}fed\u{200b}\u{1b}[31m"), "abcfed[31m");
        assert_eq!(clean(&"é".repeat(300)).chars().count(), 64);
        assert_eq!(clean("\u{200f}\t"), "");
    }

    #[test]
    fn a_folder_keeps_its_exact_name_or_is_left_out() {
        let names = ["Films", "Séries TV", "", "C$", ".hidden", "a\u{202e}b", " space ", &"x".repeat(80)];
        let got: Vec<_> = folders("smb", names.map(String::from)).into_iter().map(|f| f.path).collect();
        assert_eq!(got, ["Films", "Séries TV"]);
        let exports: Vec<_> = folders("nfs", ["/", "/a", "/a", "/b"].map(String::from)).into_iter().map(|f| f.path).collect();
        assert_eq!(exports, ["/a", "/b"]);
        assert_eq!(folders("smb", (0..1000).map(|n| n.to_string())).len(), FOLDERS);
    }

    #[test]
    fn a_question_is_read_and_an_answer_written() {
        let q = r#"{"folders":{"address":"192.0.2.7","user":"me","password":"p"}}"#;
        assert!(matches!(serde_json::from_str(q), Ok(Question::Folders { user, .. }) if user == "me"));
        assert!(matches!(serde_json::from_str(r#""machines""#), Ok(Question::Machines)));
        assert!(serde_json::from_str::<Question>(r#"{"folders":{"address":"evil.example"}}"#).is_err());
        let a = Answer::Machines(vec![Machine { address: "192.0.2.7".into(), name: "NAS".into(), kind: Kind::Nas }]);
        assert_eq!(serde_json::to_string(&a).unwrap(), r#"{"machines":[{"address":"192.0.2.7","name":"NAS","kind":"nas"}]}"#);
        assert_eq!(serde_json::to_string(&Answer::Problem(Problem::Denied)).unwrap(), r#"{"problem":"denied"}"#);
    }

    /// Not a neighbour: refused before a connection, the password stays here.
    #[test]
    fn a_password_never_leaves_the_network() {
        let q = Question::Folders { address: Ipv4Addr::new(198, 51, 100, 9), user: "me".into(), password: "p".into() };
        assert_eq!(answer(q), Answer::Problem(Problem::Unreachable));
    }
}
