mod desktop;
mod history;
mod icon;
mod launch;

slint::include_modules!();

use freedesktop_desktop_entry::DesktopEntry;
use history::History;
use slint::{Model, ModelRc, SharedString};
use std::cell::RefCell;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// Icons are decoded only for the visible tiles plus this many tiles on each
/// side of the selection; icons outside that window are dropped again.
const ICON_MARGIN: usize = 4;

/// What the launcher knows about the applications, plus the selection.
struct Session {
    apps: Vec<AppInfo>,
    history: History,
    selected: usize,
}

/// Applications implemented by the launcher itself; they need no .desktop file.
#[derive(Clone, Copy)]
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

#[derive(Clone)]
enum AppKind {
    Builtin(Builtin),
    Desktop(DesktopEntry),
}

struct AppInfo {
    kind: AppKind,
    name: SharedString,
    letter: SharedString,
    icon_path: Option<PathBuf>,
}

impl Session {
    fn new() -> Self {
        let history = History::load();
        let entries = desktop::load(&history);
        eprintln!("gameshell: {} applications", entries.len());
        let locales = freedesktop_desktop_entry::get_languages_from_env();
        // Built-in applications occupy their default place at the front.
        let mut apps = vec![AppInfo {
            kind: AppKind::Builtin(Builtin::Clock),
            name: "Clock".into(),
            letter: "C".into(),
            icon_path: None,
        }];
        apps.extend(entries.into_iter().map(|entry| {
            let name = entry.name(&locales).map(|n| n.into_owned()).unwrap_or_default();
            let letter = name
                .chars()
                .next()
                .map(|c| c.to_uppercase().collect::<String>())
                .unwrap_or_default();
            let icon_path = icon::resolve(entry.icon().unwrap_or_default());
            AppInfo {
                kind: AppKind::Desktop(entry),
                name: name.into(),
                letter: letter.into(),
                icon_path,
            }
        }));
        Session {
            apps,
            history,
            selected: 0,
        }
    }
}

fn main() {
    // The working set is far below the size where huge pages pay off, and
    // with THP enabled every touched 2 MiB chunk pads resident memory to a
    // whole huge page. Opt the process mm out.
    #[cfg(target_os = "linux")]
    unsafe {
        libc::prctl(libc::PR_SET_THP_DISABLE, 1, 0, 0, 0);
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
    volume_sink: Arc<AtomicU32>,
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
            volume_sink: Arc::new(AtomicU32::new(0)),
            wifi_pid: Arc::new(AtomicU32::new(0)),
            wifi_running: Arc::new(AtomicBool::new(false)),
        }
    }

    fn start(&self) {
        self.tick_clock();
        self.update_battery();
        if let Some(ui) = self.ui.upgrade() {
            refresh_default_sink(&self.volume_sink, &ui);
        }
        let weak = self.ui.clone();
        let sink = self.volume_sink.clone();
        self.battery.start(slint::TimerMode::Repeated, Duration::from_secs(60), move || {
            let Some(ui) = weak.upgrade() else { return };
            update_battery(&ui);
            refresh_default_sink(&sink, &ui);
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

    /// Follow `pw-cli info all --monitor` so volume and mute react immediately;
    /// only property updates of the default sink's node are applied.
    fn start_volume(&self) {
        if self.volume_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let ui_weak = self.ui.clone();
        let sink = self.volume_sink.clone();
        let mut trace = VolumeTrace::default();
        follow_lines(
            // pw-cli block-buffers stdout when it is a pipe.
            &["stdbuf", "-oL", "pw-cli", "info", "all", "--monitor"],
            self.volume_pid.clone(),
            self.volume_running.clone(),
            move |line| {
                let Some(event) = trace.feed(line) else { return };
                if sink.load(Ordering::SeqCst) == 0 && trace.node != 0 {
                    // The default sink was unresolved at start; retry now so
                    // the first events are not dropped until the 60s tick.
                    if let Some(id) = read_default_sink() {
                        sink.store(id, Ordering::SeqCst);
                    }
                }
                if trace.node == 0 || trace.node != sink.load(Ordering::SeqCst) {
                    return;
                }
                let weak = ui_weak.clone();
                slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak.upgrade() else { return };
                    match event {
                        VolumeEvent::Volume(volume) => ui.set_volume(volume),
                        VolumeEvent::Muted(muted) => ui.set_volume_muted(muted),
                    }
                })
                .ok();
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

/// The default audio sink node id from `wpctl list audio sinks`.
fn read_default_sink() -> Option<u32> {
    let out = Command::new("wpctl")
        .args(["list", "audio", "sinks"])
        .output()
        .ok()?;
    for line in str::from_utf8(&out.stdout).ok()?.lines() {
        let mut fields = line.split('\t');
        let (Some(id), Some(_), Some(_), Some(default)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if default.starts_with('*') {
            return id.parse().ok();
        }
    }
    None
}

/// Re-resolve the default sink and reseed the UI when it changed, so a sink
/// switch is picked up before the new node's first pw-cli update.
fn refresh_default_sink(sink: &Arc<AtomicU32>, ui: &Main) {
    let Some(id) = read_default_sink() else { return };
    if sink.swap(id, Ordering::SeqCst) != id {
        update_volume(ui);
    }
}

enum VolumeEvent {
    Volume(f32),
    Muted(bool),
}

/// Streaming parser for `pw-cli info all --monitor` output: tracks which
/// object a property block belongs to and reports audio node volume changes.
#[derive(Default)]
struct VolumeTrace {
    node: u32,
    is_node: bool,
}

impl VolumeTrace {
    fn feed(&mut self, line: &str) -> Option<VolumeEvent> {
        // Property lines carry a change mark ('*' or ' ') before the tabs.
        let line = line.trim_start_matches(['*', ' ', '\t']);
        if let Some(id) = line.strip_prefix("id: ") {
            self.node = id.parse().ok()?;
            self.is_node = false;
            return None;
        }
        if let Some(kind) = line.strip_prefix("type: ") {
            self.is_node = kind.starts_with("PipeWire:Interface:Node/");
            return None;
        }
        if !self.is_node {
            return None;
        }
        if let Some(value) = line.strip_prefix("Audio/volume = \"") {
            let value = value.strip_suffix('"')?;
            return value.parse().ok().map(VolumeEvent::Volume);
        }
        if let Some(value) = line.strip_prefix("mute = \"") {
            let value = value.strip_suffix('"')?;
            return match value {
                "true" => Some(VolumeEvent::Muted(true)),
                "false" => Some(VolumeEvent::Muted(false)),
                _ => None,
            };
        }
        None
    }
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
                .min(session.apps.len().saturating_sub(1));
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
                .apps
                .get(session.selected)
                .is_some_and(|app| matches!(app.kind, AppKind::Builtin(_)));
            if !on_builtin {
                drop(session);
                ui.invoke_quit();
                return;
            }
            let Some(pos) = session
                .apps
                .iter()
                .position(|app| matches!(app.kind, AppKind::Desktop(_)))
            else {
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
                .apps
                .iter()
                .position(|app| matches!(app.kind, AppKind::Builtin(Builtin::Clock)))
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
            let Some(ui) = ui_weak.upgrade() else { return };
            free_icons(&ui);
        });
    }
    {
        let (session, ui_weak) = (session.clone(), ui_weak.clone());
        ui.on_launch(move |index| {
            let index = usize::try_from(index).unwrap_or(0);
            let mut session = session.borrow_mut();
            let Some(AppKind::Desktop(entry)) =
                session.apps.get(index).map(|app| app.kind.clone())
            else {
                // Built-in applications have nothing to start.
                return;
            };
            if let Err(error) = launch::launch(&entry) {
                eprintln!("gameshell: failed to launch {}: {error}", entry.id());
                return;
            }
            session.history.record(entry.id());
            // The just used app moves to the front and becomes the selection.
            let app = session.apps.remove(index);
            session.apps.insert(0, app);
            session.selected = 0;
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            ui.set_selected(0);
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
fn load_window(ui: &Main, session: &Session) {
    let (first, last) = icon_window(session.selected, session.apps.len());
    let mut apps = rows(&ui.get_apps());
    let mut dropped = false;
    let mut missing = Vec::new();
    for (index, app) in apps.iter_mut().enumerate() {
        if index < first || index > last {
            if app.icon != slint::Image::default() {
                app.icon = slint::Image::default();
                dropped = true;
            }
        } else if session.apps[index].icon_path.is_some()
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
        .map(|index| (index, session.apps[index].icon_path.clone().unwrap()))
        .collect();
    let ui_weak = ui.as_weak();
    let _ = thread::Builder::new().stack_size(512 * 1024).spawn(move || {
        let loaded: Vec<(usize, icon::Raster)> = work
            .iter()
            .filter_map(|(index, path)| icon::load(path).map(|raster| (*index, raster)))
            .collect();
        let _ = slint::invoke_from_event_loop(move || {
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
    }
}

fn rows(model: &ModelRc<App>) -> Vec<App> {
    (0..model.row_count()).filter_map(|index| model.row_data(index)).collect()
}

fn build_model(session: &Session) -> ModelRc<App> {
    let apps: Vec<App> = session
        .apps
        .iter()
        .map(|app| App {
            name: app.name.clone(),
            letter: app.letter.clone(),
            has_icon: app.icon_path.is_some(),
            builtin: match &app.kind {
                AppKind::Builtin(builtin) => builtin.id().into(),
                AppKind::Desktop(_) => "".into(),
            },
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
        let (first, last) = icon_window(selected, session.apps.len());
        let loaded: Vec<(usize, icon::Raster)> = (first..=last)
            .filter_map(|index| {
                session
                    .apps[index]
                    .icon_path
                    .as_ref()
                    .and_then(|path| icon::load(path).map(|raster| (index, raster)))
            })
            .collect();
        apply_loaded(ui, &loaded, first, last);
    }

    #[test]
    fn volume_trace() {
        let mut trace = VolumeTrace::default();
        assert!(trace.feed("\tid: 42").is_none());
        assert!(!trace.is_node);
        assert!(trace.feed("\ttype: PipeWire:Interface:Node/3").is_none());
        assert!(trace.is_node);
        assert!(matches!(
            trace.feed("*\t\tAudio/volume = \"0.550000\""),
            Some(VolumeEvent::Volume(volume)) if (volume - 0.55).abs() < f32::EPSILON
        ));
        assert!(matches!(
            trace.feed(" \t\tmute = \"true\""),
            Some(VolumeEvent::Muted(true))
        ));
        // Device property blocks must not be reported as node volume.
        assert!(trace.feed("\tid: 7").is_none());
        assert!(trace.feed("\ttype: PipeWire:Interface:Device/3").is_none());
        assert!(trace.feed("*\t\tAudio/volume = \"0.2\"").is_none());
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
