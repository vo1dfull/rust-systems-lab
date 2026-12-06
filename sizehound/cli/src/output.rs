//! Plain-text and JSON reports.

use serde::Serialize;
use sizehound_core::dupes::DupeReport;
use sizehound_core::forensics::DeletedFile;
use sizehound_core::kinds::ExtensionTotal;
use sizehound_core::{Backend, Flags, NodeId, Scan, Tree, format};
use std::io::{self, Write};
use std::path::Path;

/// A horizontal bar `width` cells wide, with eighth-of-a-cell resolution.
pub(crate) fn bar(fraction: f64, width: usize) -> String {
    const PARTS: [char; 8] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'];
    let fraction = if fraction.is_finite() { fraction.clamp(0.0, 1.0) } else { 0.0 };
    let eighths = (fraction * width as f64 * 8.0).round() as usize;
    let mut out = "█".repeat(eighths / 8);
    if eighths / 8 < width {
        out.push(PARTS[eighths % 8]);
        out.extend(std::iter::repeat_n(' ', width - eighths / 8 - 1));
    }
    out
}

/// Share of a total, tolerating a total of zero.
pub(crate) fn share(part: u64, total: u64) -> f64 {
    if total == 0 { 0.0 } else { part as f64 / total as f64 }
}

/// Short words for anything unusual about a node.
pub(crate) fn notes(tree: &Tree, id: NodeId) -> &'static str {
    let flags = tree.flags(id);
    if flags.contains(Flags::UNREADABLE) {
        "no access"
    } else if flags.contains(Flags::LINK) {
        "link"
    } else if flags.contains(Flags::CLOUD) {
        "cloud only"
    } else if flags.contains(Flags::HARD_LINK) {
        "hard link"
    } else {
        ""
    }
}

/// A node's path, starting the way the user wrote it: scanning `.` lists
/// `src/main.rs`, scanning `/srv` lists `/srv/src/main.rs`.
fn shown(tree: &Tree, id: NodeId, given: &Path) -> String {
    let full = tree.path(id);
    match full.strip_prefix(tree.root_path()) {
        Ok(inside) if given == Path::new(".") => format::path(inside),
        Ok(inside) => format::path(&given.join(inside)),
        Err(_) => format::path(&full),
    }
}

/// Says on stderr what was scanned and how it went.
pub(crate) fn summary(scan: &Scan) {
    let tree = &scan.tree;
    let mut err = io::stderr().lock();
    let _ = writeln!(
        err,
        "{}, {} on disk, scanned in {:.2} s ({})",
        format::plural(u64::from(tree.file_count(0)), "file", "files"),
        format::bytes(tree.alloc(0)),
        scan.elapsed.as_secs_f64(),
        scan.backend,
    );
    if scan.error_count > 0 {
        let n = scan.error_count;
        let _ = match scan.backend {
            Backend::Mft => {
                writeln!(err, "skipped {}", format::plural(n, "damaged record", "damaged records"))
            }
            _ => writeln!(
                err,
                "could not read {}, so what is inside is not counted",
                format::plural(n, "directory", "directories")
            ),
        };
    }
    if let Some(hint) = scan.hint {
        let _ = writeln!(err, "hint: {hint}");
    }
    let _ = writeln!(err);
}

#[derive(Serialize)]
struct Entry {
    path: String,
    is_dir: bool,
    size: u64,
    allocated: u64,
    modified: u32,
}

impl Entry {
    fn new(tree: &Tree, id: NodeId) -> Self {
        Entry {
            // Paths in JSON are data, not display text: keep them exact.
            path: raw_path(tree, id),
            is_dir: tree.is_dir(id),
            size: tree.size(id),
            allocated: tree.alloc(id),
            modified: tree.mtime(id),
        }
    }
}

fn raw_path(tree: &Tree, id: NodeId) -> String {
    let path = tree.path(id);
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with(r"UNC\") => rest.to_owned(),
        _ => text.into_owned(),
    }
}

/// Writes JSON followed by a newline.
pub(crate) fn json(value: &impl Serialize) -> Result<(), serde_json::Error> {
    let mut out = io::stdout().lock();
    serde_json::to_writer_pretty(&mut out, value)?;
    writeln!(out).map_err(serde_json::Error::io)
}

pub(crate) fn entries_json(tree: &Tree, ids: &[NodeId]) -> Result<(), serde_json::Error> {
    json(&ids.iter().map(|&id| Entry::new(tree, id)).collect::<Vec<_>>())
}

pub(crate) fn entries(
    out: &mut impl Write,
    tree: &Tree,
    ids: &[NodeId],
    given: &Path,
) -> io::Result<()> {
    let total = tree.alloc(0);
    for &id in ids {
        let fraction = share(tree.alloc(id), total);
        let slash = if tree.is_dir(id) { std::path::MAIN_SEPARATOR_STR } else { "" };
        let path = shown(tree, id, given);
        let note = match notes(tree, id) {
            "" => String::new(),
            note => format!("  [{note}]"),
        };
        writeln!(
            out,
            "{:>10}  {:>5.1}%  {}  {path}{slash}{note}",
            format::bytes(tree.alloc(id)),
            fraction * 100.0,
            format::date(tree.mtime(id)),
        )?;
    }
    Ok(())
}

#[derive(Serialize)]
struct TypeRow<'a> {
    extension: &'a str,
    kind: &'static str,
    files: u64,
    allocated: u64,
}

pub(crate) fn types_json(rows: &[ExtensionTotal]) -> Result<(), serde_json::Error> {
    let rows = rows.iter().map(|r| TypeRow {
        extension: &r.extension,
        kind: r.kind.name(),
        files: r.files,
        allocated: r.alloc,
    });
    json(&rows.collect::<Vec<_>>())
}

pub(crate) fn types(out: &mut impl Write, rows: &[ExtensionTotal], total: u64) -> io::Result<()> {
    for row in rows {
        let fraction = share(row.alloc, total);
        let ext = match row.extension.as_str() {
            "" => "(none)".into(),
            ext => format!(".{}", format::printable(ext.as_bytes())),
        };
        writeln!(
            out,
            "{:>10}  {:>5.1}%  {}  {:>12} files  {:<9} {ext}",
            format::bytes(row.alloc),
            fraction * 100.0,
            bar(fraction, 20),
            format::count(row.files),
            row.kind,
        )?;
    }
    Ok(())
}

#[derive(Serialize)]
struct DupeJson {
    reclaimable: u64,
    candidates: u64,
    bytes_read: u64,
    unreadable: u64,
    groups: Vec<DupeGroupJson>,
}

#[derive(Serialize)]
struct DupeGroupJson {
    size: u64,
    reclaimable: u64,
    files: Vec<Entry>,
}

pub(crate) fn dupes_json(
    tree: &Tree,
    report: &DupeReport,
    limit: usize,
) -> Result<(), serde_json::Error> {
    let groups = report.groups.iter().take(limit).map(|g| DupeGroupJson {
        size: g.size,
        reclaimable: g.reclaimable,
        files: g.files.iter().map(|&f| Entry::new(tree, f)).collect(),
    });
    json(&DupeJson {
        reclaimable: report.reclaimable,
        candidates: report.candidates,
        bytes_read: report.bytes_read,
        unreadable: report.unreadable,
        groups: groups.collect(),
    })
}

pub(crate) fn dupes(
    out: &mut impl Write,
    tree: &Tree,
    report: &DupeReport,
    limit: usize,
    given: &Path,
) -> io::Result<()> {
    for group in report.groups.iter().take(limit) {
        writeln!(
            out,
            "{} reclaimable: {} copies of {}",
            format::bytes(group.reclaimable),
            group.files.len(),
            format::bytes(group.size),
        )?;
        for &f in &group.files {
            writeln!(out, "  {}  {}", format::date(tree.mtime(f)), shown(tree, f, given))?;
        }
        writeln!(out)?;
    }
    if report.groups.len() > limit {
        writeln!(out, "... and {} more groups (see -n)\n", report.groups.len() - limit)?;
    }
    writeln!(
        out,
        "{}, {} reclaimable. Read {} from {} files that shared a size.",
        format::plural(report.groups.len() as u64, "group", "groups"),
        format::bytes(report.reclaimable),
        format::bytes(report.bytes_read),
        format::count(report.candidates),
    )?;
    if report.unreadable > 0 {
        let n = format::count(report.unreadable);
        writeln!(out, "{n} files were skipped: in use, no access, or changed since the scan.")?;
    }
    Ok(())
}

#[derive(Serialize)]
struct DeletedJson<'a> {
    record: u64,
    path: &'a str,
    is_dir: bool,
    size: u64,
    modified: u32,
    resident: bool,
}

pub(crate) fn deleted_json(files: &[DeletedFile]) -> Result<(), serde_json::Error> {
    let files = files.iter().map(|f| DeletedJson {
        record: f.record,
        path: &f.path,
        is_dir: f.is_dir,
        size: f.size,
        modified: f.modified,
        resident: f.resident,
    });
    json(&files.collect::<Vec<_>>())
}

pub(crate) fn deleted(out: &mut impl Write, files: &[DeletedFile]) -> io::Result<()> {
    for f in files {
        writeln!(
            out,
            "{:>10}  {}  #{:<8} {}{}{}",
            format::bytes(f.size),
            format::date(f.modified),
            f.record,
            format::printable(f.path.as_bytes()),
            if f.is_dir { "/" } else { "" },
            if f.resident { "  [contents still in record]" } else { "" },
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_have_constant_width() {
        for i in 0..=100 {
            assert_eq!(bar(f64::from(i) / 100.0, 7).chars().count(), 7);
        }
        assert_eq!(bar(0.5, 4), "██  ");
        assert_eq!(bar(1.0, 2), "██");
        assert_eq!(bar(0.0625, 2), "▏ ");
        assert_eq!(bar(f64::NAN, 2), "  ");
        assert_eq!(bar(5.0, 2), "██");
    }
}
