//! Local LAN subnet discovery from the kernel (`getifaddrs`) with a strict
//! filter: only physical, up, non-loopback, non-tunnel IPv4 interfaces, only
//! RFC1918 private networks, and only sane prefix lengths.

use std::ffi::CStr;
use std::fmt;
use std::net::Ipv4Addr;
use std::path::Path;

use crate::test_overrides;

pub const MIN_PREFIX_LEN: u8 = 16;
pub const MAX_PREFIX_LEN: u8 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Subnet {
    pub network: Ipv4Addr,
    pub prefix: u8,
}

impl fmt::Display for Subnet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.network, self.prefix)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanSubnet {
    pub subnet: Subnet,
    pub interface: Option<String>,
}

impl Subnet {
    pub fn from_addr_mask(addr: Ipv4Addr, mask: Ipv4Addr) -> Result<Self, String> {
        let mask_bits = u32::from(mask);
        if mask_bits == 0 {
            return Err("netmask 0.0.0.0 is not a usable LAN subnet".into());
        }
        let inverted = !mask_bits;
        if (inverted & inverted.wrapping_add(1)) != 0 {
            return Err(format!("non-contiguous netmask '{mask}'"));
        }
        let prefix = mask_bits.leading_ones() as u8;
        let network = Ipv4Addr::from(u32::from(addr) & mask_bits);
        Ok(Self { network, prefix })
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        let (addr_raw, prefix_raw) = raw
            .split_once('/')
            .ok_or_else(|| format!("invalid LAN subnet '{raw}': expected a.b.c.d/prefix"))?;
        let addr: Ipv4Addr = addr_raw
            .parse()
            .map_err(|_| format!("invalid LAN subnet '{raw}': invalid IPv4 address"))?;
        if prefix_raw.is_empty() || !prefix_raw.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("invalid LAN subnet '{raw}': invalid prefix length"));
        }
        let prefix: u8 = prefix_raw
            .parse()
            .map_err(|_| format!("invalid LAN subnet '{raw}': invalid prefix length"))?;
        if prefix > 32 {
            return Err(format!(
                "invalid LAN subnet '{raw}': prefix length exceeds 32"
            ));
        }
        let mask_bits = if prefix == 0 {
            0
        } else {
            u32::MAX << (32 - u32::from(prefix))
        };
        let mask = Ipv4Addr::from(mask_bits);
        Self::from_addr_mask(addr, mask)
            .map_err(|detail| format!("invalid LAN subnet '{raw}': {detail}"))
    }
}

pub fn is_private_ipv4(network: Ipv4Addr) -> bool {
    let n = u32::from(network);
    (n & 0xff00_0000) == 0x0a00_0000
        || (n & 0xfff0_0000) == 0xac10_0000
        || (n & 0xffff_0000) == 0xc0a8_0000
}

/// Refuse public networks, loopback/link-local/CGNAT, and absurdly wide or
/// narrow masks.
pub fn validate_lan_subnet(subnet: Subnet) -> Result<(), String> {
    if subnet.prefix < MIN_PREFIX_LEN {
        return Err(format!(
            "LAN subnet '{}' is too broad (prefix /{}; minimum /{})",
            subnet, subnet.prefix, MIN_PREFIX_LEN
        ));
    }
    if subnet.prefix > MAX_PREFIX_LEN {
        return Err(format!(
            "LAN subnet '{}' is too narrow (prefix /{}; maximum /{})",
            subnet, subnet.prefix, MAX_PREFIX_LEN
        ));
    }
    if !is_private_ipv4(subnet.network) {
        return Err(format!(
            "subnet '{}' is not a private LAN subnet (only RFC1918 10/8, 172.16/12 and 192.168/16 are allowed)",
            subnet
        ));
    }
    Ok(())
}

pub fn parse_and_validate_lan(raw: &str) -> Result<Subnet, String> {
    let subnet = Subnet::parse(raw)?;
    validate_lan_subnet(subnet)?;
    Ok(subnet)
}

fn excluded_interface_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let prefixes = [
        "lo",
        "docker",
        "podman",
        "br-",
        "veth",
        "cni",
        "flannel",
        "virbr",
        "lxc",
        "lxd",
        "vnet",
        "vmnet",
        "tun",
        "tap",
        "wg",
        "tailscale",
        "zt",
        "utun",
        "wireguard",
        "nebula",
        "kube",
        "cilium",
        "calico",
        "dummy",
        "ifb",
        "ppp",
        "sit",
        "gre",
        "ipip",
        "vxlan",
        "geneve",
        // USB tethering and modem interfaces. Heuristic by name: these are
        // the kernel/driver names used by Android/iPhone tethering and mobile
        // modems; a USB Ethernet LAN dongle usually uses enx*/eth*, not usb*.
        "usb",
        "rndis",
        "wwan",
        "wwp",
        "rmnet",
        "ccmni",
        "pdp",
        "bnep",
    ];
    prefixes.iter().any(|p| lower.starts_with(p))
}

fn valid_iface_name(name: &str) -> bool {
    !name.is_empty() && !name.bytes().any(|b| b == 0 || b == b'/')
}

fn member_names(sysfs_net_root: &Path, name: &str) -> Vec<String> {
    let dir = sysfs_net_root.join(name);
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(text) = file_name.to_str() else {
                continue;
            };
            if let Some(rest) = text.strip_prefix("lower_") {
                if valid_iface_name(rest) {
                    out.push(rest.to_string());
                }
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(dir.join("brif")) {
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(text) = file_name.to_str() else {
                continue;
            };
            if valid_iface_name(text) {
                out.push(text.to_string());
            }
        }
    }
    if let Ok(slaves) = std::fs::read_to_string(dir.join("bonding").join("slaves")) {
        for slave in slaves.split_whitespace() {
            if valid_iface_name(slave) {
                out.push(slave.to_string());
            }
        }
    }
    out
}

fn has_physical_member(
    sysfs_net_root: &Path,
    name: &str,
    visited: &mut Vec<String>,
    depth: u8,
) -> bool {
    if depth > 8 || visited.iter().any(|seen| seen == name) {
        return false;
    }
    visited.push(name.to_string());
    let dir = sysfs_net_root.join(name);
    if dir.join("device").exists() {
        return true;
    }
    for member in member_names(sysfs_net_root, name) {
        if member == name || excluded_interface_name(&member) {
            continue;
        }
        if has_physical_member(sysfs_net_root, &member, visited, depth + 1) {
            return true;
        }
    }
    false
}

/// A usable LAN interface is up, not loopback or point-to-point, not in the
/// container/tunnel denylist, and either backed directly by a physical device
/// in sysfs (`/sys/class/net/<if>/device`) or a bridge, bond or VLAN whose
/// members trace to a physical device. Pure container/VM bridges, veths,
/// tunnels and VPNs therefore stay excluded.
pub fn interface_is_candidate(
    name: &str,
    flags: u32,
    sysfs_net_root: &Path,
) -> Result<bool, String> {
    if name.is_empty() || name.bytes().any(|b| b == 0 || b == b'/') {
        return Err("invalid interface name from kernel".into());
    }
    let up = (flags & libc::IFF_UP as u32) != 0;
    let loopback = (flags & libc::IFF_LOOPBACK as u32) != 0;
    let point_to_point = (flags & libc::IFF_POINTOPOINT as u32) != 0;
    if !up || loopback || point_to_point {
        return Ok(false);
    }
    if excluded_interface_name(name) {
        return Ok(false);
    }
    let mut visited = Vec::new();
    Ok(has_physical_member(sysfs_net_root, name, &mut visited, 0))
}

struct IfaceV4 {
    name: String,
    addr: Ipv4Addr,
    mask: Ipv4Addr,
    flags: u32,
}

#[cfg(target_os = "linux")]
fn kernel_ipv4_interfaces() -> Result<Vec<IfaceV4>, String> {
    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    let rc = unsafe { libc::getifaddrs(&mut ifap) };
    if rc != 0 {
        return Err(format!(
            "getifaddrs failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    let mut out = Vec::new();
    let mut cur = ifap;
    while !cur.is_null() {
        let ifa = unsafe { &*cur };
        let name = if ifa.ifa_name.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(ifa.ifa_name) }
                .to_string_lossy()
                .into_owned()
        };
        if !ifa.ifa_addr.is_null() && !ifa.ifa_netmask.is_null() {
            let family = unsafe { (*ifa.ifa_addr).sa_family };
            if family == libc::AF_INET as u16 {
                let sin = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in) };
                let mask = unsafe { &*(ifa.ifa_netmask as *const libc::sockaddr_in) };
                let addr = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                let mask = Ipv4Addr::from(u32::from_be(mask.sin_addr.s_addr));
                out.push(IfaceV4 {
                    name,
                    addr,
                    mask,
                    flags: ifa.ifa_flags,
                });
            }
        }
        cur = unsafe { (*cur).ifa_next };
    }
    unsafe { libc::freeifaddrs(ifap) };
    Ok(out)
}

#[cfg(not(target_os = "linux"))]
fn kernel_ipv4_interfaces() -> Result<Vec<IfaceV4>, String> {
    Err("LAN subnet discovery requires Linux getifaddrs".into())
}

pub fn discover_lan_subnets() -> Result<Vec<LanSubnet>, String> {
    if let Some(raw) = test_overrides::var("OCF_TEST_SUBNETS") {
        let mut out = Vec::new();
        for part in raw.split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let subnet = parse_and_validate_lan(part)?;
            out.push(LanSubnet {
                subnet,
                interface: None,
            });
        }
        if out.is_empty() {
            return Err(
                "no private LAN IPv4 subnet found; connect a LAN interface or check its configuration"
                    .into(),
            );
        }
        out.sort_by_key(|a| a.subnet);
        out.dedup_by(|a, b| a.subnet == b.subnet);
        return Ok(out);
    }

    let sysfs = Path::new("/sys/class/net");
    let interfaces = kernel_ipv4_interfaces()?;
    let mut found: Vec<LanSubnet> = Vec::new();
    let mut rejected: Vec<String> = Vec::new();
    for iface in interfaces {
        match interface_is_candidate(&iface.name, iface.flags, sysfs) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(err) => return Err(err),
        }
        let subnet = match Subnet::from_addr_mask(iface.addr, iface.mask) {
            Ok(subnet) => subnet,
            Err(detail) => {
                rejected.push(format!("interface '{}': {detail}", iface.name));
                continue;
            }
        };
        match validate_lan_subnet(subnet) {
            Ok(()) => found.push(LanSubnet {
                subnet,
                interface: Some(iface.name),
            }),
            Err(err) => rejected.push(format!("interface '{}': {err}", iface.name)),
        }
    }
    found.sort_by_key(|a| a.subnet);
    found.dedup_by(|a, b| a.subnet == b.subnet);
    if found.is_empty() {
        if rejected.is_empty() {
            return Err(
                "no private LAN IPv4 subnet found; connect a physical LAN interface or check its configuration"
                    .into(),
            );
        }
        return Err(format!(
            "no usable private LAN IPv4 subnet found: {}",
            rejected.join("; ")
        ));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_validates_private_subnets() {
        let s = parse_and_validate_lan("192.168.1.7/24").unwrap();
        assert_eq!(s.to_string(), "192.168.1.0/24");
        assert_eq!(parse_and_validate_lan("10.0.0.0/16").unwrap().prefix, 16);
        assert_eq!(parse_and_validate_lan("172.16.5.0/24").unwrap().prefix, 24);
        for bad in [
            "8.8.8.0/24",
            "100.64.0.0/16",
            "169.254.1.0/24",
            "127.0.0.0/24",
            "10.0.0.0/8",
            "192.168.1.0/31",
            "192.168.1.0/32",
            "192.168.1.0",
            "not-a-subnet",
            "192.168.1.0/33",
        ] {
            assert!(parse_and_validate_lan(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn interface_filter_rejects_virtual_and_tunnel_names() {
        let sysfs = Path::new("/nonexistent-sysfs");
        let up = libc::IFF_UP as u32;
        assert!(!interface_is_candidate("lo", up | libc::IFF_LOOPBACK as u32, sysfs).unwrap());
        assert!(!interface_is_candidate("eth0", 0, sysfs).unwrap());
        assert!(!interface_is_candidate("eth0", up | libc::IFF_POINTOPOINT as u32, sysfs).unwrap());
        for name in [
            "docker0",
            "podman0",
            "veth123",
            "br-abc",
            "tailscale0",
            "wg0",
            "tun0",
            "tap0",
            "virbr0",
        ] {
            assert!(!interface_is_candidate(name, up, sysfs).unwrap(), "{name}");
        }
        // A physical interface requires /sys/class/net/<if>/device to exist.
        for name in ["usb0", "rndis0", "wwan0", "bnep0", "rmnet_data0"] {
            assert!(!interface_is_candidate(name, up, sysfs).unwrap(), "{name}");
        }
        // A physical interface requires /sys/class/net/<if>/device to exist.
        let temp = std::env::temp_dir().join(format!("ocf-net-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(temp.join("eth0")).unwrap();
        assert!(!interface_is_candidate("eth0", up, &temp).unwrap());
        std::fs::create_dir_all(temp.join("eth0/device")).unwrap();
        assert!(interface_is_candidate("eth0", up, &temp).unwrap());
        // Bridge, bond and VLAN with a physical member are LAN candidates.
        std::fs::create_dir_all(temp.join("br0/brif")).unwrap();
        assert!(!interface_is_candidate("br0", up, &temp).unwrap());
        std::fs::create_dir_all(temp.join("br0/brif/eth0")).unwrap();
        assert!(interface_is_candidate("br0", up, &temp).unwrap());
        std::fs::create_dir_all(temp.join("bond0/lower_eth0")).unwrap();
        assert!(interface_is_candidate("bond0", up, &temp).unwrap());
        std::fs::create_dir_all(temp.join("bond1/bonding")).unwrap();
        std::fs::write(temp.join("bond1/bonding/slaves"), "eth0\n").unwrap();
        assert!(interface_is_candidate("bond1", up, &temp).unwrap());
        std::fs::create_dir_all(temp.join("eth0.20/lower_eth0")).unwrap();
        assert!(interface_is_candidate("eth0.20", up, &temp).unwrap());
        // Pure container/VM bridges with only veth members stay excluded.
        std::fs::create_dir_all(temp.join("br2/brif")).unwrap();
        std::fs::create_dir_all(temp.join("br2/brif/veth12")).unwrap();
        assert!(!interface_is_candidate("br2", up, &temp).unwrap());
        // A bond with no physical member stays excluded.
        std::fs::create_dir_all(temp.join("bond2")).unwrap();
        assert!(!interface_is_candidate("bond2", up, &temp).unwrap());
        let _ = std::fs::remove_dir_all(&temp);
    }
}
