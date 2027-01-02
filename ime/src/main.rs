//! gameshell-ime: nine-key style text entry for the RG35XX SP.
//!
//! A Wayland input method (zwp_input_method_v2): the compositor
//! activates it when a text input takes focus, the KEY_* codes that
//! rg35xxsp-keymap forwards from the built-in gamepad arrive through
//! the input method keyboard grab, the confirmed text is committed to
//! the focused text input, and the floating box is drawn as a
//! wlr-layer-shell surface (software rendered through wl_shm).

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
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_shm,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shell::{
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
        WaylandSurface,
    },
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
};

use ime::{key, Action, Ime, Inject};

const MARGIN_BOTTOM: i32 = 12;

fn main() {
    let mut demo = false;
    let mut dump = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--demo" => demo = true,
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
    let layer_shell = LayerShell::bind(&globals, &qh).expect("gameshell-ime: layer-shell");
    let shm = Shm::bind(&globals, &qh).expect("gameshell-ime: wl_shm");
    let registry_state = RegistryState::new(&globals);
    let output_state = OutputState::new(&globals, &qh);
    let seat: wl_seat::WlSeat =
        globals.bind(&qh, 1..=5, ()).expect("gameshell-ime: wl_seat");
    let manager: ZwpInputMethodManagerV2 = globals
        .bind(&qh, 1..=1, ())
        .expect("gameshell-ime: zwp_input_method_manager_v2 (the compositor must speak the input method protocol)");
    let im = manager.get_input_method(&seat, &qh, ());
    let (width, height) = draw::geometry(&atlas);
    let pool =
        SlotPool::new((width * height * 4) as usize, &shm).expect("gameshell-ime: slot pool");

    let mut app = App {
        compositor,
        layer_shell,
        shm,
        pool,
        registry_state,
        output_state,
        ime: Ime::new(),
        im,
        im_keyboard: None,
        done_serial: 0,
        demo: Demo::new(),
        echo: demo,
        atlas,
        layer: None,
        dirty: false,
        frame_pending: false,
        exiting: false,
    };

    let mut next_tick = Instant::now();
    loop {
        if demo {
            // The demo script drives the pace; pump Wayland alongside it.
            if Instant::now() >= next_tick {
                next_tick = Instant::now() + Duration::from_millis(450);
                let (code, value) = app.demo.next();
                let actions = app.ime.key(code, value);
                app.apply(&qh, actions);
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
            std::thread::sleep(Duration::from_millis(10));
        } else {
            // Keys, focus changes and frames all arrive as Wayland events.
            if let Err(err) = event_queue.blocking_dispatch(&mut app) {
                eprintln!("gameshell-ime: wayland dispatch failed: {err:?}");
                break;
            }
        }
        if app.exiting {
            break;
        }
    }
}

struct App {
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: SlotPool,
    registry_state: RegistryState,
    output_state: OutputState,
    ime: Ime,
    im: ZwpInputMethodV2,
    im_keyboard: Option<ZwpInputMethodKeyboardGrabV2>,
    done_serial: u32,
    demo: Demo,
    echo: bool,
    atlas: font::Atlas,
    layer: Option<LayerSurface>,
    dirty: bool,
    frame_pending: bool,
    exiting: bool,
}

impl App {
    /// Turn the state machine's actions into protocol requests.
    fn apply(&mut self, qh: &QueueHandle<App>, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Grab if self.im_keyboard.is_none() => {
                    eprintln!("gameshell-ime: on");
                    self.im_keyboard = Some(self.im.grab_keyboard(qh, ()));
                }
                Action::Ungrab => {
                    eprintln!("gameshell-ime: off");
                    self.im_keyboard = None;
                }
                Action::Grab => {}
                Action::Show => self.show(qh),
                Action::Hide => self.layer = None,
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
                Action::Inject(Inject::Space) => {
                    if self.echo {
                        eprint!(" ");
                    }
                    self.im.commit_string(" ".to_string());
                    self.im.commit(self.done_serial);
                }
                Action::Redraw => self.request_draw(qh),
            }
        }
    }

    fn show(&mut self, qh: &QueueHandle<App>) {
        if self.layer.is_some() {
            return;
        }
        let (width, height) = draw::geometry(&self.atlas);
        let surface = self.compositor.create_surface(qh);
        let layer = self
            .layer_shell
            .create_layer_surface(qh, surface, Layer::Bottom, Some("gameshell-ime"), None);
        layer.set_layer(Layer::Bottom);
        layer.set_anchor(Anchor::BOTTOM);
        layer.set_margin(0, 0, MARGIN_BOTTOM, 0);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_size(width, height);
        layer.commit();
        self.layer = Some(layer);
        self.request_draw(qh);
    }

    fn request_draw(&mut self, qh: &QueueHandle<App>) {
        self.dirty = true;
        if self.frame_pending || self.layer.is_none() {
            return;
        }
        self.frame_pending = true;
        let surface = self.layer.as_ref().unwrap().wl_surface().clone();
        surface.frame(qh, surface.clone());
    }

    fn paint(&mut self) {
        self.frame_pending = false;
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let Some(layer) = self.layer.as_ref() else { return };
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
            draw::render(&self.ime.view(), &self.atlas, pixels);
        }
        layer.wl_surface().damage_buffer(0, 0, width as i32, height as i32);
        match buffer.attach_to(layer.wl_surface()) {
            Ok(()) => layer.commit(),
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
        _conn: &Connection,
        qh: &QueueHandle<App>,
    ) {
        match event {
            // A text input took focus: switch the IME on and grab the keyboard.
            im::Event::Activate => {
                let actions = state.ime.activate();
                if !actions.is_empty() {
                    state.apply(qh, actions);
                }
            }
            // The text input went away: release the keyboard and hide.
            im::Event::Deactivate => {
                let actions = state.ime.deactivate();
                if !actions.is_empty() {
                    state.apply(qh, actions);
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

impl Dispatch<ZwpInputMethodKeyboardGrabV2, ()> for App {
    fn event(
        state: &mut App,
        _proxy: &ZwpInputMethodKeyboardGrabV2,
        event: im_keyboard::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<App>,
    ) {
        if let im_keyboard::Event::Key { key, state: key_state, .. } = event {
            // The protocol carries no repeat state; repeats arrive as fresh presses.
            let value = match key_state {
                WEnum::Value(wl_keyboard::KeyState::Released) => 0,
                _ => 1,
            };
            let actions = state.ime.key(key as u16, value);
            state.apply(qh, actions);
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

impl LayerShellHandler for App {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _layer: &LayerSurface) {
        self.layer = None;
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _layer: &LayerSurface,
        _configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        self.request_draw(qh);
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
delegate_layer!(App);
delegate_output!(App);
delegate_shm!(App);
delegate_registry!(App);

struct Demo {
    script: Vec<(u16, i32)>,
    index: usize,
}

impl Demo {
    fn new() -> Self {
        Demo {
            script: demo_script(),
            index: 0,
        }
    }

    fn next(&mut self) -> (u16, i32) {
        let event = self.script[self.index % self.script.len()];
        self.index += 1;
        event
    }
}

fn demo_script() -> Vec<(u16, i32)> {
    fn tap(script: &mut Vec<(u16, i32)>, code: u16) {
        script.push((code, 1));
        script.push((code, 0));
    }
    // Hold L1 and press R1 — the Ctrl+Shift gesture toggles the IME.
    fn combo(script: &mut Vec<(u16, i32)>) {
        script.push((key::L1, 1));
        script.push((key::R1, 1));
        script.push((key::R1, 0));
        script.push((key::L1, 0));
    }
    let mut script = Vec::new();
    combo(&mut script); // switch the IME on
    tap(&mut script, key::UP);
    tap(&mut script, key::L2);
    tap(&mut script, key::A); // 'a'
    tap(&mut script, key::UP);
    tap(&mut script, key::A); // 'b'
    tap(&mut script, key::DOWN);
    tap(&mut script, key::DOWN);
    tap(&mut script, key::A); // 'h', middle of page [g h i]
    tap(&mut script, key::DOWN);
    tap(&mut script, key::DOWN);
    tap(&mut script, key::R2);
    tap(&mut script, key::A); // 'i'
    tap(&mut script, key::Y); // ' '
    tap(&mut script, key::SELECT);
    tap(&mut script, key::LEFT);
    tap(&mut script, key::A); // '8' in digits mode
    tap(&mut script, key::X); // backspace
    tap(&mut script, key::RIGHT);
    tap(&mut script, key::A); // '0' in digits mode
    tap(&mut script, key::UP);
    tap(&mut script, key::B); // select, then cancel
    combo(&mut script); // switch the IME off
    for _ in 0..6 {
        script.push((0, 0)); // pause before looping
    }
    script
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
        for (code, value) in demo_script() {
            for action in ime.key(code, value) {
                match action {
                    Action::Inject(Inject::Char(ch)) => typed.push(ch),
                    Action::Inject(Inject::Space) => typed.push(' '),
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
