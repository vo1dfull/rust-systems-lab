use clap::{Args as ClapArgs, Parser, Subcommand, ValueEnum};
use sizehound_core::{Backend, ScanOptions, format};
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(
    version,
    about = "Find out what is eating your disk, fast.",
    long_about = "Find out what is eating your disk, fast.\n\n\
        Without a subcommand, opens an interactive browser. On Windows, run it as \
        administrator on a whole drive to read the NTFS file table directly. On a large \
        drive, the first scan is then many times faster than listing directories.\n\n\
        sizehound never modifies or deletes anything.",
    args_conflicts_with_subcommands = true
)]
pub(crate) struct Args {
    #[command(subcommand)]
    pub command: Option<Command>,
    #[command(flatten)]
    pub target: Target,
}

/// What to scan, and how. Shared by every command.
#[derive(Debug, Clone, ClapArgs)]
pub(crate) struct Target {
    /// Directory or drive to scan, or an NTFS image file
    #[arg(default_value = ".")]
    pub path: PathBuf,
    #[command(flatten)]
    pub scan: ScanArgs,
}

#[derive(Debug, Clone, ClapArgs)]
pub(crate) struct ScanArgs {
    /// How to gather the file list
    #[arg(long, value_enum, default_value_t = BackendArg::Auto)]
    backend: BackendArg,
    /// Worker threads [default: one per logical CPU]
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u16).range(1..=1024))]
    threads: Option<u16>,
    /// Also descend into other mounted filesystems (Unix)
    #[arg(long)]
    cross_filesystems: bool,
}

impl ScanArgs {
    pub(crate) fn options(&self) -> ScanOptions {
        ScanOptions {
            backend: match self.backend {
                BackendArg::Auto => Backend::Auto,
                BackendArg::Mft => Backend::Mft,
                BackendArg::Walk => Backend::Walk,
            },
            threads: self.threads.map(usize::from),
            cross_filesystems: self.cross_filesystems,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum BackendArg {
    /// The file table for whole NTFS drives if permitted, otherwise a walk
    Auto,
    /// Read the NTFS file table (Windows, needs administrator)
    Mft,
    /// List directories in parallel
    Walk,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// List the largest files or directories
    Top {
        #[command(flatten)]
        target: Target,
        /// How many to show
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: usize,
        /// Rank directories instead of files
        #[arg(short, long)]
        dirs: bool,
        #[command(flatten)]
        format: Format,
    },
    /// Search by name, size, age or kind
    #[command(after_help = "Words must all match; case is ignored.\n\n  \
        report            names containing \"report\"\n  \
        *.iso             whole names, with * and ? as wildcards\n  \
        re:^v\\d+$         names matching a regular expression\n  \
        ext:mp4,mkv       any of these extensions\n  \
        kind:video        video, image, audio, document, archive, code,\n                    \
        program, data, other\n  \
        size:>1gb         space on disk at least this (or size:<4k)\n  \
        older:1y          not modified for a year (h, d, w, y; also newer:)\n  \
        is:dir            only directories (or is:file)\n\n\
        Example: sizehound find \"kind:video size:>1gb older:1y\" --in D:\\")]
    Find {
        /// What to look for; see below
        #[arg(required = true)]
        query: Vec<String>,
        /// Directory or drive to search, or an NTFS image file
        #[arg(long = "in", value_name = "PATH", default_value = ".")]
        path: PathBuf,
        /// How many results to show, largest first
        #[arg(short = 'n', long, default_value_t = 50)]
        limit: usize,
        #[command(flatten)]
        format: Format,
        #[command(flatten)]
        scan: ScanArgs,
    },
    /// Break down space by file extension
    Types {
        #[command(flatten)]
        target: Target,
        /// How many to show
        #[arg(short = 'n', long, default_value_t = 25)]
        limit: usize,
        #[command(flatten)]
        format: Format,
    },
    /// Find files with identical contents
    Dupes {
        #[command(flatten)]
        target: Target,
        /// Ignore files smaller than this
        #[arg(long, value_name = "SIZE", default_value = "1MiB", value_parser = size)]
        min_size: u64,
        /// How many groups to show
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: usize,
        #[command(flatten)]
        format: Format,
    },
    /// List deleted files that the NTFS file table still remembers
    Deleted {
        /// An NTFS image file, or a drive such as C:\ (needs administrator)
        source: PathBuf,
        /// How many to show
        #[arg(short = 'n', long, default_value_t = 50)]
        limit: usize,
        #[command(flatten)]
        format: Format,
    },
    /// Check the two scanners against each other
    #[command(long_about = "Check the two scanners against each other.\n\n\
        Scans once by listing directories and once from the NTFS file table, then compares \
        every file. With --image, compares a mounted directory with the image it came from.\n\n\
        Files that change between the two scans show up as differences, so expect a few on a \
        drive that is in use. Exits with status 1 if logical sizes or file lists disagree.")]
    Verify {
        /// Directory to check
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Read the file table from this NTFS image instead of the live drive
        #[arg(long, value_name = "FILE")]
        image: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, ClapArgs)]
pub(crate) struct Format {
    /// Print JSON instead of a table
    #[arg(long)]
    pub json: bool,
}

fn size(text: &str) -> Result<u64, String> {
    format::parse_bytes(text).ok_or_else(|| "expected a size such as 500k, 10MB or 1.5GiB".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn definitions_are_consistent() {
        Args::command().debug_assert();
    }

    #[test]
    fn a_bare_path_opens_the_browser() {
        let args = Args::parse_from(["sizehound", "/data"]);
        assert!(args.command.is_none());
        assert_eq!(args.target.path, PathBuf::from("/data"));
        assert!(matches!(
            Args::parse_from(["sizehound", "top", "-n", "5"]).command,
            Some(Command::Top { limit: 5, .. })
        ));
    }
}
