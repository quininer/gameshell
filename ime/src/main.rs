//! gameshell-ime: nine-key style text entry for the RG35XX SP.
//!
//! Reads the KEY_* events that rg35xxsp-keymap forwards from the built-in
//! gamepad, runs a T9-like selection state machine, shows the floating box
//! as a wlr-layer-shell surface (software rendered through wl_shm) and
//! injects the confirmed text via its own uinput virtual keyboard.

mod draw;
mod font;
mod ime;
mod layout;
mod uinput;
mod freq;

use std::{
    env, fs,
    fs::File,
    io::Read,
    mem::size_of,
    os::unix::io::AsRawFd,
    path::{Path, PathBuf},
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
    protocol::{wl_output, wl_shm, wl_surface},
    Connection, QueueHandle,
};

use ime::{key, Action, Ime, Inject};

const DEFAULT_DEVICE: &str = "rg35xxsp-keymap";
const EV_KEY: u16 = 1;
const EVIOCGRAB: libc::Ioctl = libc::_IO(b'E' as u32, 0x90);
const EVIOCGNAME: libc::Ioctl = libc::_IOR::<[libc::c_char; 256]>(b'E' as u32, 0x06);
const MARGIN_BOTTOM: i32 = 12;

fn main() {
    let mut device = None;
    let mut demo = false;
    let mut dump = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--device" => device = Some(args.next().expect("--device needs a value")),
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
    let device = device.unwrap_or_else(|| DEFAULT_DEVICE.to_string());

    let mut src = if demo { None } else { Some(open_device(&device)) };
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
        keyboard: uinput::Keyboard::open(),
        demo: Demo::new(),
        atlas,
        layer: None,
        dirty: false,
        frame_pending: false,
    };

    let mut next_tick = Instant::now();
    loop {
        // Pump Wayland without blocking; the joypad drives the pace.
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

        let mut actions: Vec<Action> = Vec::new();
        if let Some(file) = src.as_mut() {
            let mut pfd = libc::pollfd { fd: file.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            if unsafe { libc::poll(&mut pfd, 1, 30) } < 0 {
                // The device went away; let systemd restart us.
                break;
            }
            if pfd.revents & libc::POLLIN != 0 {
                if let Some((code, value)) = read_key(file) {
                    actions = app.ime.key(code, value);
                }
            }
        } else if Instant::now() >= next_tick {
            next_tick = Instant::now() + Duration::from_millis(450);
            let (code, value) = app.demo.next();
            actions = app.ime.key(code, value);
        } else {
            std::thread::sleep(Duration::from_millis(10));
        }

        for action in actions {
            match action {
                Action::Grab if src.is_some() => {
                    eprintln!("gameshell-ime: on");
                    set_grab(src.as_ref().unwrap(), true);
                }
                Action::Ungrab if src.is_some() => {
                    eprintln!("gameshell-ime: off");
                    set_grab(src.as_ref().unwrap(), false);
                }
                Action::Grab | Action::Ungrab => {}
                Action::Show => app.show(&qh),
                Action::Hide => app.layer = None,
                Action::Inject(Inject::Char(ch)) => {
                    if demo {
                        eprint!("{ch}");
                    }
                    app.keyboard.char(ch);
                }
                Action::Inject(Inject::Backspace) => {
                    if demo {
                        eprint!("\u{8}");
                    }
                    app.keyboard.backspace();
                }
                Action::Inject(Inject::Space) => {
                    if demo {
                        eprint!(" ");
                    }
                    app.keyboard.space();
                }
                Action::Redraw => app.request_draw(&qh),
            }
        }
        conn.flush().ok();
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
    keyboard: uinput::Keyboard,
    demo: Demo,
    atlas: font::Atlas,
    layer: Option<LayerSurface>,
    dirty: bool,
    frame_pending: bool,
}

impl App {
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

fn open_device(name: &str) -> File {
    let mut warned = false;
    loop {
        if let Some(path) = find_device(name) {
            match File::open(&path) {
                Ok(file) => {
                    eprintln!("gameshell-ime: reading {path:?}");
                    return file;
                }
                Err(err) => eprintln!("gameshell-ime: opening {path:?}: {err}; retrying"),
            }
        }
        if !warned {
            eprintln!("gameshell-ime: waiting for the '{name}' keyboard...");
            warned = true;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn find_device(name: &str) -> Option<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir("/dev/input")
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|file| file.to_str())
                .is_some_and(|file| file.starts_with("event"))
        })
        .collect();
    paths.sort();
    paths
        .into_iter()
        .find(|path| device_name(path).as_deref() == Some(name))
}

fn device_name(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut buf = [0u8; 256];
    let ret = unsafe { libc::ioctl(file.as_raw_fd(), EVIOCGNAME, buf.as_mut_ptr() as usize) };
    if ret < 0 {
        return None;
    }
    let end = buf.iter().position(|&byte| byte == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..end]).into_owned())
}

fn set_grab(file: &File, grab: bool) {
    let ret = unsafe { libc::ioctl(file.as_raw_fd(), EVIOCGRAB, grab as usize) };
    if ret < 0 {
        eprintln!(
            "gameshell-ime: EVIOCGRAB({grab}): {}",
            std::io::Error::last_os_error()
        );
    }
}

fn read_key(file: &mut File) -> Option<(u16, i32)> {
    let mut buf = [0u8; size_of::<libc::input_event>()];
    if let Err(err) = file.read_exact(&mut buf) {
        eprintln!("gameshell-ime: reading the keyboard device: {err}");
        std::process::exit(1);
    }
    let ev: libc::input_event = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast()) };
    (ev.type_ == EV_KEY).then_some((ev.code, ev.value))
}

fn would_block(err: &wayland_client::backend::WaylandError) -> bool {
    matches!(
        err,
        wayland_client::backend::WaylandError::Io(inner)
            if inner.kind() == std::io::ErrorKind::WouldBlock
    )
}

/// Render a representative frame to a PPM file; a debug aid that needs
/// neither the joypad device nor a compositor.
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
