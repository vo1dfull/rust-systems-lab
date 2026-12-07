//! Renders the UI to SVG files for the README, from made-up data.
//!
//! ```text
//! cargo run --release -p sizehound --example screenshot -- sizehound/docs/img
//! ```
//!
//! Run it after changing anything visible. The output is deterministic, so the
//! images only change when the UI does.

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Color, Modifier};
use sizehound::tui::App;
use sizehound_core::{Backend, Batch, Flags, NO_KEY, RawEntry, Root, Scan, Tree};
use std::fmt::Write;
use std::path::PathBuf;
use std::time::Duration;

const COLUMNS: u16 = 148;
const ROWS: u16 = 38;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| ".".into()));
    let shots: [(&str, &[KeyCode], &str); 2] = [
        ("browse.svg", &[KeyCode::Down], ""),
        ("search.svg", &[KeyCode::Char('/')], "kind:video size:>2gb"),
    ];
    for (file, keys, text) in shots {
        let mut app = App::new(demo_scan()?);
        app.hide_timings();
        let typed = text.chars().map(KeyCode::Char);
        for code in keys.iter().copied().chain(typed) {
            app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
        }
        let mut terminal = Terminal::new(TestBackend::new(COLUMNS, ROWS))?;
        terminal.draw(|frame| app.draw(frame))?;
        std::fs::write(out.join(file), svg(terminal.backend().buffer()))?;
    }
    Ok(())
}

/// A small, fast, repeatable random number generator (xorshift64).
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.next() as usize % from.len()]
    }
}

struct Demo {
    batch: Batch,
    random: Random,
    next_key: u32,
}

impl Demo {
    fn add(&mut self, parent: u32, name: &str, size: u64, key: u32) {
        // Spread modification times over the three years before 2026-07.
        let mtime = 1_782_864_000 - (self.random.next() % 94_000_000) as u32;
        let entry = RawEntry {
            size,
            alloc: size.next_multiple_of(4096),
            file_id: 0,
            parent,
            key,
            mtime,
            name_start: 0,
            name_len: 0,
            flags: Flags::default(),
        };
        self.batch.push(name.as_bytes(), entry);
    }

    fn dir(&mut self, parent: u32, name: &str) -> u32 {
        let key = self.next_key;
        self.next_key += 1;
        self.add(parent, name, 0, key);
        key
    }

    /// Fills a directory with files whose sizes follow a long-tailed
    /// distribution, like real ones do.
    fn fill(&mut self, dir: u32, count: u32, mib: u64, stems: &[&str], extensions: &[&str]) {
        let weights: Vec<f64> = (0..count)
            .map(|_| 1.0 / (0.02 + (self.random.next() % 1000) as f64 / 1000.0))
            .collect();
        let total: f64 = weights.iter().sum();
        for (i, weight) in weights.iter().enumerate() {
            let size = weight / total * (mib << 20) as f64;
            let stem = self.random.pick(stems);
            let extension = self.random.pick(extensions);
            self.add(dir, &format!("{stem}-{:02}.{extension}", i + 1), size as u64, NO_KEY);
        }
    }
}

fn demo_scan() -> Result<Scan, Box<dyn std::error::Error>> {
    let mut d = Demo { batch: Batch::default(), random: Random(0x5EED_1234_ABCD), next_key: 1 };

    let games = d.dir(0, "Games");
    for (name, gib) in
        [("Starfall", 92), ("Night Circuit", 61), ("Deep Harbor", 24), ("Tiny Golf", 3)]
    {
        let game = d.dir(games, name);
        let content = d.dir(game, "Content");
        d.fill(
            content,
            40,
            gib * 900,
            &["world", "textures", "audio", "chunk"],
            &["pak", "pak", "ucas"],
        );
        let movies = d.dir(game, "Movies");
        d.fill(movies, 9, gib * 80, &["intro", "cutscene", "credits"], &["mp4", "webm"]);
        let bin = d.dir(game, "Binaries");
        d.fill(bin, 14, gib * 30, &["engine", "game", "physics"], &["dll", "exe", "pdb"]);
    }

    let users = d.dir(0, "Users");
    let me = d.dir(users, "sam");
    let videos = d.dir(me, "Videos");
    d.fill(videos, 26, 64_000, &["recording", "stream", "clip", "holiday"], &["mkv", "mp4"]);
    let pictures = d.dir(me, "Pictures");
    d.fill(pictures, 160, 21_000, &["IMG", "scan", "edit"], &["jpg", "cr2", "png", "psd"]);
    let music = d.dir(me, "Music");
    d.fill(music, 90, 9_000, &["track", "demo", "mix"], &["flac", "mp3", "wav"]);
    let downloads = d.dir(me, "Downloads");
    d.fill(
        downloads,
        34,
        27_000,
        &["setup", "archive", "linux", "backup"],
        &["iso", "zip", "7z", "pdf"],
    );
    let projects = d.dir(me, "projects");
    for name in ["engine", "website", "thesis"] {
        let project = d.dir(projects, name);
        let source = d.dir(project, "src");
        d.fill(source, 60, 300, &["main", "parser", "view"], &["rs", "ts", "json"]);
        let target = d.dir(project, "target");
        d.fill(target, 60, 5_200, &["lib", "dep", "build"], &["rlib", "rmeta", "o", "pdb"]);
    }

    let windows = d.dir(0, "Windows");
    for (name, mib) in
        [("WinSxS", 11_000), ("System32", 7_000), ("Installer", 4_200), ("Logs", 600)]
    {
        let dir = d.dir(windows, name);
        let extensions: &[&str] = match name {
            "Installer" => &["msi"],
            "Logs" => &["log", "etl"],
            _ => &["dll", "exe", "sys", "mui"],
        };
        d.fill(dir, 120, mib, &["amd64", "core", "net", "ui"], extensions);
    }
    let programs = d.dir(0, "Program Files");
    for (name, mib) in [("Editor", 2_600), ("Browser", 1_900), ("Render Studio", 12_500)] {
        let dir = d.dir(programs, name);
        d.fill(dir, 50, mib, &["app", "lib", "plugin"], &["dll", "exe", "dat"]);
    }
    let machines = d.dir(0, "Virtual Machines");
    d.fill(machines, 5, 46_000, &["ubuntu", "windows-test", "router"], &["vhdx"]);
    let backups = d.dir(0, "Backups");
    d.fill(backups, 12, 31_000, &["phone", "photos", "documents"], &["zip", "7z"]);
    let data = d.dir(0, "ProgramData");
    d.fill(data, 70, 8_300, &["cache", "package", "index"], &["db", "cab", "dat", "log"]);
    let recovery = d.dir(0, "Recovery");
    d.fill(recovery, 2, 900, &["winre"], &["wim"]);
    let dumps = d.dir(0, "CrashDumps");
    d.fill(dumps, 6, 5_100, &["explorer", "game"], &["dmp"]);
    d.add(0, "hiberfil.sys", 13 << 30, NO_KEY);
    d.add(0, "pagefile.sys", 9 << 30, NO_KEY);

    let root = Root { path: r"C:\".into(), key: 0, alloc: 0, mtime: 0, flags: Flags::default() };
    Ok(Scan {
        tree: Tree::build(root, &[d.batch])?,
        backend: Backend::Mft,
        elapsed: Duration::ZERO,
        errors: Vec::new(),
        error_count: 0,
        hint: None,
    })
}

const CELL_W: f64 = 8.4;
const CELL_H: f64 = 17.0;
const PAD: f64 = 14.0;
const BACKGROUND: &str = "#191919";
const FOREGROUND: &str = "#d4d4d4";

fn hex(color: Color, default: &str) -> String {
    let name = match color {
        Color::Rgb(r, g, b) => return format!("#{r:02x}{g:02x}{b:02x}"),
        Color::Black => "#101010",
        Color::White => "#f2f2f2",
        Color::Cyan => "#4cc2d6",
        Color::Yellow => "#e5c07b",
        Color::DarkGray => "#8a8a8a",
        _ => default,
    };
    name.to_owned()
}

fn svg(buffer: &Buffer) -> String {
    let (width, height) =
        (f64::from(COLUMNS) * CELL_W + 2.0 * PAD, f64::from(ROWS) * CELL_H + 2.0 * PAD);
    let mut out = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {width:.0} {height:.0}\" \
         font-family=\"Cascadia Mono,Consolas,Menlo,DejaVu Sans Mono,monospace\" font-size=\"14\">\n\
         <rect width=\"100%\" height=\"100%\" rx=\"8\" fill=\"{BACKGROUND}\"/>\n"
    );
    // Crisp edges stop hairline seams from showing between adjacent blocks.
    out.push_str("<g shape-rendering=\"crispEdges\">\n");
    for row in 0..ROWS {
        // Two layers of half-height rows, so `▀` needs no font support.
        for half in 0..2u16 {
            let color_at = |x: u16| {
                let cell = &buffer[(x, row)];
                let blocky = cell.symbol() == "▀";
                hex(if blocky && half == 0 { cell.fg } else { cell.bg }, BACKGROUND)
            };
            let y = PAD + (f64::from(row) + f64::from(half) / 2.0) * CELL_H;
            let mut x = 0;
            while x < COLUMNS {
                let color = color_at(x);
                let end = (x..COLUMNS).find(|&e| color_at(e) != color).unwrap_or(COLUMNS);
                if color != BACKGROUND {
                    let (left, w) = (PAD + f64::from(x) * CELL_W, f64::from(end - x) * CELL_W);
                    let _ = writeln!(
                        out,
                        "<rect x=\"{left:.1}\" y=\"{y:.1}\" width=\"{w:.1}\" height=\"{:.1}\" fill=\"{color}\"/>",
                        CELL_H / 2.0
                    );
                }
                x = end;
            }
        }
    }
    out.push_str("</g>\n");

    for row in 0..ROWS {
        let mut x = 0;
        while x < COLUMNS {
            let style = |x: u16| {
                let cell = &buffer[(x, row)];
                (cell.fg, cell.modifier.contains(Modifier::BOLD))
            };
            let skip = |x: u16| matches!(buffer[(x, row)].symbol(), " " | "▀");
            if skip(x) {
                x += 1;
                continue;
            }
            let (fg, bold) = style(x);
            // A run may contain single spaces, but not trailing ones.
            let mut end = x + 1;
            while end < COLUMNS
                && style(end) == (fg, bold)
                && !(skip(end) && (end + 1 >= COLUMNS || skip(end + 1)))
                && buffer[(end, row)].symbol() != "▀"
            {
                end += 1;
            }
            let text: String = (x..end).map(|i| buffer[(i, row)].symbol()).collect();
            let text = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            let _ = writeln!(
                out,
                "<text x=\"{:.1}\" y=\"{:.1}\" textLength=\"{:.1}\" xml:space=\"preserve\" fill=\"{}\"{}>{text}</text>",
                PAD + f64::from(x) * CELL_W,
                PAD + f64::from(row) * CELL_H + CELL_H * 0.76,
                f64::from(end - x) * CELL_W,
                hex(fg, FOREGROUND),
                if bold { " font-weight=\"bold\"" } else { "" },
            );
            x = end;
        }
    }
    out.push_str("</svg>\n");
    out
}
