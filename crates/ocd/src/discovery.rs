//! Host-side LAN announcement of running consoles through Avahi's D-Bus API.
//!
//! Nothing is announced from inside a slot: `ocd` owns one D-Bus connection
//! and one Avahi entry group per running console, so a slot can publish
//! nothing, a dead `ocd` loses its announcements when the bus connection
//! closes, and Avahi or the system bus being absent never blocks a console.
#![allow(clippy::too_many_arguments)]

use crate::orchestrator::Orchestrator;
use crate::test_overrides;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CStr;
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch, Notify};
use tokio::task::JoinHandle;

pub const SERVICE_TYPE: &str = "_nvstream._tcp";
const AVAHI_SERVICE: &str = "org.freedesktop.Avahi";
const AVAHI_PROTO_INET: i32 = 0;
const AVAHI_PUBLISH_FLAGS: u32 = 0;
const AVAHI_SERVER_RUNNING: i32 = 2;
const AVAHI_ENTRY_GROUP_REGISTERING: i32 = 1;
const AVAHI_ENTRY_GROUP_ESTABLISHED: i32 = 2;
const AVAHI_ENTRY_GROUP_COLLISION: i32 = 3;
const AVAHI_ENTRY_GROUP_FAILURE: i32 = 4;
const MAX_NAME_COLLISIONS: u32 = 8;
const EVENT_QUEUE_CAPACITY: usize = 64;

#[zbus::proxy(
    interface = "org.freedesktop.Avahi.Server",
    default_service = "org.freedesktop.Avahi",
    default_path = "/"
)]
trait AvahiServer {
    fn entry_group_new(&self) -> zbus::Result<zbus::zvariant::OwnedObjectPath>;
    fn get_state(&self) -> zbus::Result<i32>;
    fn get_alternative_service_name(&self, name: &str) -> zbus::Result<String>;
}

#[zbus::proxy(
    interface = "org.freedesktop.Avahi.EntryGroup",
    default_service = "org.freedesktop.Avahi",
    default_path = "/"
)]
trait AvahiEntryGroup {
    fn add_service(
        &self,
        interface: i32,
        protocol: i32,
        flags: u32,
        name: &str,
        kind: &str,
        domain: &str,
        host: &str,
        port: u16,
        txt: Vec<Vec<u8>>,
    ) -> zbus::Result<()>;
    fn commit(&self) -> zbus::Result<()>;
    fn reset(&self) -> zbus::Result<()>;
    fn free(&self) -> zbus::Result<()>;

    #[zbus(signal)]
    fn state_changed(&self, state: i32, error: &str) -> zbus::Result<()>;
}

/// Public diagnostic snapshot exposed through `GET /status` and `ocd status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoverySnapshot {
    pub enabled: bool,
    pub state: String,
    pub reason: Option<String>,
    pub consoles: Vec<ConsoleDiscovery>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleDiscovery {
    pub console: u32,
    pub name: String,
    pub port: u16,
    pub announced_name: Option<String>,
    pub state: String,
    pub reason: Option<String>,
}

impl Default for DiscoverySnapshot {
    fn default() -> Self {
        Self {
            enabled: true,
            state: "idle".to_string(),
            reason: Some("no running consoles".to_string()),
            consoles: Vec::new(),
        }
    }
}

impl DiscoverySnapshot {
    pub fn to_json(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "state": self.state,
            "reason": self.reason,
            "consoles": self.consoles.iter().map(|entry| json!({
                "console": entry.console,
                "name": entry.name,
                "port": entry.port,
                "state": entry.state,
                "announced_name": entry.announced_name,
                "reason": entry.reason,
            })).collect::<Vec<_>>(),
        })
    }
}

pub struct Discovery {
    snapshot: Mutex<DiscoverySnapshot>,
    wake: Notify,
}

impl Discovery {
    pub fn new() -> Self {
        Self {
            snapshot: Mutex::new(DiscoverySnapshot::default()),
            wake: Notify::new(),
        }
    }

    pub fn notify(&self) {
        self.wake.notify_one();
    }

    pub fn snapshot(&self) -> DiscoverySnapshot {
        self.snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn status_json(&self) -> Value {
        self.snapshot().to_json()
    }

    fn set_snapshot(&self, snapshot: DiscoverySnapshot) {
        let mut current = self
            .snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *current != snapshot {
            *current = snapshot;
        }
    }
}

fn env_duration(name: &str, default_ms: u64, minimum_ms: u64) -> Duration {
    let ms = crate::test_overrides::var(name)
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value >= minimum_ms)
        .unwrap_or(default_ms);
    Duration::from_millis(ms)
}

fn tick_interval() -> Duration {
    env_duration("OCD_DISCOVERY_TICK_MS", 5000, 10)
}

fn initial_backoff() -> Duration {
    env_duration("OCD_DISCOVERY_BACKOFF_MS", 250, 10)
}

fn max_backoff(initial: Duration) -> Duration {
    initial.max(Duration::from_secs(30))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    console: u32,
    name: String,
    port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GroupSignature {
    raw_name: String,
    port: u16,
    interfaces: Vec<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GroupPhase {
    Announcing,
    Announced,
}

impl GroupPhase {
    fn label(self) -> &'static str {
        match self {
            Self::Announcing => "announcing",
            Self::Announced => "announced",
        }
    }
}

struct PublishedGroup {
    group_path: zbus::zvariant::OwnedObjectPath,
    effective_name: String,
    announced_name: Option<String>,
    port: u16,
    interface_indices: Vec<i32>,
    signature: GroupSignature,
    phase: GroupPhase,
    reason: Option<String>,
    attempts: u32,
    watcher: JoinHandle<()>,
}

impl Drop for PublishedGroup {
    fn drop(&mut self) {
        self.watcher.abort();
    }
}

impl PublishedGroup {
    async fn withdraw(&mut self, conn: &zbus::Connection) -> bool {
        self.watcher.abort();
        match entry_group_proxy(conn, self.group_path.as_str()).await {
            Ok(proxy) => bounded("Avahi Free", proxy.free()).await.is_ok(),
            Err(_) => false,
        }
    }
}

struct Bus {
    session_id: u64,
    conn: zbus::Connection,
    watchers: Vec<JoinHandle<()>>,
    avahi_present: bool,
    avahi_reason: Option<String>,
    interfaces: Vec<LanInterface>,
    groups: BTreeMap<u32, PublishedGroup>,
}

impl Drop for Bus {
    fn drop(&mut self) {
        for watcher in &self.watchers {
            watcher.abort();
        }
    }
}

impl Bus {
    async fn withdraw_groups(&mut self) -> bool {
        let mut all_freed = true;
        for (_, mut group) in std::mem::take(&mut self.groups) {
            if !group.withdraw(&self.conn).await {
                all_freed = false;
            }
        }
        all_freed
    }

    async fn withdraw_console(&mut self, console: u32) -> bool {
        match self.groups.remove(&console) {
            Some(mut group) => group.withdraw(&self.conn).await,
            None => true,
        }
    }

    async fn withdraw_all(&mut self) -> bool {
        let all_freed = self.withdraw_groups().await;
        for watcher in self.watchers.drain(..) {
            watcher.abort();
        }
        all_freed
    }
}

fn close_bus(bus: &mut Option<Bus>) {
    if let Some(mut active) = bus.take() {
        for watcher in active.watchers.drain(..) {
            watcher.abort();
        }
        active.groups.clear();
    }
}

enum Event {
    BusClosed {
        session: u64,
    },
    AvahiOwner {
        session: u64,
        present: bool,
    },
    GroupState {
        session: u64,
        console: u32,
        path: String,
        state: i32,
        error: String,
    },
}

fn dbus_timeout() -> Duration {
    env_duration("OCD_DISCOVERY_DBUS_TIMEOUT_MS", 3000, 10)
}

#[derive(Debug)]
enum CallError {
    Timeout { what: &'static str, after: Duration },
    Zbus(zbus::Error),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout { what, after } => {
                write!(f, "{what} timed out after {} ms", after.as_millis())
            }
            Self::Zbus(err) => write!(f, "{err}"),
        }
    }
}

impl CallError {
    fn is_collision(&self) -> bool {
        match self {
            Self::Zbus(err) => is_collision_error(err),
            Self::Timeout { .. } => false,
        }
    }

    fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout { .. })
    }
}

fn is_collision_error(err: &zbus::Error) -> bool {
    match err {
        zbus::Error::MethodError(name, detail, _) => {
            let name = name.as_str();
            name == "org.freedesktop.Avahi.CollisionError"
                || name.ends_with(".CollisionError")
                || detail
                    .as_deref()
                    .is_some_and(|text| text.to_ascii_lowercase().contains("collision"))
        }
        _ => err.to_string().to_ascii_lowercase().contains("collision"),
    }
}

async fn bounded<T, Fut>(what: &'static str, fut: Fut) -> Result<T, CallError>
where
    Fut: std::future::Future<Output = zbus::Result<T>>,
{
    let limit = dbus_timeout();
    match tokio::time::timeout(limit, fut).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(CallError::Zbus(err)),
        Err(_) => Err(CallError::Timeout { what, after: limit }),
    }
}

async fn server_proxy(conn: &zbus::Connection) -> Result<AvahiServerProxy<'_>, CallError> {
    bounded("Avahi server proxy", AvahiServerProxy::new(conn)).await
}

async fn entry_group_proxy<'a>(
    conn: &'a zbus::Connection,
    path: &'a str,
) -> Result<AvahiEntryGroupProxy<'a>, CallError> {
    let builder = AvahiEntryGroupProxy::builder(conn)
        .path(path)
        .map_err(CallError::Zbus)?;
    bounded("Avahi EntryGroup proxy", builder.build()).await
}

fn discovery_bus_builder() -> Result<zbus::connection::Builder<'static>, String> {
    if let Some(address) = test_overrides::nonempty("OCD_TEST_AVAHI_BUS_ADDRESS") {
        let parsed: zbus::Address = address
            .parse()
            .map_err(|err| format!("invalid discovery bus address: {err}"))?;
        zbus::connection::Builder::address(parsed)
            .map_err(|err| format!("cannot connect to system D-Bus: {err}"))
    } else {
        zbus::connection::Builder::system()
            .map_err(|err| format!("cannot connect to system D-Bus: {err}"))
    }
}

/// Check Avahi on the system bus (or the debug test bus) for `ocd doctor`.
pub(crate) async fn check_avahi_on_system_bus() -> Result<(), String> {
    let builder = discovery_bus_builder()
        .map_err(|err| format!("Avahi is not available on the system bus: {err}"))?;
    let conn = match tokio::time::timeout(dbus_timeout(), builder.build()).await {
        Ok(Ok(conn)) => conn,
        Ok(Err(err)) => return Err(format!("Avahi is not available on the system bus: {err}")),
        Err(_) => {
            return Err(format!(
                "Avahi is not available on the system bus: timed out after {} ms",
                dbus_timeout().as_millis()
            ))
        }
    };
    check_avahi(&conn).await
}

/// Number of usable LAN interfaces for `ocd doctor`.
pub(crate) fn lan_interface_count() -> usize {
    lan_interfaces().len()
}

async fn connect_bus(
    session_id: u64,
    tx: mpsc::Sender<Event>,
) -> Result<(zbus::Connection, Vec<JoinHandle<()>>), String> {
    let builder = discovery_bus_builder()?;
    let conn = match tokio::time::timeout(dbus_timeout(), builder.build()).await {
        Ok(Ok(conn)) => conn,
        Ok(Err(err)) => return Err(format!("cannot connect to system D-Bus: {err}")),
        Err(_) => {
            return Err(format!(
                "cannot connect to system D-Bus: timed out after {} ms",
                dbus_timeout().as_millis()
            ))
        }
    };

    let mut watchers = Vec::new();
    let closed_conn = conn.clone();
    let closed_tx = tx.clone();
    watchers.push(tokio::spawn(async move {
        closed_conn.closed().await;
        let _ = closed_tx
            .send(Event::BusClosed {
                session: session_id,
            })
            .await;
    }));

    let owner_conn = conn.clone();
    let owner_tx = tx;
    watchers.push(tokio::spawn(async move {
        let Ok(Ok(proxy)) =
            tokio::time::timeout(dbus_timeout(), zbus::fdo::DBusProxy::new(&owner_conn)).await
        else {
            return;
        };
        let Ok(Ok(mut stream)) = tokio::time::timeout(
            dbus_timeout(),
            proxy.receive_name_owner_changed_with_args(&[(0, AVAHI_SERVICE)]),
        )
        .await
        else {
            return;
        };
        while let Some(signal) = stream.next().await {
            let Ok(args) = signal.args() else {
                continue;
            };
            let present = args.new_owner().as_ref().is_some();
            if owner_tx
                .send(Event::AvahiOwner {
                    session: session_id,
                    present,
                })
                .await
                .is_err()
            {
                break;
            }
        }
    }));
    Ok((conn, watchers))
}

async fn check_avahi(conn: &zbus::Connection) -> Result<(), String> {
    let server = server_proxy(conn)
        .await
        .map_err(|err| format!("Avahi is not available on the system bus: {err}"))?;
    let state = bounded("Avahi GetState", server.get_state())
        .await
        .map_err(|err| format!("Avahi is not available on the system bus: {err}"))?;
    if state != AVAHI_SERVER_RUNNING {
        return Err("Avahi is not running on the system bus".to_string());
    }
    Ok(())
}

async fn add_service_call(
    proxy: &AvahiEntryGroupProxy<'_>,
    interface: i32,
    name: &str,
    port: u16,
) -> zbus::Result<()> {
    proxy
        .add_service(
            interface,
            AVAHI_PROTO_INET,
            AVAHI_PUBLISH_FLAGS,
            name,
            SERVICE_TYPE,
            "",
            "",
            port,
            Vec::new(),
        )
        .await
}

async fn configure_group(
    proxy: &AvahiEntryGroupProxy<'_>,
    interface_indices: &[i32],
    name: &str,
    port: u16,
) -> Result<(), CallError> {
    for interface in interface_indices {
        bounded(
            "Avahi AddService",
            add_service_call(proxy, *interface, name, port),
        )
        .await?;
    }
    bounded("Avahi Commit", proxy.commit()).await?;
    Ok(())
}

struct CreateGroupError {
    message: String,
    reset_bus: bool,
}

impl CreateGroupError {
    fn new(message: String, reset_bus: bool) -> Self {
        Self { message, reset_bus }
    }
}

async fn create_group(
    conn: &zbus::Connection,
    session_id: u64,
    console: u32,
    target: &Target,
    interfaces: &[LanInterface],
    tx: &mpsc::Sender<Event>,
) -> Result<PublishedGroup, CreateGroupError> {
    let server = server_proxy(conn).await.map_err(|err| {
        CreateGroupError::new(
            format!("Avahi is not available on the system bus: {err}"),
            false,
        )
    })?;
    let path = bounded("Avahi EntryGroupNew", server.entry_group_new())
        .await
        .map_err(|err| {
            CreateGroupError::new(
                format!("Avahi EntryGroupNew failed: {err}"),
                err.is_timeout(),
            )
        })?;
    let proxy = match entry_group_proxy(conn, path.as_str()).await {
        Ok(proxy) => proxy,
        Err(err) => {
            return Err(CreateGroupError::new(
                format!("Avahi EntryGroup proxy failed: {err}"),
                true,
            ))
        }
    };
    let mut signals = match bounded(
        "Avahi StateChanged subscription",
        proxy.receive_state_changed(),
    )
    .await
    {
        Ok(signals) => signals,
        Err(err) => {
            let freed = bounded("Avahi Free", proxy.free()).await.is_ok();
            return Err(CreateGroupError::new(
                format!("Avahi StateChanged subscription failed: {err}"),
                !freed,
            ));
        }
    };
    let path_text = path.as_str().to_string();
    let event_tx = tx.clone();
    let watcher = tokio::spawn(async move {
        while let Some(signal) = signals.next().await {
            let Ok(args) = signal.args() else {
                continue;
            };
            let state = *args.state();
            let error = args.error().to_string();
            if event_tx
                .send(Event::GroupState {
                    session: session_id,
                    console,
                    path: path_text.clone(),
                    state,
                    error,
                })
                .await
                .is_err()
            {
                break;
            }
        }
    });
    let mut effective_name = service_name(&target.name, console);
    let interface_indices: Vec<i32> = interfaces.iter().map(|iface| iface.index).collect();
    let mut collisions = 0u32;
    loop {
        match configure_group(&proxy, &interface_indices, &effective_name, target.port).await {
            Ok(()) => {
                return Ok(PublishedGroup {
                    group_path: path,
                    effective_name,
                    announced_name: None,
                    port: target.port,
                    interface_indices,
                    signature: GroupSignature {
                        raw_name: target.name.clone(),
                        port: target.port,
                        interfaces: interfaces.iter().map(|iface| iface.index).collect(),
                    },
                    phase: GroupPhase::Announcing,
                    reason: None,
                    attempts: collisions,
                    watcher,
                });
            }
            Err(err) if err.is_collision() => {
                collisions += 1;
                if collisions > MAX_NAME_COLLISIONS {
                    watcher.abort();
                    let freed = bounded("Avahi Free", proxy.free()).await.is_ok();
                    return Err(CreateGroupError::new(
                        format!("Avahi name collision limit reached for \"{effective_name}\""),
                        !freed,
                    ));
                }
                if let Err(reset_err) = bounded("Avahi Reset", proxy.reset()).await {
                    watcher.abort();
                    let freed = bounded("Avahi Free", proxy.free()).await.is_ok();
                    return Err(CreateGroupError::new(
                        format!("Avahi collision reset failed: {reset_err}"),
                        !freed,
                    ));
                }
                let alternative = match server.get_alternative_service_name(&effective_name).await {
                    Ok(name) => name,
                    Err(_) => alternative_name_fallback(&effective_name, collisions),
                };
                effective_name = fit_service_name(&alternative, console);
            }
            Err(err) => {
                watcher.abort();
                let freed = bounded("Avahi Free", proxy.free()).await.is_ok();
                return Err(CreateGroupError::new(
                    format!("Avahi announce failed for \"{effective_name}\": {err}"),
                    !freed,
                ));
            }
        }
    }
}

/// DNS-SD instance names are limited to 63 UTF-8 bytes. The configured console
/// name stays untouched for the UI; only the announced label is fitted.
pub fn service_name(raw: &str, console: u32) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_control() {
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
    }
    fit_service_name(cleaned.trim(), console)
}

fn fit_service_name(candidate: &str, console: u32) -> String {
    let mut name = candidate.to_string();
    if name.len() > 63 {
        let mut end = 63;
        while end > 0 && !name.is_char_boundary(end) {
            end -= 1;
        }
        name.truncate(end);
    }
    let trimmed = name.trim().trim_matches('.');
    let result = trimmed.trim();
    if result.is_empty() {
        format!("Open Console {console}")
    } else {
        result.to_string()
    }
}

fn alternative_name_fallback(current: &str, attempt: u32) -> String {
    let suffix = format!(" #{}", attempt + 1);
    let limit = 63usize.saturating_sub(suffix.len());
    let mut prefix = current.to_string();
    if prefix.len() > limit {
        let mut end = limit;
        while end > 0 && !prefix.is_char_boundary(end) {
            end -= 1;
        }
        prefix.truncate(end);
    }
    format!("{}{}", prefix.trim_end(), suffix)
}

#[derive(Debug, Clone, Default)]
struct IfaceFacts {
    arp_type: Option<u16>,
    has_device: bool,
    is_bridge: bool,
    bridge_ports: Vec<String>,
    lowers: Vec<String>,
    bond_slaves: Vec<String>,
}

#[derive(Debug, Clone)]
struct RawIface {
    index: i32,
    name: String,
    up: bool,
    loopback: bool,
    addrs: Vec<Ipv4Addr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LanInterface {
    index: i32,
}

fn usable_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && ip != Ipv4Addr::BROADCAST
}

fn name_excluded(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    const EXCLUDED_PREFIXES: &[&str] = &[
        "docker",
        "podman",
        "veth",
        "cni",
        "virbr",
        "flannel",
        "calico",
        "tailscale",
        "wg",
        "tun",
        "tap",
        "utun",
        "zt",
        "zerotier",
        "dummy",
        "ifb",
        "sit",
        "gre",
        "ip6tnl",
        "ppp",
        "kube",
        "cilium",
        "lxc",
        "lxd",
        "vmnet",
        "vboxnet",
        "llw",
        "awdl",
    ];
    lower == "lo"
        || EXCLUDED_PREFIXES
            .iter()
            .any(|prefix| lower.starts_with(prefix))
}

fn interface_is_physical(
    name: &str,
    facts: &dyn Fn(&str) -> Option<IfaceFacts>,
    depth: usize,
    visited: &mut BTreeSet<String>,
) -> bool {
    if depth > 4 || !visited.insert(name.to_string()) {
        return false;
    }
    if name_excluded(name) {
        return false;
    }
    let Some(info) = facts(name) else {
        return false;
    };
    // ARPHRD_ETHER covers physical Ethernet, Wi-Fi and their Linux bridges.
    if info.arp_type != Some(1) {
        return false;
    }
    if info.has_device {
        return true;
    }
    if info.is_bridge
        && info
            .bridge_ports
            .iter()
            .any(|port| interface_is_physical(port, facts, depth + 1, visited))
    {
        return true;
    }
    if info
        .lowers
        .iter()
        .any(|lower| interface_is_physical(lower, facts, depth + 1, visited))
    {
        return true;
    }
    if info
        .bond_slaves
        .iter()
        .any(|slave| interface_is_physical(slave, facts, depth + 1, visited))
    {
        return true;
    }
    false
}

fn select_lan_interfaces(
    raw: &[RawIface],
    facts: &dyn Fn(&str) -> Option<IfaceFacts>,
    default_route: Option<&str>,
) -> Vec<LanInterface> {
    let mut selected: Vec<(i32, String)> = Vec::new();
    for iface in raw {
        if iface.index <= 0 || !iface.up || iface.loopback {
            continue;
        }
        if !iface.addrs.iter().any(|addr| usable_ipv4(*addr)) {
            continue;
        }
        let mut visited = BTreeSet::new();
        if !interface_is_physical(&iface.name, facts, 0, &mut visited) {
            continue;
        }
        if !selected.iter().any(|(index, _)| *index == iface.index) {
            selected.push((iface.index, iface.name.clone()));
        }
    }
    // The default-route interface is ordered first when it is a LAN
    // candidate; all other usable physical LAN interfaces stay included.
    if let Some(default_iface) = default_route {
        selected.sort_by_key(|(index, name)| (name != default_iface, *index));
    } else {
        selected.sort_by_key(|(index, _)| *index);
    }
    selected
        .into_iter()
        .map(|(index, _)| LanInterface { index })
        .collect()
}

fn read_iface_facts(name: &str) -> Option<IfaceFacts> {
    let dir = Path::new("/sys/class/net").join(name);
    if !dir.is_dir() {
        return None;
    }
    let arp_type = std::fs::read_to_string(dir.join("type"))
        .ok()
        .and_then(|text| text.trim().parse::<u16>().ok());
    let has_device = dir.join("device").exists();
    let is_bridge = dir.join("bridge").is_dir();
    let mut bridge_ports = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir.join("brif")) {
        for entry in entries.flatten() {
            bridge_ports.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    let mut lowers = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            if let Some(lower) = file_name
                .to_str()
                .and_then(|name| name.strip_prefix("lower_"))
            {
                lowers.push(lower.to_string());
            }
        }
    }
    let bond_slaves = std::fs::read_to_string(dir.join("bonding/slaves"))
        .map(|text| {
            text.split_whitespace()
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Some(IfaceFacts {
        arp_type,
        has_device,
        is_bridge,
        bridge_ports,
        lowers,
        bond_slaves,
    })
}

fn read_default_route_interface() -> Option<String> {
    let text = std::fs::read_to_string("/proc/net/route").ok()?;
    let mut best: Option<(u32, String)> = None;
    for line in text.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 8 {
            continue;
        }
        let (name, destination, flags, metric, mask) =
            (fields[0], fields[1], fields[3], fields[6], fields[7]);
        if destination != "00000000" || mask != "00000000" {
            continue;
        }
        let Some(flags) = u32::from_str_radix(flags, 16).ok() else {
            continue;
        };
        if flags & 0x1 == 0 {
            continue;
        }
        let metric = metric.parse::<u32>().unwrap_or(u32::MAX);
        if best
            .as_ref()
            .is_none_or(|(best_metric, _)| metric < *best_metric)
        {
            best = Some((metric, name.to_string()));
        }
    }
    best.map(|(_, name)| name)
}

#[cfg(debug_assertions)]
fn parse_interface_spec(spec: &str) -> Vec<LanInterface> {
    let trimmed = spec.trim();
    if trimmed.is_empty() || trimmed == "none" {
        return Vec::new();
    }
    let mut seen = BTreeSet::new();
    let mut interfaces = Vec::new();
    for part in trimmed.split(',') {
        if let Ok(index) = part.trim().parse::<i32>() {
            if index > 0 && seen.insert(index) {
                interfaces.push(LanInterface { index });
            }
        }
    }
    interfaces
}

fn scan_lan_interfaces() -> Vec<LanInterface> {
    #[cfg(debug_assertions)]
    if let Some(path) = test_overrides::path("OCD_TEST_LAN_INTERFACES_FILE") {
        let spec = std::fs::read_to_string(path).unwrap_or_default();
        return parse_interface_spec(&spec);
    }
    #[cfg(debug_assertions)]
    if let Some(spec) = test_overrides::var("OCD_TEST_LAN_INTERFACES") {
        return parse_interface_spec(&spec);
    }
    let mut raw: Vec<RawIface> = Vec::new();
    unsafe {
        let mut ifaddrs: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifaddrs) != 0 {
            return Vec::new();
        }
        let mut cursor = ifaddrs;
        while !cursor.is_null() {
            let entry = &*cursor;
            if !entry.ifa_addr.is_null() && (*entry.ifa_addr).sa_family as i32 == libc::AF_INET {
                let name = CStr::from_ptr(entry.ifa_name)
                    .to_string_lossy()
                    .into_owned();
                let sockaddr = &*(entry.ifa_addr as *const libc::sockaddr_in);
                let address = Ipv4Addr::from(u32::from_be(sockaddr.sin_addr.s_addr));
                let index = libc::if_nametoindex(entry.ifa_name) as i32;
                if let Some(existing) = raw.iter_mut().find(|iface| iface.name == name) {
                    existing.addrs.push(address);
                } else {
                    raw.push(RawIface {
                        index,
                        name,
                        up: entry.ifa_flags & (libc::IFF_UP as u32) != 0,
                        loopback: entry.ifa_flags & (libc::IFF_LOOPBACK as u32) != 0,
                        addrs: vec![address],
                    });
                }
            }
            cursor = entry.ifa_next;
        }
        libc::freeifaddrs(ifaddrs);
    }
    let default_route = read_default_route_interface();
    select_lan_interfaces(&raw, &read_iface_facts, default_route.as_deref())
}

fn lan_interfaces() -> Vec<LanInterface> {
    scan_lan_interfaces()
}

fn discovery_targets(orchestrator: &Orchestrator) -> (bool, BTreeMap<u32, Target>) {
    let config = orchestrator.config_snapshot();
    if !config.discovery.enabled {
        return (false, BTreeMap::new());
    }
    let targets = orchestrator
        .announceable_consoles()
        .into_iter()
        .map(|(console, name, port)| {
            (
                console,
                Target {
                    console,
                    name,
                    port,
                },
            )
        })
        .collect();
    (true, targets)
}

fn build_snapshot(
    enabled: bool,
    bus: Option<&Bus>,
    targets: &BTreeMap<u32, Target>,
    interfaces: &[LanInterface],
    connect_error: Option<&str>,
    failures: &BTreeMap<u32, String>,
) -> DiscoverySnapshot {
    if !enabled {
        return DiscoverySnapshot {
            enabled: false,
            state: "disabled".to_string(),
            reason: None,
            consoles: Vec::new(),
        };
    }
    if targets.is_empty() {
        return DiscoverySnapshot {
            enabled: true,
            state: "idle".to_string(),
            reason: Some("no running consoles".to_string()),
            consoles: Vec::new(),
        };
    }
    let unavailable_reason = if bus.is_none() {
        Some(
            connect_error
                .unwrap_or("not connected to the system D-Bus")
                .to_string(),
        )
    } else if let Some(active) = bus {
        if !active.avahi_present {
            Some(
                active
                    .avahi_reason
                    .clone()
                    .unwrap_or_else(|| "Avahi is not available on the system bus".to_string()),
            )
        } else if interfaces.is_empty() {
            Some("no LAN network interfaces found".to_string())
        } else {
            None
        }
    } else {
        None
    };
    let mut consoles = Vec::new();
    let mut any_announced = false;
    let mut all_announced = true;
    let mut any_announcing = false;
    let mut all_unavailable = true;
    for (console, target) in targets {
        if let Some(group) = bus.and_then(|active| active.groups.get(console)) {
            if group.phase == GroupPhase::Announced {
                any_announced = true;
            } else {
                all_announced = false;
                if group.phase == GroupPhase::Announcing {
                    any_announcing = true;
                }
            }
            all_unavailable = false;
            consoles.push(ConsoleDiscovery {
                console: *console,
                name: target.name.clone(),
                port: target.port,
                announced_name: group.announced_name.clone(),
                state: group.phase.label().to_string(),
                reason: group.reason.clone().or_else(|| unavailable_reason.clone()),
            });
        } else if let Some(failure) = failures.get(console) {
            all_announced = false;
            consoles.push(ConsoleDiscovery {
                console: *console,
                name: target.name.clone(),
                port: target.port,
                announced_name: None,
                state: "error".to_string(),
                reason: Some(failure.clone()),
            });
        } else {
            all_announced = false;
            consoles.push(ConsoleDiscovery {
                console: *console,
                name: target.name.clone(),
                port: target.port,
                announced_name: None,
                state: "unavailable".to_string(),
                reason: unavailable_reason.clone(),
            });
        }
    }
    let (state, reason) = if let Some(reason) = unavailable_reason {
        if bus.is_none()
            || bus.is_some_and(|active| !active.avahi_present)
            || interfaces.is_empty()
            || all_unavailable
        {
            ("unavailable".to_string(), Some(reason))
        } else {
            ("partial".to_string(), Some(reason))
        }
    } else if all_announced {
        ("announced".to_string(), None)
    } else if any_announced {
        ("partial".to_string(), None)
    } else if any_announcing {
        ("announcing".to_string(), None)
    } else if all_unavailable {
        (
            "unavailable".to_string(),
            consoles.iter().find_map(|entry| entry.reason.clone()),
        )
    } else {
        ("partial".to_string(), None)
    };
    DiscoverySnapshot {
        enabled: true,
        state,
        reason,
        consoles,
    }
}

fn log_state(snapshot: &DiscoverySnapshot, last_unavailable: &mut Option<String>) {
    let unavailable =
        matches!(snapshot.state.as_str(), "unavailable" | "partial") && snapshot.state != "idle";
    if unavailable {
        if last_unavailable.is_none() {
            let reason = snapshot
                .reason
                .clone()
                .or_else(|| {
                    snapshot
                        .consoles
                        .iter()
                        .find_map(|entry| entry.reason.clone())
                })
                .unwrap_or_else(|| "unknown reason".to_string());
            eprintln!("ocd: discovery unavailable: {reason}");
            *last_unavailable = Some(reason);
        }
    } else if last_unavailable.take().is_some() {
        eprintln!("ocd: discovery available");
    }
}

#[derive(Debug, Clone, Copy)]
struct RetryState {
    next_attempt: Instant,
    backoff: Duration,
}

fn schedule_retry(retries: &mut BTreeMap<u32, RetryState>, console: u32, now: Instant) {
    let delay = retries
        .get(&console)
        .map(|state| state.backoff)
        .unwrap_or_else(initial_backoff);
    let next_backoff = (delay * 2).min(max_backoff(initial_backoff()));
    retries.insert(
        console,
        RetryState {
            next_attempt: now + delay,
            backoff: next_backoff,
        },
    );
}

pub async fn run(
    discovery: Arc<Discovery>,
    orchestrator: Arc<Orchestrator>,
    mut shutdown: watch::Receiver<bool>,
) {
    let (tx, mut rx) = mpsc::channel::<Event>(EVENT_QUEUE_CAPACITY);
    let mut bus: Option<Bus> = None;
    let mut session_counter: u64 = 0;
    let mut connect_error: Option<String> = None;
    let mut connect_backoff = initial_backoff();
    let mut next_connect_attempt = Instant::now();
    let mut avahi_backoff = initial_backoff();
    let mut next_avahi_attempt = Instant::now();
    let mut next_tick = Instant::now() + tick_interval();
    let mut retries: BTreeMap<u32, RetryState> = BTreeMap::new();
    let mut failures: BTreeMap<u32, String> = BTreeMap::new();
    let mut last_unavailable: Option<String> = None;

    loop {
        if *shutdown.borrow() {
            if let Some(mut active) = bus.take() {
                let _ = active.withdraw_all().await;
            }
            return;
        }
        let (enabled, targets) = discovery_targets(&orchestrator);
        let interfaces = if enabled && !targets.is_empty() {
            lan_interfaces()
        } else {
            Vec::new()
        };
        let now = Instant::now();
        let mut close_bus_now = false;

        if !enabled || targets.is_empty() {
            if let Some(mut active) = bus.take() {
                let _ = active.withdraw_all().await;
            }
            connect_error = None;
            connect_backoff = initial_backoff();
            next_connect_attempt = now;
            avahi_backoff = initial_backoff();
            next_avahi_attempt = now;
            retries.clear();
            failures.clear();
        } else {
            retries.retain(|console, _| targets.contains_key(console));
            failures.retain(|console, _| targets.contains_key(console));
            if bus.is_none() && now >= next_connect_attempt {
                session_counter += 1;
                match connect_bus(session_counter, tx.clone()).await {
                    Ok((conn, watchers)) => {
                        bus = Some(Bus {
                            session_id: session_counter,
                            conn,
                            watchers,
                            avahi_present: false,
                            avahi_reason: Some(
                                "Avahi is not available on the system bus".to_string(),
                            ),
                            interfaces: interfaces.clone(),
                            groups: BTreeMap::new(),
                        });
                        connect_error = None;
                        connect_backoff = initial_backoff();
                        next_connect_attempt = Instant::now();
                        avahi_backoff = initial_backoff();
                        next_avahi_attempt = Instant::now();
                    }
                    Err(err) => {
                        connect_error = Some(err);
                        next_connect_attempt = Instant::now() + connect_backoff;
                        connect_backoff = (connect_backoff * 2).min(max_backoff(initial_backoff()));
                    }
                }
            }
            if let Some(active) = bus.as_mut() {
                if active.interfaces != interfaces {
                    active.interfaces = interfaces.clone();
                }
                if !active.avahi_present && Instant::now() >= next_avahi_attempt {
                    match check_avahi(&active.conn).await {
                        Ok(()) => {
                            active.avahi_present = true;
                            active.avahi_reason = None;
                            avahi_backoff = initial_backoff();
                            next_avahi_attempt = Instant::now();
                        }
                        Err(reason) => {
                            active.avahi_reason = Some(reason);
                            let delay = avahi_backoff;
                            next_avahi_attempt = Instant::now() + delay;
                            avahi_backoff = (avahi_backoff * 2).min(max_backoff(initial_backoff()));
                        }
                    }
                }
                // A console that stopped is withdrawn immediately, even while
                // no LAN interface exists or Avahi is unavailable.
                let removed: Vec<u32> = active
                    .groups
                    .keys()
                    .filter(|console| !targets.contains_key(console))
                    .copied()
                    .collect();
                for console in removed {
                    if !active.withdraw_console(console).await {
                        close_bus_now = true;
                        break;
                    }
                }
                if !close_bus_now && active.avahi_present && !interfaces.is_empty() {
                    for (console, target) in &targets {
                        if retries
                            .get(console)
                            .is_some_and(|state| Instant::now() < state.next_attempt)
                        {
                            continue;
                        }
                        let signature = GroupSignature {
                            raw_name: target.name.clone(),
                            port: target.port,
                            interfaces: interfaces.iter().map(|iface| iface.index).collect(),
                        };
                        if active
                            .groups
                            .get(console)
                            .is_some_and(|group| group.signature == signature)
                        {
                            continue;
                        }
                        if active.groups.contains_key(console)
                            && !active.withdraw_console(*console).await
                        {
                            close_bus_now = true;
                            break;
                        }
                        match create_group(
                            &active.conn,
                            active.session_id,
                            *console,
                            target,
                            &interfaces,
                            &tx,
                        )
                        .await
                        {
                            Ok(group) => {
                                active.groups.insert(*console, group);
                                retries.remove(console);
                                failures.remove(console);
                            }
                            Err(err) => {
                                failures.insert(*console, err.message);
                                schedule_retry(&mut retries, *console, Instant::now());
                                if err.reset_bus {
                                    close_bus_now = true;
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            if close_bus_now {
                close_bus(&mut bus);
                connect_error = Some("discovery D-Bus connection was reset".to_string());
                next_connect_attempt = Instant::now() + initial_backoff();
            }
        }

        let snapshot = build_snapshot(
            enabled,
            bus.as_ref(),
            &targets,
            &interfaces,
            connect_error.as_deref(),
            &failures,
        );
        log_state(&snapshot, &mut last_unavailable);
        discovery.set_snapshot(snapshot);

        let mut deadline = next_tick;
        if enabled && !targets.is_empty() {
            if bus.is_none() {
                deadline = deadline.min(next_connect_attempt);
            } else if !bus.as_ref().is_some_and(|active| active.avahi_present) {
                deadline = deadline.min(next_avahi_attempt);
            }
            if let Some(next_retry) = retries.values().map(|state| state.next_attempt).min() {
                deadline = deadline.min(next_retry);
            }
        }

        let sleep = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline));
        tokio::pin!(sleep);
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    if let Some(mut active) = bus.take() {
                        let _ = active.withdraw_all().await;
                    }
                    return;
                }
            }
            _ = discovery.wake.notified() => {}
            event = rx.recv() => {
                if let Some(event) = event {
                    let mut drop_bus = false;
                    handle_event(
                        event,
                        &mut bus,
                        &mut next_avahi_attempt,
                        &mut avahi_backoff,
                        &mut retries,
                        &mut failures,
                        &mut drop_bus,
                    ).await;
                    if drop_bus {
                        close_bus(&mut bus);
                        connect_error =
                            Some("Avahi is not available on the system bus".to_string());
                        next_connect_attempt = Instant::now() + initial_backoff();
                    }
                }
            }
            _ = sleep => {
                if Instant::now() >= next_tick {
                    next_tick = Instant::now() + tick_interval();
                }
            }
        }
    }
}

async fn handle_event(
    event: Event,
    bus: &mut Option<Bus>,
    next_avahi_attempt: &mut Instant,
    avahi_backoff: &mut Duration,
    retries: &mut BTreeMap<u32, RetryState>,
    failures: &mut BTreeMap<u32, String>,
    drop_bus: &mut bool,
) {
    let Some(active) = bus.as_mut() else {
        return;
    };
    match event {
        Event::BusClosed { session } => {
            if session == active.session_id {
                active.groups.clear();
                for watcher in active.watchers.drain(..) {
                    watcher.abort();
                }
                *bus = None;
            }
        }
        Event::AvahiOwner { session, present } => {
            if session != active.session_id {
                return;
            }
            if present {
                *next_avahi_attempt = Instant::now();
                *avahi_backoff = initial_backoff();
            } else {
                active.avahi_present = false;
                active.avahi_reason = Some("Avahi is not available on the system bus".to_string());
                if !active.withdraw_groups().await {
                    *drop_bus = true;
                }
                *next_avahi_attempt = Instant::now() + initial_backoff();
                *avahi_backoff = initial_backoff();
            }
        }
        Event::GroupState {
            session,
            console,
            path,
            state,
            error,
        } => {
            if session != active.session_id {
                return;
            }
            let matches = active
                .groups
                .get(&console)
                .is_some_and(|group| group.group_path.as_str() == path);
            if !matches {
                return;
            }
            match state {
                AVAHI_ENTRY_GROUP_REGISTERING => {
                    if let Some(group) = active.groups.get_mut(&console) {
                        group.phase = GroupPhase::Announcing;
                        group.reason = None;
                    }
                }
                AVAHI_ENTRY_GROUP_ESTABLISHED => {
                    if let Some(group) = active.groups.get_mut(&console) {
                        group.phase = GroupPhase::Announced;
                        group.announced_name = Some(group.effective_name.clone());
                        group.reason = None;
                    }
                }
                AVAHI_ENTRY_GROUP_COLLISION => {
                    let Some(mut group) = active.groups.remove(&console) else {
                        return;
                    };
                    group.attempts += 1;
                    if group.attempts > MAX_NAME_COLLISIONS {
                        let reason = format!(
                            "Avahi name collision limit reached for \"{}\"",
                            group.effective_name
                        );
                        if !group.withdraw(&active.conn).await {
                            *drop_bus = true;
                        }
                        failures.insert(console, reason);
                        schedule_retry(retries, console, Instant::now());
                        return;
                    }
                    let alternative = match server_proxy(&active.conn).await {
                        Ok(server) => bounded(
                            "Avahi GetAlternativeServiceName",
                            server.get_alternative_service_name(&group.effective_name),
                        )
                        .await
                        .ok(),
                        Err(_) => None,
                    }
                    .unwrap_or_else(|| {
                        alternative_name_fallback(&group.effective_name, group.attempts)
                    });
                    let alternative = fit_service_name(&alternative, console);
                    let Ok(proxy) =
                        entry_group_proxy(&active.conn, group.group_path.as_str()).await
                    else {
                        let reason = "Avahi EntryGroup proxy failed during collision retry";
                        if !group.withdraw(&active.conn).await {
                            *drop_bus = true;
                        }
                        failures.insert(console, reason.to_string());
                        schedule_retry(retries, console, Instant::now());
                        return;
                    };
                    if let Err(err) = bounded("Avahi Reset", proxy.reset()).await {
                        let reason = format!("Avahi collision reset failed: {err}");
                        if !group.withdraw(&active.conn).await {
                            *drop_bus = true;
                        }
                        failures.insert(console, reason);
                        schedule_retry(retries, console, Instant::now());
                        return;
                    }
                    match configure_group(
                        &proxy,
                        &group.interface_indices,
                        &alternative,
                        group.port,
                    )
                    .await
                    {
                        Ok(()) => {
                            group.effective_name = alternative;
                            group.announced_name = None;
                            group.phase = GroupPhase::Announcing;
                            group.reason = None;
                            active.groups.insert(console, group);
                        }
                        Err(err) => {
                            let reason = format!("Avahi collision retry failed: {err}");
                            if !group.withdraw(&active.conn).await {
                                *drop_bus = true;
                            }
                            failures.insert(console, reason);
                            schedule_retry(retries, console, Instant::now());
                        }
                    }
                }
                AVAHI_ENTRY_GROUP_FAILURE => {
                    let Some(mut group) = active.groups.remove(&console) else {
                        return;
                    };
                    let reason = format!("Avahi entry group failed: {error}");
                    if !group.withdraw(&active.conn).await {
                        *drop_bus = true;
                    }
                    failures.insert(console, reason);
                    schedule_retry(retries, console, Instant::now());
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(
        arp_type: u16,
        has_device: bool,
        is_bridge: bool,
        bridge_ports: &[&str],
    ) -> IfaceFacts {
        IfaceFacts {
            arp_type: Some(arp_type),
            has_device,
            is_bridge,
            bridge_ports: bridge_ports.iter().map(|s| s.to_string()).collect(),
            lowers: Vec::new(),
            bond_slaves: Vec::new(),
        }
    }

    #[test]
    fn selects_only_physical_or_bridged_lan_interfaces() {
        let raw = vec![
            RawIface {
                index: 1,
                name: "lo".to_string(),
                up: true,
                loopback: true,
                addrs: vec![Ipv4Addr::new(127, 0, 0, 1)],
            },
            RawIface {
                index: 2,
                name: "eth0".to_string(),
                up: true,
                loopback: false,
                addrs: vec![Ipv4Addr::new(192, 168, 1, 10)],
            },
            RawIface {
                index: 3,
                name: "wlan0".to_string(),
                up: true,
                loopback: false,
                addrs: vec![Ipv4Addr::new(10, 0, 0, 5)],
            },
            RawIface {
                index: 4,
                name: "docker0".to_string(),
                up: true,
                loopback: false,
                addrs: vec![Ipv4Addr::new(172, 17, 0, 1)],
            },
            RawIface {
                index: 5,
                name: "tailscale0".to_string(),
                up: true,
                loopback: false,
                addrs: vec![Ipv4Addr::new(100, 64, 0, 1)],
            },
            RawIface {
                index: 6,
                name: "wg0".to_string(),
                up: true,
                loopback: false,
                addrs: vec![Ipv4Addr::new(10, 8, 0, 1)],
            },
            RawIface {
                index: 7,
                name: "tun0".to_string(),
                up: true,
                loopback: false,
                addrs: vec![Ipv4Addr::new(10, 9, 0, 1)],
            },
            RawIface {
                index: 8,
                name: "eth1".to_string(),
                up: true,
                loopback: false,
                addrs: vec![Ipv4Addr::new(169, 254, 1, 2)],
            },
            RawIface {
                index: 9,
                name: "eth2".to_string(),
                up: false,
                loopback: false,
                addrs: vec![Ipv4Addr::new(192, 168, 2, 10)],
            },
            RawIface {
                index: 10,
                name: "br0".to_string(),
                up: true,
                loopback: false,
                addrs: vec![Ipv4Addr::new(192, 168, 3, 1)],
            },
            RawIface {
                index: 11,
                name: "br-deadbeef".to_string(),
                up: true,
                loopback: false,
                addrs: vec![Ipv4Addr::new(172, 18, 0, 1)],
            },
        ];
        let lookup = |name: &str| match name {
            "eth0" => Some(facts(1, true, false, &[])),
            "wlan0" => Some(facts(1, true, false, &[])),
            "docker0" => Some(facts(1, false, true, &["veth1234"])),
            "veth1234" => Some(facts(1, false, false, &[])),
            "tailscale0" => Some(facts(65534, false, false, &[])),
            "wg0" => Some(facts(65534, false, false, &[])),
            "tun0" => Some(facts(65534, false, false, &[])),
            "eth1" => Some(facts(1, true, false, &[])),
            "eth2" => Some(facts(1, true, false, &[])),
            "br0" => Some(facts(1, false, true, &["eth0"])),
            "br-deadbeef" => Some(facts(1, false, true, &[])),
            _ => None,
        };
        let selected = select_lan_interfaces(&raw, &lookup, Some("eth0"));
        let indices: Vec<i32> = selected.iter().map(|iface| iface.index).collect();
        assert_eq!(indices, vec![2, 3, 10]);
    }

    #[test]
    fn default_route_is_ordered_first() {
        let raw = vec![
            RawIface {
                index: 2,
                name: "eth0".to_string(),
                up: true,
                loopback: false,
                addrs: vec![Ipv4Addr::new(192, 168, 1, 10)],
            },
            RawIface {
                index: 3,
                name: "wlan0".to_string(),
                up: true,
                loopback: false,
                addrs: vec![Ipv4Addr::new(192, 168, 2, 10)],
            },
        ];
        let lookup = |name: &str| match name {
            "eth0" | "wlan0" => Some(facts(1, true, false, &[])),
            _ => None,
        };
        let selected = select_lan_interfaces(&raw, &lookup, Some("wlan0"));
        let indices: Vec<i32> = selected.iter().map(|iface| iface.index).collect();
        assert_eq!(indices, vec![3, 2]);
    }

    #[test]
    fn service_names_fit_dns_sd_limits_on_char_boundaries() {
        let long = "Consola principal del salón de la casa — una televisión muy grande 1";
        let fitted = service_name(long, 1);
        assert!(fitted.len() <= 63);
        assert!(fitted.starts_with("Consola principal del salón"));
        let odd = service_name("  Sala\tdel niño — TV / 1  ", 2);
        assert_eq!(odd, "Sala del niño — TV / 1");
        assert_eq!(service_name("   ", 3), "Open Console 3");
        let fallback = alternative_name_fallback(&fitted, 1);
        assert!(fallback.len() <= 63);
        assert!(fallback.ends_with(" #2"));
    }
}
