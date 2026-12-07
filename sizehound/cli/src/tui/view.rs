//! Drawing the browser.

use super::app::{App, List, Sort};
use super::map::kind_color;
use crate::output::{bar, notes, share};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};
use sizehound_core::{Backend, Kind, NodeId, Progress, Tree, format};
use std::borrow::Cow;
use std::path::Path;
use std::time::Duration;

const DIM: Style = Style::new().fg(Color::DarkGray);
const KEY: Style = Style::new().fg(Color::Cyan);
const SELECTED: Style = Style::new().bg(Color::Rgb(0x33, 0x38, 0x45));
const DIRECTORY: Color = Color::Rgb(0xB8, 0xC0, 0xCC);

/// Below this width the treemap would squeeze the list too much.
const MIN_WIDTH_FOR_MAP: u16 = 90;

impl App {
    /// Draws the whole screen.
    pub fn draw(&mut self, frame: &mut Frame<'_>) {
        let [header, path, body, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(frame.area());

        self.draw_header(frame, header);
        if self.search.is_some() {
            self.draw_search(frame, path, body);
        } else {
            let place = format::path(&self.tree.path(self.cwd));
            let total = format::bytes(self.tree.alloc(self.cwd));
            let line = Line::from(vec![" ".into(), place.bold(), format!("  {total}").into()]);
            frame.render_widget(line, path);
            self.draw_directory(frame, body);
        }
        self.draw_footer(frame, footer);
        if self.show_help {
            draw_help(frame);
        }
    }

    fn draw_header(&self, frame: &mut Frame<'_>, area: Rect) {
        let s = &self.summary;
        let left = Line::from(vec![
            " sizehound ".fg(Color::Black).bg(Color::Cyan).bold(),
            match s.hint {
                Some(hint) => format!("  tip: {hint}").fg(Color::Yellow),
                None => "".into(),
            },
        ]);
        let how = match s.backend {
            Backend::Mft => "file table",
            _ => "directory walk",
        };
        let mut right = format!(
            "{} files  {} on disk  ",
            format::count(u64::from(self.tree.file_count(0))),
            format::bytes(self.tree.alloc(0)),
        );
        if self.show_timings {
            right.push_str(&format!("{:.2} s ", s.elapsed.as_secs_f64()));
        }
        right.push_str(&format!("via {how} "));
        if s.errors > 0 {
            right.insert_str(0, &format!("{} unreadable  ", format::count(s.errors)));
        }
        // The numbers matter more than the tip, so they are drawn on top.
        frame.render_widget(left, area);
        let width = (right.chars().count() as u16).min(area.width);
        let corner = Rect { x: area.right() - width, width, ..area };
        frame.render_widget(Clear, corner);
        frame.render_widget(Line::styled(right, DIM), corner);
    }

    fn draw_directory(&mut self, frame: &mut Frame<'_>, area: Rect) {
        let mut list_area = area;
        if self.show_map && area.width >= MIN_WIDTH_FOR_MAP && !self.list.rows.is_empty() {
            let [left, right] =
                Layout::horizontal([Constraint::Percentage(54), Constraint::Percentage(46)])
                    .areas(area);
            let legend_text = legend_line();
            let legend_rows = legend_text.width().div_ceil(usize::from(right.width).max(1)) as u16;
            let [map, legend] =
                Layout::vertical([Constraint::Min(1), Constraint::Length(legend_rows)])
                    .areas(right);
            list_area = left;
            let selected = self.list.current();
            self.map.draw(&self.tree, self.cwd, selected, map, frame.buffer_mut());
            let legend_text = Paragraph::new(legend_text).wrap(Wrap { trim: true });
            frame.render_widget(legend_text, legend);
        }
        if self.list.rows.is_empty() {
            let text = Line::styled("  This directory is empty.", DIM);
            frame.render_widget(text, area);
            return;
        }
        let total = self.tree.alloc(self.cwd);
        let sort = self.sort;
        draw_rows(frame, list_area, &mut self.list, |id, selected, width| {
            directory_row(&self.tree, id, total, sort, selected, width)
        });
    }

    fn draw_search(&mut self, frame: &mut Frame<'_>, input: Rect, body: Rect) {
        let Some(search) = &mut self.search else { return };
        let outcome = match &search.outcome {
            _ if search.text.trim().is_empty() => Span::styled(
                "  try: kind:video size:>1gb older:1y   or: *.iso   or part of a name",
                DIM,
            ),
            Ok(hits) => {
                let matches = format::plural(hits.total, "match", "matches");
                let mut text = format!("   {matches}, {}", format::bytes(hits.bytes));
                if self.show_timings {
                    text.push_str(&format!(" ({:.1} ms)", search.took.as_secs_f64() * 1000.0));
                }
                Span::styled(text, DIM)
            }
            Err(e) => Span::styled(format!("   {e}"), Style::new().fg(Color::Yellow)),
        };
        let typed = format::printable(search.text.as_bytes()).into_owned();
        let column = 3 + Span::raw(typed.as_str()).width() as u16;
        let line = Line::from(vec![Span::styled(" / ", KEY), typed.bold(), outcome]);
        frame.render_widget(line, input);
        if column < input.width {
            frame.set_cursor_position((input.x + column, input.y));
        }
        let tree = &self.tree;
        draw_rows(frame, body, &mut search.list, |id, selected, width| {
            result_row(tree, id, selected, width)
        });
    }

    fn draw_footer(&self, frame: &mut Frame<'_>, area: Rect) {
        if let Some(status) = &self.status {
            frame.render_widget(Line::raw(format!(" {status}")), area);
            return;
        }
        let keys: &[(&str, &str)] = if self.search.is_some() {
            &[("↑↓", "move"), ("enter", "go to folder"), ("ctrl+o", "reveal"), ("esc", "close")]
        } else {
            &[
                ("↑↓", "move"),
                ("→", "open"),
                ("←", "back"),
                ("/", "search"),
                ("s", "sort"),
                ("m", "map"),
                ("o", "reveal"),
                ("?", "help"),
                ("q", "quit"),
            ]
        };
        let mut spans = vec![Span::raw(" ")];
        for (key, what) in keys {
            spans.push(Span::styled(*key, KEY));
            spans.push(Span::styled(format!(" {what}   "), DIM));
        }
        if self.search.is_none() && self.sort != Sort::Alloc {
            spans.push(Span::raw(format!("sorted by {}", self.sort.label())));
        }
        frame.render_widget(Line::from(spans), area);
    }
}

fn draw_rows(
    frame: &mut Frame<'_>,
    area: Rect,
    list: &mut List,
    row: impl Fn(NodeId, bool, usize) -> Line<'static>,
) {
    list.fit(usize::from(area.height));
    let visible = list.rows.iter().enumerate().skip(list.top).zip(area.rows());
    for ((i, &id), line_area) in visible {
        let selected = i == list.selected;
        frame.render_widget(row(id, selected, usize::from(area.width)), line_area);
        if selected {
            frame.buffer_mut().set_style(line_area, SELECTED);
        }
    }
}

fn name_color(tree: &Tree, id: NodeId) -> Color {
    if tree.is_dir(id) { DIRECTORY } else { kind_color(Kind::of(tree.name(id))).into() }
}

fn directory_row(
    tree: &Tree,
    id: NodeId,
    total: u64,
    sort: Sort,
    selected: bool,
    width: usize,
) -> Line<'static> {
    const BAR: usize = 12;
    let fraction = share(tree.alloc(id), total);
    // Show the number the list is sorted by; otherwise the order looks random.
    let figure = match sort {
        Sort::Size => format::bytes(tree.size(id)),
        Sort::Files if tree.is_dir(id) => format::count(u64::from(tree.file_count(id))),
        Sort::Files => String::new(),
        Sort::Modified => format::date(tree.mtime(id)),
        Sort::Alloc | Sort::Name => format::bytes(tree.alloc(id)),
    };
    let note = notes(tree, id);
    let room =
        width.saturating_sub(10 + BAR + 12 + if note.is_empty() { 0 } else { note.len() + 2 });
    let slash = if tree.is_dir(id) { "/" } else { "" };
    let name = format!("{}{slash}", format::printable(tree.name(id)));
    let mut name_style = Style::new().fg(Color::White);
    if selected {
        name_style = name_style.add_modifier(Modifier::BOLD);
    }
    Line::from(vec![
        Span::raw(format!("{figure:>10} ")),
        Span::styled(bar(fraction, BAR), Style::new().fg(name_color(tree, id))),
        Span::styled(format!(" {:>5.1}%  ", fraction * 100.0), DIM),
        Span::styled(fit(&name, room).into_owned(), name_style),
        Span::styled(if note.is_empty() { String::new() } else { format!("  {note}") }, DIM),
    ])
}

fn result_row(tree: &Tree, id: NodeId, selected: bool, width: usize) -> Line<'static> {
    let name = format::printable(tree.name(id)).into_owned();
    let slash = if tree.is_dir(id) { "/" } else { "" };
    let parent = tree.parent(id).unwrap_or(0);
    let place = format::path(&tree.path(parent));
    let mut style = Style::new().fg(Color::White);
    if selected {
        style = style.add_modifier(Modifier::BOLD);
    }
    let room = width.saturating_sub(27);
    let name = fit(&name, room.saturating_sub(slash.len())).into_owned() + slash;
    let left = room.saturating_sub(Span::raw(name.as_str()).width() + 2);
    Line::from(vec![
        Span::raw(format!("{:>10}  ", format::bytes(tree.alloc(id)))),
        Span::styled(format!("{}  ", format::date(tree.mtime(id))), DIM),
        Span::styled("■ ", Style::new().fg(name_color(tree, id))),
        Span::styled(name, style),
        Span::raw("  "),
        Span::styled(fit(&place, left).into_owned(), DIM),
    ])
}

fn legend_line() -> Line<'static> {
    let mut spans = Vec::new();
    for kind in Kind::ALL {
        spans.push(Span::styled("■", Style::new().fg(kind_color(kind).into())));
        spans.push(Span::styled(format!("{kind} "), DIM));
    }
    Line::from(spans)
}

/// Shortens text to a number of terminal columns, cutting out the middle: the
/// end of a file name (its extension) says as much as the start.
pub(super) fn fit(text: &str, columns: usize) -> Cow<'_, str> {
    if Span::raw(text).width() <= columns {
        return Cow::Borrowed(text);
    }
    if columns < 3 {
        return Cow::Borrowed("");
    }
    let width = |c: char| Span::raw(c.to_string()).width();
    let take = |chars: &mut dyn Iterator<Item = char>, budget: usize| -> Vec<char> {
        let mut used = 0;
        chars
            .take_while(|&c| {
                used += width(c);
                used <= budget
            })
            .collect()
    };
    let tail_budget = (columns - 1) / 3;
    let head = take(&mut text.chars(), columns - 1 - tail_budget);
    let tail = take(&mut text.chars().rev(), tail_budget);
    Cow::Owned(head.into_iter().chain(['…']).chain(tail.into_iter().rev()).collect())
}

fn popup(frame: &mut Frame<'_>, title: &'static str, width: u16, lines: Vec<Line<'_>>) {
    let area = frame.area();
    let height = (lines.len() as u16 + 4).min(area.height);
    let width = width.min(area.width);
    let area = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(DIM)
        .title(Line::from(title).bold().alignment(Alignment::Center));
    let inner = block.inner(area).inner(Margin::new(2, 1));
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_help(frame: &mut Frame<'_>) {
    let key = |keys: &'static str, what: &'static str| {
        Line::from(vec![Span::styled(format!("{keys:<18}"), KEY), what.into()])
    };
    let lines = vec![
        key("↑ ↓  j k", "move"),
        key("→  enter  l", "open a directory"),
        key("←  backspace  h", "go back up"),
        key("home end  g G", "first, last"),
        key("/", "search everything that was scanned"),
        key("s", "sort by the next column"),
        key("m", "show or hide the map"),
        key("o", "show in your file manager"),
        key("r", "scan again"),
        key("q  esc", "quit"),
        Line::default(),
        Line::styled("In a search, combine words and filters:", DIM),
        key("report *.pdf", "part of a name, wildcards"),
        key("ext:mp4,mkv", "by extension"),
        key("kind:video", "by kind (see the map's legend)"),
        key("size:>1gb", "by space on disk, also size:<4k"),
        key("older:1y", "by age in h, d, w or y, also newer:2d"),
        key("is:dir", "directories only, also is:file"),
        key(r"re:^v\d+$", "regular expression"),
        Line::default(),
        Line::styled("sizehound only looks. It never changes or deletes files.", DIM),
    ];
    popup(frame, " keys ", 68, lines);
}

/// The screen shown while a scan is running.
pub(super) fn draw_progress(
    frame: &mut Frame<'_>,
    path: &Path,
    progress: &Progress,
    elapsed: Duration,
) {
    const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    let spinner = FRAMES[(elapsed.as_millis() / 80) as usize % FRAMES.len()];
    let seconds = elapsed.as_secs_f64();
    let rate = progress.entries() as f64 / seconds.max(0.001);
    let title = if progress.is_cancelled() { "Stopping" } else { "Scanning" };
    let path = format::path(path);
    let lines = vec![
        Line::from(vec![
            Span::styled(format!("{spinner} "), KEY),
            format!("{title} ").into(),
            fit(&path, 46).into_owned().bold(),
        ]),
        Line::default(),
        Line::raw(format!("{:>14}  files and folders", format::count(progress.entries()))),
        Line::raw(format!("{:>14}  on disk", format::bytes(progress.bytes()))),
        Line::styled(format!("{:>14}  per second", format::count(rate as u64)), DIM),
        Line::default(),
        Line::styled(format!("{seconds:.1} s, press q to stop"), DIM),
    ];
    popup(frame, " sizehound ", 64, lines);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use sizehound_core::{ScanOptions, scan};

    fn screen(width: u16, height: u16, keys: &str) -> String {
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("folder")).unwrap();
        std::fs::write(tmp.path().join("folder/movie.mkv"), vec![1; 300_000]).unwrap();
        std::fs::write(tmp.path().join("song.mp3"), vec![1; 100_000]).unwrap();
        let mut app =
            App::new(scan(tmp.path(), &ScanOptions::default(), &Progress::default()).unwrap());
        for c in keys.chars() {
            app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        terminal.backend().to_string()
    }

    #[test]
    fn shows_the_directory_and_the_map() {
        let text = screen(120, 20, "");
        for expected in ["folder/", "song.mp3", "2 files", "q quit", "■video"] {
            assert!(
                text.contains(expected),
                "{expected:?} missing from
{text}"
            );
        }
    }

    #[test]
    fn the_legend_is_complete_whenever_the_map_is_shown() {
        for width in [MIN_WIDTH_FOR_MAP, 100, 130, 200] {
            let text = screen(width, 20, "");
            for kind in Kind::ALL {
                assert!(text.contains(&format!("■{kind}")), "{kind} missing at {width} columns");
            }
        }
    }

    #[test]
    fn search_results_and_mistakes() {
        assert!(screen(120, 20, "/movie").contains("1 match,"));
        assert!(screen(120, 20, "/size:big").contains("cannot read size"));
        assert!(screen(120, 30, "?").contains("It never changes or deletes files"));
    }

    #[test]
    fn any_terminal_size_is_survivable() {
        for keys in ["", "/m", "?"] {
            for (width, height) in [(1, 1), (2, 3), (20, 5), (91, 3), (90, 4), (300, 2)] {
                screen(width, height, keys);
            }
        }
    }

    #[test]
    fn long_names_keep_their_start_and_end() {
        assert_eq!(fit("short.txt", 20), "short.txt");
        assert_eq!(fit("a-very-long-file-name.tar.gz", 16), "a-very-lon…ar.gz");
        assert_eq!(fit("anything", 2), "");
        for columns in 3..20 {
            let cut = fit("日本語のとても長いファイル名.txt", columns);
            assert!(Span::raw(cut.as_ref()).width() <= columns);
        }
    }
}
