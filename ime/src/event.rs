//! Safe wrappers for the two fds the IME waits on: the activation channel
//! and the wayland socket, through one poll.

use std::os::fd::RawFd;
use std::time::Duration;

/// Which watched fd became ready.
#[derive(Debug, PartialEq)]
pub struct Ready {
    pub wayland: bool,
    pub control: bool,
}

/// A poll over the wayland socket and the activation channel: the only
/// wait the IME performs, so neither source needs a thread or a
/// periodic wakeup.
pub struct Wait {
    fds: [libc::pollfd; 2],
}

impl Wait {
    pub fn new(wayland: RawFd, signal: RawFd) -> Self {
        Self {
            fds: [
                libc::pollfd {
                    fd: wayland,
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: signal,
                    events: libc::POLLIN,
                    revents: 0,
                },
            ],
        }
    }

    /// Block until either fd is ready; `timeout` bounds the wait. An
    /// interrupted wait continues; None means a hard error.
    pub fn wait(&mut self, timeout: Option<Duration>) -> Option<Ready> {
        let millis = timeout.map_or(-1, |d| d.as_millis() as i32);
        loop {
            let ready = unsafe {
                libc::poll(
                    self.fds.as_mut_ptr(),
                    self.fds.len() as libc::nfds_t,
                    millis,
                )
            };
            if ready >= 0 {
                return Some(Ready {
                    wayland: self.fds[0].revents != 0,
                    control: self.fds[1].revents != 0,
                });
            }
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return None;
        }
    }
}
