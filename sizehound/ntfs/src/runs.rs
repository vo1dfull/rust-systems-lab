use std::fmt;

/// A contiguous stretch of a file's clusters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    /// First cluster, counted from the start of the file.
    pub vcn: u64,
    /// First cluster, counted from the start of the volume. `None` is a hole
    /// in a sparse or compressed file: it reads as zeros and uses no space.
    pub lcn: Option<u64>,
    /// Length in clusters. Never zero.
    pub len: u64,
}

/// A run list that does not decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunError;

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("corrupt data run list")
    }
}

impl std::error::Error for RunError {}

/// Decodes NTFS "mapping pairs".
///
/// Each entry starts with a header byte whose low nibble is the byte width of
/// the length field and whose high nibble is the width of the offset field.
/// The offset is signed and relative to the previous run, so a file scattered
/// around a huge disk still needs only a few bytes per fragment. A zero header
/// ends the list.
///
/// ```
/// use sizehound_ntfs::{Run, Runs};
///
/// // 0x21: 1 length byte, 2 offset bytes -> 0x18 clusters at 0x5634.
/// let runs: Result<Vec<_>, _> = Runs::new(&[0x21, 0x18, 0x34, 0x56, 0x00], 0).collect();
/// assert_eq!(runs.unwrap(), [Run { vcn: 0, lcn: Some(0x5634), len: 0x18 }]);
/// ```
#[derive(Debug, Clone)]
pub struct Runs<'a> {
    data: &'a [u8],
    vcn: u64,
    lcn: i64,
}

impl<'a> Runs<'a> {
    /// Decodes `data`, whose first run starts at `first_vcn`.
    pub fn new(data: &'a [u8], first_vcn: u64) -> Self {
        Runs { data, vcn: first_vcn, lcn: 0 }
    }

    fn decode(&mut self) -> Option<Option<Run>> {
        let (&header, rest) = self.data.split_first()?;
        if header == 0 {
            return Some(None);
        }
        let len_width = usize::from(header & 0x0F);
        let off_width = usize::from(header >> 4);
        if !(1..=8).contains(&len_width) || off_width > 8 {
            return None;
        }
        let (len, rest) = rest.split_at_checked(len_width)?;
        let (off, rest) = rest.split_at_checked(off_width)?;

        let len = u64::try_from(sign_extend(len)).ok().filter(|&l| l != 0)?;
        let lcn = if off_width == 0 {
            None
        } else {
            self.lcn = self.lcn.checked_add(sign_extend(off))?;
            Some(u64::try_from(self.lcn).ok()?)
        };
        let run = Run { vcn: self.vcn, lcn, len };
        self.vcn = self.vcn.checked_add(len)?;
        self.data = rest;
        Some(Some(run))
    }
}

impl Iterator for Runs<'_> {
    type Item = Result<Run, RunError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.data.is_empty() {
            return None;
        }
        match self.decode() {
            Some(Some(run)) => Some(Ok(run)),
            Some(None) => {
                self.data = &[];
                None
            }
            None => {
                self.data = &[];
                Some(Err(RunError))
            }
        }
    }
}

fn sign_extend(le: &[u8]) -> i64 {
    let negative = le.last().is_some_and(|b| b & 0x80 != 0);
    let mut out = [if negative { 0xFF } else { 0 }; 8];
    out[..le.len()].copy_from_slice(le);
    i64::from_le_bytes(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(data: &[u8]) -> Result<Vec<Run>, RunError> {
        Runs::new(data, 0).collect()
    }

    #[test]
    fn offsets_are_relative_and_signed() {
        // Three fragments; the second sits *before* the first on disk.
        let runs = decode(&[0x11, 0x30, 0x60, 0x11, 0x10, 0xE0, 0x11, 0x05, 0x10, 0x00]).unwrap();
        assert_eq!(
            runs,
            [
                Run { vcn: 0, lcn: Some(0x60), len: 0x30 },
                Run { vcn: 0x30, lcn: Some(0x40), len: 0x10 },
                Run { vcn: 0x40, lcn: Some(0x50), len: 0x05 },
            ]
        );
    }

    #[test]
    fn holes_do_not_move_the_base() {
        let runs = decode(&[0x11, 0x08, 0x40, 0x01, 0x08, 0x11, 0x08, 0x08, 0x00]).unwrap();
        assert_eq!(runs[1], Run { vcn: 8, lcn: None, len: 8 });
        assert_eq!(runs[2], Run { vcn: 16, lcn: Some(0x48), len: 8 });
    }

    #[test]
    fn a_missing_terminator_is_tolerated() {
        assert_eq!(decode(&[0x11, 0x01, 0x01]).unwrap().len(), 1);
        assert_eq!(decode(&[]).unwrap(), []);
    }

    #[test]
    fn corrupt_lists_error_once_then_stop() {
        for bad in [
            &[0x11u8, 0x30][..], // truncated
            &[0x10, 0x05],       // no length field
            &[0x11, 0x00, 0x05], // zero length
            &[0x11, 0x80, 0x05], // negative length
            &[0x11, 0x01, 0x80], // negative cluster
            &[0xF1, 0x01, 0x01], // absurd width
            &[
                0x08, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F, 0x08, 0xFF, 0xFF, 0xFF, 0xFF,
                0xFF, 0xFF, 0xFF, 0x7F, 0x01, 0x02,
            ],
        ] {
            let items: Vec<_> = Runs::new(bad, 0).collect();
            assert_eq!(items.last(), Some(&Err(RunError)), "{bad:x?}");
            assert_eq!(items.iter().filter(|r| r.is_err()).count(), 1);
        }
    }
}
