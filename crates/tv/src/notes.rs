//! Each error and step of the system in the words the status line knows.

use fliks_system::bluetooth::{self as bt, Step};
use fliks_system::hosting::Problem;
use fliks_system::network as net;

use crate::Note;

pub fn network(error: &net::Error) -> Note {
    match error {
        net::Error::WrongPassword => Note::WrongPassword,
        net::Error::NotFound => Note::NotFound,
        net::Error::NoAddress => Note::NoAddress,
        net::Error::Timeout => Note::Timeout,
        net::Error::Refused => Note::Refused,
        net::Error::Unsupported => Note::Unsupported,
        net::Error::Cancelled => Note::Cancelled,
        net::Error::Unavailable => Note::Unavailable,
        net::Error::InUse => Note::AlreadyUsed,
        net::Error::Bus(name) => {
            eprintln!("network: {name}");
            Note::Failed
        }
    }
}

pub fn bluetooth(error: &bt::Error) -> Note {
    match error {
        bt::Error::Unavailable => Note::BluetoothMissing,
        bt::Error::NotFound => Note::NoDevice,
        bt::Error::Refused => Note::PairingRefused,
        bt::Error::Timeout | bt::Error::ConnectFailed => Note::ConnectFailed,
        bt::Error::NoInput => Note::NoInput,
        bt::Error::LastControl => Note::LastControl,
        bt::Error::Busy => Note::Busy,
        bt::Error::Bus(name) => {
            eprintln!("bluetooth: {name}");
            Note::Failed
        }
    }
}

/// The note of a pairing step, and the passkey to type.
pub fn step(step: Step) -> (Note, String) {
    let note = match step {
        Step::Pairing => Note::Pairing,
        Step::ShowPasskey(key) => return (Note::Passkey, key),
        Step::Trusting => Note::Trusting,
        Step::Connecting => Note::Linking,
        Step::WaitingInput => Note::WaitingInput,
        Step::Ready => Note::Ready,
    };
    (note, String::new())
}

pub fn storage(problem: Problem) -> Note {
    match problem {
        Problem::Denied => Note::ShareDenied,
        Problem::NotFound => Note::ShareNotFound,
        Problem::Unreachable => Note::ShareUnreachable,
        Problem::Unsupported => Note::ShareUnsupported,
        Problem::NameTaken => Note::ShareTaken,
        Problem::Busy => Note::DiskBusy,
        Problem::Failed => Note::Failed,
    }
}
