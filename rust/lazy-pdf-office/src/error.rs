use std::fmt;

/// Why a file could not be turned into a PDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// The file is not what it says it is, or is cut short.
    Damaged,
    /// The file is fine but is over a limit or uses something the converter does not read.
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub problem: Problem,
    pub message: String,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn damaged(message: impl Into<String>) -> Error {
        Error {
            problem: Problem::Damaged,
            message: message.into(),
        }
    }

    pub fn unsupported(message: impl Into<String>) -> Error {
        Error {
            problem: Problem::Unsupported,
            message: message.into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}
