//! Gamepad input: raw evdev decoding, pure policy, and a pluggable backend.
//!
//! The policy is deterministic and clock-injected (`poll(now_ms)`), so tests
//! drive recorded `struct input_event` records and a fake device backend
//! without ever opening `/dev/input`.

use crate::state::InputEvent;
use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub const SCAN_INTERVAL_MS: u64 = 100;
pub const STICK_DEADZONE: i32 = 12_000;
/// A stick counts as resting within 8000 of its reported centre (below the
/// navigation dead zone), scaled to the device's reported axis range.
pub const STICK_REST: i32 = 8_000;
/// At most this long after the launcher gains or loses the front the grab is
/// handed over even if a button, stick or trigger is still held.
pub const HANDOVER_TIMEOUT_MS: u64 = 1_000;
pub const REPEAT_DELAY_MS: u64 = 400;
pub const REPEAT_INTERVAL_MS: u64 = 120;

pub const EV_KEY: u16 = 1;
pub const EV_ABS: u16 = 3;
pub const ABS_X: u16 = 0;
pub const ABS_Y: u16 = 1;
pub const ABS_HAT0X: u16 = 16;
pub const ABS_HAT0Y: u16 = 17;
pub const BTN_SOUTH: u16 = 0x130; // A / accept
pub const BTN_EAST: u16 = 0x131; // B / back
pub const BTN_TL: u16 = 0x136; // LB / prev
pub const BTN_TR: u16 = 0x137; // RB / next
pub const BTN_SELECT: u16 = 0x13a;
pub const BTN_START: u16 = 0x13b;

const ABS_Z: u16 = 0x02;
const ABS_RX: u16 = 0x03;
const ABS_RY: u16 = 0x04;
const ABS_RZ: u16 = 0x05;
const ABS_GAS: u16 = 0x09;
const ABS_BRAKE: u16 = 0x0a;

const RAW_EVENT_SIZE: usize = 24;
const RAW_TYPE_OFFSET: usize = 16;
const RAW_CODE_OFFSET: usize = 18;
const RAW_VALUE_OFFSET: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenError {
    PermissionDenied,
    Gone,
    NotAPad,
    Io,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    WouldBlock,
    Gone,
    PermissionDenied,
    Io,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrabError {
    Io,
}

/// Small device boundary so the hub can be tested with fakes: no test opens
/// real `/dev/input` nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AxisState {
    pub min: i32,
    pub max: i32,
    pub value: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceState {
    pub keys: Vec<u16>,
    pub axes: Vec<(u16, AxisState)>,
}

pub trait PadBackend {
    fn scan(&mut self) -> Vec<PathBuf>;
    fn open(&mut self, path: &Path) -> Result<(), OpenError>;
    fn read(&mut self, path: &Path) -> Result<Vec<u8>, ReadError>;
    fn set_grab(&mut self, path: &Path, grab: bool) -> Result<(), GrabError>;
    fn close(&mut self, path: &Path);
    /// Current kernel state (pressed keys and axis values/ranges) read with
    /// EVIOCGKEY/EVIOCGABS. Backends without ioctl access may return None.
    fn read_state(&mut self, _path: &Path) -> Option<DeviceState> {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PadHubEvent {
    Input(InputEvent),
    Connected(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RawEvent {
    type_: u16,
    code: u16,
    value: i32,
}

fn decode_raw(bytes: &[u8]) -> Option<RawEvent> {
    if bytes.len() < RAW_EVENT_SIZE {
        return None;
    }
    let type_ = u16::from_ne_bytes([bytes[RAW_TYPE_OFFSET], bytes[RAW_TYPE_OFFSET + 1]]);
    let code = u16::from_ne_bytes([bytes[RAW_CODE_OFFSET], bytes[RAW_CODE_OFFSET + 1]]);
    let value = i32::from_ne_bytes([
        bytes[RAW_VALUE_OFFSET],
        bytes[RAW_VALUE_OFFSET + 1],
        bytes[RAW_VALUE_OFFSET + 2],
        bytes[RAW_VALUE_OFFSET + 3],
    ]);
    Some(RawEvent { type_, code, value })
}

fn is_mapped_key(code: u16) -> bool {
    matches!(
        code,
        BTN_SOUTH | BTN_EAST | BTN_TL | BTN_TR | BTN_SELECT | BTN_START
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Up,
    Down,
    Left,
    Right,
}

impl Direction {
    fn to_input(self) -> InputEvent {
        match self {
            Direction::Up => InputEvent::Up,
            Direction::Down => InputEvent::Down,
            Direction::Left => InputEvent::Left,
            Direction::Right => InputEvent::Right,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AxisRange {
    min: i32,
    max: i32,
}

fn default_axis_range(code: u16) -> AxisRange {
    match code {
        ABS_HAT0X | ABS_HAT0Y => AxisRange { min: -1, max: 1 },
        ABS_Z | ABS_RZ | ABS_GAS | ABS_BRAKE => AxisRange { min: 0, max: 255 },
        _ => AxisRange {
            min: -32768,
            max: 32767,
        },
    }
}

fn is_stick(code: u16) -> bool {
    matches!(code, ABS_X | ABS_Y | ABS_RX | ABS_RY)
}

fn is_trigger(code: u16) -> bool {
    matches!(code, ABS_Z | ABS_RZ | ABS_GAS | ABS_BRAKE)
}

#[derive(Debug, Default)]
struct DevicePolicy {
    keys: HashSet<u16>,
    held_keys: HashSet<u16>,
    suppressed_keys: HashSet<u16>,
    withheld: bool,
    select: bool,
    start: bool,
    hat_x: i32,
    hat_y: i32,
    abs_x: i32,
    abs_y: i32,
    axis_ranges: HashMap<u16, AxisRange>,
    axis_values: HashMap<u16, i32>,
    active_dir: Option<Direction>,
    suppressed_dir: bool,
    dir_next_repeat: u64,
    prev_held: bool,
    prev_next_repeat: u64,
    next_held: bool,
    next_next_repeat: u64,
}

impl DevicePolicy {
    fn axis_range(&self, code: u16) -> AxisRange {
        self.axis_ranges
            .get(&code)
            .copied()
            .unwrap_or_else(|| default_axis_range(code))
    }

    fn axis_center(range: AxisRange) -> i64 {
        (range.min as i64 + range.max as i64) / 2
    }

    fn scaled_threshold(&self, base: i32, code: u16) -> i64 {
        let range = self.axis_range(code);
        let center = Self::axis_center(range);
        let maxabs = (range.min as i64 - center)
            .abs()
            .max((range.max as i64 - center).abs())
            .max(1);
        (((base as i64 * maxabs) + 16384) / 32768).max(1)
    }

    fn axis_is_rest(&self, code: u16, value: i32) -> bool {
        match code {
            ABS_HAT0X | ABS_HAT0Y => value == 0,
            code if is_stick(code) => {
                let center = Self::axis_center(self.axis_range(code));
                (value as i64 - center).abs() <= self.scaled_threshold(STICK_REST, code)
            }
            code if is_trigger(code) => {
                let range = self.axis_range(code);
                let span = (range.max as i64 - range.min as i64).max(1);
                let off = value as i64 - range.min as i64;
                off <= span / 10
            }
            _ => value == 0,
        }
    }

    /// All buttons are up, hats zero, sticks resting within 8000 (scaled) and
    /// triggers within 10 % of their range. Used before taking or releasing
    /// the evdev grab so a resting drift never locks the pad for ever; the
    /// caller still hands over after a bounded wait whatever is held.
    fn is_neutral(&self) -> bool {
        self.held_keys.is_empty()
            && self
                .axis_values
                .iter()
                .all(|(code, value)| self.axis_is_rest(*code, *value))
    }

    fn hat_dir(&self) -> Option<Direction> {
        if self.hat_y < 0 {
            Some(Direction::Up)
        } else if self.hat_y > 0 {
            Some(Direction::Down)
        } else if self.hat_x < 0 {
            Some(Direction::Left)
        } else if self.hat_x > 0 {
            Some(Direction::Right)
        } else {
            None
        }
    }

    fn axis_dir(&self, code: u16, value: i32) -> i64 {
        let range = self.axis_range(code);
        let center = Self::axis_center(range);
        let diff = value as i64 - center;
        let deadzone = self.scaled_threshold(STICK_DEADZONE, code);
        if diff > deadzone {
            1
        } else if diff < -deadzone {
            -1
        } else {
            0
        }
    }

    fn stick_dir(&self) -> Option<Direction> {
        let dx = self.axis_dir(ABS_X, self.abs_x);
        let dy = self.axis_dir(ABS_Y, self.abs_y);
        match (dx, dy) {
            (0, 0) => None,
            (1, 0) => Some(Direction::Right),
            (-1, 0) => Some(Direction::Left),
            (0, 1) => Some(Direction::Down),
            (0, -1) => Some(Direction::Up),
            (dx, _) if self.abs_x.abs() > self.abs_y.abs() => {
                if dx > 0 {
                    Some(Direction::Right)
                } else {
                    Some(Direction::Left)
                }
            }
            (_, dy) => {
                if dy > 0 {
                    Some(Direction::Down)
                } else {
                    Some(Direction::Up)
                }
            }
        }
    }

    fn desired_dir(&self) -> Option<Direction> {
        self.hat_dir().or_else(|| self.stick_dir())
    }

    /// Replace the tracked state with the kernel's current state read on open
    /// or after a grab change. Nothing is emitted: a button held across the
    /// handoff is suppressed in front until it is released and pressed again.
    fn apply_state(&mut self, state: DeviceState, front: bool) {
        self.held_keys.clear();
        self.keys.clear();
        self.suppressed_keys.clear();
        self.axis_ranges.clear();
        self.axis_values.clear();
        for (code, ax) in state.axes {
            self.axis_ranges.insert(
                code,
                AxisRange {
                    min: ax.min,
                    max: ax.max,
                },
            );
            self.axis_values.insert(code, ax.value);
        }
        for code in state.keys {
            self.held_keys.insert(code);
            if is_mapped_key(code) {
                self.keys.insert(code);
                if front {
                    self.suppressed_keys.insert(code);
                }
            }
        }
        self.select = self.keys.contains(&BTN_SELECT);
        self.start = self.keys.contains(&BTN_START);
        self.hat_x = *self.axis_values.get(&ABS_HAT0X).unwrap_or(&0);
        self.hat_y = *self.axis_values.get(&ABS_HAT0Y).unwrap_or(&0);
        self.abs_x = *self.axis_values.get(&ABS_X).unwrap_or(&0);
        self.abs_y = *self.axis_values.get(&ABS_Y).unwrap_or(&0);
        self.active_dir = self.desired_dir();
        self.suppressed_dir = front && self.active_dir.is_some();
        self.dir_next_repeat = 0;
        self.prev_held = false;
        self.prev_next_repeat = 0;
        self.next_held = false;
        self.next_next_repeat = 0;
    }
}

pub struct PadMapper {
    devices: HashMap<u64, DevicePolicy>,
    front: bool,
    chord_armed: bool,
}

impl PadMapper {
    fn new() -> Self {
        Self {
            devices: HashMap::new(),
            front: false,
            chord_armed: true,
        }
    }

    fn add_device(&mut self, id: u64, state: Option<DeviceState>) {
        let mut device = DevicePolicy::default();
        if let Some(state) = state {
            device.apply_state(state, self.front);
        }
        self.devices.insert(id, device);
    }

    fn remove_device(&mut self, id: u64) {
        self.devices.remove(&id);
        self.update_chord_armed(None);
    }

    fn sync_device(&mut self, id: u64, state: DeviceState, front: bool) {
        if let Some(device) = self.devices.get_mut(&id) {
            device.apply_state(state, front);
        }
    }

    fn set_device_withheld(&mut self, id: u64, withheld: bool) {
        if let Some(device) = self.devices.get_mut(&id) {
            device.withheld = withheld;
        }
    }

    fn set_front(&mut self, front: bool) {
        if self.front == front {
            return;
        }
        self.front = front;
        if front {
            for device in self.devices.values_mut() {
                for key in &device.keys {
                    device.suppressed_keys.insert(*key);
                }
                if device.active_dir.is_some() {
                    device.suppressed_dir = true;
                    device.dir_next_repeat = 0;
                }
                device.prev_next_repeat = 0;
                device.next_next_repeat = 0;
            }
        } else {
            for device in self.devices.values_mut() {
                device.suppressed_keys.clear();
                device.suppressed_dir = false;
                device.prev_next_repeat = 0;
                device.next_next_repeat = 0;
            }
        }
    }

    fn handle_raw(&mut self, device_id: u64, raw: RawEvent, now: u64, out: &mut Vec<InputEvent>) {
        let Some(device) = self.devices.get_mut(&device_id) else {
            return;
        };
        match raw.type_ {
            EV_KEY => {
                if raw.value == 0 {
                    device.held_keys.remove(&raw.code);
                } else {
                    device.held_keys.insert(raw.code);
                }
                self.handle_key(device_id, raw.code, raw.value, now, out);
            }
            EV_ABS => {
                device.axis_values.insert(raw.code, raw.value);
                match raw.code {
                    ABS_HAT0X => device.hat_x = raw.value,
                    ABS_HAT0Y => device.hat_y = raw.value,
                    ABS_X => device.abs_x = raw.value,
                    ABS_Y => device.abs_y = raw.value,
                    _ => {}
                }
                self.handle_abs(device_id, raw.code, raw.value, now, out);
            }
            _ => {}
        }
    }

    fn device_neutral(&self, device_id: u64) -> bool {
        self.devices
            .get(&device_id)
            .map(DevicePolicy::is_neutral)
            .unwrap_or(true)
    }

    fn handle_key(
        &mut self,
        device_id: u64,
        code: u16,
        value: i32,
        now: u64,
        out: &mut Vec<InputEvent>,
    ) {
        if !is_mapped_key(code) {
            return;
        }
        match value {
            1 => {
                let (newly, front) = {
                    let Some(device) = self.devices.get_mut(&device_id) else {
                        return;
                    };
                    if !device.keys.insert(code) {
                        (false, self.front)
                    } else {
                        (true, self.front)
                    }
                };
                if !newly {
                    return;
                }
                match code {
                    BTN_SELECT => {
                        if let Some(d) = self.devices.get_mut(&device_id) {
                            d.select = true;
                        }
                        self.update_chord_armed(Some(&mut *out));
                    }
                    BTN_START => {
                        if let Some(d) = self.devices.get_mut(&device_id) {
                            d.start = true;
                        }
                        self.update_chord_armed(Some(&mut *out));
                    }
                    BTN_TL if front => {
                        if let Some(d) = self.devices.get_mut(&device_id) {
                            if !d.withheld && !d.suppressed_keys.contains(&code) {
                                d.prev_held = true;
                                d.prev_next_repeat = now.saturating_add(REPEAT_DELAY_MS);
                                out.push(InputEvent::Prev);
                            }
                        }
                    }
                    BTN_TR if front => {
                        if let Some(d) = self.devices.get_mut(&device_id) {
                            if !d.withheld && !d.suppressed_keys.contains(&code) {
                                d.next_held = true;
                                d.next_next_repeat = now.saturating_add(REPEAT_DELAY_MS);
                                out.push(InputEvent::Next);
                            }
                        }
                    }
                    BTN_SOUTH if front => {
                        if let Some(d) = self.devices.get_mut(&device_id) {
                            if !d.withheld && !d.suppressed_keys.contains(&code) {
                                out.push(InputEvent::Accept);
                            }
                        }
                    }
                    BTN_EAST if front => {
                        if let Some(d) = self.devices.get_mut(&device_id) {
                            if !d.withheld && !d.suppressed_keys.contains(&code) {
                                out.push(InputEvent::Back);
                            }
                        }
                    }
                    _ => {}
                }
            }
            0 => {
                let mut chord_changed = false;
                let Some(device) = self.devices.get_mut(&device_id) else {
                    return;
                };
                device.keys.remove(&code);
                device.suppressed_keys.remove(&code);
                match code {
                    BTN_SELECT => {
                        device.select = false;
                        chord_changed = true;
                    }
                    BTN_START => {
                        device.start = false;
                        chord_changed = true;
                    }
                    BTN_TL => {
                        device.prev_held = false;
                        device.prev_next_repeat = 0;
                    }
                    BTN_TR => {
                        device.next_held = false;
                        device.next_next_repeat = 0;
                    }
                    _ => {}
                }
                if chord_changed {
                    self.update_chord_armed(Some(out));
                }
            }
            _ => {}
        }
    }

    fn update_chord_armed(&mut self, out: Option<&mut Vec<InputEvent>>) {
        let mut any_select = false;
        let mut any_start = false;
        for device in self.devices.values() {
            if device.select && !device.suppressed_keys.contains(&BTN_SELECT) {
                any_select = true;
            }
            if device.start && !device.suppressed_keys.contains(&BTN_START) {
                any_start = true;
            }
        }
        let both = any_select && any_start;
        if both {
            if self.chord_armed {
                self.chord_armed = false;
                if let Some(out) = out {
                    out.push(InputEvent::Menu);
                }
            }
        } else {
            self.chord_armed = true;
        }
    }

    fn handle_abs(
        &mut self,
        device_id: u64,
        code: u16,
        value: i32,
        now: u64,
        out: &mut Vec<InputEvent>,
    ) {
        let _ = (code, value);
        let Some(device) = self.devices.get_mut(&device_id) else {
            return;
        };
        let desired = device.desired_dir();
        if desired == device.active_dir {
            return;
        }
        let previous = device.active_dir;
        device.active_dir = desired;
        match desired {
            None => {
                device.suppressed_dir = false;
                device.dir_next_repeat = 0;
            }
            Some(dir) => {
                if device.withheld {
                    device.dir_next_repeat = 0;
                } else {
                    device.dir_next_repeat = now.saturating_add(REPEAT_DELAY_MS);
                }
                if self.front && !device.suppressed_dir && !device.withheld {
                    let _ = previous;
                    out.push(dir.to_input());
                }
            }
        }
    }

    fn tick(&mut self, now: u64, out: &mut Vec<InputEvent>) {
        if !self.front {
            return;
        }
        for device in self.devices.values_mut() {
            if device.withheld {
                continue;
            }
            if let Some(dir) = device.active_dir {
                if !device.suppressed_dir
                    && device.dir_next_repeat != 0
                    && now >= device.dir_next_repeat
                {
                    out.push(dir.to_input());
                    device.dir_next_repeat = now.saturating_add(REPEAT_INTERVAL_MS);
                }
            }
            if device.prev_held
                && !device.suppressed_keys.contains(&BTN_TL)
                && device.prev_next_repeat != 0
                && now >= device.prev_next_repeat
            {
                out.push(InputEvent::Prev);
                device.prev_next_repeat = now.saturating_add(REPEAT_INTERVAL_MS);
            }
            if device.next_held
                && !device.suppressed_keys.contains(&BTN_TR)
                && device.next_next_repeat != 0
                && now >= device.next_next_repeat
            {
                out.push(InputEvent::Next);
                device.next_next_repeat = now.saturating_add(REPEAT_INTERVAL_MS);
            }
        }
    }
}

struct HubDevice {
    id: u64,
    buffer: Vec<u8>,
    grabbed: bool,
    grab_waiting: bool,
    grab_wait_since: Option<u64>,
    handover_done: bool,
}

pub struct PadHub<B: PadBackend> {
    backend: B,
    devices: HashMap<PathBuf, HubDevice>,
    next_device_id: u64,
    mapper: PadMapper,
    front: bool,
    connected: bool,
    last_scan_ms: Option<u64>,
    last_now: u64,
}

impl PadHub<RealBackend> {
    pub fn real(input_dir: PathBuf) -> Self {
        Self::new(RealBackend::new(input_dir))
    }
}

impl<B: PadBackend> PadHub<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            devices: HashMap::new(),
            next_device_id: 1,
            mapper: PadMapper::new(),
            front: false,
            connected: false,
            last_scan_ms: None,
            last_now: 0,
        }
    }

    pub fn set_front(&mut self, front: bool) {
        self.front = front;
        self.mapper.set_front(front);
        self.update_grabs(Some(self.last_now));
    }

    pub fn is_connected(&self) -> bool {
        !self.devices.is_empty()
    }

    fn update_grabs(&mut self, now: Option<u64>) {
        let front = self.front;
        let paths: Vec<PathBuf> = self.devices.keys().cloned().collect();
        for path in paths {
            let (id, grabbed, neutral, waiting, since, done) = match self.devices.get(&path) {
                Some(d) => (
                    d.id,
                    d.grabbed,
                    self.mapper.device_neutral(d.id),
                    d.grab_waiting,
                    d.grab_wait_since,
                    d.handover_done,
                ),
                None => continue,
            };
            let desired = front;
            if grabbed == desired {
                if waiting || since.is_some() || done {
                    if let Some(d) = self.devices.get_mut(&path) {
                        d.grab_waiting = false;
                        d.grab_wait_since = None;
                        d.handover_done = false;
                    }
                }
                continue;
            }
            let mut new_waiting = waiting;
            let mut new_since = since;
            if !new_waiting || new_since.is_none() {
                new_waiting = true;
                new_since = Some(now.unwrap_or(self.last_now));
            }
            let timeout_reached = match (now, new_since) {
                (Some(n), Some(t)) => n.saturating_sub(t) >= HANDOVER_TIMEOUT_MS,
                _ => false,
            };
            let attempt = neutral || timeout_reached;
            if attempt {
                match self.backend.set_grab(&path, desired) {
                    Ok(()) => {
                        if let Some(d) = self.devices.get_mut(&path) {
                            d.grabbed = desired;
                            d.grab_waiting = false;
                            d.grab_wait_since = None;
                            d.handover_done = false;
                        }
                        // Re-read the kernel state after every grab change so a
                        // button held across the hand-off is known and
                        // suppressed in front until released and pressed again.
                        if let Some(state) = self.backend.read_state(&path) {
                            self.mapper.sync_device(id, state, front);
                        }
                    }
                    Err(GrabError::Io) => {
                        if let Some(d) = self.devices.get_mut(&path) {
                            d.grab_waiting = new_waiting;
                            d.grab_wait_since = new_since;
                            if timeout_reached {
                                // After the bounded forced hand-over, input
                                // still works even if the grab keeps failing.
                                d.handover_done = true;
                            }
                        }
                    }
                }
            } else if let Some(d) = self.devices.get_mut(&path) {
                d.grab_waiting = new_waiting;
                d.grab_wait_since = new_since;
            }
        }
    }

    fn scan_due(&self, now_ms: u64) -> bool {
        match self.last_scan_ms {
            None => true,
            Some(last) => now_ms.saturating_sub(last) >= SCAN_INTERVAL_MS || now_ms < last,
        }
    }

    fn remove_device(&mut self, path: &Path) {
        if let Some(mut device) = self.devices.remove(path) {
            if device.grabbed {
                let _ = self.backend.set_grab(path, false);
                device.grabbed = false;
            }
            self.backend.close(path);
            self.mapper.remove_device(device.id);
        }
    }

    pub fn poll(&mut self, now_ms: u64) -> Vec<PadHubEvent> {
        self.last_now = now_ms;
        let mut events = Vec::new();
        let mut inputs = Vec::new();

        if self.scan_due(now_ms) {
            self.last_scan_ms = Some(now_ms);
            let paths = self.backend.scan();
            for path in paths {
                if self.devices.contains_key(&path) {
                    continue;
                }
                if self.backend.open(&path).is_ok() {
                    let id = self.next_device_id;
                    self.next_device_id += 1;
                    let state = self.backend.read_state(&path);
                    self.mapper.add_device(id, state);
                    self.devices.insert(
                        path,
                        HubDevice {
                            id,
                            buffer: Vec::new(),
                            grabbed: false,
                            grab_waiting: false,
                            grab_wait_since: None,
                            handover_done: false,
                        },
                    );
                }
            }
        }

        // A pad appearing while the launcher is in front is grabbed before
        // any of its events are read; a held button delays that grab up to
        // the bounded hand-over timeout.
        self.update_grabs(Some(now_ms));
        let paths: Vec<PathBuf> = self.devices.keys().cloned().collect();
        for path in paths {
            let Some((id, withheld)) = self
                .devices
                .get(&path)
                .map(|d| (d.id, self.front && !d.grabbed && !d.handover_done))
            else {
                continue;
            };
            self.mapper.set_device_withheld(id, withheld);
            let mut gone = false;
            for _ in 0..64 {
                match self.backend.read(&path) {
                    Ok(bytes) if bytes.is_empty() => break,
                    Ok(bytes) => {
                        let Some(device) = self.devices.get_mut(&path) else {
                            break;
                        };
                        device.buffer.extend_from_slice(&bytes);
                        while device.buffer.len() >= RAW_EVENT_SIZE {
                            let raw_bytes: Vec<u8> =
                                device.buffer.drain(..RAW_EVENT_SIZE).collect();
                            if let Some(raw) = decode_raw(&raw_bytes) {
                                self.mapper.handle_raw(id, raw, now_ms, &mut inputs);
                            }
                        }
                    }
                    Err(ReadError::WouldBlock) => break,
                    Err(ReadError::Gone) | Err(ReadError::PermissionDenied) => {
                        gone = true;
                        break;
                    }
                    Err(ReadError::Io) => break,
                }
            }
            if gone {
                self.remove_device(&path);
            }
        }

        self.mapper.tick(now_ms, &mut inputs);
        for input in inputs {
            events.push(PadHubEvent::Input(input));
        }

        let connected = !self.devices.is_empty();
        if connected != self.connected {
            self.connected = connected;
            events.push(PadHubEvent::Connected(connected));
        }
        self.update_grabs(Some(now_ms));
        events
    }
}

impl<B: PadBackend> Drop for PadHub<B> {
    fn drop(&mut self) {
        let paths: Vec<PathBuf> = self.devices.keys().cloned().collect();
        for path in paths {
            if let Some(device) = self.devices.get(&path) {
                if device.grabbed {
                    let _ = self.backend.set_grab(&path, false);
                }
            }
            self.backend.close(&path);
        }
        self.devices.clear();
    }
}

// ---------------------------------------------------------------------------
// Real evdev backend (not exercised by tests; real grab is checked in T6e)
// ---------------------------------------------------------------------------

const IOC_NRBITS: u32 = 8;
const IOC_TYPEBITS: u32 = 8;
const IOC_SIZEBITS: u32 = 14;
const IOC_READ: u32 = 2;
const IOC_WRITE: u32 = 1;

fn ioc(dir: u32, ty: u8, nr: u8, size: usize) -> u64 {
    ((dir as u64) << (IOC_NRBITS + IOC_TYPEBITS + IOC_SIZEBITS))
        | ((ty as u64) << IOC_NRBITS)
        | (nr as u64)
        | ((size as u64) << (IOC_NRBITS + IOC_TYPEBITS))
}

fn eviocgrab() -> u64 {
    ioc(IOC_WRITE, b'E', 0x90, std::mem::size_of::<libc::c_int>())
}

fn eviocgbit(ev: u16, len: usize) -> u64 {
    ioc(IOC_READ, b'E', 0x20 + ev as u8, len)
}

fn eviocgkey(len: usize) -> u64 {
    ioc(IOC_READ, b'E', 0x18, len)
}

fn eviocgabs(axis: u16) -> u64 {
    ioc(
        IOC_READ,
        b'E',
        0x40 + axis as u8,
        std::mem::size_of::<InputAbsInfo>(),
    )
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct InputAbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

struct RealDevice {
    fd: libc::c_int,
    /// Test stand-in: a regular `/dev/input/event*` file appended by the
    /// container test (real evdev nodes are character devices checked with
    /// ioctls). Their EOF means "no more bytes yet", not device removal, and
    /// EVIOCGRAB cannot be exercised.
    fake: bool,
}

impl Drop for RealDevice {
    fn drop(&mut self) {
        if self.fd >= 0 {
            unsafe {
                libc::close(self.fd);
            }
        }
    }
}

pub struct RealBackend {
    input_dir: PathBuf,
    devices: HashMap<PathBuf, RealDevice>,
}

impl RealBackend {
    pub fn new(input_dir: PathBuf) -> Self {
        Self {
            input_dir,
            devices: HashMap::new(),
        }
    }
}

fn c_path(path: &Path) -> Option<CString> {
    CString::new(path.as_os_str().as_bytes()).ok()
}

impl PadBackend for RealBackend {
    fn scan(&mut self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        let Ok(entries) = std::fs::read_dir(&self.input_dir) else {
            return paths;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("event") && name[5..].chars().all(|c| c.is_ascii_digit()) {
                paths.push(entry.path());
            }
        }
        paths.sort();
        paths
    }

    fn open(&mut self, path: &Path) -> Result<(), OpenError> {
        if self.devices.contains_key(path) {
            return Ok(());
        }
        let Some(cpath) = c_path(path) else {
            return Err(OpenError::Io);
        };
        let fd = unsafe {
            libc::open(
                cpath.as_ptr(),
                libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            let err = std::io::Error::last_os_error();
            return Err(match err.raw_os_error() {
                Some(libc::EACCES) | Some(libc::EPERM) => OpenError::PermissionDenied,
                Some(libc::ENOENT) | Some(libc::ENODEV) => OpenError::Gone,
                _ => OpenError::Io,
            });
        }
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        let have_stat = unsafe { libc::fstat(fd, stat.as_mut_ptr()) == 0 };
        let mode = if have_stat {
            unsafe { stat.assume_init() }.st_mode & libc::S_IFMT
        } else {
            0
        };
        if have_stat && mode == libc::S_IFREG {
            self.devices
                .insert(path.to_path_buf(), RealDevice { fd, fake: true });
            return Ok(());
        }
        if !have_stat || mode != libc::S_IFCHR {
            unsafe { libc::close(fd) };
            return Err(OpenError::NotAPad);
        }
        let mut keybits = [0u8; 128];
        let request = eviocgbit(EV_KEY, keybits.len());
        let rc = unsafe { libc::ioctl(fd, request as _, keybits.as_mut_ptr()) };
        if rc < 0 {
            unsafe { libc::close(fd) };
            return Err(OpenError::NotAPad);
        }
        let mut gamepad = false;
        for code in 0x120u16..=0x13f {
            let idx = (code / 8) as usize;
            let bit = code % 8;
            if keybits[idx] & (1 << bit) != 0 {
                gamepad = true;
                break;
            }
        }
        if !gamepad {
            unsafe { libc::close(fd) };
            return Err(OpenError::NotAPad);
        }
        self.devices
            .insert(path.to_path_buf(), RealDevice { fd, fake: false });
        Ok(())
    }

    fn read(&mut self, path: &Path) -> Result<Vec<u8>, ReadError> {
        let Some(device) = self.devices.get(path) else {
            return Err(ReadError::Gone);
        };
        let mut buf = [0u8; 4096];
        let n = unsafe { libc::read(device.fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n > 0 {
            return Ok(buf[..n as usize].to_vec());
        }
        if n == 0 {
            return Err(if device.fake {
                ReadError::WouldBlock
            } else {
                ReadError::Gone
            });
        }
        let err = std::io::Error::last_os_error();
        Err(match err.raw_os_error() {
            Some(libc::EAGAIN) | Some(libc::EINTR) => ReadError::WouldBlock,
            Some(libc::ENODEV) | Some(libc::ENOENT) | Some(libc::EBADF) => ReadError::Gone,
            Some(libc::EACCES) | Some(libc::EPERM) => ReadError::PermissionDenied,
            _ => ReadError::Io,
        })
    }

    fn set_grab(&mut self, path: &Path, grab: bool) -> Result<(), GrabError> {
        let Some(device) = self.devices.get(path) else {
            return Err(GrabError::Io);
        };
        if device.fake {
            return Ok(());
        }
        let arg: usize = if grab { 1 } else { 0 };
        let rc = unsafe { libc::ioctl(device.fd, eviocgrab() as _, arg) };
        if rc < 0 {
            Err(GrabError::Io)
        } else {
            Ok(())
        }
    }

    fn close(&mut self, path: &Path) {
        self.devices.remove(path);
    }

    fn read_state(&mut self, path: &Path) -> Option<DeviceState> {
        let device = self.devices.get(path)?;
        if device.fake {
            return None;
        }
        let mut keys = Vec::new();
        let mut keybits = [0u8; 128];
        let key_req = eviocgkey(keybits.len());
        let key_rc = unsafe { libc::ioctl(device.fd, key_req as _, keybits.as_mut_ptr()) };
        if key_rc >= 0 {
            for code in 0..1024u16 {
                let idx = (code / 8) as usize;
                let bit = code % 8;
                if keybits[idx] & (1 << bit) != 0 {
                    keys.push(code);
                }
            }
        }
        let mut axes = Vec::new();
        let mut absbits = [0u8; 8];
        let bits_req = eviocgbit(EV_ABS, absbits.len());
        let bits_rc = unsafe { libc::ioctl(device.fd, bits_req as _, absbits.as_mut_ptr()) };
        let mut supported = Vec::new();
        if bits_rc >= 0 {
            for code in 0..64u16 {
                let idx = (code / 8) as usize;
                let bit = code % 8;
                if absbits[idx] & (1 << bit) != 0 {
                    supported.push(code);
                }
            }
        } else {
            for code in [
                ABS_X, ABS_Y, ABS_Z, ABS_RX, ABS_RY, ABS_RZ, ABS_GAS, ABS_BRAKE, ABS_HAT0X,
                ABS_HAT0Y,
            ] {
                supported.push(code);
            }
        }
        for code in supported {
            let mut info = InputAbsInfo::default();
            let req = eviocgabs(code);
            let rc = unsafe { libc::ioctl(device.fd, req as _, &mut info) };
            if rc >= 0 {
                axes.push((
                    code,
                    AxisState {
                        min: info.minimum,
                        max: info.maximum,
                        value: info.value,
                    },
                ));
            }
        }
        Some(DeviceState { keys, axes })
    }
}
