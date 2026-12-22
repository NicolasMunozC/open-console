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
    assert_eq!(first.port, 49289);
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
    assert_eq!(second.port, 49389);
    assert_eq!(second.name, "Living room");

    let config = load_config(&env.config_path()).expect("load config");
    assert_eq!(config.consoles, vec![first, second]);
}

#[test]
fn add_console_skips_busy_blocks_and_reports_index_and_port() {
    let env = TestEnv::new();
    let probe = FakeProbe::busy(&[(49289, 49294), (49389, 49390)]);
    let mut skipped = Vec::new();
    let console =
        add_console(&env.config_path(), None, &probe, |s| skipped.push(s)).expect("add console");
    assert_eq!(console.index, 3);
    assert_eq!(console.port, 49489);
    assert_eq!(console.name, "Open Console 3");
    assert_eq!(
        skipped,
        vec![
            SkippedBlock {
                index: 1,
                port: 49294
            },
            SkippedBlock {
                index: 2,
                port: 49390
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
        "[[consoles]]\nindex = 2\nname = \"TV\"\nport = 49389\n",
    )
    .unwrap();

    let console =
        add_console(&env.config_path(), None, &FakeProbe::free(), |_| {}).expect("add console");
    assert_eq!(console.index, 1);
    assert_eq!(console.port, 49289);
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
            "cannot create console: no free console index left (indexes 1..=163 are used or their port block is busy)"
                .to_string()
        )
    );
    assert_eq!(skipped.len(), 163);
    assert_eq!(
        skipped.first(),
        Some(&SkippedBlock {
            index: 1,
            port: 49289
        })
    );
    assert_eq!(
        skipped.last(),
        Some(&SkippedBlock {
            index: 163,
            port: 65489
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
            "cannot create console: no free console index left (indexes 1..=163 are used or their port block is busy)"
                .to_string()
        )
    );
    assert_eq!(first.index, 1);
    assert_eq!(skipped.len(), 162);
    assert_eq!(
        skipped.first(),
        Some(&SkippedBlock {
            index: 2,
            port: 49389
        })
    );
    assert_eq!(fs::read(env.config_path()).unwrap(), before);
}
