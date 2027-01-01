mod desktop;
mod history;
mod icon;
mod launch;

slint::include_modules!();

use freedesktop_desktop_entry::DesktopEntry;
use history::History;
use slint::{Model, ModelRc, SharedString};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::thread;

/// Icons are decoded only for the visible tiles plus this many tiles on each
/// side of the selection; icons outside that window are dropped again.
const ICON_MARGIN: usize = 4;

/// What the launcher knows about the applications, plus the selection.
struct Session {
    apps: Vec<AppInfo>,
    history: History,
    selected: usize,
}

struct AppInfo {
    entry: DesktopEntry,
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
        let apps = entries
            .into_iter()
            .map(|entry| {
                let name =
                    entry.name(&locales).map(|n| n.into_owned()).unwrap_or_default();
                let letter = name
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().collect::<String>())
                    .unwrap_or_default();
                let icon_path = icon::resolve(entry.icon().unwrap_or_default());
                AppInfo {
                    entry,
                    name: name.into(),
                    letter: letter.into(),
                    icon_path,
                }
            })
            .collect();
        Session {
            apps,
            history,
            selected: 0,
        }
    }
}

fn main() {
    let session = Rc::new(RefCell::new(Session::new()));

    let ui = Main::new().expect("create ui");
    ui.set_apps(build_model(&session.borrow()));
    wire(&ui, &session);
    ui.on_quit(|| slint::quit_event_loop().expect("quit event loop"));

    ui.show().expect("show window");
    load_window(&ui, &session.borrow());
    slint::run_event_loop().expect("event loop");
}

/// Connect the UI callbacks to the session; the selection lives here because
/// moving it decides which icons have to be loaded or dropped.
fn wire(ui: &Main, session: &Rc<RefCell<Session>>) {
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
        let (session, ui_weak) = (session.clone(), ui_weak.clone());
        ui.on_window_gained(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            load_window(&ui, &session.borrow());
        });
    }
    {
        let ui_weak = ui_weak.clone();
        ui.on_window_lost(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            free_icons(&ui);
        });
    }
    {
        let (session, ui_weak) = (session.clone(), ui_weak.clone());
        ui.on_launch(move |index| {
            let index = usize::try_from(index).unwrap_or(0);
            let mut session = session.borrow_mut();
            let Some(app) = session.apps.get(index) else {
                return;
            };
            if let Err(error) = launch::launch(&app.entry) {
                eprintln!("gameshell: failed to launch {}: {error}", app.entry.id());
                return;
            }
            let id = app.entry.id().to_owned();
            session.history.record(&id);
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
    thread::spawn(move || {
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
        wire(&ui, &session);
        ui.show().expect("show");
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
