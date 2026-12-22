use std::fmt;

/// An error from the CLI or library operations.
///
/// `Usage` maps to exit code 2 (bad command line); `Failure` maps to exit
/// code 1 (validation, config, filesystem or host failures).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OcdError {
    Usage(String),
    Failure(String),
}

impl OcdError {
    pub fn failure(message: impl Into<String>) -> Self {
        Self::Failure(message.into())
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::Usage(message.into())
    }

    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Usage(_) => 2,
            Self::Failure(_) => 1,
        }
    }
}

impl fmt::Display for OcdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage(message) | Self::Failure(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for OcdError {}
