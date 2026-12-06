use std::{fmt, io};

/// Something that prevents the whole volume from being read.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The underlying device or file could not be read.
    Io(io::Error),
    /// The boot sector does not carry the NTFS signature.
    NotNtfs,
    /// The boot sector is NTFS but describes an impossible geometry.
    BadBootSector(&'static str),
    /// `$MFT`'s own record is unusable, so the table cannot be located.
    BadMft(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "read failed: {e}"),
            Error::NotNtfs => f.write_str("not an NTFS volume"),
            Error::BadBootSector(why) => write!(f, "invalid NTFS boot sector: {why}"),
            Error::BadMft(why) => write!(f, "cannot locate the master file table: {why}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

/// Why a single MFT record was rejected. The rest of the table is unaffected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RecordError {
    /// Never initialised: NTFS has not used this slot yet.
    Unused,
    /// Marked `BAAD` by chkdsk, or not a record at all.
    BadSignature,
    /// The update sequence array does not match: the record was only partly
    /// written (a "torn write") or we raced with NTFS writing it.
    TornWrite,
    /// A header field points outside the record.
    Malformed,
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            RecordError::Unused => "record slot has never been used",
            RecordError::BadSignature => "bad record signature",
            RecordError::TornWrite => "record was only partially written",
            RecordError::Malformed => "record header is malformed",
        })
    }
}

impl std::error::Error for RecordError {}
