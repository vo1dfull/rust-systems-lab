//! State of the browser, and what each key does to it.

use super::map::Map;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use sizehound_core::{Backend, Hits, NodeId, Query, QueryError, Scan, Tree};
use std::cmp::Reverse;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Most search results worth scrolling through. The totals stay exact.
const MAX_HITS: usize = 1000;

/// What the event loop should do after a key press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Nothing beyond redrawing.
    None,
    /// Leave the program.
    Quit,
    /// Throw the tree away and scan again.
    Rescan,
    /// Show this file in the system's file manager.
    Reveal(PathBuf),
}

/// Facts about the scan shown in the header.
#[derive(Debug, Clone)]
pub(super) struct Summary {
    pub backend: Backend,
    pub elapsed: Duration,
    /// Directories or records that could not be read.
    pub errors: u64,
    /// Advice worth passing on.
    pub hint: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sort {
    Alloc,
    Size,
    Files,
    Modified,
    Name,
}

impl Sort {
    fn next(self) -> Sort {
        match self {
            Sort::Alloc => Sort::Size,
            Sort::Size => Sort::Files,
            Sort::Files => Sort::Modified,
            Sort::Modified => Sort::Name,
            Sort::Name => Sort::Alloc,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Sort::Alloc => "space on disk",
            Sort::Size => "logical size",
            Sort::Files => "file count",
            Sort::Modified => "last modified",
            Sort::Name => "name",
        }
    }
}

/// A list with a cursor that stays in view.
#[derive(Debug, Clone, Default)]
pub(super) struct List {
    pub rows: Vec<NodeId>,
    pub selected: usize,
    pub top: usize,
    /// Rows visible at the last draw; decides how far a page is.
    pub height: usize,
}

impl List {
    fn new(rows: Vec<NodeId>, height: usize) -> Self {
        List { rows, height, ..List::default() }
    }

    pub(super) fn current(&self) -> Option<NodeId> {
        self.rows.get(self.selected).copied()
    }

    fn on_key(&mut self, code: KeyCode) {
        let last = self.rows.len().saturating_sub(1);
        let page = self.height.saturating_sub(1).max(1);
        self.selected = match code {
            KeyCode::Up => self.selected.saturating_sub(1),
            KeyCode::Down => self.selected + 1,
            KeyCode::PageUp => self.selected.saturating_sub(page),
            KeyCode::PageDown => self.selected + page,
            KeyCode::Home => 0,
            KeyCode::End => last,
            _ => self.selected,
        }
        .min(last);
    }

    /// Scrolls just enough to keep the cursor within `height` rows.
    pub(super) fn fit(&mut self, height: usize) {
        self.height = height;
        self.top = self.top.min(self.selected);
        if self.selected >= self.top + height {
            self.top = self.selected + 1 - height.max(1);
        }
        self.top = self.top.min(self.rows.len().saturating_sub(height));
    }
}

#[derive(Debug, Clone)]
pub(super) struct Search {
    pub text: String,
    pub list: List,
    pub outcome: Result<Hits, QueryError>,
    pub took: Duration,
}

/// The browser's state.
#[derive(Debug)]
pub struct App {
    pub(super) tree: Tree,
    pub(super) summary: Summary,
    pub(super) cwd: NodeId,
    pub(super) list: List,
    pub(super) sort: Sort,
    pub(super) search: Option<Search>,
    pub(super) show_map: bool,
    pub(super) show_help: bool,
    pub(super) show_timings: bool,
    pub(super) status: Option<String>,
    pub(super) map: Map,
    now: u32,
}

impl App {
    /// Starts at the root of a finished scan.
    pub fn new(scan: Scan) -> Self {
        let Scan { tree, backend, elapsed, error_count, hint, .. } = scan;
        let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let mut app = App {
            tree,
            summary: Summary { backend, elapsed, errors: error_count, hint },
            cwd: 0,
            list: List::default(),
            sort: Sort::Alloc,
            search: None,
            show_map: true,
            show_help: false,
            show_timings: true,
            status: None,
            map: Map::default(),
            now: u32::try_from(since.as_secs()).unwrap_or(u32::MAX),
        };
        app.open(0, None);
        app
    }

    /// Leaves out how long things took, so that screenshots are reproducible.
    pub fn hide_timings(&mut self) {
        self.show_timings = false;
    }

    /// Shows a message until the next key press.
    pub fn set_status(&mut self, text: String) {
        self.status = Some(text);
    }

    /// Lists a directory, with the cursor on `select` if it is in there.
    fn open(&mut self, dir: NodeId, select: Option<NodeId>) {
        let tree = &self.tree;
        let mut rows: Vec<NodeId> = tree.children(dir).collect();
        match self.sort {
            Sort::Alloc => rows.sort_by_key(|&n| Reverse(tree.alloc(n))),
            Sort::Size => rows.sort_by_key(|&n| Reverse(tree.size(n))),
            Sort::Files => rows.sort_by_key(|&n| Reverse((tree.file_count(n), tree.alloc(n)))),
            Sort::Modified => rows.sort_by_key(|&n| Reverse(tree.mtime(n))),
            Sort::Name => {
                rows.sort_by_cached_key(|&n| String::from_utf8_lossy(tree.name(n)).to_lowercase())
            }
        }
        let selected = select.and_then(|n| rows.iter().position(|&r| r == n)).unwrap_or(0);
        self.cwd = dir;
        self.list = List { selected, ..List::new(rows, self.list.height) };
    }

    /// Applies a key press.
    pub fn on_key(&mut self, key: KeyEvent) -> Action {
        self.status = None;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            return Action::Quit;
        }
        if self.show_help {
            self.show_help = false;
            return Action::None;
        }
        if self.search.is_some() { self.on_search_key(key) } else { self.on_browse_key(key) }
    }

    fn on_browse_key(&mut self, key: KeyEvent) -> Action {
        let current = self.list.current();
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => return Action::Quit,
            KeyCode::Char('?') | KeyCode::F(1) => self.show_help = true,
            KeyCode::Char('r') | KeyCode::F(5) => return Action::Rescan,
            KeyCode::Char('m') => self.show_map = !self.show_map,
            KeyCode::Char('/') => self.search_for(String::new()),
            KeyCode::Char('o') => return self.reveal(current),
            KeyCode::Char('s') => {
                self.sort = self.sort.next();
                self.open(self.cwd, current);
            }
            KeyCode::Right | KeyCode::Enter | KeyCode::Char('l') => {
                if let Some(dir) = current.filter(|&n| self.tree.is_dir(n)) {
                    self.open(dir, None);
                }
            }
            KeyCode::Left | KeyCode::Backspace | KeyCode::Char('h') => {
                if let Some(parent) = self.tree.parent(self.cwd) {
                    self.open(parent, Some(self.cwd));
                }
            }
            KeyCode::Char('j') => self.list.on_key(KeyCode::Down),
            KeyCode::Char('k') => self.list.on_key(KeyCode::Up),
            KeyCode::Char('g') => self.list.on_key(KeyCode::Home),
            KeyCode::Char('G') => self.list.on_key(KeyCode::End),
            code => self.list.on_key(code),
        }
        Action::None
    }

    fn on_search_key(&mut self, key: KeyEvent) -> Action {
        let Some(search) = &mut self.search else { return Action::None };
        let current = search.list.current();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let mut text = search.text.clone();
        match key.code {
            KeyCode::Esc => {
                self.search = None;
                return Action::None;
            }
            // Jump to the result's folder, where its neighbours are.
            KeyCode::Enter => {
                if let Some(node) = current {
                    self.search = None;
                    self.open(self.tree.parent(node).unwrap_or(0), Some(node));
                }
                return Action::None;
            }
            KeyCode::Char('o') if ctrl => return self.reveal(current),
            KeyCode::Char('u') if ctrl => text.clear(),
            KeyCode::Char('w') if ctrl => {
                let end = text.trim_end().rfind(' ').map_or(0, |i| i + 1);
                text.truncate(end);
            }
            KeyCode::Char(c) if !ctrl => text.push(c),
            KeyCode::Backspace => {
                text.pop();
            }
            code => {
                search.list.on_key(code);
                return Action::None;
            }
        }
        self.search_for(text);
        Action::None
    }

    /// Runs a search over the whole tree. Called on every key press.
    fn search_for(&mut self, text: String) {
        let started = Instant::now();
        let outcome = if text.trim().is_empty() {
            Ok(Hits::default())
        } else {
            Query::parse(&text, self.now).map(|q| q.run(&self.tree, MAX_HITS))
        };
        let took = started.elapsed();
        let list = match &outcome {
            Ok(hits) => List::new(hits.nodes.clone(), self.list.height),
            // Halfway through typing `size:>1gb` the query is invalid. Keep
            // the last results on screen instead of flickering.
            Err(_) => self.search.take().map(|s| s.list).unwrap_or_default(),
        };
        self.search = Some(Search { text, list, outcome, took });
    }

    fn reveal(&self, node: Option<NodeId>) -> Action {
        match node {
            // Paths inside an image do not exist on this machine.
            Some(node) if self.tree.root_path().is_dir() => Action::Reveal(self.tree.path(node)),
            _ => Action::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sizehound_core::{Progress, ScanOptions, scan_image};
    use sizehound_ntfs::ROOT_RECORD;
    use sizehound_ntfs::testing::{FileSpec, ImageBuilder};

    fn app() -> App {
        let file = |kib: u64| FileSpec {
            size: kib * 1024,
            allocated: (kib * 1024).next_multiple_of(4096),
            ..FileSpec::default()
        };
        let mut b = ImageBuilder::new();
        let games = b.dir(ROOT_RECORD, "games");
        b.file(games, "world.pak", file(9000));
        b.file(games, "readme.txt", file(4));
        let docs = b.dir(ROOT_RECORD, "docs");
        b.file(docs, "thesis.pdf", file(800));
        b.file(ROOT_RECORD, "a-small-file", file(400));
        let tmp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(tmp.path(), b.build()).unwrap();
        App::new(scan_image(tmp.path(), &ScanOptions::default(), &Progress::default()).unwrap())
    }

    fn press(app: &mut App, code: KeyCode) -> Action {
        app.on_key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn type_text(app: &mut App, text: &str) {
        text.chars().for_each(|c| assert_eq!(press(app, KeyCode::Char(c)), Action::None));
    }

    fn name(app: &App, list: &List) -> String {
        String::from_utf8_lossy(app.tree.name(list.current().unwrap())).into_owned()
    }

    #[test]
    fn going_up_returns_the_cursor_to_where_it_was() {
        let mut app = app();
        assert_eq!(name(&app, &app.list), "games");
        press(&mut app, KeyCode::Down);
        assert_eq!(name(&app, &app.list), "docs");
        press(&mut app, KeyCode::Enter);
        assert_eq!(name(&app, &app.list), "thesis.pdf");
        press(&mut app, KeyCode::Enter); // a file: nothing to enter
        press(&mut app, KeyCode::Left);
        assert_eq!(name(&app, &app.list), "docs");
        press(&mut app, KeyCode::Left); // already at the top
        assert_eq!(app.cwd, 0);
    }

    #[test]
    fn sorting_keeps_the_cursor_on_the_same_entry() {
        let mut app = app();
        press(&mut app, KeyCode::Down);
        for _ in 0..5 {
            press(&mut app, KeyCode::Char('s'));
            assert_eq!(name(&app, &app.list), "docs");
        }
        assert_eq!(app.sort, Sort::Alloc);
    }

    #[test]
    fn search_filters_as_you_type_and_jumps_to_the_result() {
        let mut app = app();
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "thes");
        assert_eq!(app.search.as_ref().unwrap().list.rows.len(), 1);
        press(&mut app, KeyCode::Enter);
        assert!(app.search.is_none());
        assert_eq!(app.tree.name(app.cwd), b"docs");
        assert_eq!(name(&app, &app.list), "thesis.pdf");
    }

    #[test]
    fn an_unfinished_filter_keeps_the_previous_results() {
        let mut app = app();
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "pak size:>1");
        assert_eq!(app.search.as_ref().unwrap().list.rows.len(), 1);
        type_text(&mut app, "x");
        let search = app.search.as_ref().unwrap();
        assert!(search.outcome.is_err());
        assert_eq!(search.list.rows.len(), 1);
        press(&mut app, KeyCode::Backspace);
        type_text(&mut app, "mb");
        assert!(app.search.as_ref().unwrap().outcome.is_ok());
    }

    #[test]
    fn letters_type_while_searching_and_quit_otherwise() {
        let mut app = app();
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "q");
        assert_eq!(app.search.as_ref().unwrap().text, "q");
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
        assert_eq!(press(&mut app, KeyCode::Char('q')), Action::Quit);
    }

    #[test]
    fn files_inside_an_image_cannot_be_revealed() {
        let mut app = app();
        assert_eq!(press(&mut app, KeyCode::Char('o')), Action::None);
    }

    #[test]
    fn scrolling_keeps_the_cursor_visible() {
        let mut list = List::new((0..100).collect(), 10);
        for code in [KeyCode::PageDown, KeyCode::End, KeyCode::Up, KeyCode::PageUp, KeyCode::Home] {
            list.on_key(code);
            list.fit(10);
            assert!((list.top..list.top + 10).contains(&list.selected), "{code:?}");
        }
        list.on_key(KeyCode::End);
        list.fit(10);
        assert_eq!((list.selected, list.top), (99, 90));
        list.fit(200); // the window grew
        assert_eq!(list.top, 0);

        let mut empty = List::default();
        empty.on_key(KeyCode::Down);
        empty.fit(0);
        assert_eq!(empty.current(), None);
    }
}
