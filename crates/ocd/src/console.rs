use crate::config::Console;
use crate::error::OcdError;
use crate::store::update_config;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, UdpSocket};
use std::path::Path;

pub const FIRST_BASE_PORT: u32 = 49289;
pub const PORT_STEP: u32 = 100;
pub const BLOCK_LOW_OFFSET: u32 = 5;
pub const BLOCK_HIGH_OFFSET: u32 = 21;
pub const MAX_PORT: u32 = 65535;
/// Highest console index whose block (`base+21`) still fits in 65535.
pub const MAX_CONSOLE_INDEX: u32 = (MAX_PORT - BLOCK_HIGH_OFFSET - FIRST_BASE_PORT) / PORT_STEP + 1;

/// Base Sunshine port for console `index` (1-based). `None` past the limit.
pub fn base_port(index: u32) -> Option<u16> {
    if index == 0 || index > MAX_CONSOLE_INDEX {
        return None;
    }
    Some((FIRST_BASE_PORT + PORT_STEP * (index - 1)) as u16)
}

/// Inclusive port block for a console base: `base-5..=base+21`.
pub fn block_for_base(base: u16) -> Option<(u16, u16)> {
    let base = u32::from(base);
    if base < BLOCK_LOW_OFFSET + 1 || base + BLOCK_HIGH_OFFSET > MAX_PORT {
        return None;
    }
    Some((
        (base - BLOCK_LOW_OFFSET) as u16,
        (base + BLOCK_HIGH_OFFSET) as u16,
    ))
}

pub fn port_block_fits(base: u16) -> bool {
    block_for_base(base).is_some()
}

/// A console block skipped at creation because a host port was busy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedBlock {
    pub index: u32,
    pub port: u16,
}

/// Host port probe for a console block. Injectable so tests can be
/// deterministic regardless of ports in use on the host.
pub trait PortProbe {
    /// Returns the first busy port in the block around `base`, or `None` if
    /// the whole block (base-5..=base+21, TCP and UDP, IPv4 and IPv6 where
    /// available) is free.
    fn first_busy_port(&self, base: u16) -> Result<Option<u16>, OcdError>;
}

/// Probe the real host by trying to bind each port and protocol.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemPortProbe;

impl PortProbe for SystemPortProbe {
    fn first_busy_port(&self, base: u16) -> Result<Option<u16>, OcdError> {
        let (low, high) = block_for_base(base).ok_or_else(|| {
            OcdError::failure(format!(
                "port block for base {base} does not fit in ports 1..=65535"
            ))
        })?;
        for port in low..=high {
            if system_port_busy(port)
                .map_err(|err| OcdError::failure(format!("cannot probe port {port}: {err}")))?
            {
                return Ok(Some(port));
            }
        }
        Ok(None)
    }
}

fn system_port_busy(port: u16) -> io::Result<bool> {
    let v4 = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port);
    if try_tcp(v4, false)? {
        return Ok(true);
    }
    if try_udp(v4, false)? {
        return Ok(true);
    }
    let v6 = SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), port);
    if try_tcp(v6, true)? {
        return Ok(true);
    }
    if try_udp(v6, true)? {
        return Ok(true);
    }
    Ok(false)
}

fn try_tcp(addr: SocketAddr, ipv6: bool) -> io::Result<bool> {
    match TcpListener::bind(addr) {
        Ok(listener) => {
            drop(listener);
            Ok(false)
        }
        Err(err) if err.kind() == io::ErrorKind::AddrInUse => Ok(true),
        Err(err) if ipv6 && ipv6_unavailable(&err) => Ok(false),
        Err(err) => Err(err),
    }
}

fn try_udp(addr: SocketAddr, ipv6: bool) -> io::Result<bool> {
    match UdpSocket::bind(addr) {
        Ok(socket) => {
            drop(socket);
            Ok(false)
        }
        Err(err) if err.kind() == io::ErrorKind::AddrInUse => Ok(true),
        Err(err) if ipv6 && ipv6_unavailable(&err) => Ok(false),
        Err(err) => Err(err),
    }
}

fn ipv6_unavailable(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::AddrNotAvailable | io::ErrorKind::Unsupported
    ) || matches!(err.raw_os_error(), Some(97 | 99))
}

/// Create a console at the lowest index not present in the config whose whole
/// port block is free on the host. Busy blocks are reported through `on_skip`
/// and skipped. The port is stored at creation and never recalculated.
pub fn add_console<P, F>(
    config_path: &Path,
    name: Option<&str>,
    probe: &P,
    mut on_skip: F,
) -> Result<Console, OcdError>
where
    P: PortProbe,
    F: FnMut(SkippedBlock),
{
    if let Some(name) = name {
        if name.trim().is_empty() {
            return Err(OcdError::failure("console name must not be empty"));
        }
        if name.chars().any(char::is_control) {
            return Err(OcdError::failure(
                "console name must not contain control characters",
            ));
        }
    }

    update_config(config_path, |config| {
        for index in 1..=MAX_CONSOLE_INDEX {
            if config.consoles.iter().any(|console| console.index == index) {
                continue;
            }
            let base = base_port(index).expect("index is within the console limit");
            match probe.first_busy_port(base)? {
                Some(port) => on_skip(SkippedBlock { index, port }),
                None => {
                    let console = Console {
                        index,
                        name: name
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("Open Console {index}")),
                        port: base,
                    };
                    config.consoles.push(console.clone());
                    return Ok(console);
                }
            }
        }
        Err(OcdError::failure(format!(
            "cannot create console: no free console index left (indexes 1..={MAX_CONSOLE_INDEX} are used or their port block is busy)"
        )))
    })
}

/// Remove console `index`. Other consoles keep their stored ports unchanged.
pub fn remove_console(config_path: &Path, index: u32) -> Result<Console, OcdError> {
    if index == 0 || index > MAX_CONSOLE_INDEX {
        return Err(OcdError::failure(format!("console {index} does not exist")));
    }
    update_config(config_path, |config| {
        let position = config
            .consoles
            .iter()
            .position(|console| console.index == index)
            .ok_or_else(|| OcdError::failure(format!("console {index} does not exist")))?;
        Ok(config.consoles.remove(position))
    })
}
