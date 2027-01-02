//! Injects the confirmed text as key events on a private uinput virtual
//! keyboard, so whatever window holds keyboard focus receives it.

use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    mem::size_of,
    os::unix::io::{AsRawFd, RawFd},
};

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const SYN_REPORT: u16 = 0;

const KEY_BACKSPACE: u16 = 14;
const KEY_SPACE: u16 = 57;
const KEY_LEFTSHIFT: u16 = 42;

const UI_DEV_CREATE: libc::Ioctl = libc::_IO(b'U' as u32, 1);
const UI_DEV_SETUP: libc::Ioctl = libc::_IOW::<libc::uinput_setup>(b'U' as u32, 3);
const UI_SET_EVBIT: libc::Ioctl = libc::_IOW::<libc::c_int>(b'U' as u32, 100);
const UI_SET_KEYBIT: libc::Ioctl = libc::_IOW::<libc::c_int>(b'U' as u32, 101);
const DEV_NAME: &[u8] = b"gameshell-ime";

/// evdev codes for a-z, indexed by the letter.
const LETTER_KEYS: [u16; 26] = [
    30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44,
];

/// Every key code this keyboard can emit.
const KEYS: &[u16] = &[
    2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 30, 31, 32, 33, 34,
    35, 36, 37, 38, 39, 40, 42, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 57,
];

pub struct Keyboard {
    out: Option<File>,
}

impl Keyboard {
    /// Opens the virtual keyboard; without /dev/uinput the IME keeps
    /// running but the injected text goes nowhere.
    pub fn open() -> Self {
        match try_open() {
            Ok(out) => Keyboard { out: Some(out) },
            Err(err) => {
                eprintln!("gameshell-ime: uinput unavailable ({err}); text injection disabled");
                Keyboard { out: None }
            }
        }
    }

    pub fn char(&mut self, ch: char) {
        let Some((code, shift)) = map_char(ch) else { return };
        self.tap(code, shift);
    }

    pub fn backspace(&mut self) {
        self.tap(KEY_BACKSPACE, false);
    }

    pub fn space(&mut self) {
        self.tap(KEY_SPACE, false);
    }

    fn tap(&mut self, code: u16, shift: bool) {
        let Some(out) = self.out.as_mut() else { return };
        if shift {
            send(out, EV_KEY, KEY_LEFTSHIFT, 1);
            send(out, EV_SYN, SYN_REPORT, 0);
        }
        send(out, EV_KEY, code, 1);
        send(out, EV_KEY, code, 0);
        send(out, EV_SYN, SYN_REPORT, 0);
        if shift {
            send(out, EV_KEY, KEY_LEFTSHIFT, 0);
            send(out, EV_SYN, SYN_REPORT, 0);
        }
    }
}

fn map_char(ch: char) -> Option<(u16, bool)> {
    if ch.is_ascii_uppercase() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphabetic() {
            return Some((LETTER_KEYS[(lower as u8 - b'a') as usize], true));
        }
    }
    Some(match ch {
        'a'..='z' => (LETTER_KEYS[(ch as u8 - b'a') as usize], false),
        '0' => (11, false),
        '1'..='9' => ((ch as u8 - b'0') as u16 + 1, false),
        '.' => (52, false),
        ',' => (51, false),
        '\'' => (40, false),
        ';' => (39, false),
        '-' => (12, false),
        '/' => (53, false),
        '=' => (13, false),
        '!' => (2, true),
        '"' => (40, true),
        '?' => (53, true),
        '@' => (3, true),
        '_' => (12, true),
        ':' => (39, true),
        '(' => (10, true),
        ')' => (11, true),
        '&' => (8, true),
        '%' => (6, true),
        '$' => (5, true),
        '#' => (4, true),
        '*' => (9, true),
        '+' => (13, true),
        _ => return None,
    })
}

fn try_open() -> Result<File, String> {
    let out = OpenOptions::new()
        .write(true)
        .open("/dev/uinput")
        .map_err(|err| format!("opening /dev/uinput: {err}"))?;
    let fd: RawFd = out.as_raw_fd();
    let request = |what: &str, req: libc::Ioctl, arg: usize| -> Result<(), String> {
        if unsafe { libc::ioctl(fd, req, arg) } < 0 {
            Err(format!("{what}: {}", io::Error::last_os_error()))
        } else {
            Ok(())
        }
    };
    request("UI_SET_EVBIT", UI_SET_EVBIT, EV_KEY as usize)?;
    for &key in KEYS {
        request("UI_SET_KEYBIT", UI_SET_KEYBIT, key as usize)?;
    }
    let mut name = [0 as libc::c_char; libc::UINPUT_MAX_NAME_SIZE];
    for (slot, &byte) in name.iter_mut().zip(DEV_NAME) {
        *slot = byte as libc::c_char;
    }
    let setup = libc::uinput_setup {
        id: libc::input_id { bustype: 3, vendor: 0x1234, product: 0x5678, version: 1 },
        name,
        ff_effects_max: 0,
    };
    request(
        "UI_DEV_SETUP",
        UI_DEV_SETUP,
        &setup as *const libc::uinput_setup as usize,
    )?;
    request("UI_DEV_CREATE", UI_DEV_CREATE, 0)?;
    Ok(out)
}

fn send(out: &mut File, type_: u16, code: u16, value: i32) {
    let ev = libc::input_event {
        time: libc::timeval { tv_sec: 0, tv_usec: 0 },
        type_,
        code,
        value,
    };
    let bytes: &[u8] = unsafe {
        std::slice::from_raw_parts(
            (&ev as *const libc::input_event).cast::<u8>(),
            size_of::<libc::input_event>(),
        )
    };
    let _ = out.write_all(bytes);
}
