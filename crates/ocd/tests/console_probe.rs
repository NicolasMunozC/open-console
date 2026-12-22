mod common;

use common::TestEnv;
use ocd::{add_console, load_config, OcdError, PortProbe, SkippedBlock};
use std::fs;

struct FakeProbe {
    busy: Vec<(u16, u16)>,
}

impl FakeProbe {
    fn free() -> Self {
        Self { busy: Vec::new() }
    }

    fn busy(pairs: &[(u16, u16)]) -> Self {
        Self {
            busy: pairs.to_vec(),
        }
    }
}

impl PortProbe for FakeProbe {
    fn first_busy_port(&self, base: u16) -> Result<Option<u16>, OcdError> {
        Ok(self
            .busy
            .iter()
            .find(|(candidate, _)| *candidate == base)
            .map(|(_, port)| *port))
    }
}

struct AlwaysBusy;

impl PortProbe for AlwaysBusy {
    fn first_busy_port(&self, base: u16) -> Result<Option<u16>, OcdError> {
        Ok(Some(base))
    }
}

#[test]
fn add_console_assigns_lowest_index_and_stores_port() {
    let env = TestEnv::new();
    let mut skipped: Vec<SkippedBlock> = Vec::new();
    let first = add_console(&env.config_path(), None, &FakeProbe::free(), |s| {
        skipped.push(s)
    })
    .expect("add first console");
    assert_eq!(first.index, 1);
    assert_eq!(first.port, 28989);
    assert_eq!(first.name, "Open Console 1");
    assert!(skipped.is_empty());

    let second = add_console(
        &env.config_path(),
        Some("Living room"),
        &FakeProbe::free(),
        |_| {},
    )
    .expect("add second console");
    assert_eq!(second.index, 2);
    assert_eq!(second.port, 29089);
    assert_eq!(second.name, "Living room");

    let config = load_config(&env.config_path()).expect("load config");
    assert_eq!(config.consoles, vec![first, second]);
}

#[test]
fn add_console_skips_busy_blocks_and_reports_index_and_port() {
    let env = TestEnv::new();
    let probe = FakeProbe::busy(&[(28989, 28994), (29089, 29090)]);
    let mut skipped = Vec::new();
    let console =
        add_console(&env.config_path(), None, &probe, |s| skipped.push(s)).expect("add console");
    assert_eq!(console.index, 3);
    assert_eq!(console.port, 29189);
    assert_eq!(console.name, "Open Console 3");
    assert_eq!(
        skipped,
        vec![
            SkippedBlock {
                index: 1,
                port: 28994
            },
            SkippedBlock {
                index: 2,
                port: 29090
            },
        ]
    );

    let config = load_config(&env.config_path()).expect("load config");
    assert_eq!(config.consoles, vec![console]);
}

#[test]
fn add_console_reuses_lowest_index_missing_from_config() {
    let env = TestEnv::new();
    fs::create_dir_all(env.config_dir()).unwrap();
    fs::write(
        env.config_path(),
        "[[consoles]]\nindex = 2\nname = \"TV\"\nport = 29089\n",
    )
    .unwrap();

    let console =
        add_console(&env.config_path(), None, &FakeProbe::free(), |_| {}).expect("add console");
    assert_eq!(console.index, 1);
    assert_eq!(console.port, 28989);
    assert_eq!(console.name, "Open Console 1");
}

#[test]
fn add_console_exhaustion_reports_all_busy_blocks_and_does_not_write_config() {
    let env = TestEnv::new();
    let mut skipped = Vec::new();
    let err = add_console(&env.config_path(), None, &AlwaysBusy, |s| skipped.push(s))
        .expect_err("must fail when every block is busy");
    assert_eq!(
        err,
        OcdError::Failure(
            "cannot create console: no free console index left (indexes 1..=8 are used or their port block is busy)"
                .to_string()
        )
    );
    assert_eq!(skipped.len(), 8);
    assert_eq!(
        skipped.first(),
        Some(&SkippedBlock {
            index: 1,
            port: 28989
        })
    );
    assert_eq!(
        skipped.last(),
        Some(&SkippedBlock {
            index: 8,
            port: 29689
        })
    );
    assert!(!env.config_path().exists());
}

#[test]
fn add_console_exhaustion_leaves_existing_config_byte_identical() {
    let env = TestEnv::new();
    let first = add_console(&env.config_path(), None, &FakeProbe::free(), |_| {})
        .expect("add first console");
    let before = fs::read(env.config_path()).unwrap();
    let mut skipped = Vec::new();
    let err = add_console(&env.config_path(), None, &AlwaysBusy, |s| skipped.push(s))
        .expect_err("must fail");
    assert_eq!(
        err,
        OcdError::Failure(
            "cannot create console: no free console index left (indexes 1..=8 are used or their port block is busy)"
                .to_string()
        )
    );
    assert_eq!(first.index, 1);
    assert_eq!(skipped.len(), 7);
    assert_eq!(
        skipped.first(),
        Some(&SkippedBlock {
            index: 2,
            port: 29089
        })
    );
    assert_eq!(fs::read(env.config_path()).unwrap(), before);
}

#[cfg(target_os = "linux")]
mod outbound {
    use std::net::Ipv4Addr;
    use std::os::fd::RawFd;

    const AF_INET: i32 = 2;
    const SOCK_STREAM: i32 = 1;

    #[repr(C)]
    struct SockAddrIn {
        sin_family: u16,
        sin_port: u16,
        sin_addr: u32,
        sin_zero: [u8; 8],
    }

    extern "C" {
        fn socket(domain: i32, ty: i32, protocol: i32) -> RawFd;
        fn bind(fd: RawFd, addr: *const SockAddrIn, len: u32) -> i32;
        fn connect(fd: RawFd, addr: *const SockAddrIn, len: u32) -> i32;
        fn close(fd: RawFd) -> i32;
    }

    fn addr(port: u16) -> SockAddrIn {
        SockAddrIn {
            sin_family: AF_INET as u16,
            sin_port: port.to_be(),
            sin_addr: u32::from(Ipv4Addr::LOCALHOST).to_be(),
            sin_zero: [0; 8],
        }
    }

    /// An outbound TCP connection whose local port is `local_port`.
    pub struct OutboundTcp {
        fd: RawFd,
    }

    impl OutboundTcp {
        pub fn connect_from(local_port: u16, remote_port: u16) -> Self {
            let fd = unsafe { socket(AF_INET, SOCK_STREAM, 0) };
            assert!(fd >= 0, "socket failed");
            let local = addr(local_port);
            let rc = unsafe { bind(fd, &local, std::mem::size_of::<SockAddrIn>() as u32) };
            assert_eq!(rc, 0, "bind to local port {local_port} failed");
            let remote = addr(remote_port);
            let rc = unsafe { connect(fd, &remote, std::mem::size_of::<SockAddrIn>() as u32) };
            assert_eq!(rc, 0, "connect to port {remote_port} failed");
            Self { fd }
        }
    }

    impl Drop for OutboundTcp {
        fn drop(&mut self) {
            unsafe {
                close(self.fd);
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn system_port_probe_ignores_outbound_tcp_but_detects_listeners_and_udp() {
    use ocd::{base_port, SystemPortProbe, MAX_CONSOLE_INDEX};
    use std::net::{TcpListener, UdpSocket};

    let probe = SystemPortProbe;
    let base = (1..=MAX_CONSOLE_INDEX)
        .rev()
        .filter_map(base_port)
        .find(|base| probe.first_busy_port(*base).expect("probe").is_none())
        .expect("a free console port block");

    let listener = TcpListener::bind("127.0.0.1:0").expect("ephemeral listener");
    let remote_port = listener.local_addr().expect("addr").port();
    let outbound = outbound::OutboundTcp::connect_from(base, remote_port);
    assert_eq!(
        probe.first_busy_port(base).expect("probe"),
        None,
        "an outbound TCP connection on port {base} must not mark the block busy"
    );
    drop(outbound);
    drop(listener);

    let base = (1..=MAX_CONSOLE_INDEX)
        .rev()
        .filter_map(base_port)
        .find(|base| probe.first_busy_port(*base).expect("probe").is_none())
        .expect("a free console port block");
    let tcp = TcpListener::bind(("127.0.0.1", base)).expect("bind TCP listener");
    assert_eq!(
        probe.first_busy_port(base).expect("probe"),
        Some(base),
        "a TCP listener must mark its port busy"
    );
    drop(tcp);

    let base = (1..=MAX_CONSOLE_INDEX)
        .rev()
        .filter_map(base_port)
        .find(|base| probe.first_busy_port(*base).expect("probe").is_none())
        .expect("a free console port block");
    let udp = UdpSocket::bind(("127.0.0.1", base)).expect("bind UDP socket");
    assert_eq!(
        probe.first_busy_port(base).expect("probe"),
        Some(base),
        "a bound UDP socket must mark its port busy"
    );
    drop(udp);
}

#[test]
fn console_pool_lives_below_the_default_ephemeral_range() {
    use ocd::{base_port, block_for_base, FIRST_BASE_PORT, MAX_CONSOLE_INDEX};
    assert_eq!(FIRST_BASE_PORT, 28989);
    assert_eq!(base_port(1), Some(28989));
    assert_eq!(base_port(8), Some(29689));
    assert_eq!(block_for_base(28989), Some((28984, 29010)));
    assert_eq!(block_for_base(29689), Some((29684, 29710)));
    for index in 1..=MAX_CONSOLE_INDEX {
        let base = base_port(index).unwrap();
        let (low, high) = block_for_base(base).unwrap();
        assert!(
            high < 32768,
            "console {index} block {low}..={high} reaches ephemeral range"
        );
    }
}
