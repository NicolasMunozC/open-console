use std::fmt;

/// Same console pool and port scheme as `ocd` (crates/ocd/src/console.rs and
/// the publish_ports table in crates/ocd/src/runtime.rs). Pinned by a test.
pub const FIRST_BASE_PORT: u32 = 28989;
pub const PORT_STEP: u32 = 100;
pub const MAX_CONSOLE_INDEX: u32 = 8;
pub const BLOCK_LOW_OFFSET: u32 = 5;
pub const BLOCK_HIGH_OFFSET: u32 = 21;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Proto {
    Tcp,
    Udp,
}

impl Proto {
    pub fn as_str(self) -> &'static str {
        match self {
            Proto::Tcp => "tcp",
            Proto::Udp => "udp",
        }
    }
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "tcp" => Some(Proto::Tcp),
            "udp" => Some(Proto::Udp),
            _ => None,
        }
    }
}

impl fmt::Display for Proto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PortRule {
    pub port: u16,
    pub proto: Proto,
}

/// Exact set of ports `ocd` publishes for one console. The Sunshine web UI
/// (`base+1`) is intentionally absent: it is published on loopback only.
pub fn published_ports(console: u32) -> Option<[PortRule; 7]> {
    let base = u32::from(base_port(console)?);
    let ports = [
        (base - 5, Proto::Tcp),
        (base, Proto::Tcp),
        (base + 21, Proto::Tcp),
        (base + 9, Proto::Udp),
        (base + 10, Proto::Udp),
        (base + 11, Proto::Udp),
        (base + 13, Proto::Udp),
    ];
    let mut out = [PortRule {
        port: 0,
        proto: Proto::Tcp,
    }; 7];
    for (i, (port, proto)) in ports.into_iter().enumerate() {
        out[i] = PortRule {
            port: u16::try_from(port).ok()?,
            proto,
        };
    }
    Some(out)
}

pub fn base_port(console: u32) -> Option<u16> {
    if console == 0 || console > MAX_CONSOLE_INDEX {
        return None;
    }
    let base = FIRST_BASE_PORT + PORT_STEP * (console - 1);
    if base < BLOCK_LOW_OFFSET + 1 || base + BLOCK_HIGH_OFFSET > u16::MAX as u32 {
        return None;
    }
    Some(base as u16)
}

pub fn tag(console: u32) -> String {
    format!("open-console console {console}")
}

/// Strict decimal console number in 1..=8: no signs, whitespace, hex,
/// punctuation or leading zeros, so the caller cannot smuggle anything else
/// into a rule tag or argument vector.
pub fn parse_console(raw: &str) -> Result<u32, String> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) || raw.starts_with('0') {
        return Err(format!(
            "invalid console number '{raw}': expected a decimal number 1..={MAX_CONSOLE_INDEX}"
        ));
    }
    if raw.len() > 1 {
        // Avoid overflow on absurdly long digit strings while keeping the
        // error about the valid range.
        if raw.len() > 2 {
            return Err(format!(
                "console number '{raw}' is out of range (1..={MAX_CONSOLE_INDEX})"
            ));
        }
    }
    let n: u32 = raw
        .parse()
        .map_err(|_| format!("invalid console number '{raw}'"))?;
    if n == 0 || n > MAX_CONSOLE_INDEX {
        return Err(format!(
            "console number '{raw}' is out of range (1..={MAX_CONSOLE_INDEX})"
        ));
    }
    Ok(n)
}
