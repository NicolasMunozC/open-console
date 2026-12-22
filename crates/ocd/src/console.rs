use crate::config::{Config, Console};
use crate::error::OcdError;
use crate::store::update_config;
#[cfg(not(target_os = "linux"))]
use std::io;
#[cfg(not(target_os = "linux"))]
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, UdpSocket};
use std::path::Path;

/// First console base port. The pool 28984..=29710 (8 consoles, blocks
/// base-5..=base+21) stays below the default Linux ephemeral range
/// (32768..=60999) so outbound sockets cannot take a console port (L33).
pub const FIRST_BASE_PORT: u32 = 28989;
pub const PORT_STEP: u32 = 100;
pub const BLOCK_LOW_OFFSET: u32 = 5;
pub const BLOCK_HIGH_OFFSET: u32 = 21;
pub const MAX_PORT: u32 = 65535;
/// Fixed pool of consoles and host input groups `oc-console-1..8` (L16).
pub const MAX_CONSOLES: u32 = 8;
/// Highest console index; the fixed console pool is 1..=8.
pub const MAX_CONSOLE_INDEX: u32 = MAX_CONSOLES;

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

const IP_LOCAL_PORT_RANGE_FILE: &str = "/proc/sys/net/ipv4/ip_local_port_range";

fn ip_local_port_range_path() -> std::path::PathBuf {
    crate::test_overrides::path("OCD_IP_LOCAL_PORT_RANGE_FILE")
        .unwrap_or_else(|| std::path::PathBuf::from(IP_LOCAL_PORT_RANGE_FILE))
}

fn parse_port_range(text: &str) -> Option<(u16, u16)> {
    let mut parts = text.split_whitespace();
    let low = parts.next()?.parse::<u16>().ok()?;
    let high = parts.next()?.parse::<u16>().ok()?;
    let _ = parts.next();
    if low <= high {
        Some((low, high))
    } else {
        None
    }
}

/// Read the host's `ip_local_port_range` (`low high`), or `None` if it is not
/// available. `OCD_IP_LOCAL_PORT_RANGE_FILE` overrides the proc path for tests.
pub fn read_ip_local_port_range() -> Option<(u16, u16)> {
    let text = std::fs::read_to_string(ip_local_port_range_path()).ok()?;
    parse_port_range(&text)
}

/// Note appended to busy-port errors when the host's ephemeral range overlaps
/// the console block `block_low..=block_high`.
pub fn ephemeral_range_note_for_block(block_low: u16, block_high: u16) -> Option<String> {
    let (low, high) = read_ip_local_port_range()?;
    if low > block_high || high < block_low {
        return None;
    }
    Some(format!(
        "; host ip_local_port_range {low}-{high} overlaps console port block {block_low}-{block_high}; add the block to net.ipv4.ip_local_reserved_ports (for example net.ipv4.ip_local_reserved_ports = {block_low}-{block_high}) so ephemeral sockets do not take it"
    ))
}

/// Fallback note when only the busy port is known.
pub fn ephemeral_range_note_for_port(port: u16) -> Option<String> {
    let (low, high) = read_ip_local_port_range()?;
    if port < low || port > high {
        return None;
    }
    Some(format!(
        "; host ip_local_port_range {low}-{high} includes port {port}; add the console port block to net.ipv4.ip_local_reserved_ports so ephemeral sockets do not take it"
    ))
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
        #[cfg(target_os = "linux")]
        {
            let busy = proc_ports::bound_ports().map_err(|err| {
                OcdError::failure(format!("cannot probe ports for base {base}: {err}"))
            })?;
            Ok((low..=high).find(|port| busy.contains(port)))
        }
        #[cfg(not(target_os = "linux"))]
        {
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
}

/// Translate the kernel socket tables: only listening TCP sockets and bound
/// UDP sockets count as busy. The console pool sits below the default Linux
/// ephemeral range; if the host configures a wider range, busy-port errors
/// mention it and recommend `ip_local_reserved_ports`.
#[cfg(target_os = "linux")]
mod proc_ports {
    use std::collections::BTreeSet;
    use std::fs;
    use std::io;

    pub fn bound_ports() -> io::Result<BTreeSet<u16>> {
        let mut ports = BTreeSet::new();
        for path in ["/proc/net/tcp", "/proc/net/tcp6"] {
            collect(path, &mut ports, |state| state.eq_ignore_ascii_case("0A"))?;
        }
        for path in ["/proc/net/udp", "/proc/net/udp6"] {
            collect(path, &mut ports, |_| true)?;
        }
        Ok(ports)
    }

    fn collect(
        path: &str,
        ports: &mut BTreeSet<u16>,
        include: impl Fn(&str) -> bool,
    ) -> io::Result<()> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(io::Error::new(err.kind(), format!("{path}: {err}"))),
        };
        for line in text.lines().skip(1) {
            let mut fields = line.split_whitespace();
            let _slot = fields.next();
            let local = fields.next().unwrap_or("");
            let _remote = fields.next();
            let state = fields.next().unwrap_or("");
            if !include(state) {
                continue;
            }
            let Some((_, port_hex)) = local.rsplit_once(':') else {
                continue;
            };
            if let Ok(port) = u16::from_str_radix(port_hex, 16) {
                ports.insert(port);
            }
        }
        Ok(())
    }
}

#[cfg(not(target_os = "linux"))]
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

#[cfg(not(target_os = "linux"))]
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

#[cfg(not(target_os = "linux"))]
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

#[cfg(not(target_os = "linux"))]
fn ipv6_unavailable(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::AddrNotAvailable | io::ErrorKind::Unsupported
    ) || matches!(err.raw_os_error(), Some(97 | 99))
}

/// Add a console to `config` at the lowest index not present whose whole
/// port block is free on the host. Busy blocks are reported through
/// `on_skip` and skipped. The port is stored at creation and never recalculated.
pub(crate) fn add_console_in_config<P, F>(
    config: &mut Config,
    name: Option<&str>,
    probe: &P,
    mut on_skip: F,
) -> Result<Console, OcdError>
where
    P: PortProbe + ?Sized,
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
}

/// Create a console at the lowest free index in the config file, using the
/// host port probe. The port is stored at creation and never recalculated.
pub fn add_console<P, F>(
    config_path: &Path,
    name: Option<&str>,
    probe: &P,
    on_skip: F,
) -> Result<Console, OcdError>
where
    P: PortProbe,
    F: FnMut(SkippedBlock),
{
    update_config(config_path, |config| {
        add_console_in_config(config, name, probe, on_skip)
    })
}

pub(crate) fn remove_console_from_config(
    config: &mut Config,
    index: u32,
) -> Result<Console, OcdError> {
    if index == 0 || index > MAX_CONSOLE_INDEX {
        return Err(OcdError::failure(format!("console {index} does not exist")));
    }
    let position = config
        .consoles
        .iter()
        .position(|console| console.index == index)
        .ok_or_else(|| OcdError::failure(format!("console {index} does not exist")))?;
    Ok(config.consoles.remove(position))
}

/// Remove console `index`. Other consoles keep their stored ports unchanged.
pub fn remove_console(config_path: &Path, index: u32) -> Result<Console, OcdError> {
    update_config(config_path, |config| {
        remove_console_from_config(config, index)
    })
}
