//! The most recently used applications, kept between sessions.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::mpsc;
use std::thread;

const MAX_ENTRIES: usize = 100;

fn path() -> Option<&'static PathBuf> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| {
        let base = env::var("XDG_STATE_HOME")
            .ok()
            .filter(|base| !base.is_empty())
            .or_else(|| env::var("HOME").ok().map(|home| format!("{home}/.local/state")))?;
        Some(PathBuf::from(base).join("gameshell").join("uses"))
    })
    .as_ref()
}

/// The used application ids, most recent first. The in-memory copy is the
/// source of truth while running; the file only serves the next session.
pub struct History(Vec<String>);

impl History {
    pub fn load() -> Self {
        let ids = path()
            .and_then(|path| fs::read_to_string(path).ok())
            .map(|text| text.lines().take(MAX_ENTRIES).map(str::to_owned).collect())
            .unwrap_or_default();
        History(ids)
    }

    /// Move `id` to the front and persist the new order in the background,
    /// so launching an application never waits on storage.
    pub fn record(&mut self, id: &str) {
        self.0.retain(|used| used != id);
        self.0.insert(0, id.to_owned());
        self.0.truncate(MAX_ENTRIES);
        // One worker writes every order in turn; a thread per record could
        // land an older order after a newer one.
        let _ = writer().send(self.0.clone());
    }

    /// The position of `id` in the usage order; never used apps sort last.
    pub fn rank(&self, id: &str) -> usize {
        self.0
            .iter()
            .position(|used| used == id)
            .unwrap_or(usize::MAX)
    }
}

static WRITER: OnceLock<mpsc::SyncSender<Vec<String>>> = OnceLock::new();

fn writer() -> &'static mpsc::SyncSender<Vec<String>> {
    WRITER.get_or_init(|| {
        let (tx, rx): (mpsc::SyncSender<Vec<String>>, mpsc::Receiver<Vec<String>>) =
            mpsc::sync_channel(4);
        thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn(move || {
                for ids in rx {
                    let Some(path) = path() else { continue };
                    if let Some(parent) = path.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    let mut text = ids.join("\n");
                    text.push('\n');
                    let _ = fs::write(path, text);
                }
            })
            .expect("spawn the history writer");
        tx
    })
}
