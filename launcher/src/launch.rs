//! Starting the applications behind a desktop entry.

use std::io;
use std::path::Path;
use std::process::{Command, Stdio};

use freedesktop_desktop_entry::DesktopEntry;

pub fn launch(entry: &DesktopEntry) -> io::Result<()> {
    let argv = entry
        .parse_exec()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty Exec"))?;
    let mut command = Command::new(program);
    command.args(args);
    if let Some(dir) = entry.path() {
        if Path::new(dir).is_dir() {
            command.current_dir(dir);
        }
    }
    // stdin/stdout go nowhere so a GUI app never inherits the launcher's
    // tty; stderr is inherited so startup failures stay visible.
    command.stdin(Stdio::null());
    command.stdout(Stdio::null());
    command.stderr(Stdio::inherit());
    // Own process group: the app survives the launcher exiting or its
    // terminal signalling the launcher's group.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command.spawn()?;
    Ok(())
}
