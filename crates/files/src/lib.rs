//! Root reading what a service that may have been broken into can write.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use rustix::fs::{Mode, OFlags, ResolveFlags, open, openat2};

/// The start of a plain file under `folder`, through no link and without ever waiting.
pub fn read_inside(folder: &Path, file: &str, most: u64) -> io::Result<String> {
    let folder = open(folder, OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?;
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(openat2(folder, file, flags, Mode::empty(), ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS)?);
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut text = String::new();
    file.take(most).read_to_string(&mut text)?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_planted_file_gives_nothing() {
        let dir = std::env::temp_dir().join(format!("fliks-files-{}", std::process::id()));
        let app = dir.join("app");
        fs::create_dir_all(app.join("conf")).unwrap();
        fs::write(dir.join("secret"), "secret").unwrap();
        fs::write(app.join("conf/code"), "123456 and more").unwrap();
        symlink("../../secret", app.join("conf/link")).unwrap();
        symlink("..", app.join("up")).unwrap();
        rustix::fs::mknodat(rustix::fs::CWD, app.join("conf/pipe"), rustix::fs::FileType::Fifo, Mode::RUSR, 0).unwrap();
        assert_eq!(read_inside(&app, "conf/code", 6).unwrap(), "123456");
        for planted in ["conf/link", "up/secret", "../secret", "conf/pipe", "conf"] {
            assert!(read_inside(&app, planted, 6).is_err(), "{planted}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
