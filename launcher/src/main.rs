mod desktop;
mod history;
mod icon;
mod launch;

/// Minimum time the launch wobble stays visible even if the app grabs focus
/// immediately, so fast-starting apps still show it.
const SHAKE_MIN: Duration = Duration::from_millis(500);
/// One lift-off, hover and settle cycle of the launch hop.
const HOP_PERIOD: Duration = Duration::from_millis(2800);
/// Time the hop amplitude fades out when the wobble stops.
const HOP_FADE: Duration = Duration::from_millis(300);
const TAU: f32 = std::f32::consts::TAU;

fn ease_out_cubic(u: f32) -> f32 {
    let k = 1.0 - u;
    1.0 - k * k * k
}

fn ease_in_out_cubic(u: f32) -> f32 {
    if u < 0.5 {
        4.0 * u * u * u
    } else {
        let k = -2.0 * u + 2.0;
        1.0 - k * k * k / 2.0
    }
}

/// Height factor of one launch hop: a decisive rise, a hovering dwell at the
/// top, a softer fall and a short rest, mirroring a poké ball's lift-off.
fn hop_height(phase: f32) -> f32 {
    if phase < 0.30 {
        ease_out_cubic(phase / 0.30)
    } else if phase < 0.62 {
        1.0 + 0.04 * (TAU * 2.0 * (phase - 0.30) / 0.32).sin()
    } else if phase < 0.94 {
        1.0 - ease_in_out_cubic((phase - 0.62) / 0.32)
    } else {
        0.0
    }
}

slint::include_modules!();

use history::History;
use slint::{Model, ModelRc, SharedString};
use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// Icons are decoded only for the visible tiles plus this many tiles on each
/// side of the selection; icons outside that window are dropped again.
const ICON_MARGIN: usize = 4;

/// Many small strings kept in one buffer. `ends` holds the end offset of
/// each string; the start of string i is the end of string i-1, so only one
/// u32 per string is stored.
#[derive(Default)]
struct Strings {
    blob: String,
    ends: Vec<u32>,
}

impl Strings {
    fn push(&mut self, text: &str) {
        self.blob.push_str(text);
        self.ends.push(self.blob.len() as u32);
    }

    fn get(&self, index: usize) -> &str {
        let start = index.checked_sub(1).map_or(0, |i| self.ends[i] as usize);
        &self.blob[start..self.ends[index] as usize]
    }

    /// Move the string at `index` to the front by rebuilding the blob.
    fn move_to_front(&mut self, index: usize) {
        let order = std::iter::once(index)
            .chain((0..self.ends.len()).filter(|i| *i != index));
        let blob = std::mem::take(&mut self.blob);
        let ends = std::mem::take(&mut self.ends);
        for i in order {
            let from = i.checked_sub(1).map_or(0, |i| ends[i] as usize);
            self.blob.push_str(&blob[from..ends[i] as usize]);
            self.ends.push(self.blob.len() as u32);
        }
    }
}

/// Every argument of every app in one buffer. `ends` holds the end offset of
/// each argument; `start` gives, per app, the index of its first argument.
#[derive(Default)]
struct Argv {
    blob: String,
    ends: Vec<u32>,
    start: Vec<usize>,
}

impl Argv {
    fn push(&mut self, args: &[String]) {
        self.start.push(self.ends.len());
        for arg in args {
            self.blob.push_str(arg);
            self.ends.push(self.blob.len() as u32);
        }
    }

    fn get(&self, index: usize) -> Vec<&str> {
        let from = self.start[index];
        let to = self.start.get(index + 1).copied().unwrap_or(self.ends.len());
        let mut previous = from.checked_sub(1).map_or(0, |p| self.ends[p] as usize);
        self.ends[from..to]
            .iter()
            .map(|end| {
                let slice = &self.blob[previous..*end as usize];
                previous = *end as usize;
                slice
            })
            .collect()
    }

    /// Move the app at `index` to the front by rebuilding the blob.
    fn move_to_front(&mut self, index: usize) {
        let order = std::iter::once(index)
            .chain((0..self.start.len()).filter(|i| *i != index));
        let blob = std::mem::take(&mut self.blob);
        let ends = std::mem::take(&mut self.ends);
        let starts = std::mem::take(&mut self.start);
        for i in order {
            self.start.push(self.ends.len());
            let from = starts[i];
            let to = starts.get(i + 1).copied().unwrap_or(ends.len());
            for p in from..to {
                let begin = p.checked_sub(1).map_or(0, |p| ends[p] as usize);
                self.blob.push_str(&blob[begin..ends[p] as usize]);
                self.ends.push(self.blob.len() as u32);
            }
        }
    }
}

/// What the launcher knows about the applications, plus the selection.
/// Stored as structure of arrays: every column is index-aligned.
struct Session {
    kinds: Vec<Option<Builtin>>,
    ids: Strings,
    names: Vec<SharedString>,
    letters: Vec<SharedString>,
    icons: Vec<Option<PathBuf>>,
    argvs: Argv,
    cwds: Vec<Option<PathBuf>>,
    history: History,
    selected: usize,
}

/// Applications implemented by the launcher itself; they need no .desktop file.
#[derive(Clone, Copy, PartialEq)]
enum Builtin {
    Clock,
}

impl Builtin {
    fn id(self) -> &'static str {
        match self {
            Builtin::Clock => "clock",
        }
    }
}

impl Session {
    fn new() -> Self {
        let history = History::load();
        let loaded = desktop::load(&history);
        eprintln!("gameshell: {} applications", loaded.len());
        // Built-in applications occupy their default place at the front.
        let mut session = Session {
            kinds: vec![Some(Builtin::Clock)],
            ids: Strings::default(),
            names: vec!["Clock".into()],
            letters: vec!["C".into()],
            icons: vec![None],
            argvs: Argv::default(),
            cwds: vec![None],
            history,
            selected: 0,
        };
        // The built-in clock has no argv; keep the columns aligned.
        session.argvs.push(&[]);
        // The id column needs the clock too, or every later index reads the
        // next app's id.
        session.ids.push(Builtin::Clock.id());
        for entry in loaded {
            session.kinds.push(None);
            session.ids.push(&entry.id);
            session.names.push(entry.name.into());
            session.letters.push(entry.letter.into());
            session.icons.push(entry.icon_path);
            session.argvs.push(&entry.argv);
            session.cwds.push(entry.cwd);
        }
        session
    }

    /// Move the app at `index` to the front of every column.
    fn move_to_front(&mut self, index: usize) {
        macro_rules! front {
            ($column:expr) => {{
                let item = $column.remove(index);
                $column.insert(0, item);
            }};
        }
        front!(self.kinds);
        self.ids.move_to_front(index);
        front!(self.names);
        front!(self.letters);
        front!(self.icons);
        self.argvs.move_to_front(index);
        front!(self.cwds);
    }
}

fn main() {
    // The working set is far below the size where huge pages pay off, and
    // with THP enabled every touched 2 MiB chunk pads resident memory to a
    // whole huge page. Opt the process mm out.
    #[cfg(target_os = "linux")]
    unsafe {
        libc::prctl(libc::PR_SET_THP_DISABLE, 1, 0, 0, 0);
        // Icon decodes allocate large transient buffers; keeping them in
        // mmap'd chunks lets freed pages return to the OS immediately.
        libc::mallopt(libc::M_MMAP_THRESHOLD, 64 * 1024);
    }

    let session = Rc::new(RefCell::new(Session::new()));

    let ui = Main::new().expect("create ui");
    ui.set_apps(build_model(&session.borrow()));
    let monitor = Rc::new(RefCell::new(StatusMonitor::new(&ui)));
    wire(&ui, &session, &monitor);
    ui.on_quit(|| slint::quit_event_loop().expect("quit event loop"));

    ui.show().expect("show window");
    load_window(&ui, &session.borrow());
    monitor.borrow().start();
    slint::run_event_loop().expect("event loop");
}

/// The status bar sources (clock, battery, wifi bars, volume). They pause while the
/// launcher window is covered by another app and resume when it comes back.
struct StatusMonitor {
    ui: slint::Weak<Main>,
    clock: Rc<RefCell<slint::Timer>>,
    battery: slint::Timer,
    volume_pid: Arc<AtomicU32>,
    volume_running: Arc<AtomicBool>,
    shake: Rc<RefCell<slint::Timer>>,
    shake_stop: Rc<Cell<bool>>,
    shake_at: Rc<RefCell<Option<Instant>>>,
    shake_fade: Rc<RefCell<Option<Duration>>>,
    error_timer: Rc<RefCell<slint::Timer>>,
    wifi_pid: Arc<AtomicU32>,
    wifi_running: Arc<AtomicBool>,
}

impl StatusMonitor {
    fn new(ui: &Main) -> Self {
        Self {
            ui: ui.as_weak(),
            clock: Rc::new(RefCell::new(slint::Timer::default())),
            battery: slint::Timer::default(),
            volume_pid: Arc::new(AtomicU32::new(0)),
            volume_running: Arc::new(AtomicBool::new(false)),
            shake: Rc::new(RefCell::new(slint::Timer::default())),
            shake_stop: Rc::new(Cell::new(false)),
            shake_at: Rc::new(RefCell::new(None)),
            shake_fade: Rc::new(RefCell::new(None)),
            error_timer: Rc::new(RefCell::new(slint::Timer::default())),
            wifi_pid: Arc::new(AtomicU32::new(0)),
            wifi_running: Arc::new(AtomicBool::new(false)),
        }
    }

    fn start(&self) {
        self.tick_clock();
        self.update_battery();
        let weak = self.ui.clone();
        self.battery.start(slint::TimerMode::Repeated, Duration::from_secs(20), move || {
            let Some(ui) = weak.upgrade() else { return };
            update_battery(&ui);
        });
        self.start_volume();
        self.start_wifi();
    }

    fn pause(&self) {
        self.clock.borrow().stop();
        self.battery.stop();
        self.volume_running.store(false, Ordering::SeqCst);
        let pid = self.volume_pid.load(Ordering::SeqCst);
        if pid != 0 {
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        }
        self.wifi_running.store(false, Ordering::SeqCst);
        let pid = self.wifi_pid.load(Ordering::SeqCst);
        if pid != 0 {
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        }
    }

    fn resume(&self) {
        self.start();
    }

    /// Wobble the selected tile while the launched app takes focus. A fast
    /// focus grab must not cut the wobble off before it is visible, so a stop
    /// request only takes effect after at least SHAKE_MIN.
    fn start_shake(&self) {
        if self.ui.upgrade().is_none() {
            return;
        }
        let weak = self.ui.clone();
        let timer = self.shake.clone();
        let stopper = self.shake.clone();
        let stop = self.shake_stop.clone();
        let at = self.shake_at.clone();
        let fade = self.shake_fade.clone();
        *at.borrow_mut() = Some(Instant::now());
        *fade.borrow_mut() = None;
        stop.set(false);
        timer.borrow_mut().start(
            slint::TimerMode::Repeated,
            Duration::from_millis(30),
            move || {
                let Some(ui) = weak.upgrade() else {
                    stopper.borrow_mut().stop();
                    return;
                };
                let elapsed = at.borrow().map(|t| t.elapsed()).unwrap_or_default();
                let seconds = elapsed.as_secs_f32();
                let mut envelope = 1.0;
                if stop.get() && elapsed >= SHAKE_MIN {
                    if fade.borrow().is_none() {
                        *fade.borrow_mut() = Some(elapsed);
                    }
                    let start = fade.borrow().unwrap_or(elapsed);
                    envelope = (1.0 - (elapsed - start).as_secs_f32()
                        / HOP_FADE.as_secs_f32())
                        .max(0.0);
                    if envelope == 0.0 {
                        stopper.borrow_mut().stop();
                        at.borrow_mut().take();
                        fade.borrow_mut().take();
                        ui.set_wobble(0.0);
                        ui.set_launching(false);
                        return;
                    }
                }
                ui.set_wobble(hop_height((seconds / HOP_PERIOD.as_secs_f32()) % 1.0)
                    * envelope);
            },
        );
    }

    /// Stop the wobble, but let a just-started one run out its minimum.
    fn request_stop_shake(&self) {
        if self.shake_at.borrow().is_none() {
            self.cancel_shake();
            return;
        }
        self.shake_stop.set(true);
    }

    fn cancel_shake(&self) {
        self.shake.borrow_mut().stop();
        self.shake_stop.set(false);
        self.shake_at.borrow_mut().take();
        self.shake_fade.borrow_mut().take();
        if let Some(ui) = self.ui.upgrade() {
            ui.set_wobble(0.0);
            ui.set_launching(false);
        }
    }

    /// Show a launch failure as a toast for a few seconds.
    fn show_error(&self, message: String) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        ui.set_launch_error(message.as_str().into());
        let weak = self.ui.clone();
        self.error_timer.borrow_mut().start(
            slint::TimerMode::SingleShot,
            Duration::from_millis(4000),
            move || {
                if let Some(ui) = weak.upgrade() {
                    ui.set_launch_error("".into());
                }
            },
        );
    }

    /// Refresh the clock now and arm the next minute-boundary tick.
    fn tick_clock(&self) {
        if let Some(ui) = self.ui.upgrade() {
            update_clock(&ui);
        }
        arm_clock(&self.clock, &self.ui);
    }

    fn update_battery(&self) {
        if let Some(ui) = self.ui.upgrade() {
            update_battery(&ui);
        }
    }

    /// Follow `iw event` so the wifi bars react immediately; the link is
    /// re-queried on connect, disconnect and scan events.
    fn start_wifi(&self) {
        if self.wifi_running.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(bars) = query_bars() {
            if let Some(ui) = self.ui.upgrade() {
                ui.set_wifi_bars(bars);
            }
        }
        let ui_weak = self.ui.clone();
        follow_lines(
            // iw block-buffers stdout when it is a pipe.
            &["stdbuf", "-oL", "iw", "event"],
            self.wifi_pid.clone(),
            self.wifi_running.clone(),
            move |line| {
                let line = line.trim();
                let relevant = line.ends_with("connected")
                    || line.ends_with("disconnected")
                    || line.ends_with("New scan results available");
                if !relevant {
                    return;
                }
                let bars = query_bars();
                let weak = ui_weak.clone();
                slint::invoke_from_event_loop(move || {
                    if let (Some(ui), Some(bars)) = (weak.upgrade(), bars) {
                        ui.set_wifi_bars(bars);
                    }
                })
                .ok();
            },
        );
    }

    /// Follow `pw-cli info all --monitor` as a change trigger; the value is
    /// re-queried with `wpctl get-volume`, which always resolves the current
    /// default sink.
    fn start_volume(&self) {
        if self.volume_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let ui_weak = self.ui.clone();
        let mut previous: Option<Instant> = None;
        let mut skipping = true;
        follow_lines(
            // pw-cli block-buffers stdout when it is a pipe.
            &["stdbuf", "-oL", "pw-cli", "info", "all", "--monitor"],
            self.volume_pid.clone(),
            self.volume_running.clone(),
            move |line| {
                if skipping {
                    // The initial `info all` dump arrives as a burst; once a
                    // line is more than half a second late the dump is over.
                    let now = Instant::now();
                    if let Some(prev) = previous {
                        if now.duration_since(prev) > Duration::from_millis(500) {
                            skipping = false;
                            requery_volume(&ui_weak);
                        }
                    }
                    previous = Some(now);
                    return;
                }
                if line.trim_start().starts_with("id: ") {
                    requery_volume(&ui_weak);
                }
            },
        );
    }
}

/// Run `cmd` in a thread and call `on_line` for each stdout line; `pid` tracks
/// the child so the caller can kill it when `running` is cleared.
fn follow_lines(
    cmd: &[&'static str],
    pid: Arc<AtomicU32>,
    running: Arc<AtomicBool>,
    mut on_line: impl FnMut(&str) + Send + 'static,
) {
    let cmd = cmd.to_vec();
    // Keep stacks far below the 2 MiB THP granularity: a touched 2 MiB VMA
    // pads resident memory to a whole huge page.
    let _ = thread::Builder::new().stack_size(128 * 1024).spawn(move || {
        let Ok(mut child) = Command::new(cmd[0])
            .args(&cmd[1..])
            .stdout(Stdio::piped())
            .spawn()
        else {
            running.store(false, Ordering::SeqCst);
            return;
        };
        let mine = child.id();
        pid.store(mine, Ordering::SeqCst);
        if !running.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            pid.store(0, Ordering::SeqCst);
            return;
        }
        let Some(stdout) = child.stdout.take() else {
            let _ = child.wait();
            pid.store(0, Ordering::SeqCst);
            return;
        };
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            on_line(&line);
        }
        let _ = child.wait();
        if pid
            .compare_exchange(mine, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            running.store(false, Ordering::SeqCst);
        }
    });
}

fn arm_clock(timer: &Rc<RefCell<slint::Timer>>, weak: &slint::Weak<Main>) {
    let second = read_clock().map_or(0, |(_, _, second)| second);
    let (timer, weak) = (timer.clone(), weak.clone());
    let cell = timer.clone();
    let tick = move || tick_clock(&timer, &weak);
    cell.borrow().start(
        slint::TimerMode::SingleShot,
        Duration::from_secs(60 - u64::from(second)),
        tick,
    );
}

fn tick_clock(timer: &Rc<RefCell<slint::Timer>>, weak: &slint::Weak<Main>) {
    if let Some(ui) = weak.upgrade() {
        update_clock(&ui);
    }
    arm_clock(timer, weak);
}

fn read_clock() -> Option<(u32, u32, u32)> {
    let out = Command::new("date").arg("+%H %M %S").output().ok()?;
    let mut fields = str::from_utf8(&out.stdout).ok()?.trim().split(' ');
    Some((
        fields.next()?.parse().ok()?,
        fields.next()?.parse().ok()?,
        fields.next()?.parse().ok()?,
    ))
}

fn update_clock(ui: &Main) {
    let Some((hour, minute, _)) = read_clock() else { return };
    let digit = |value: u32| char::from_digit(value, 10).unwrap().to_string().into();
    ui.set_clock_h1(digit(hour / 10));
    ui.set_clock_h2(digit(hour % 10));
    ui.set_clock_m1(digit(minute / 10));
    ui.set_clock_m2(digit(minute % 10));
}

/// The battery charge and charging state from `upower -b`; None when the
/// command is missing or reports nothing usable.
fn read_battery() -> Option<(u32, bool)> {
    let out = Command::new("upower").arg("-b").output().ok()?;
    let mut percent = None;
    let mut charging = false;
    for line in str::from_utf8(&out.stdout).ok()?.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("percentage:") {
            percent = rest.trim().trim_end_matches('%').parse().ok();
        }
        if let Some(rest) = line.strip_prefix("state:") {
            charging = matches!(rest.trim(), "charging" | "fully-charged");
        }
    }
    Some((percent?, charging))
}

fn update_battery(ui: &Main) {
    let Some((percent, charging)) = read_battery() else { return };
    ui.set_battery_fill(percent as f32 / 100.0);
    ui.set_battery_charging(charging);
}

/// The default sink volume and mute state from `wpctl`; None when the
/// command is missing or reports nothing usable.
fn read_volume() -> Option<(f32, bool)> {
    let out = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .output()
        .ok()?;
    let text = str::from_utf8(&out.stdout).ok()?;
    let rest = text.trim().strip_prefix("Volume:")?.trim();
    let muted = rest.contains("[MUTED]");
    let volume = rest.split_whitespace().next()?.parse().ok()?;
    Some((volume, muted))
}

fn update_volume(ui: &Main) {
    let Some((volume, muted)) = read_volume() else { return };
    ui.set_volume(volume);
    ui.set_volume_muted(muted);
}

/// Re-query the default sink volume on the UI thread.
fn requery_volume(weak: &slint::Weak<Main>) {
    let weak = weak.clone();
    slint::invoke_from_event_loop(move || {
        if let Some(ui) = weak.upgrade() {
            update_volume(&ui);
        }
    })
    .ok();
}

/// The filled wifi bars: 0..4 by signal strength, 0 while disconnected.
fn query_bars() -> Option<i32> {
    let dev = Command::new("iw").arg("dev").output().ok()?;
    let iface = str::from_utf8(&dev.stdout)
        .ok()?
        .lines()
        .find_map(|line| line.split_whitespace().nth(1))?;
    let out = Command::new("iw").args(["dev", iface, "link"]).output().ok()?;
    let text = str::from_utf8(&out.stdout).ok()?;
    if text.contains("Not connected") {
        return Some(0);
    }
    let signal: i32 = text.lines().find_map(|line| {
        line.trim()
            .strip_prefix("signal:")
            .and_then(|rest| rest.trim().trim_end_matches("dBm").trim().parse().ok())
    })?;
    Some(match signal {
        s if s >= -55 => 4,
        s if s >= -70 => 3,
        s if s >= -85 => 2,
        _ => 0,
    })
}

/// Connect the UI callbacks to the session; the selection lives here because
/// moving it decides which icons have to be loaded or dropped.
fn wire(
    ui: &Main,
    session: &Rc<RefCell<Session>>,
    monitor: &Rc<RefCell<StatusMonitor>>,
) {
    let ui_weak = ui.as_weak();
    {
        let (session, ui_weak) = (session.clone(), ui_weak.clone());
        ui.on_select(move |index| {
            let Some(ui) = ui_weak.upgrade() else { return };
            let mut session = session.borrow_mut();
            let index = usize::try_from(index)
                .unwrap_or(0)
                .min(session.names.len().saturating_sub(1));
            if index == session.selected {
                return;
            }
            session.selected = index;
            ui.set_selected(index as i32);
            load_window(&ui, &session);
        });
    }
    {
        let (session, ui_weak, monitor) = (session.clone(), ui_weak.clone(), monitor.clone());
        ui.on_window_gained(move || {
            monitor.borrow().cancel_shake();
            monitor.borrow().resume();
            let Some(ui) = ui_weak.upgrade() else { return };
            load_window(&ui, &session.borrow());
        });
    }
    {
        let (session, ui_weak) = (session.clone(), ui_weak.clone());
        ui.on_back(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let session = session.borrow();
            let on_builtin = session
                .kinds
                .get(session.selected)
                .is_some_and(Option::is_some);
            if !on_builtin {
                drop(session);
                ui.invoke_quit();
                return;
            }
            let Some(pos) = session.kinds.iter().position(Option::is_none) else {
                return;
            };
            drop(session);
            ui.invoke_select(pos as i32);
        });
    }
    {
        let (session, ui_weak) = (session.clone(), ui_weak.clone());
        ui.on_goto_builtin(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let session = session.borrow();
            let Some(pos) = session
                .kinds
                .iter()
                .position(|kind| *kind == Some(Builtin::Clock))
            else {
                return;
            };
            drop(session);
            ui.invoke_select(pos as i32);
        });
    }
    {
        let (ui_weak, monitor) = (ui_weak.clone(), monitor.clone());
        ui.on_window_lost(move || {
            monitor.borrow().pause();
            monitor.borrow().request_stop_shake();
            let Some(ui) = ui_weak.upgrade() else { return };
            free_icons(&ui);
        });
    }
    {
        let (session, ui_weak, monitor) =
            (session.clone(), ui_weak.clone(), monitor.clone());
        ui.on_launch(move |index| {
            let index = usize::try_from(index).unwrap_or(0);
            let mut session = session.borrow_mut();
            if index >= session.names.len() {
                // Stale selection from the UI; nothing to start.
                return;
            }
            let argv = session.argvs.get(index);
            if argv.is_empty() {
                // Built-in applications have nothing to start.
                return;
            }
            let id = session.ids.get(index).to_owned();
            let cwd = session.cwds[index].clone();
            if let Err(error) = launch::launch(&argv, cwd.as_deref()) {
                eprintln!("gameshell: failed to launch {id}: {error}");
                monitor.borrow().show_error(format!("{id}: {error}"));
                return;
            }
            session.history.record(&id);
            // The just used app moves to the front and becomes the selection.
            session.move_to_front(index);
            session.selected = 0;
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            ui.set_selected(0);
            ui.set_launching(true);
            monitor.borrow().start_shake();
            ui.set_apps(build_model(&session));
            load_window(&ui, &session);
        });
    }
}

/// The range of tile indexes whose icons stay loaded around `selected`.
fn icon_window(selected: usize, count: usize) -> (usize, usize) {
    (
        selected.saturating_sub(ICON_MARGIN),
        selected.saturating_add(ICON_MARGIN).min(count.saturating_sub(1)),
    )
}

/// Drop the icons outside the window around the selection and decode the
/// missing ones inside it off the event loop.
/// Bumped whenever the icon set is discarded or replaced, so icon loads
/// started before that do not write stale images back.
static ICON_GEN: AtomicU32 = AtomicU32::new(0);

fn load_window(ui: &Main, session: &Session) {
    let (first, last) = icon_window(session.selected, session.names.len());
    let mut apps = rows(&ui.get_apps());
    let mut dropped = false;
    let mut missing = Vec::new();
    for (index, app) in apps.iter_mut().enumerate() {
        if index < first || index > last {
            if app.icon != slint::Image::default() {
                app.icon = slint::Image::default();
                dropped = true;
            }
        } else if session.icons[index].is_some()
            && app.icon == slint::Image::default()
        {
            missing.push(index);
        }
    }
    if dropped {
        ui.set_apps(ModelRc::from(apps.as_slice()));
    }
    if missing.is_empty() {
        return;
    }
    let work: Vec<(usize, PathBuf)> = missing
        .into_iter()
        .map(|index| (index, session.icons[index].clone().unwrap()))
        .collect();
    let ui_weak = ui.as_weak();
    let gen = ICON_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let _ = thread::Builder::new().stack_size(512 * 1024).spawn(move || {
        let loaded: Vec<(usize, icon::Raster)> = work
            .iter()
            .filter_map(|(index, path)| icon::load(path).map(|raster| (*index, raster)))
            .collect();
        let _ = slint::invoke_from_event_loop(move || {
            if ICON_GEN.load(Ordering::SeqCst) != gen {
                return;
            }
            let Some(ui) = ui_weak.upgrade() else { return };
            apply_loaded(&ui, &loaded, first, last);
        });
    });
}

fn apply_loaded(ui: &Main, loaded: &[(usize, icon::Raster)], first: usize, last: usize) {
    let mut apps = rows(&ui.get_apps());
    for (index, raster) in loaded {
        if *index < first || *index > last {
            continue;
        }
        if let Some(app) = apps.get_mut(*index) {
            app.icon = to_slint_image(raster);
        }
    }
    ui.set_apps(ModelRc::from(apps.as_slice()));
}

fn free_icons(ui: &Main) {
    ICON_GEN.fetch_add(1, Ordering::SeqCst);
    let mut apps = rows(&ui.get_apps());
    let mut freed = false;
    for app in &mut apps {
        if app.icon != slint::Image::default() {
            app.icon = slint::Image::default();
            freed = true;
        }
    }
    if freed {
        ui.set_apps(ModelRc::from(apps.as_slice()));
        unsafe {
            libc::malloc_trim(0);
        }
    }
}

fn rows(model: &ModelRc<App>) -> Vec<App> {
    (0..model.row_count()).filter_map(|index| model.row_data(index)).collect()
}

fn build_model(session: &Session) -> ModelRc<App> {
    let apps: Vec<App> = (0..session.names.len())
        .map(|index| App {
            name: session.names[index].clone(),
            letter: session.letters[index].clone(),
            has_icon: session.icons[index].is_some(),
            builtin: session
                .kinds[index]
                .map(|builtin| builtin.id())
                .unwrap_or("")
                .into(),
            icon: slint::Image::default(),
        })
        .collect();
    ModelRc::from(apps.as_slice())
}

fn to_slint_image(raster: &icon::Raster) -> slint::Image {
    slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(
        &raster.rgba,
        raster.width,
        raster.height,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::{Key, WindowEvent};
    use std::time::Duration;

    #[test]
    fn argv_blob_slices_each_app_its_own_arguments() {
        let mut argv = Argv::default();
        argv.push(&["alpha".to_string(), "one".to_string()]);
        argv.push(&["beta".to_string()]);
        argv.push(&["gamma".to_string(), "two".to_string()]);
        assert_eq!(argv.get(0), vec!["alpha", "one"]);
        assert_eq!(argv.get(1), vec!["beta"]);
        assert_eq!(argv.get(2), vec!["gamma", "two"]);
        argv.move_to_front(2);
        assert_eq!(argv.get(0), vec!["gamma", "two"]);
        assert_eq!(argv.get(1), vec!["alpha", "one"]);
        assert_eq!(argv.get(2), vec!["beta"]);
    }

    #[test]
    fn selecting_the_last_app_survives() {
        use i_slint_backend_testing::testing_backend::{
            TestingBackend, TestingBackendOptions,
        };
        slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        })))
        .expect("set platform");

        // Keep the usage history out of the snapshot regardless of the machine.
        std::env::set_var("XDG_STATE_HOME", "/nonexistent-gameshell-state");
        let session = Rc::new(RefCell::new(Session::new()));
        let ui = Main::new().expect("create ui");
        ui.set_apps(build_model(&session.borrow()));
        let monitor = Rc::new(RefCell::new(StatusMonitor::new(&ui)));
        wire(&ui, &session, &monitor);
        ui.show().expect("show");
        ui.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        let count = session.borrow().names.len();
        // Every column stays index-aligned, including the built-in clock.
        assert_eq!(session.borrow().ids.ends.len(), count);
        let _ = session.borrow().ids.get(count - 1);
        ui.invoke_select((count - 1) as i32);
        // A stale selection index must not panic the launch path.
        ui.invoke_launch(count as i32);
    }

    #[test]
    fn snapshot() {
        use i_slint_backend_testing::testing_backend::{
            TestingBackend, TestingBackendOptions,
        };
        slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        })))
        .expect("set platform");

        // Keep the usage history out of the snapshot regardless of the machine.
        std::env::set_var("XDG_STATE_HOME", "/nonexistent-gameshell-state");
        let session = Rc::new(RefCell::new(Session::new()));
        let ui = Main::new().expect("create ui");
        ui.set_apps(build_model(&session.borrow()));
        let monitor = Rc::new(RefCell::new(StatusMonitor::new(&ui)));
        wire(&ui, &session, &monitor);
        ui.show().expect("show");
        update_clock(&ui);
        ui.set_battery_fill(0.42);
        ui.set_battery_charging(true);
        ui.set_wifi_bars(3);
        ui.set_volume(0.65);
        ui.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        load_window_sync(&ui, &session.borrow(), 0);
        save_snapshot(&ui, "snapshot");
        ui.set_launching(true);
        ui.set_wobble(1.0);
        let wobble_pos = ui.window().take_snapshot().expect("snapshot");
        ui.set_wobble(-1.0);
        let wobble_neg = ui.window().take_snapshot().expect("snapshot");
        assert_ne!(wobble_pos.as_bytes(), wobble_neg.as_bytes());

        // Move the selection two apps to the right; let the slide animation
        // settle before the second frame.
        for _ in 0..2 {
            ui.window()
                .dispatch_event(WindowEvent::KeyPressed { text: Key::RightArrow.into() });
            ui.window()
                .dispatch_event(WindowEvent::KeyReleased { text: Key::RightArrow.into() });
        }
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(300));
        load_window_sync(&ui, &session.borrow(), 2);
        save_snapshot(&ui, "snapshot-navigated");

        // Losing the window releases every icon again.
        ui.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(false));
        save_snapshot(&ui, "snapshot-freed");
    }

    /// The synchronous counterpart of `load_window`, for deterministic tests.
    fn load_window_sync(ui: &Main, session: &Session, selected: usize) {
        let (first, last) = icon_window(selected, session.names.len());
        let loaded: Vec<(usize, icon::Raster)> = (first..=last)
            .filter_map(|index| {
                session
                    .icons[index]
                    .as_ref()
                    .and_then(|path| icon::load(path).map(|raster| (index, raster)))
            })
            .collect();
        apply_loaded(ui, &loaded, first, last);
    }

    fn save_snapshot(ui: &Main, name: &str) {
        let frame = ui.window().take_snapshot().expect("snapshot");
        let path = format!("{}/../target/{name}.png", env!("CARGO_MANIFEST_DIR"));
        image::save_buffer(
            &path,
            frame.as_bytes(),
            frame.width(),
            frame.height(),
            image::ColorType::Rgba8,
        )
        .expect("save snapshot");
        eprintln!("saved {path}");
    }
}
