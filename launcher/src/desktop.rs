//! Application discovery: all .desktop files of the XDG data directories,
//! filtered to the applications this launcher can start.

use std::collections::HashSet;
use std::env;
use std::path::{Path, PathBuf};

use freedesktop_desktop_entry::DesktopEntry;
use crate::history::History;
use crate::icon;

/// What the launcher keeps per application after parsing its desktop file.
pub struct Loaded {
    pub id: String,
    pub name: String,
    pub letter: String,
    pub icon_path: Option<PathBuf>,
    pub argv: Vec<String>,
    pub cwd: Option<PathBuf>,
}

/// All launchable entries, ordered by last use; entries that were never used
/// keep alphabetical order after the used ones.
pub fn load(history: &History) -> Vec<Loaded> {
    let locales = freedesktop_desktop_entry::get_languages_from_env();
    // desktop_entries() walks the user directory first, so the first entry
    // for an app id is the one the user installed over the system one.
    let mut seen = HashSet::new();
    let mut apps: Vec<DesktopEntry> = Vec::new();
    for entry in freedesktop_desktop_entry::desktop_entries(&locales) {
        if !visible(&entry) || !seen.insert(entry.id().to_owned()) {
            continue;
        }
        apps.push(entry);
    }
    // The sort key is computed once per entry, not once per comparison.
    let mut keyed: Vec<((usize, String), DesktopEntry)> = apps
        .into_iter()
        .map(|entry| {
            let key = (
                history.rank(entry.id()),
                entry.name(&locales).map(|n| n.to_lowercase()).unwrap_or_default(),
            );
            (key, entry)
        })
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    keyed
        .into_iter()
        .map(|(_, entry)| {
            let name = entry
                .name(&locales)
                .map(|n| n.into_owned())
                .unwrap_or_default();
            let letter = name
                .chars()
                .next()
                .map(|c| c.to_uppercase().collect::<String>())
                .unwrap_or_default();
            let icon_path = icon::resolve(entry.icon().unwrap_or_default());
            let argv = entry.parse_exec().unwrap_or_default();
            let cwd = entry
                .path()
                .filter(|dir| Path::new(dir).is_dir())
                .map(|dir| Path::new(dir).to_path_buf());
            Loaded {
                id: entry.id().to_owned(),
                name,
                letter,
                icon_path,
                argv,
                cwd,
            }
        })
        .collect()
}

fn visible(entry: &DesktopEntry) -> bool {
    if entry.type_() != Some("Application") {
        return false;
    }
    if entry.no_display() || entry.hidden() {
        return false;
    }
    // D-Bus activation is out of scope for this launcher
    if entry.dbus_activatable() {
        return false;
    }
    let desktop = freedesktop_desktop_entry::current_desktop().map(|list| {
        list.into_iter().map(|d| d.to_lowercase()).collect::<Vec<_>>()
    });
    let shown_here = |name: &str| {
        desktop
            .as_ref()
            .is_some_and(|desktop| desktop.iter().any(|d| d == &name.to_lowercase()))
    };
    if let Some(only) = entry.only_show_in() {
        if !only.iter().any(|name| shown_here(name)) {
            return false;
        }
    }
    if let Some(not) = entry.not_show_in() {
        if not.iter().any(|name| shown_here(name)) {
            return false;
        }
    }
    if !entry.exec().is_some_and(|exec| !exec.trim().is_empty()) {
        return false;
    }
    if entry
        .try_exec()
        .is_some_and(|try_exec| !find_on_path(first_program(try_exec)))
    {
        return false;
    }
    let Ok(argv) = entry.parse_exec() else {
        return false;
    };
    find_on_path(&argv[0])
}

fn first_program(command: &str) -> &str {
    command.split_whitespace().next().unwrap_or(command)
}

fn find_on_path(program: &str) -> bool {
    if program.is_empty() {
        return false;
    }
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .any(|dir| dir.join(program).is_file())
}
