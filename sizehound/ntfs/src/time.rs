/// 1970-01-01 expressed as a FILETIME (100 ns ticks since 1601-01-01).
pub const FILETIME_UNIX_EPOCH: u64 = 116_444_736_000_000_000;

/// Converts an NTFS timestamp to whole seconds since the Unix epoch.
///
/// Out-of-range values saturate: anything before 1970 becomes 0 and anything
/// after February 2106 becomes `u32::MAX`. Four bytes per file is plenty for
/// "which of these is old", and it keeps the in-memory tree small.
pub fn filetime_to_unix(filetime: u64) -> u32 {
    let secs = filetime.saturating_sub(FILETIME_UNIX_EPOCH) / 10_000_000;
    u32::try_from(secs).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_and_saturates() {
        assert_eq!(filetime_to_unix(FILETIME_UNIX_EPOCH), 0);
        assert_eq!(filetime_to_unix(0), 0);
        // 2001-09-09T01:46:40Z, the billionth second.
        assert_eq!(
            filetime_to_unix(FILETIME_UNIX_EPOCH + 1_000_000_000 * 10_000_000),
            1_000_000_000
        );
        assert_eq!(filetime_to_unix(u64::MAX), u32::MAX);
    }
}
