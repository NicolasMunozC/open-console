//! Typed admin client errors that keep `ocd`'s stable `code` and `message`.

use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use std::fmt;

/// Bounded pairing outcome fields carried beside a post-PIN daemon error.
///
/// Only the six documented names are represented, device entries keep only
/// the device name and uuid, and the caller that parses the daemon body drops
/// malformed fields and lists longer than its entry limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingOutcome {
    pub confirmed: Option<bool>,
    /// `Some(None)` is a present `paired:null`; `None` means the field was absent.
    pub paired: Option<Option<PairingOutcomeDevice>>,
    pub previously_paired: Option<bool>,
    pub replaced: Option<Vec<PairingOutcomeDevice>>,
    pub remaining: Option<Vec<PairingOutcomeDevice>>,
    pub unverified: Option<Vec<PairingOutcomeDevice>>,
}

impl PairingOutcome {
    pub fn has_fields(&self) -> bool {
        self.confirmed.is_some()
            || self.paired.is_some()
            || self.previously_paired.is_some()
            || self.replaced.is_some()
            || self.remaining.is_some()
            || self.unverified.is_some()
    }

    fn write_entries<S: SerializeMap>(&self, map: &mut S) -> Result<(), S::Error> {
        if let Some(confirmed) = self.confirmed {
            map.serialize_entry("confirmed", &confirmed)?;
        }
        if let Some(paired) = &self.paired {
            map.serialize_entry("paired", paired)?;
        }
        if let Some(previously_paired) = self.previously_paired {
            map.serialize_entry("previously_paired", &previously_paired)?;
        }
        if let Some(replaced) = &self.replaced {
            map.serialize_entry("replaced", replaced)?;
        }
        if let Some(remaining) = &self.remaining {
            map.serialize_entry("remaining", remaining)?;
        }
        if let Some(unverified) = &self.unverified {
            map.serialize_entry("unverified", unverified)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PairingOutcomeDevice {
    pub name: String,
    pub uuid: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdminError {
    NotRunning {
        message: String,
    },
    Timeout {
        message: String,
    },
    Transport {
        message: String,
    },
    TooLarge {
        message: String,
    },
    Malformed {
        message: String,
    },
    InvalidOperation {
        message: String,
    },
    Api {
        status: u16,
        code: String,
        message: String,
    },
    ApiOutcome {
        status: u16,
        code: String,
        message: String,
        outcome: Box<PairingOutcome>,
    },
}

impl AdminError {
    pub fn code(&self) -> &str {
        match self {
            AdminError::NotRunning { .. } => "daemon_stopped",
            AdminError::Timeout { .. } => "timeout",
            AdminError::Transport { .. } => "transport",
            AdminError::TooLarge { .. } => "too_large",
            AdminError::Malformed { .. } => "malformed",
            AdminError::InvalidOperation { .. } => "invalid_operation",
            AdminError::Api { code, .. } | AdminError::ApiOutcome { code, .. } => code,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            AdminError::NotRunning { message }
            | AdminError::Timeout { message }
            | AdminError::Transport { message }
            | AdminError::TooLarge { message }
            | AdminError::Malformed { message }
            | AdminError::InvalidOperation { message }
            | AdminError::Api { message, .. }
            | AdminError::ApiOutcome { message, .. } => message,
        }
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            AdminError::Api { status, .. } | AdminError::ApiOutcome { status, .. } => Some(*status),
            _ => None,
        }
    }
}

impl fmt::Display for AdminError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message())
    }
}

impl std::error::Error for AdminError {}

impl Serialize for AdminError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("code", self.code())?;
        map.serialize_entry("message", self.message())?;
        if let Some(status) = self.status() {
            map.serialize_entry("status", &status)?;
        }
        if let AdminError::ApiOutcome { outcome, .. } = self {
            outcome.write_entries(&mut map)?;
        }
        map.end()
    }
}
