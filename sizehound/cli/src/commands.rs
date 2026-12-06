//! One function per subcommand.

use crate::args::{Args, Command, Target};
use crate::{output, tui};
use sizehound_core::compare::{Difference, compare};
use sizehound_core::dupes::{self, DupeOptions};
use sizehound_core::{
    Backend, Flags, NodeId, Progress, Query, Scan, ScanError, ScanOptions, Tree, forensics, format,
    kinds, scan, scan_image,
};
use std::cmp::Reverse;
use std::error::Error;
use std::io::{self, BufWriter, IsTerminal, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

type Outcome = Result<ExitCode, Box<dyn Error>>;

pub(crate) fn run(args: Args) -> Outcome {
    let Some(command) = args.command else {
        return browse(args.target);
    };
    let mut out = BufWriter::new(io::stdout().lock());
    match command {
        Command::Top { target, limit, dirs, format } => {
            let scan = scan_target(&target)?;
            let ids = largest(&scan.tree, dirs, limit);
            match format.json {
                true => output::entries_json(&scan.tree, &ids)?,
                false => output::entries(&mut out, &scan.tree, &ids, &target.path)?,
            }
        }
        Command::Find { query, path, limit, format, scan } => {
            // Complain about a bad query before spending time on a scan.
            let query = Query::parse(&query.join(" "), now())?;
            let target = Target { path, scan };
            let scan = scan_target(&target)?;
            let hits = query.run(&scan.tree, limit);
            if format.json {
                output::entries_json(&scan.tree, &hits.nodes)?;
            } else {
                output::entries(&mut out, &scan.tree, &hits.nodes, &target.path)?;
                let shown = hits.nodes.len() as u64;
                let total = format::plural(hits.total, "match", "matches");
                let bytes = format::bytes(hits.bytes);
                match shown < hits.total {
                    true => writeln!(out, "\n{total} ({bytes}), largest {shown} shown")?,
                    false => writeln!(out, "\n{total} ({bytes})")?,
                }
            }
            if hits.total == 0 {
                out.flush()?;
                return Ok(ExitCode::from(1)); // like grep
            }
        }
        Command::Types { target, limit, format } => {
            let scan = scan_target(&target)?;
            let mut rows = kinds::by_extension(&scan.tree);
            rows.truncate(limit);
            match format.json {
                true => output::types_json(&rows)?,
                false => output::types(&mut out, &rows, scan.tree.alloc(0))?,
            }
        }
        Command::Dupes { target, min_size, limit, format } => {
            if !target.path.is_dir() {
                return Err(
                    "dupes reads file contents, so it needs a directory, not an image".into()
                );
            }
            let scan = scan_target(&target)?;
            let threads = target.scan.options().threads;
            let report = dupes::find(&scan.tree, &DupeOptions { min_size, threads });
            match format.json {
                true => output::dupes_json(&scan.tree, &report, limit)?,
                false => output::dupes(&mut out, &scan.tree, &report, limit, &target.path)?,
            }
        }
        Command::Deleted { source, limit, format } => {
            let mut files = forensics::deleted_files(&source)?;
            let total = files.len();
            files.truncate(limit);
            if format.json {
                output::deleted_json(&files)?;
            } else {
                output::deleted(&mut out, &files)?;
                let (shown, total) = (files.len(), format::count(total as u64));
                writeln!(
                    out,
                    "\n{total} deleted entries in the file table, largest {shown} shown"
                )?;
            }
        }
        Command::Verify { path, image } => return verify(&mut out, &path, image.as_deref()),
    }
    out.flush()?;
    Ok(ExitCode::SUCCESS)
}

fn now() -> u32 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    u32::try_from(since.as_secs()).unwrap_or(u32::MAX)
}

/// Scans a directory, or an image if the path is not a directory.
pub(crate) fn scan_path(
    path: &Path,
    options: &ScanOptions,
    progress: &Progress,
) -> Result<Scan, ScanError> {
    if path.exists() && !path.is_dir() {
        scan_image(path, options, progress)
    } else {
        scan(path, options, progress)
    }
}

fn scan_target(target: &Target) -> Result<Scan, ScanError> {
    let scan = scan_path(&target.path, &target.scan.options(), &Progress::default())?;
    output::summary(&scan);
    Ok(scan)
}

fn browse(target: Target) -> Outcome {
    if !io::stdout().is_terminal() {
        // Piped: a full-screen UI makes no sense, but a listing does.
        let scan = scan_target(&target)?;
        let mut out = BufWriter::new(io::stdout().lock());
        let mut children = scan.tree.children_by_alloc(0);
        children.truncate(100);
        output::entries(&mut out, &scan.tree, &children, &target.path)?;
        out.flush()?;
        return Ok(ExitCode::SUCCESS);
    }
    tui::run(&target.path, &target.scan.options())?;
    Ok(ExitCode::SUCCESS)
}

fn largest(tree: &Tree, dirs: bool, limit: usize) -> Vec<NodeId> {
    let wanted = |&id: &NodeId| {
        tree.is_dir(id) == dirs && !tree.flags(id).contains(Flags::HARD_LINK) && id != 0
    };
    let mut ids: Vec<NodeId> = (0..tree.len() as NodeId).filter(wanted).collect();
    ids.sort_unstable_by_key(|&id| (Reverse(tree.alloc(id)), id));
    ids.truncate(limit);
    ids
}

fn verify(out: &mut impl Write, path: &Path, image: Option<&Path>) -> Outcome {
    let with = |backend| ScanOptions { backend, ..ScanOptions::default() };
    let walked = scan(path, &with(Backend::Walk), &Progress::default())?;
    output::summary(&walked);
    let table = match image {
        Some(image) => scan_image(image, &with(Backend::Mft), &Progress::default())?,
        None => scan(path, &with(Backend::Mft), &Progress::default())?,
    };
    output::summary(&table);

    let result = compare(&walked.tree, &table.tree);
    let mut counts = [0u64; 4];
    for difference in &result.differences {
        let (kind, line) = describe(&walked.tree, &table.tree, difference);
        counts[kind] += 1;
        if counts[kind] <= 10 {
            writeln!(out, "{line}")?;
        }
    }
    let [missing, extra, size, alloc] = counts.map(format::count);
    writeln!(out, "\n{:>12}  files agree exactly", format::count(result.matching))?;
    writeln!(out, "{missing:>12}  only found by listing directories")?;
    writeln!(out, "{extra:>12}  only found in the file table (NTFS metadata is expected here)")?;
    writeln!(out, "{size:>12}  differ in size")?;
    writeln!(out, "{alloc:>12}  differ only in space on disk (alternate streams, stale entries)")?;
    out.flush()?;
    Ok(ExitCode::from(u8::from(counts[0] + counts[2] > 0)))
}

fn describe(walked: &Tree, table: &Tree, difference: &Difference) -> (usize, String) {
    let show = |tree: &Tree, id| format::path(&tree.path(id));
    match *difference {
        Difference::OnlyInFirst(a) => (0, format!("only listed:   {}", show(walked, a))),
        Difference::OnlyInSecond(b) => (1, format!("only in table: {}", show(table, b))),
        Difference::Size(a, b) => {
            let (x, y) = (walked.size(a), table.size(b));
            (2, format!("size:          {x} listed, {y} in table: {}", show(walked, a)))
        }
        Difference::Alloc(a, b) => {
            let (x, y) = (walked.alloc(a), table.alloc(b));
            (3, format!("on disk:       {x} listed, {y} in table: {}", show(walked, a)))
        }
    }
}
