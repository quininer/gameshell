//! The control channel: a unix socket under XDG_RUNTIME_DIR the IME
//! listens on and `gameshell-ime active` connects to. One byte from a peer
//! means "toggle the input state"; the listening fd joins the IME's single
//! poll.

use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;

const NAME: &str = "gameshell-ime.sock";

fn path() -> PathBuf {
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(dir).join(NAME)
}

/// Every place an IME may listen: the forwarder runs as root and cannot
/// know the user's runtime dir, so look in every user's.
fn candidates() -> Vec<PathBuf> {
    let mut paths = vec![path()];
    if let Ok(users) = std::fs::read_dir("/run/user") {
        for entry in users.flatten() {
            let candidate = entry.path().join(NAME);
            if !paths.contains(&candidate) {
                paths.push(candidate);
            }
        }
    }
    paths
}

pub struct Listener {
    inner: UnixListener,
    path: PathBuf,
}

impl Listener {
    /// Listen on the IME's socket, replacing any stale one.
    pub fn bind() -> Self {
        let path = path();
        let _ = std::fs::remove_file(&path);
        let inner = UnixListener::bind(&path).expect("gameshell-ime: bind failed");
        inner
            .set_nonblocking(true)
            .expect("gameshell-ime: set_nonblocking failed");
        Self { inner, path }
    }

    pub fn fd(&self) -> RawFd {
        self.inner.as_raw_fd()
    }

    /// Accept and drain the connections waiting; true while any arrived.
    pub fn take(&self) -> bool {
        let mut any = false;
        loop {
            match self.inner.accept() {
                Ok((mut stream, _)) => {
                    any = true;
                    let mut byte = [1u8];
                    let _ = stream.read(&mut byte);
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => return any,
                Err(_) => return any,
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// `gameshell-ime active`: one byte to the first IME socket that answers.
pub fn toggle() -> bool {
    let mut reached = false;
    for path in candidates() {
        match UnixStream::connect(&path) {
            Ok(mut stream) => {
                let _ = stream.write_all(&[1u8]);
                reached = true;
            }
            Err(_) => {}
        }
    }
    reached
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_reaches_a_listener() {
        let dir = std::env::temp_dir().join("gameshell-ime-uds-test");
        let _ = std::fs::create_dir_all(&dir);
        std::env::set_var("XDG_RUNTIME_DIR", &dir);
        let listener = Listener::bind();
        assert!(toggle());
        assert!(listener.take());
        drop(listener);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
