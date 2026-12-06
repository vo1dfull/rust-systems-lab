//! The interactive browser.
//!
//! * [`App`] holds the state and reacts to keys. It knows nothing about
//!   terminals, which is what makes it testable.
//! * `view` draws an [`App`].
//! * `map` paints the treemap.
//! * This file owns the terminal and the event loop.

mod app;
mod map;
mod view;

pub use app::{Action, App};

use crate::commands::scan_path;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use sizehound_core::{Progress, Scan, ScanError, ScanOptions, format};
use std::io;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

/// Scans `path` and browses the result until the user quits.
pub(crate) fn run(path: &Path, options: &ScanOptions) -> Result<(), Box<dyn std::error::Error>> {
    let mut terminal = ratatui::try_init()?;
    let result = browse(&mut terminal, path, options);
    // Put the terminal back before any error is printed, or it would land on
    // the alternate screen and vanish.
    ratatui::restore();
    result
}

fn browse(
    terminal: &mut DefaultTerminal,
    path: &Path,
    options: &ScanOptions,
) -> Result<(), Box<dyn std::error::Error>> {
    'scan: loop {
        let Some(scan) = scan_with_progress(terminal, path, options)? else {
            return Ok(());
        };
        let mut app = App::new(scan);
        loop {
            terminal.draw(|frame| app.draw(frame))?;
            let Some(key) = next_key()? else { continue };
            match app.on_key(key) {
                Action::None => {}
                Action::Quit => return Ok(()),
                Action::Rescan => continue 'scan,
                Action::Reveal(path) => {
                    let shown = format::path(&path);
                    app.set_status(match reveal(&path) {
                        Ok(()) => format!("Opened the folder of {shown}"),
                        Err(e) => format!("Cannot open the folder of {shown}: {e}"),
                    });
                }
            }
        }
    }
}

/// Waits for input. Returns `None` for events that only need a redraw.
fn next_key() -> io::Result<Option<KeyEvent>> {
    match event::read()? {
        // Windows also reports key releases; acting on both doubles every key.
        Event::Key(key) if key.kind != KeyEventKind::Release => Ok(Some(key)),
        _ => Ok(None),
    }
}

/// Runs the scan on another thread while showing live counters. Returns
/// `None` if the user gave up on it.
fn scan_with_progress(
    terminal: &mut DefaultTerminal,
    path: &Path,
    options: &ScanOptions,
) -> Result<Option<Scan>, Box<dyn std::error::Error>> {
    let progress = Progress::default();
    let started = Instant::now();
    let result = std::thread::scope(|s| -> io::Result<_> {
        let worker = s.spawn(|| scan_path(path, options, &progress));
        let watch = || -> io::Result<()> {
            while !worker.is_finished() {
                terminal.draw(|f| view::draw_progress(f, path, &progress, started.elapsed()))?;
                if event::poll(Duration::from_millis(50))?
                    && let Some(key) = next_key()?
                    && is_quit(&key)
                {
                    progress.cancel();
                }
            }
            Ok(())
        };
        let watched = { watch }();
        if watched.is_err() {
            progress.cancel(); // or the scope would wait for the whole scan
        }
        let scanned = worker.join().expect("scan thread panicked");
        watched.map(|()| scanned)
    })?;
    match result {
        Ok(scan) => Ok(Some(scan)),
        Err(ScanError::Cancelled) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn is_quit(key: &KeyEvent) -> bool {
    let ctrl_c = key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
    ctrl_c || matches!(key.code, KeyCode::Char('q') | KeyCode::Esc)
}

/// Shows a file in the system's file manager, where the user can act on it.
fn reveal(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Explorer parses its own command line and needs this exact quoting.
        // Windows file names cannot contain quotes, but a name read from a raw
        // file table might, so check.
        let shown = path.to_string_lossy();
        let shown = shown.strip_prefix(r"\\?\").unwrap_or(&shown);
        if shown.contains('"') {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Command::new("explorer").raw_arg(format!("/select,\"{shown}\"")).spawn()?;
    }
    #[cfg(target_os = "macos")]
    Command::new("open").arg("-R").arg(path).spawn()?;
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use std::process::Stdio;
        let folder = if path.is_dir() { path } else { path.parent().unwrap_or(path) };
        let quiet = Stdio::null;
        Command::new("xdg-open").arg(folder).stdout(quiet()).stderr(quiet()).spawn()?;
    }
    Ok(())
}
