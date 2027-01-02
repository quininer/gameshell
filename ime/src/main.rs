//! gameshell-ime: nine-key style text entry for the RG35XX SP.
//!
//! A Wayland input method (zwp_input_method_v2): the compositor
//! activates it when a text input takes focus, the KEY_* codes that
//! rg35xxsp-keymap forwards from the built-in gamepad arrive through
//! the input method keyboard grab, the confirmed text is committed to
//! the focused text input, and the floating box is an input popup
//! surface the compositor places at the text input and shows exactly
//! while the input method is active (software rendered through wl_shm).

mod draw;
mod font;
mod freq;
mod ime;
mod layout;

use std::{
    env, fs,
    time::{Duration, Instant},
};

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_output, delegate_registry, delegate_shm,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_seat, wl_shm, wl_surface},
    Connection, Dispatch, QueueHandle, WEnum,
};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_keyboard_grab_v2::{self as im_keyboard, ZwpInputMethodKeyboardGrabV2},
    zwp_input_method_manager_v2::{self as im_manager, ZwpInputMethodManagerV2},
    zwp_input_method_v2::{self as im, ZwpInputMethodV2},
    zwp_input_popup_surface_v2::{self as im_popup, ZwpInputPopupSurfaceV2},
};

use ime::{key, Action, Ime, Inject};

fn main() {
    let mut demo = false;
    let mut demo_delay = 0.0;
    let mut demo_assume_on = false;
    let mut dump = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--demo" => demo = true,
            "--demo-delay" => demo_delay = args.next().expect("--demo-delay needs a value").parse().expect("--demo-delay needs a number"),
            "--demo-assume-on" => demo_assume_on = true,
            "--dump" => dump = Some(args.next().expect("--dump needs a value")),
            other => panic!("gameshell-ime: unknown argument '{other}'"),
        }
    }
    let atlas = font::Atlas::load();
    if let Some(path) = dump {
        dump_frame(&path, &atlas);
        return;
    }

    let conn = Connection::connect_to_env()
        .expect("gameshell-ime: cannot connect to the Wayland compositor");
    let (globals, mut event_queue) =
        registry_queue_init(&conn).expect("gameshell-ime: wayland registry");
    let qh = event_queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).expect("gameshell-ime: wl_compositor");
    let shm = Shm::bind(&globals, &qh).expect("gameshell-ime: wl_shm");
    let registry_state = RegistryState::new(&globals);
    let output_state = OutputState::new(&globals, &qh);
    let seat: wl_seat::WlSeat =
        globals.bind(&qh, 1..=5, ()).expect("gameshell-ime: wl_seat");
    let manager: ZwpInputMethodManagerV2 = globals
        .bind(&qh, 1..=1, ())
        .expect("gameshell-ime: zwp_input_method_manager_v2 (the compositor must speak the input method protocol)");
    let im = manager.get_input_method(&seat, &qh, ());
    // The floating box: a popup surface the compositor places at the text
    // input and reveals while the input method is active.
    let overlay = compositor.create_surface(&qh);
    let popup = im.get_input_popup_surface(&overlay, &qh, ());
    let (width, height) = draw::geometry(&atlas);
    let pool =
        SlotPool::new((width * height * 4) as usize, &shm).expect("gameshell-ime: slot pool");

    let mut app = App {
        shm,
        pool,
        registry_state,
        output_state,
        ime: Ime::new(),
        im,
        im_keyboard: None,
        passthrough: Passthrough::open(),
        popup: Some(popup),
        overlay,
        text_rect: None,
        done_serial: 0,
        demo: Demo::new(demo_assume_on),
        echo: demo,
        keys_logged: 0,
        atlas,
        exiting: false,
    };

    let mut next_tick = Instant::now() + Duration::from_secs_f64(demo_delay);
    loop {
        if demo && Instant::now() >= next_tick {
            // The demo script drives the pace; pump everything alongside it.
            next_tick = Instant::now() + Duration::from_millis(450);
            let (code, value) = app.demo.next();
            let actions = match code {
                key::TOGGLE if value == 1 => app.ime.gesture(),
                key::ACTIVATE if value == 1 => app.ime.activate(),
                _ => app.ime.key(code, value),
            };
            app.apply(&conn, &qh, actions);
        }
        if let Some(guard) = conn.prepare_read() {
            if let Err(err) = guard.read() {
                if !would_block(&err) {
                    eprintln!("gameshell-ime: wayland read failed: {err:?}");
                    break;
                }
            }
        }
        if let Err(err) = event_queue.dispatch_pending(&mut app) {
            eprintln!("gameshell-ime: wayland dispatch failed: {err:?}");
            break;
        }
        conn.flush().ok();
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct App {
    shm: Shm,
    pool: SlotPool,
    registry_state: RegistryState,
    output_state: OutputState,
    ime: Ime,
    im: ZwpInputMethodV2,
    im_keyboard: Option<ZwpInputMethodKeyboardGrabV2>,
    passthrough: Option<Passthrough>,
    /// The role object; the surface must outlive it (protocol requirement).
    #[allow(dead_code)]
    popup: Option<ZwpInputPopupSurfaceV2>,
    overlay: wl_surface::WlSurface,
    text_rect: Option<(i32, i32, i32, i32)>,
    done_serial: u32,
    demo: Demo,
    echo: bool,
    keys_logged: u32,
    atlas: font::Atlas,
    exiting: bool,
}

impl App {
    /// Turn the state machine's actions into protocol requests.
    fn apply(&mut self, conn: &Connection, qh: &QueueHandle<App>, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Grab if self.im_keyboard.is_none() => {
                    if self.passthrough.is_some() {
                        eprintln!("gameshell-ime: on");
                        self.im_keyboard = Some(self.im.grab_keyboard(qh, ()));
                    } else {
                        eprintln!("gameshell-ime: no passthrough device; staying out of the way");
                    }
                }
                Action::Ungrab => {
                    eprintln!("gameshell-ime: off");
                    self.im_keyboard = None;
                }
                Action::Grab => {}
                // An idle key: drop the grab so the event written to the
                // passthrough device reaches the focused surface, then take
                // the grab back.
                Action::Forward(code, value) => {
                    if let Some(device) = &mut self.passthrough {
                        self.im_keyboard = None;
                        conn.flush().ok();
                        device.send(code, value);
                        self.im_keyboard = Some(self.im.grab_keyboard(qh, ()));
                    }
                }
                // The compositor shows and places the popup surface while the
                // input method is active; the box itself is painted now, since
                // the surface only composes (and thus maps) once it commits.
                Action::Show | Action::Hide => self.paint(),
                Action::Inject(Inject::Char(ch)) => {
                    if self.echo {
                        eprint!("{ch}");
                    }
                    self.im.commit_string(ch.to_string());
                    self.im.commit(self.done_serial);
                }
                Action::Inject(Inject::Backspace) => {
                    if self.echo {
                        eprint!("\u{8}");
                    }
                    self.im.delete_surrounding_text(1, 0);
                    self.im.commit(self.done_serial);
                }
                Action::Redraw => self.paint(),
            }
        }
    }

    fn paint(&mut self) {
        let (width, height) = draw::geometry(&self.atlas);
        let stride = (width * 4) as i32;
        let Ok((buffer, canvas)) =
            self.pool.create_buffer(width as i32, height as i32, stride, wl_shm::Format::Argb8888)
        else {
            eprintln!("gameshell-ime: creating the shm buffer failed");
            return;
        };
        {
            let pixels: &mut [u32] = unsafe {
                std::slice::from_raw_parts_mut(canvas.as_mut_ptr().cast(), canvas.len() / 4)
            };
            if self.ime.open() {
                draw::render(&self.ime.view(), &self.atlas, pixels);
            } else {
                // The compositor keeps the popup surface mapped while a text
                // input is focused; an all-transparent frame hides the box.
                for pixel in pixels.iter_mut() {
                    *pixel = 0;
                }
            }
        }
        self.overlay.damage_buffer(0, 0, width as i32, height as i32);
        match buffer.attach_to(&self.overlay) {
            Ok(()) => self.overlay.commit(),
            Err(err) => eprintln!("gameshell-ime: attaching the buffer failed: {err:?}"),
        }
    }
}

impl Dispatch<ZwpInputMethodManagerV2, ()> for App {
    fn event(
        _state: &mut App,
        _proxy: &ZwpInputMethodManagerV2,
        _event: im_manager::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<App>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for App {
    fn event(
        _state: &mut App,
        _proxy: &wl_seat::WlSeat,
        _event: wl_seat::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<App>,
    ) {
    }
}

impl Dispatch<ZwpInputMethodV2, ()> for App {
    fn event(
        state: &mut App,
        _proxy: &ZwpInputMethodV2,
        event: im::Event,
        _data: &(),
        conn: &Connection,
        qh: &QueueHandle<App>,
    ) {
        match event {
            // A text input took focus: take the keyboard over, transparent
            // until the user opens the input state with L1+R1.
            im::Event::Activate => {
                eprintln!("gameshell-ime: activate");
                let actions = state.ime.activate();
                if !actions.is_empty() {
                    state.apply(conn, qh, actions);
                }
            }
            // The text input went away: release the keyboard and hide, so the
            // grab does not swallow input aimed at something else.
            im::Event::Deactivate => {
                eprintln!("gameshell-ime: deactivate");
                let actions = state.ime.deactivate();
                if !actions.is_empty() {
                    state.apply(conn, qh, actions);
                }
            }
            im::Event::Done => state.done_serial += 1,
            im::Event::Unavailable => {
                eprintln!("gameshell-ime: the compositor dropped the input method");
                state.exiting = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpInputPopupSurfaceV2, ()> for App {
    fn event(
        state: &mut App,
        _proxy: &ZwpInputPopupSurfaceV2,
        event: im_popup::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<App>,
    ) {
        if let im_popup::Event::TextInputRectangle { x, y, width, height } = event {
            let rect = (x, y, width, height);
            if state.text_rect != Some(rect) {
                eprintln!("gameshell-ime: text input rectangle {x} {y} {width} {height}");
                state.text_rect = Some(rect);
            }
        }
    }
}

impl Dispatch<ZwpInputMethodKeyboardGrabV2, ()> for App {
    fn event(
        state: &mut App,
        _proxy: &ZwpInputMethodKeyboardGrabV2,
        event: im_keyboard::Event,
        _data: &(),
        conn: &Connection,
        qh: &QueueHandle<App>,
    ) {
        if let im_keyboard::Event::Key { key, state: key_state, .. } = event {
            // The protocol carries no repeat state; repeats arrive as fresh presses.
            let value = match key_state {
                WEnum::Value(wl_keyboard::KeyState::Released) => 0,
                _ => 1,
            };
            let code = key as u16;
            // Diagnostics: the toggle keys matter most on the device; keep the
            // first keys of a session visible too.
            let notable = matches!(code, key::L1 | key::R1 | key::B | key::A);
            if notable || state.keys_logged < 10 {
                eprintln!("gameshell-ime: key {code} value {value}");
            }
            state.keys_logged += 1;
            let actions = state.ime.key(code, value);
            state.apply(conn, qh, actions);
        }
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_factor: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
        self.paint();
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers![OutputState];
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_compositor!(App);
delegate_output!(App);
delegate_shm!(App);
delegate_registry!(App);

struct Demo {
    script: Vec<(u16, i32)>,
    index: usize,
}

impl Demo {
    fn new(assume_on: bool) -> Self {
        Demo {
            script: demo_script(assume_on),
            index: 0,
        }
    }

    fn next(&mut self) -> (u16, i32) {
        let event = self.script[self.index % self.script.len()];
        self.index += 1;
        event
    }
}

/// The scripted key sequence. With `assume_on` the leading and trailing
/// toggles are left out, for runs where the compositor already activated
/// the IME (a focused text input enables it).
fn demo_script(assume_on: bool) -> Vec<(u16, i32)> {
    fn tap(script: &mut Vec<(u16, i32)>, code: u16) {
        script.push((code, 1));
        script.push((code, 0));
    }
    let mut script = Vec::new();
    script.push((key::ACTIVATE, 1)); // take the keyboard over, transparent
    if !assume_on {
        script.push((key::TOGGLE, 1)); // open the input state
    }
    tap(&mut script, key::Y); // 'a'
    tap(&mut script, key::B); // 'b'
    tap(&mut script, key::DOWN); // the run with pages
    tap(&mut script, key::R2); // page two of it
    tap(&mut script, key::B); // 'h'
    tap(&mut script, key::A); // 'i'
    tap(&mut script, key::SELECT); // symbols mode
    tap(&mut script, key::SELECT);
    tap(&mut script, key::Y); // ' '
    tap(&mut script, key::SELECT);
    tap(&mut script, key::SELECT); // digits mode
    tap(&mut script, key::LEFT); // 789
    tap(&mut script, key::B); // '8'
    tap(&mut script, key::RIGHT); // 0
    tap(&mut script, key::Y); // '0'
    if !assume_on {
        script.push((key::TOGGLE, 1)); // close the input state
    }
    for _ in 0..6 {
        script.push((0, 0)); // pause before looping
    }
    script
}

/// The keys the forwarder maps, which the IME may hand back to the
/// application while it holds the grab but stays idle.
const FORWARD_KEYS: [u16; 15] = [
    1, 14, 28, 29, 42, 57, 59, 60, 102, 103, 105, 106, 107, 108, 125,
];

/// A uinput virtual keyboard the IME writes idle keys into: with the grab
/// dropped for the duration of the write, the focused surface receives them.
struct Passthrough {
    writer: std::fs::File,
}

impl Passthrough {
    fn open() -> Option<Self> {
        use std::os::unix::io::AsRawFd;
        let file = std::fs::OpenOptions::new().write(true).open("/dev/uinput").ok()?;
        let writer = file.try_clone().ok()?;
        let fd = file.as_raw_fd();
        const EV_KEY: libc::c_ushort = 0x01;
        let ioctl = |what: &str, request: libc::Ioctl, arg: usize| -> Result<(), ()> {
            if unsafe { libc::ioctl(fd, request, arg) } < 0 {
                eprintln!("gameshell-ime: {what}: {}", std::io::Error::last_os_error());
                Err(())
            } else {
                Ok(())
            }
        };
        ioctl("UI_SET_EVBIT", libc::_IO(b'U' as u32, 100), EV_KEY as usize).ok()?;
        for &key in &FORWARD_KEYS {
            ioctl("UI_SET_KEYBIT", libc::_IO(b'U' as u32, 101), key as usize).ok()?;
        }
        let mut name = [0 as libc::c_char; libc::UINPUT_MAX_NAME_SIZE];
        for (slot, &byte) in name.iter_mut().zip(b"gameshell-ime-pass") {
            *slot = byte as libc::c_char;
        }
        let setup = libc::uinput_setup {
            id: libc::input_id {
                bustype: 0x03,
                vendor: 0x1234,
                product: 0x5679,
                version: 1,
            },
            name,
            ff_effects_max: 0,
        };
        ioctl(
            "UI_DEV_SETUP",
            libc::_IOW::<libc::uinput_setup>(b'U' as u32, 3),
            (&setup as *const libc::uinput_setup) as usize,
        )
        .ok()?;
        ioctl("UI_DEV_CREATE", libc::_IO(b'U' as u32, 1), 0).ok()?;
        Some(Self { writer })
    }

    fn send(&self, code: u16, value: i32) {
        use std::io::Write;
        let event = |type_: libc::c_ushort, code: libc::c_ushort, value: libc::c_int| {
            libc::input_event {
                time: libc::timeval { tv_sec: 0, tv_usec: 0 },
                type_,
                code,
                value,
            }
        };
        let key = event(0x01, code, value);
        let syn = event(0x00, 0, 0);
        let bytes = |ev: &libc::input_event| -> &[u8] {
            unsafe {
                std::slice::from_raw_parts(
                    (ev as *const libc::input_event).cast::<u8>(),
                    std::mem::size_of::<libc::input_event>(),
                )
            }
        };
        let mut writer = &self.writer;
        let _ = writer.write_all(bytes(&key));
        let _ = writer.write_all(bytes(&syn));
    }
}

fn would_block(err: &wayland_client::backend::WaylandError) -> bool {
    matches!(
        err,
        wayland_client::backend::WaylandError::Io(inner)
            if inner.kind() == std::io::ErrorKind::WouldBlock
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The demo script must type its intended text through the state machine.
    #[test]
    fn the_demo_script_types_text() {
        let mut ime = Ime::new();
        let mut typed = String::new();
        for (code, value) in demo_script(false) {
            let actions = match code {
                key::TOGGLE if value == 1 => ime.gesture(),
                key::ACTIVATE if value == 1 => ime.activate(),
                _ => ime.key(code, value),
            };
            for action in actions {
                match action {
                    Action::Inject(Inject::Char(ch)) => typed.push(ch),
                    _ => {}
                }
            }
        }
        assert_eq!(typed, "abhi 80");
    }
}

/// Render a representative frame to a PPM file; a debug aid that needs
/// neither a compositor nor a joypad.
fn dump_frame(path: &str, atlas: &font::Atlas) {
    let mut ime = Ime::new();
    let tap = |ime: &mut Ime, code: u16| {
        ime.key(code, 1);
        ime.key(code, 0);
    };
    ime.key(key::L1, 1);
    ime.key(key::R1, 1); // switch the IME on
    ime.key(key::R1, 0);
    ime.key(key::L1, 0);
    tap(&mut ime, key::UP);
    tap(&mut ime, key::L2);
    tap(&mut ime, key::A); // 'a'
    tap(&mut ime, key::UP);
    tap(&mut ime, key::A); // 'b'
    tap(&mut ime, key::DOWN); // page [d e f], cursor on 'e'
    let (width, height) = draw::geometry(atlas);
    let mut pixels = vec![0u32; (width * height) as usize];
    draw::render(&ime.view(), atlas, &mut pixels);
    // PPM has no alpha; composite over a mid grey.
    let base = 0xFF30_3030;
    let mut out = Vec::with_capacity((width * height * 3) as usize + 64);
    out.extend_from_slice(format!("P6\n{width} {height}\n255\n").as_bytes());
    for pixel in pixels {
        let alpha = (pixel >> 24) & 0xff;
        for shift in [16, 8, 0] {
            let fg = (pixel >> shift) & 0xff;
            let bg = (base >> shift) & 0xff;
            out.push((fg * alpha + bg * (255 - alpha) / 255) as u8);
        }
    }
    fs::write(path, out).unwrap();
    eprintln!("gameshell-ime: dumped {path}");
}
