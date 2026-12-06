//! Finding files by name, size, age and kind.
//!
//! There is no index to build or keep up to date. All names sit back to back
//! in one buffer, so the first word of a query is found by running a vectorised
//! substring search over that buffer, across all cores. Everything else is
//! checked only on the names that survive. On a million files a word takes a
//! few milliseconds. Wildcards and regular expressions have to look at every
//! name and take some tens, which is still fast enough for every key press.

use crate::format::parse_bytes;
use crate::kinds::{Kind, extension};
use crate::parallel;
use crate::tree::{Flags, NodeId, Tree};
use regex::bytes::{Regex, RegexBuilder};
use std::cmp::Reverse;
use std::fmt;
use std::ops::Range;

/// A parsed search.
///
/// Words are separated by spaces and must all match. Case is ignored.
///
/// | word                         | matches                                    |
/// |------------------------------|--------------------------------------------|
/// | `report`                     | names containing "report"                  |
/// | `*.iso`, `img_????.jpg`      | whole names, with `*` and `?` as wildcards |
/// | `re:^v\d+$`                  | names matching a regular expression        |
/// | `ext:mp4,mkv`                | any of these extensions                    |
/// | `kind:video`                 | a broad category, see [`Kind`]             |
/// | `size:>1gb`, `size:<4k`      | size on disk at least or at most this      |
/// | `older:90d`, `newer:2w`      | modified before or after then (h, d, w, y) |
/// | `is:file`, `is:dir`          | only files, only directories               |
#[derive(Debug, Clone)]
pub struct Query {
    literals: Vec<Regex>,
    patterns: Vec<Regex>,
    extensions: Option<Vec<Vec<u8>>>,
    kind: Option<Kind>,
    size: Range<u64>,
    mtime: Range<u64>,
    dirs: Option<bool>,
}

/// A query that cannot be understood. The message is meant for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryError(String);

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for QueryError {}

/// What a search found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hits {
    /// The largest matches, biggest first, up to the requested limit.
    pub nodes: Vec<NodeId>,
    /// Number of matches, including those beyond the limit.
    pub total: u64,
    /// Space used by all matching files. Directories are not added, since
    /// their contents may match too.
    pub bytes: u64,
}

impl Query {
    /// Parses a query. `now` is the current time in Unix seconds, against
    /// which `older:` and `newer:` are measured.
    pub fn parse(text: &str, now: u32) -> Result<Query, QueryError> {
        let mut q = Query {
            literals: Vec::new(),
            patterns: Vec::new(),
            extensions: None,
            kind: None,
            size: 0..u64::MAX,
            mtime: 0..u64::MAX,
            dirs: None,
        };
        let mut words: Vec<&str> = text.split_whitespace().collect();
        // The longest plain word is the rarest, so let it do the scanning.
        words.sort_by_key(|w| Reverse(w.len()));
        for word in words {
            q.add(word, now)?;
        }
        Ok(q)
    }

    fn add(&mut self, word: &str, now: u32) -> Result<(), QueryError> {
        let err = |message: String| Err(QueryError(message));
        // Only known keys count as filters, so `C:foo` or `12:30` are names.
        match word.split_once(':') {
            Some(("re", pattern)) => self.patterns.push(compile(pattern)?),
            Some(("ext", list)) => {
                let list = list.split(',').map(|e| e.trim_start_matches('.').to_ascii_lowercase());
                let list: Vec<_> = list.filter(|e| !e.is_empty()).map(String::into_bytes).collect();
                if list.is_empty() {
                    return err("ext: needs an extension, like ext:mp4,mkv".into());
                }
                self.extensions.get_or_insert_default().extend(list);
            }
            Some(("kind", name)) => match Kind::from_name(name) {
                Some(kind) => self.kind = Some(kind),
                None => {
                    let known = Kind::ALL.map(Kind::name).join(", ");
                    return err(format!("unknown kind {name:?}; try one of {known}"));
                }
            },
            Some(("size", spec)) => {
                let (at_most, number) = match spec.as_bytes().first() {
                    Some(b'<') => (true, &spec[1..]),
                    Some(b'>') => (false, &spec[1..]),
                    _ => (false, spec),
                };
                let Some(bytes) = parse_bytes(number.trim_start_matches('=')) else {
                    return err(format!("cannot read size {spec:?}; try size:>100mb"));
                };
                if at_most {
                    self.size.end = bytes.saturating_add(1);
                } else {
                    self.size.start = bytes;
                }
            }
            Some((key @ ("older" | "newer"), spec)) => {
                let Some(seconds) = parse_age(spec) else {
                    return err(format!("cannot read age {spec:?}; try {key}:30d"));
                };
                let cutoff = u64::from(now).saturating_sub(seconds);
                if key == "older" {
                    self.mtime.end = cutoff;
                } else {
                    self.mtime.start = cutoff;
                }
            }
            Some(("is", "dir" | "folder")) => self.dirs = Some(true),
            Some(("is", "file")) => self.dirs = Some(false),
            Some(("is", other)) => {
                return err(format!("unknown is:{other}; try is:file or is:dir"));
            }
            _ if word.contains(['*', '?']) => self.patterns.push(compile(&glob(word))?),
            _ => self.literals.push(compile(&regex::escape(word))?),
        }
        Ok(())
    }

    /// Searches the whole tree and keeps the `limit` largest matches.
    pub fn run(&self, tree: &Tree, limit: usize) -> Hits {
        // Around 64k names is a megabyte or two: big enough that starting a
        // task is negligible, small enough to fit in cache.
        let ranges = parallel::split(tree.len() as u32, 1 << 16);
        let threads = if ranges.len() < 2 { 1 } else { parallel::cpu_threads() };
        // Threads sharing a `Regex` queue up for its scratch memory on every name.
        // A clone shares the compiled program but has scratch memory of its own.
        let parts =
            parallel::map(&ranges, threads, |range| self.clone().run_on(tree, range.clone()));

        let mut hits = Hits::default();
        for (nodes, bytes) in parts {
            hits.total += nodes.len() as u64;
            hits.bytes = hits.bytes.saturating_add(bytes);
            hits.nodes.extend(nodes);
        }
        let largest = |&id: &NodeId| (Reverse(tree.alloc(id)), id);
        if limit < hits.nodes.len() {
            // Partition first: sorting a million hits to show fifty is a waste.
            hits.nodes.select_nth_unstable_by_key(limit, largest);
            hits.nodes.truncate(limit);
        }
        hits.nodes.sort_unstable_by_key(largest);
        hits
    }

    fn run_on(&self, tree: &Tree, range: Range<NodeId>) -> (Vec<NodeId>, u64) {
        let mut nodes = Vec::new();
        let mut bytes = 0u64;
        let mut accept = |id: NodeId| {
            nodes.push(id);
            if !tree.is_dir(id) && !tree.flags(id).contains(Flags::HARD_LINK) {
                bytes = bytes.saturating_add(tree.alloc(id));
            }
        };
        // The root has no name of its own and is never a match.
        let mut rest = range.start.max(1)..range.end;

        let Some((driver, others)) = self.literals.split_first() else {
            rest.filter(|&id| self.matches(tree, id, &[])).for_each(accept);
            return (nodes, bytes);
        };
        let (names, base) = tree.names_of(rest.clone());
        let mut from = 0;
        while let Some(found) = driver.find_at(names, from) {
            let id = tree.node_at(base + found.start(), rest.clone());
            if self.matches(tree, id, others) {
                accept(id);
            }
            rest.start = id + 1;
            if rest.is_empty() {
                break;
            }
            from = tree.names_of(rest.clone()).1 - base;
        }
        (nodes, bytes)
    }

    /// Checks everything except the literal that led us here, cheapest first.
    fn matches(&self, tree: &Tree, id: NodeId, literals: &[Regex]) -> bool {
        if self.dirs.is_some_and(|want| want != tree.is_dir(id))
            || !self.size.contains(&tree.alloc(id))
            || !self.mtime.contains(&u64::from(tree.mtime(id)))
        {
            return false;
        }
        let name = tree.name(id);
        if let Some(list) = &self.extensions {
            let wanted = |ext: &[u8]| list.iter().any(|e| e.eq_ignore_ascii_case(ext));
            if tree.is_dir(id) || !extension(name).is_some_and(wanted) {
                return false;
            }
        }
        if self.kind.is_some_and(|kind| tree.is_dir(id) || Kind::of(name) != kind) {
            return false;
        }
        literals.iter().chain(&self.patterns).all(|re| re.is_match(name))
    }
}

fn compile(pattern: &str) -> Result<Regex, QueryError> {
    RegexBuilder::new(pattern).case_insensitive(true).build().map_err(|e| {
        let last = e.to_string().lines().last().unwrap_or_default().trim().to_owned();
        QueryError(format!("bad pattern: {}", last.trim_start_matches("error: ")))
    })
}

/// Converts `*` and `?` wildcards to an anchored regular expression.
fn glob(pattern: &str) -> String {
    let mut out = String::from(r"(?s)\A");
    for c in pattern.chars() {
        match c {
            '*' => out.push_str(".*"),
            '?' => out.push('.'),
            c => out.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
        }
    }
    out.push_str(r"\z");
    out
}

/// Parses `12h`, `30d`, `2w` or `1y` into seconds. A bare number is days.
fn parse_age(text: &str) -> Option<u64> {
    let digits = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let (number, unit) = text.split_at(digits);
    let scale = match unit {
        "h" => 3600,
        "" | "d" => 86_400,
        "w" => 7 * 86_400,
        "y" => 365 * 86_400,
        _ => return None,
    };
    number.parse::<u64>().ok()?.checked_mul(scale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{Batch, NO_KEY, RawEntry, Root};

    const NOW: u32 = 1_700_000_000;
    const DAY: u32 = 86_400;

    /// `(name, size, age in days)`; a size of `None` makes a directory.
    fn tree(entries: &[(&str, Option<u64>, u32)]) -> Tree {
        let mut b = Batch::default();
        for (i, &(name, size, age)) in entries.iter().enumerate() {
            b.push(
                name.as_bytes(),
                RawEntry {
                    size: size.unwrap_or(0),
                    alloc: size.unwrap_or(0),
                    file_id: 0,
                    parent: 0,
                    key: if size.is_none() { i as u32 + 1 } else { NO_KEY },
                    mtime: NOW - age * DAY,
                    name_start: 0,
                    name_len: 0,
                    flags: Flags::default(),
                },
            );
        }
        let root = Root { path: "/".into(), key: 0, alloc: 0, mtime: 0, flags: Flags::default() };
        Tree::build(root, &[b]).unwrap()
    }

    fn sample() -> Tree {
        tree(&[
            ("Holiday Video.MP4", Some(5000), 400),
            ("holiday-photo.jpg", Some(300), 400),
            ("clip.mkv", Some(9000), 2),
            ("notes.txt", Some(10), 0),
            ("Videos", None, 1),
            ("v10", Some(1), 1),
            ("Über.txt", Some(20), 1),
        ])
    }

    fn search(tree: &Tree, query: &str) -> Vec<String> {
        let hits = Query::parse(query, NOW).unwrap().run(tree, 100);
        hits.nodes.iter().map(|&n| String::from_utf8_lossy(tree.name(n)).into_owned()).collect()
    }

    #[test]
    fn queries() {
        let t = sample();
        let check =
            |query: &str, expected: &[&str]| assert_eq!(search(&t, query), expected, "{query}");
        check("holiday", &["Holiday Video.MP4", "holiday-photo.jpg"]);
        check("video holiday", &["Holiday Video.MP4"]);
        check("über", &["Über.txt"]);
        check("*.txt", &["Über.txt", "notes.txt"]);
        check("?lip.mkv", &["clip.mkv"]);
        check("lip*", &[]);
        check(r"re:^v\d+$", &["v10"]);
        check("ext:mp4,.mkv", &["clip.mkv", "Holiday Video.MP4"]);
        check("kind:video size:>6000", &["clip.mkv"]);
        check("size:<10 is:file", &["notes.txt", "v10"]);
        check("older:1y", &["Holiday Video.MP4", "holiday-photo.jpg"]);
        check("newer:12h", &["notes.txt"]);
        check("is:dir", &["Videos"]);
        check("video is:file", &["Holiday Video.MP4"]);
        check("nothing-like-this", &[]);
    }

    #[test]
    fn regex_syntax_in_plain_words_is_literal() {
        let t = tree(&[("a+b(1).txt", Some(1), 0), ("aab1txt", Some(1), 0)]);
        assert_eq!(search(&t, "a+b(1)."), ["a+b(1).txt"]);
    }

    #[test]
    fn a_match_never_spans_two_names() {
        let t = tree(&[("ab", Some(1), 0), ("cd", Some(1), 0)]);
        assert!(search(&t, "bc").is_empty());
        assert!(search(&t, "abcd").is_empty());
    }

    #[test]
    fn repeated_matches_in_one_name_count_once() {
        let t = tree(&[("aaaa", Some(1), 0), ("a", Some(1), 0), ("b", Some(1), 0)]);
        let hits = Query::parse("a", NOW).unwrap().run(&t, 100);
        assert_eq!((hits.total, hits.bytes), (2, 2));
    }

    #[test]
    fn the_limit_keeps_the_largest_and_the_true_total() {
        let names: Vec<String> = (0..200_000).map(|i| format!("file{i}.bin")).collect();
        let entries: Vec<_> =
            names.iter().enumerate().map(|(i, n)| (n.as_str(), Some(i as u64), 0)).collect();
        let t = tree(&entries);
        let hits = Query::parse("FILE .bin", NOW).unwrap().run(&t, 3);
        assert_eq!(hits.total, 200_000);
        let sizes: Vec<_> = hits.nodes.iter().map(|&n| t.alloc(n)).collect();
        assert_eq!(sizes, [199_999, 199_998, 199_997]);
    }

    #[test]
    fn mistakes_are_explained() {
        for bad in ["size:>lots", "kind:stuff", "older:soon", "re:(", "is:big", "ext:"] {
            let message = Query::parse(bad, NOW).unwrap_err().to_string();
            assert!(message.len() > 10, "{bad}: {message}");
        }
        // Colons in ordinary names are not filters.
        assert!(Query::parse("12:30 C:thing", NOW).is_ok());
    }
}
