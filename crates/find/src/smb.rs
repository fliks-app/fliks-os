//! The folders a machine shares over SMB 2 and 3.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::time::Duration;

use smb2::{ClientConfig, Error, SmbClient};

use crate::Problem;

const WAIT: Duration = Duration::from_secs(10);

/// As a guest when `user` is empty.
pub fn list(address: Ipv4Addr, user: &str, password: &str) -> Result<Vec<String>, Problem> {
    let (domain, user) = user.split_once('\\').unwrap_or(("", user));
    let config = ClientConfig {
        addr: format!("{address}:445"),
        timeout: Duration::from_secs(3),
        username: user.into(),
        password: password.into(),
        domain: domain.into(),
        auto_reconnect: false,
        compression: false,
        dfs_enabled: false,
        dfs_target_overrides: HashMap::new(),
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|_| Problem::Failed)?;
    let work = async {
        let mut client = SmbClient::connect(config).await?;
        // Taken for a guest: this name or this password is unknown there.
        if !user.is_empty() && !client.session().should_sign {
            return Ok(None);
        }
        client.list_shares().await.map(Some)
    };
    match runtime.block_on(async { tokio::time::timeout(WAIT, work).await }) {
        Ok(Ok(Some(shares))) => Ok(shares.into_iter().map(|s| s.name).collect()),
        Ok(Ok(None)) => Err(Problem::Denied),
        Ok(Err(error)) => Err(problem(&error)),
        Err(_) => Err(Problem::Unreachable),
    }
}

fn problem(error: &Error) -> Problem {
    match error {
        Error::Protocol { .. } | Error::Auth { .. } => Problem::Denied,
        Error::Io(_) | Error::Timeout | Error::Disconnected => Problem::Unreachable,
        other => {
            eprintln!("smb: {other}");
            Problem::Failed
        }
    }
}
