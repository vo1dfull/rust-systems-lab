//! Turning numbers, names and dates into text, and back.

use std::borrow::Cow;
use std::path::Path;

const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];

/// Formats a byte count with three significant digits: `1.50 GiB`.
pub fn bytes(n: u64) -> String {
    let mut value = n as f64;
    let mut unit = 0;
    // 999.5 would round to "1000", which is four digits.
    while value >= 999.5 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let decimals = match value {
        _ if unit == 0 => 0,
        v if v < 9.995 => 2,
        v if v < 99.95 => 1,
        _ => 0,
    };
    format!("{value:.decimals$} {}", UNITS[unit])
}

/// Parses sizes the way people type them: `100`, `64k`, `1.5gb`, `2 GiB`.
/// All units are powers of 1024.
pub fn parse_bytes(text: &str) -> Option<u64> {
    let text = text.trim().to_ascii_lowercase();
    let digits = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
    let (number, unit) = text.split_at(digits);
    let power = match unit.trim() {
        "" | "b" => 0,
        "k" | "kb" | "kib" => 1,
        "m" | "mb" | "mib" => 2,
        "g" | "gb" | "gib" => 3,
        "t" | "tb" | "tib" => 4,
        _ => return None,
    };
    let value = number.parse::<f64>().ok()? * 1024f64.powi(power);
    (value < u64::MAX as f64).then_some(value as u64)
}

/// Formats a count with thousands separators: `1,234,567`.
pub fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Formats a count with the right form of its noun: `1 match`, `2 matches`.
pub fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", count(n), if n == 1 { one } else { many })
}

/// Formats a Unix timestamp as a UTC date: `2026-02-28`.
pub fn date(unix_seconds: u32) -> String {
    // Howard Hinnant's days-to-civil algorithm. Shifting the year to start in
    // March puts the leap day at the end, where it needs no special case.
    let days = i64::from(unix_seconds) / 86_400 + 719_468;
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Makes a file name safe to print.
///
/// File names are attacker-controlled text. One containing an escape sequence
/// can recolour, retitle or rewrite a terminal, and one containing a Unicode
/// direction override can make `evil\u{202E}gpj.exe` display as `evilexe.jpg`.
/// Those characters are shown as escapes instead. Invalid UTF-8 becomes U+FFFD.
pub fn printable(name: &[u8]) -> Cow<'_, str> {
    let text = String::from_utf8_lossy(name);
    if !text.chars().any(is_unsafe) {
        return text;
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if is_unsafe(c) {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

fn is_unsafe(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
}

/// Formats a path for display: printable, and without the `\\?\` prefix that
/// Windows puts on canonical paths.
pub fn path(path: &Path) -> String {
    let text = printable(path.as_os_str().as_encoded_bytes());
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{share}");
    }
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_counts() {
        for (n, text) in [
            (0, "0 B"),
            (999, "999 B"),
            (1000, "0.98 KiB"),
            (1024, "1.00 KiB"),
            (1536, "1.50 KiB"),
            (10 << 10, "10.0 KiB"),
            (100 << 20, "100 MiB"),
            (1023 << 20, "1.00 GiB"),
            (3 << 40, "3.00 TiB"),
            (u64::MAX, "16384 PiB"),
        ] {
            assert_eq!(bytes(n), text, "{n}");
        }
    }

    #[test]
    fn parsing_sizes() {
        assert_eq!(parse_bytes("100"), Some(100));
        assert_eq!(parse_bytes("64k"), Some(64 << 10));
        assert_eq!(parse_bytes("1.5GB"), Some(3 << 29));
        assert_eq!(parse_bytes(" 2 GiB "), Some(2 << 30));
        for bad in ["", "gb", "-5", "5x", "1.2.3", "99999999999999t"] {
            assert_eq!(parse_bytes(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn counts() {
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(1000), "1,000");
        assert_eq!(count(1_234_567), "1,234,567");
        assert_eq!(plural(1, "match", "matches"), "1 match");
        assert_eq!(plural(0, "match", "matches"), "0 matches");
    }

    #[test]
    fn dates() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(951_782_400), "2000-02-29");
        assert_eq!(date(951_868_800), "2000-03-01");
        assert_eq!(date(1_735_689_599), "2024-12-31");
        assert_eq!(date(u32::MAX), "2106-02-07");
    }

    #[test]
    fn hostile_names_are_defused() {
        assert_eq!(printable("naïve 🦀.txt".as_bytes()), "naïve 🦀.txt");
        assert_eq!(printable(b"\x1b]0;pwned\x07"), r"\u{1b}]0;pwned\u{7}");
        assert_eq!(printable(b"two\nlines"), r"two\nlines");
        assert_eq!(printable("evil\u{202E}gpj.exe".as_bytes()), r"evil\u{202e}gpj.exe");
        assert_eq!(printable(b"caf\xe9"), "caf\u{FFFD}");
    }

    #[test]
    fn verbatim_prefixes_are_hidden() {
        assert_eq!(path(Path::new(r"\\?\C:\Users")), r"C:\Users");
        assert_eq!(path(Path::new(r"\\?\UNC\nas\media")), r"\\nas\media");
        assert_eq!(path(Path::new("/home")), "/home");
    }
}
