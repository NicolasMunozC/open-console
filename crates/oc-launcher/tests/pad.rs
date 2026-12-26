use oc_launcher::pad::*;
use oc_launcher::state::InputEvent;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;
const BTN_A: u16 = 0x130;
const BTN_B: u16 = 0x131;
const BTN_LB: u16 = 0x136;
const BTN_RB: u16 = 0x137;
const BTN_SELECT: u16 = 0x13a;
const BTN_START: u16 = 0x13b;

#[derive(Default)]
struct FakeState {
    paths: Vec<PathBuf>,
    open_errors: HashMap<PathBuf, OpenError>,
    chunks: HashMap<PathBuf, VecDeque<Vec<u8>>>,
    gone: HashSet<PathBuf>,
    grabbed: HashSet<PathBuf>,
    grab_calls: Vec<(PathBuf, bool)>,
    grab_fail: bool,
    opens: usize,
    closes: usize,
    live_keys: HashMap<PathBuf, HashSet<u16>>,
    live_axes: HashMap<PathBuf, HashMap<u16, AxisState>>,
    parse_buf: HashMap<PathBuf, Vec<u8>>,
}

#[derive(Clone, Default)]
struct FakeBackend {
    inner: Arc<Mutex<FakeState>>,
}

impl FakeBackend {
    fn add(&self, path: &str) {
        let mut s = self.inner.lock().unwrap();
        let p = PathBuf::from(path);
        if !s.paths.contains(&p) {
            s.paths.push(p);
        }
    }
    fn remove(&self, path: &str) {
        let mut s = self.inner.lock().unwrap();
        let p = PathBuf::from(path);
        s.paths.retain(|q| q != &p);
        s.gone.insert(p);
    }
    fn set_open_error(&self, path: &str, err: Option<OpenError>) {
        let mut s = self.inner.lock().unwrap();
        match err {
            Some(e) => {
                s.open_errors.insert(PathBuf::from(path), e);
            }
            None => {
                s.open_errors.remove(Path::new(path));
            }
        }
    }
    fn push_bytes(&self, path: &str, bytes: Vec<u8>) {
        let mut s = self.inner.lock().unwrap();
        s.chunks
            .entry(PathBuf::from(path))
            .or_default()
            .push_back(bytes);
    }
    fn set_axis(&self, path: &str, code: u16, min: i32, max: i32, value: i32) {
        let mut s = self.inner.lock().unwrap();
        s.live_axes
            .entry(PathBuf::from(path))
            .or_default()
            .insert(code, AxisState { min, max, value });
    }
    fn set_state(&self, path: &str, state: DeviceState) {
        let mut s = self.inner.lock().unwrap();
        let p = PathBuf::from(path);
        s.live_keys
            .insert(p.clone(), state.keys.into_iter().collect());
        let mut axes = HashMap::new();
        for (code, ax) in state.axes {
            axes.insert(code, ax);
        }
        s.live_axes.insert(p, axes);
    }
    fn pushed(&self) -> usize {
        self.inner.lock().unwrap().grab_calls.len()
    }
    fn grabs(&self) -> Vec<(PathBuf, bool)> {
        self.inner.lock().unwrap().grab_calls.clone()
    }
    fn grabbed(&self) -> HashSet<PathBuf> {
        self.inner.lock().unwrap().grabbed.clone()
    }
    fn set_grab_fail(&self, fail: bool) {
        self.inner.lock().unwrap().grab_fail = fail;
    }
    fn opens(&self) -> usize {
        self.inner.lock().unwrap().opens
    }
}

impl PadBackend for FakeBackend {
    fn scan(&mut self) -> Vec<PathBuf> {
        self.inner.lock().unwrap().paths.clone()
    }
    fn open(&mut self, path: &Path) -> Result<(), OpenError> {
        let mut s = self.inner.lock().unwrap();
        s.opens += 1;
        if let Some(err) = s.open_errors.get(path) {
            return Err(*err);
        }
        if s.gone.contains(path) || !s.paths.iter().any(|p| p == path) {
            return Err(OpenError::Gone);
        }
        Ok(())
    }
    fn read(&mut self, path: &Path) -> Result<Vec<u8>, ReadError> {
        let mut s = self.inner.lock().unwrap();
        if s.gone.contains(path) {
            return Err(ReadError::Gone);
        }
        if let Some(q) = s.chunks.get_mut(path) {
            if let Some(bytes) = q.pop_front() {
                let p = path.to_path_buf();
                let mut parsed = Vec::new();
                {
                    let buf = s.parse_buf.entry(p.clone()).or_default();
                    buf.extend_from_slice(&bytes);
                    while buf.len() >= 24 {
                        let raw: Vec<u8> = buf.drain(..24).collect();
                        let ty = u16::from_ne_bytes([raw[16], raw[17]]);
                        let code = u16::from_ne_bytes([raw[18], raw[19]]);
                        let value = i32::from_ne_bytes([raw[20], raw[21], raw[22], raw[23]]);
                        parsed.push((ty, code, value));
                    }
                }
                for (ty, code, value) in parsed {
                    match ty {
                        1 => {
                            let keys = s.live_keys.entry(p.clone()).or_default();
                            if value == 0 {
                                keys.remove(&code);
                            } else {
                                keys.insert(code);
                            }
                        }
                        3 => {
                            let axes = s.live_axes.entry(p.clone()).or_default();
                            let (min, max) = if code == 16 || code == 17 {
                                (-1, 1)
                            } else if matches!(code, 2 | 5 | 9 | 10) {
                                (0, 255)
                            } else {
                                (-32768, 32767)
                            };
                            let ax = axes.entry(code).or_insert(AxisState { min, max, value: 0 });
                            ax.value = value;
                        }
                        _ => {}
                    }
                }
                return Ok(bytes);
            }
        }
        Err(ReadError::WouldBlock)
    }
    fn set_grab(&mut self, path: &Path, grab: bool) -> Result<(), GrabError> {
        let mut s = self.inner.lock().unwrap();
        s.grab_calls.push((path.to_path_buf(), grab));
        if grab && s.grab_fail {
            return Err(GrabError::Io);
        }
        if grab {
            s.grabbed.insert(path.to_path_buf());
        } else {
            s.grabbed.remove(path);
        }
        Ok(())
    }
    fn close(&mut self, path: &Path) {
        let mut s = self.inner.lock().unwrap();
        s.closes += 1;
        s.grabbed.remove(path);
    }
    fn read_state(&mut self, path: &Path) -> Option<DeviceState> {
        let s = self.inner.lock().unwrap();
        let mut keys: Vec<u16> = s
            .live_keys
            .get(path)
            .map(|k| k.iter().copied().collect())
            .unwrap_or_default();
        keys.sort_unstable();
        let axes: Vec<(u16, AxisState)> = s
            .live_axes
            .get(path)
            .map(|m| {
                let mut v: Vec<(u16, AxisState)> = m.iter().map(|(k, v)| (*k, *v)).collect();
                v.sort_unstable_by_key(|(k, _)| *k);
                v
            })
            .unwrap_or_default();
        Some(DeviceState { keys, axes })
    }
}

fn raw_event(ty: u16, code: u16, value: i32) -> Vec<u8> {
    let mut out = vec![0u8; 16]; // struct timeval (64-bit)
    out.extend_from_slice(&ty.to_ne_bytes());
    out.extend_from_slice(&code.to_ne_bytes());
    out.extend_from_slice(&value.to_ne_bytes());
    out
}

fn key(code: u16, value: i32) -> Vec<u8> {
    raw_event(EV_KEY, code, value)
}

fn abs(code: u16, value: i32) -> Vec<u8> {
    raw_event(EV_ABS, code, value)
}

fn inputs(events: &[PadHubEvent]) -> Vec<InputEvent> {
    events
        .iter()
        .filter_map(|e| match e {
            PadHubEvent::Input(i) => Some(*i),
            _ => None,
        })
        .collect()
}

fn connected_events(events: &[PadHubEvent]) -> Vec<bool> {
    events
        .iter()
        .filter_map(|e| match e {
            PadHubEvent::Connected(c) => Some(*c),
            _ => None,
        })
        .collect()
}

const PAD: &str = "/dev/input/event20";

fn hub_with_pad() -> (PadHub<FakeBackend>, FakeBackend) {
    let fake = FakeBackend::default();
    fake.add(PAD);
    let hub = PadHub::new(fake.clone());
    (hub, fake)
}

fn press(
    hub: &mut PadHub<FakeBackend>,
    fake: &FakeBackend,
    t: u64,
    code: u16,
    value: i32,
) -> Vec<InputEvent> {
    fake.push_bytes(PAD, key(code, value));
    inputs(&hub.poll(t))
}

#[test]
fn decodes_recorded_evdev_structs_and_maps_xbox_buttons() {
    let (mut hub, fake) = hub_with_pad();
    hub.set_front(true);
    fake.push_bytes(PAD, key(BTN_A, 1));
    let ev = hub.poll(0);
    assert_eq!(inputs(&ev), vec![InputEvent::Accept]);
    assert_eq!(connected_events(&ev), vec![true]);
    assert!(hub.is_connected());
    // release, B, LB, RB
    fake.push_bytes(PAD, key(BTN_A, 0));
    fake.push_bytes(PAD, key(BTN_B, 1));
    fake.push_bytes(PAD, key(BTN_B, 0));
    fake.push_bytes(PAD, key(BTN_LB, 1));
    fake.push_bytes(PAD, key(BTN_LB, 0));
    fake.push_bytes(PAD, key(BTN_RB, 1));
    let ev = hub.poll(0);
    assert_eq!(
        inputs(&ev),
        vec![InputEvent::Back, InputEvent::Prev, InputEvent::Next]
    );
    // unknown gamepad button (X) is ignored, hardware repeat value ignored
    fake.push_bytes(PAD, key(0x133, 1));
    fake.push_bytes(PAD, key(BTN_A, 2));
    let ev = hub.poll(0);
    assert!(inputs(&ev).is_empty());
}

#[test]
fn dpad_and_left_stick_with_deadzone() {
    let (mut hub, fake) = hub_with_pad();
    hub.set_front(true);
    // D-pad hat
    fake.push_bytes(PAD, abs(0x10, -1)); // ABS_HAT0X left
    let ev = hub.poll(0);
    assert_eq!(inputs(&ev), vec![InputEvent::Left]);
    fake.push_bytes(PAD, abs(0x10, 0));
    fake.push_bytes(PAD, abs(0x11, 1)); // ABS_HAT0Y down
    let ev = hub.poll(0);
    assert_eq!(inputs(&ev), vec![InputEvent::Down]);
    fake.push_bytes(PAD, abs(0x11, 0));
    let _ = hub.poll(0);

    // Stick below dead zone does nothing, beyond it moves once
    fake.push_bytes(PAD, abs(0, STICK_DEADZONE));
    assert!(inputs(&hub.poll(0)).is_empty());
    fake.push_bytes(PAD, abs(0, STICK_DEADZONE + 1));
    assert_eq!(inputs(&hub.poll(0)), vec![InputEvent::Right]);
    fake.push_bytes(PAD, abs(0, 32767));
    assert!(inputs(&hub.poll(0)).is_empty());
    fake.push_bytes(PAD, abs(0, 0));
    let _ = hub.poll(0);
    fake.push_bytes(PAD, abs(1, -STICK_DEADZONE - 1));
    assert_eq!(inputs(&hub.poll(0)), vec![InputEvent::Up]);
    // diagonal: dominant axis only
    fake.push_bytes(PAD, abs(0, 20000));
    fake.push_bytes(PAD, abs(1, 0));
    let ev = hub.poll(0);
    assert_eq!(inputs(&ev), vec![InputEvent::Right]);
}

#[test]
fn direction_and_prev_next_repeat_after_initial_delay() {
    let (mut hub, fake) = hub_with_pad();
    hub.set_front(true);
    let ev = press(&mut hub, &fake, 1_000, BTN_LB, 1);
    assert_eq!(ev, vec![InputEvent::Prev]);
    assert!(inputs(&hub.poll(1_000 + REPEAT_DELAY_MS - 1)).is_empty());
    assert_eq!(
        inputs(&hub.poll(1_000 + REPEAT_DELAY_MS)),
        vec![InputEvent::Prev]
    );
    assert!(inputs(&hub.poll(1_000 + REPEAT_DELAY_MS + REPEAT_INTERVAL_MS - 1)).is_empty());
    assert_eq!(
        inputs(&hub.poll(1_000 + REPEAT_DELAY_MS + REPEAT_INTERVAL_MS)),
        vec![InputEvent::Prev]
    );
    // release stops repeat
    let _ = press(
        &mut hub,
        &fake,
        1_000 + REPEAT_DELAY_MS + REPEAT_INTERVAL_MS,
        BTN_LB,
        0,
    );
    assert!(inputs(&hub.poll(2_000)).is_empty());

    // D-pad hold repeats too; A does not
    fake.push_bytes(PAD, abs(0x10, 1));
    assert_eq!(inputs(&hub.poll(3_000)), vec![InputEvent::Right]);
    assert!(inputs(&hub.poll(3_000 + REPEAT_DELAY_MS - 1)).is_empty());
    assert_eq!(
        inputs(&hub.poll(3_000 + REPEAT_DELAY_MS)),
        vec![InputEvent::Right]
    );
    fake.push_bytes(PAD, abs(0x10, 0));
    let _ = hub.poll(3_500);
    let _ = press(&mut hub, &fake, 4_000, BTN_A, 1);
    let _ = press(&mut hub, &fake, 4_000, BTN_A, 0);
    assert!(inputs(&hub.poll(5_000)).is_empty());
}

#[test]
fn select_start_chord_arms_only_after_both_released() {
    let (mut hub, fake) = hub_with_pad();
    hub.set_front(false);
    assert!(press(&mut hub, &fake, 0, BTN_SELECT, 1).is_empty());
    assert_eq!(
        press(&mut hub, &fake, 0, BTN_START, 1),
        vec![InputEvent::Menu]
    );
    // held: no retrigger
    let _ = press(&mut hub, &fake, 10, BTN_START, 0);
    let _ = press(&mut hub, &fake, 10, BTN_START, 1);
    assert!(inputs(&hub.poll(20)).is_empty());
    // only one released: still disarmed
    let _ = press(&mut hub, &fake, 30, BTN_SELECT, 0);
    let _ = press(&mut hub, &fake, 30, BTN_SELECT, 1);
    assert!(inputs(&hub.poll(40)).is_empty());
    // both released -> armed again
    let _ = press(&mut hub, &fake, 50, BTN_SELECT, 0);
    let _ = press(&mut hub, &fake, 50, BTN_START, 0);
    let _ = press(&mut hub, &fake, 60, BTN_SELECT, 1);
    assert_eq!(
        press(&mut hub, &fake, 60, BTN_START, 1),
        vec![InputEvent::Menu]
    );
}

#[test]
fn input_is_ignored_while_game_is_in_front_except_chord() {
    let (mut hub, fake) = hub_with_pad();
    hub.set_front(false);
    assert!(press(&mut hub, &fake, 0, BTN_A, 1).is_empty());
    fake.push_bytes(PAD, abs(0x10, 1));
    assert!(inputs(&hub.poll(0)).is_empty());
    // chord still reaches the controller to open the menu
    let _ = press(&mut hub, &fake, 0, BTN_SELECT, 1);
    assert_eq!(
        press(&mut hub, &fake, 0, BTN_START, 1),
        vec![InputEvent::Menu]
    );
}

#[test]
fn buttons_already_pressed_when_launcher_comes_front_are_suppressed() {
    let (mut hub, fake) = hub_with_pad();
    hub.set_front(false);
    // A was pressed in the game and is still held when the launcher comes front
    let _ = press(&mut hub, &fake, 0, BTN_A, 1);
    hub.set_front(true);
    assert!(inputs(&hub.poll(10)).is_empty());
    // release clears suppression but emits nothing; next press works
    let _ = press(&mut hub, &fake, 20, BTN_A, 0);
    assert!(inputs(&hub.poll(20)).is_empty());
    assert_eq!(
        press(&mut hub, &fake, 30, BTN_A, 1),
        vec![InputEvent::Accept]
    );

    // direction held before coming front stays suppressed until neutral
    let (mut hub, fake) = hub_with_pad();
    hub.set_front(false);
    fake.push_bytes(PAD, abs(0x10, 1));
    let _ = hub.poll(0);
    hub.set_front(true);
    fake.push_bytes(PAD, abs(0x10, 0));
    let _ = hub.poll(10);
    assert!(inputs(&hub.poll(10)).is_empty());
    fake.push_bytes(PAD, abs(0x10, 1));
    assert_eq!(inputs(&hub.poll(20)), vec![InputEvent::Right]);
}

#[test]
fn hotplug_eacces_retry_and_disappearing_device() {
    let fake = FakeBackend::default();
    fake.add(PAD);
    fake.set_open_error(PAD, Some(OpenError::PermissionDenied));
    let mut hub = PadHub::new(fake.clone());
    hub.set_front(true);
    let ev = hub.poll(0);
    assert!(ev.is_empty());
    assert!(!hub.is_connected());
    let opens0 = fake.opens();
    // still EACCES on the next scan: retried, not fatal
    let ev = hub.poll(SCAN_INTERVAL_MS);
    assert!(ev.is_empty());
    assert!(fake.opens() > opens0);
    // broker fixes permissions: next scan opens and reports connected
    fake.set_open_error(PAD, None);
    let ev = hub.poll(2 * SCAN_INTERVAL_MS);
    assert_eq!(connected_events(&ev), vec![true]);
    assert!(hub.is_connected());
    assert_eq!(
        press(&mut hub, &fake, 2 * SCAN_INTERVAL_MS, BTN_A, 1),
        vec![InputEvent::Accept]
    );
    // device disappears
    fake.push_bytes(PAD, key(BTN_A, 0));
    let _ = hub.poll(2 * SCAN_INTERVAL_MS);
    fake.remove(PAD);
    let ev = hub.poll(3 * SCAN_INTERVAL_MS);
    assert_eq!(connected_events(&ev), vec![false]);
    assert!(!hub.is_connected());
    // a second pad hot-plugged later is picked up
    let pad2 = "/dev/input/event21";
    fake.add(pad2);
    let ev = hub.poll(4 * SCAN_INTERVAL_MS);
    assert_eq!(connected_events(&ev), vec![true]);
    fake.push_bytes(pad2, key(BTN_B, 1));
    assert_eq!(
        inputs(&hub.poll(4 * SCAN_INTERVAL_MS)),
        vec![InputEvent::Back]
    );
}

#[test]
fn partial_reads_are_buffered_until_a_full_record_arrives() {
    let (mut hub, fake) = hub_with_pad();
    hub.set_front(true);
    let bytes = key(BTN_A, 1);
    fake.push_bytes(PAD, bytes[..5].to_vec());
    assert!(inputs(&hub.poll(0)).is_empty());
    fake.push_bytes(PAD, bytes[5..].to_vec());
    assert_eq!(inputs(&hub.poll(0)), vec![InputEvent::Accept]);
}

#[test]
fn grab_only_while_launcher_is_in_front_and_released() {
    let (mut hub, fake) = hub_with_pad();
    let _ = hub.poll(0);
    assert!(fake.grabbed().is_empty());
    // launcher front (even with no game open): the pad belongs to the launcher
    hub.set_front(true);
    assert_eq!(fake.grabbed(), HashSet::from([PathBuf::from(PAD)]));
    // launcher behind (a source or game is in front): released
    hub.set_front(false);
    assert!(fake.grabbed().is_empty());
    hub.set_front(true);
    assert_eq!(fake.grabbed(), HashSet::from([PathBuf::from(PAD)]));
    // grab failure does not pretend to be grabbed; retried later
    fake.set_grab_fail(true);
    hub.set_front(false);
    assert!(fake.grabbed().is_empty());
    hub.set_front(true);
    assert!(fake.grabbed().is_empty());
    fake.set_grab_fail(false);
    fake.push_bytes(PAD, key(BTN_B, 0));
    let _ = hub.poll(0);
    assert_eq!(fake.grabbed(), HashSet::from([PathBuf::from(PAD)]));
    // dropping hub releases grabs and closes fds (crash path releases via fd close)
    drop(hub);
    assert!(fake.grabbed().is_empty());
    assert_eq!(fake.grabs().last().unwrap(), &(PathBuf::from(PAD), false));
    assert!(fake.pushed() > 0);
}

#[test]
fn randomized_grab_invariant_only_grabs_in_front_and_waits_for_neutral() {
    let (mut hub, fake) = hub_with_pad();
    let _ = hub.poll(0);
    let mut seed = 0x1234_5678u64;
    let mut front = false;
    let mut key_down = false;
    for step in 0..300 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        match seed % 4 {
            0 => {
                front = !front;
                hub.set_front(front);
            }
            1 if !key_down => {
                key_down = true;
                fake.push_bytes(PAD, key(BTN_A, 1));
                let _ = hub.poll(step * SCAN_INTERVAL_MS);
            }
            2 if key_down => {
                key_down = false;
                fake.push_bytes(PAD, key(BTN_A, 0));
                let _ = hub.poll(step * SCAN_INTERVAL_MS);
            }
            _ => {
                let _ = hub.poll(step * 1000);
            }
        }
        let grabbed = fake.grabbed();
        let pad = HashSet::from([PathBuf::from(PAD)]);
        if !key_down && !front {
            assert!(grabbed.is_empty(), "grabbed while behind at step {step}");
        } else if !key_down && front {
            assert_eq!(grabbed, pad, "neutral in front not grabbed at step {step}");
        } else if !grabbed.is_empty() {
            assert_eq!(grabbed, pad);
        }
    }
}

#[test]
fn grab_policy_table_waits_for_every_button_and_axis_to_be_neutral() {
    let (mut hub, fake) = hub_with_pad();
    let _ = hub.poll(0);
    // A non-mapped button held before the launcher comes front delays the grab
    // until it is released (the game saw its press before the grab).
    let x_button = 0x133;
    let _ = press(&mut hub, &fake, 0, x_button, 1);
    hub.set_front(true);
    assert!(fake.grabbed().is_empty());
    let _ = press(&mut hub, &fake, 10, x_button, 0);
    assert_eq!(fake.grabbed(), HashSet::from([PathBuf::from(PAD)]));
    // A mapped key pressed while grabbed keeps the grab even when the
    // launcher starts giving way; only its release releases the grab.
    let _ = press(&mut hub, &fake, 20, BTN_A, 1);
    hub.set_front(false);
    assert_eq!(fake.grabbed(), HashSet::from([PathBuf::from(PAD)]));
    let _ = press(&mut hub, &fake, 30, BTN_A, 0);
    assert!(fake.grabbed().is_empty());
    // An axis held before coming front also delays the grab until neutral.
    let _ = press(&mut hub, &fake, 40, BTN_B, 1);
    let _ = press(&mut hub, &fake, 40, BTN_B, 0);
    fake.push_bytes(PAD, abs(0x02, 200));
    let _ = hub.poll(50);
    hub.set_front(true);
    assert!(fake.grabbed().is_empty());
    fake.push_bytes(PAD, abs(0x02, 0));
    let _ = hub.poll(60);
    assert_eq!(fake.grabbed(), HashSet::from([PathBuf::from(PAD)]));
    // A pad that appears while the launcher is in front is grabbed at once.
    let pad2 = "/dev/input/event21";
    fake.add(pad2);
    let _ = hub.poll(180);
    assert_eq!(
        fake.grabbed(),
        HashSet::from([PathBuf::from(PAD), PathBuf::from(pad2)])
    );
}

#[test]
fn real_backend_accepts_a_fake_regular_event_file_as_test_pad() {
    let dir = std::env::temp_dir().join(format!("oc-pad-fake-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("event90");
    std::fs::File::create(&path).unwrap();
    let mut hub = PadHub::real(dir.clone());
    hub.set_front(true);
    assert!(
        connected_events(&hub.poll(0)).contains(&true),
        "fake regular event file was not recognised as a pad"
    );
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    use std::io::Write;
    file.write_all(&key(BTN_A, 1)).unwrap();
    file.flush().unwrap();
    let events = hub.poll(30);
    assert_eq!(inputs(&events), vec![InputEvent::Accept]);
    // EOF on a regular file is not device disappearance; the pad stays open.
    let quiet = hub.poll(60);
    assert!(connected_events(&quiet).is_empty());
    assert!(hub.is_connected());
    // Grab on a fake file succeeds without exercising evdev ioctls.
    hub.poll(90);
    drop(hub);
    let _ = std::fs::remove_dir_all(&dir);
}

fn press_at(
    hub: &mut PadHub<FakeBackend>,
    fake: &FakeBackend,
    path: &str,
    t: u64,
    code: u16,
    value: i32,
) -> Vec<InputEvent> {
    fake.push_bytes(path, key(code, value));
    inputs(&hub.poll(t))
}

#[test]
fn stick_drift_never_locks_the_pad() {
    let (mut hub, fake) = hub_with_pad();
    hub.set_front(false);
    let _ = hub.poll(0);
    fake.push_bytes(PAD, abs(ABS_X, 300));
    let _ = hub.poll(10);
    hub.set_front(true);
    let _ = hub.poll(20);
    assert_eq!(
        press(&mut hub, &fake, 100, BTN_A, 1),
        vec![InputEvent::Accept]
    );
    let _ = press(&mut hub, &fake, 150, BTN_A, 0);
    hub.set_front(false);
    let _ = hub.poll(2000);
    assert!(fake.grabbed().is_empty());
}

#[test]
fn rest_thresholds_scale_with_reported_stick_and_trigger_ranges() {
    let (mut hub, fake) = hub_with_pad();
    // Narrow stick range -1000..1000: rest is ~244, value 200 rests.
    fake.set_axis(PAD, ABS_X, -1000, 1000, 200);
    hub.set_front(true);
    let _ = hub.poll(0);
    assert_eq!(fake.grabbed(), HashSet::from([PathBuf::from(PAD)]));
    hub.set_front(false);
    let _ = hub.poll(10);
    assert!(fake.grabbed().is_empty());
    // Value 300 on the same range is beyond rest: no immediate grab, forced after 1 s.
    fake.push_bytes(PAD, abs(ABS_X, 300));
    let _ = hub.poll(20);
    hub.set_front(true);
    let _ = hub.poll(30);
    assert!(
        fake.grabbed().is_empty(),
        "deflection above scaled rest grabbed immediately"
    );
    let _ = hub.poll(1030);
    assert_eq!(fake.grabbed(), HashSet::from([PathBuf::from(PAD)]));

    // Trigger range 0..1000: <=10% rests, >10% does not.
    let (mut hub, fake) = hub_with_pad();
    fake.set_axis(PAD, 0x02, 0, 1000, 100);
    hub.set_front(true);
    let _ = hub.poll(0);
    assert_eq!(fake.grabbed(), HashSet::from([PathBuf::from(PAD)]));
    hub.set_front(false);
    let _ = hub.poll(10);
    fake.push_bytes(PAD, abs(0x02, 101));
    let _ = hub.poll(20);
    hub.set_front(true);
    let _ = hub.poll(30);
    assert!(
        fake.grabbed().is_empty(),
        "trigger above 10% grabbed immediately"
    );
    let _ = hub.poll(1030);
    assert_eq!(fake.grabbed(), HashSet::from([PathBuf::from(PAD)]));
}

#[test]
fn forced_handover_after_one_second_both_directions_and_held_button_suppressed() {
    let (mut hub, fake) = hub_with_pad();
    hub.set_front(false);
    let _ = hub.poll(0);
    // A is held while the game owns the pad.
    assert!(press(&mut hub, &fake, 0, BTN_A, 1).is_empty());
    hub.set_front(true);
    assert!(fake.grabbed().is_empty());
    let ev = hub.poll(500);
    assert!(ev.is_empty());
    assert!(fake.grabbed().is_empty(), "grabbed before 1 s while held");
    let ev = hub.poll(1000);
    assert_eq!(fake.grabbed(), HashSet::from([PathBuf::from(PAD)]));
    assert!(inputs(&ev).is_empty(), "held button acted on forced grab");
    // Still held after the grab: no action until released and pressed again.
    assert!(press(&mut hub, &fake, 1100, BTN_A, 2).is_empty());
    let _ = press(&mut hub, &fake, 1150, BTN_A, 0);
    assert_eq!(
        press(&mut hub, &fake, 1200, BTN_A, 1),
        vec![InputEvent::Accept]
    );
    let _ = press(&mut hub, &fake, 1210, BTN_A, 0);
    // Hold A in the launcher, then move to the game: release grab after 1 s.
    assert_eq!(
        press(&mut hub, &fake, 1300, BTN_A, 1),
        vec![InputEvent::Accept]
    );
    hub.set_front(false);
    let _ = hub.poll(1800);
    assert!(
        !fake.grabbed().is_empty(),
        "released grab before 1 s while held"
    );
    let _ = hub.poll(2300);
    assert!(
        fake.grabbed().is_empty(),
        "did not release grab after 1 s with button held"
    );
    let _ = press(&mut hub, &fake, 2400, BTN_A, 0);
    hub.set_front(true);
    let _ = hub.poll(2410);
    assert_eq!(fake.grabbed(), HashSet::from([PathBuf::from(PAD)]));
    assert_eq!(
        press(&mut hub, &fake, 2500, BTN_A, 1),
        vec![InputEvent::Accept]
    );
}

#[test]
fn select_start_chord_works_with_drift_stuck_button_two_pads_and_hotplug() {
    let (mut hub, fake) = hub_with_pad();
    let pad2 = "/dev/input/event21";
    fake.add(pad2);
    fake.push_bytes(PAD, abs(ABS_X, 300));
    fake.push_bytes(PAD, key(0x133, 1)); // stuck third button
    hub.set_front(false);
    let _ = hub.poll(0);

    // Behind (game front): chord on the second pad with pad1 drifting/stuck.
    assert!(press_at(&mut hub, &fake, pad2, 10, BTN_SELECT, 1).is_empty());
    assert_eq!(
        press_at(&mut hub, &fake, pad2, 10, BTN_START, 1),
        vec![InputEvent::Menu]
    );
    let _ = press_at(&mut hub, &fake, pad2, 20, BTN_START, 0);
    let _ = press_at(&mut hub, &fake, pad2, 20, BTN_SELECT, 0);

    // In front: chord works on the stuck/drifting pad even before its forced grab.
    hub.set_front(true);
    let _ = hub.poll(30);
    assert!(press_at(&mut hub, &fake, PAD, 40, BTN_SELECT, 1).is_empty());
    assert_eq!(
        press_at(&mut hub, &fake, PAD, 40, BTN_START, 1),
        vec![InputEvent::Menu]
    );
    let _ = press_at(&mut hub, &fake, PAD, 50, BTN_START, 0);
    let _ = press_at(&mut hub, &fake, PAD, 50, BTN_SELECT, 0);
    // After 1 s both pads are grabbed despite pad1's stuck button/drift.
    let _ = hub.poll(1030);
    assert_eq!(
        fake.grabbed(),
        HashSet::from([PathBuf::from(PAD), PathBuf::from(pad2)])
    );
    assert!(press_at(&mut hub, &fake, pad2, 1040, BTN_SELECT, 1).is_empty());
    assert_eq!(
        press_at(&mut hub, &fake, pad2, 1040, BTN_START, 1),
        vec![InputEvent::Menu]
    );
    let _ = press_at(&mut hub, &fake, pad2, 1050, BTN_START, 0);
    let _ = press_at(&mut hub, &fake, pad2, 1050, BTN_SELECT, 0);

    // Pad vanishes while the launcher is in front; chord still works on the other.
    fake.remove(pad2);
    let _ = hub.poll(1060);
    assert!(press_at(&mut hub, &fake, PAD, 1070, BTN_SELECT, 1).is_empty());
    assert_eq!(
        press_at(&mut hub, &fake, PAD, 1070, BTN_START, 1),
        vec![InputEvent::Menu]
    );
    let _ = press_at(&mut hub, &fake, PAD, 1080, BTN_START, 0);
    let _ = press_at(&mut hub, &fake, PAD, 1080, BTN_SELECT, 0);

    // Pad appears while the launcher is in front: grabbed at once and chord works.
    let pad3 = "/dev/input/event22";
    fake.add(pad3);
    let _ = hub.poll(1200);
    assert!(fake.grabbed().contains(&PathBuf::from(pad3)));
    assert!(press_at(&mut hub, &fake, pad3, 1210, BTN_SELECT, 1).is_empty());
    assert_eq!(
        press_at(&mut hub, &fake, pad3, 1210, BTN_START, 1),
        vec![InputEvent::Menu]
    );
    let _ = press_at(&mut hub, &fake, pad3, 1220, BTN_START, 0);
    let _ = press_at(&mut hub, &fake, pad3, 1220, BTN_SELECT, 0);

    // Behind: all pads vanish, then a fresh pad appears and the chord works.
    hub.set_front(false);
    fake.remove(PAD);
    fake.remove(pad3);
    let _ = hub.poll(1300);
    let pad4 = "/dev/input/event23";
    fake.add(pad4);
    let _ = hub.poll(1400);
    assert!(press_at(&mut hub, &fake, pad4, 1410, BTN_SELECT, 1).is_empty());
    assert_eq!(
        press_at(&mut hub, &fake, pad4, 1410, BTN_START, 1),
        vec![InputEvent::Menu]
    );
}

#[test]
fn initial_state_is_read_when_pad_opens_and_after_grab_changes() {
    let (mut hub, fake) = hub_with_pad();
    fake.set_state(
        PAD,
        DeviceState {
            keys: vec![BTN_A],
            axes: vec![(
                ABS_X,
                AxisState {
                    min: -32768,
                    max: 32767,
                    value: 300,
                },
            )],
        },
    );
    hub.set_front(true);
    let ev = hub.poll(0);
    assert!(inputs(&ev).is_empty());
    assert!(
        fake.grabbed().is_empty(),
        "grabbed immediately with a button already held at open"
    );
    let ev = hub.poll(1000);
    assert_eq!(fake.grabbed(), HashSet::from([PathBuf::from(PAD)]));
    assert!(inputs(&ev).is_empty(), "held A acted after forced grab");
    let _ = press(&mut hub, &fake, 1100, BTN_A, 0);
    assert_eq!(
        press(&mut hub, &fake, 1200, BTN_A, 1),
        vec![InputEvent::Accept]
    );

    // State is also read after a grab change: a button held at grab time is
    // suppressed until released and pressed again.
    let (mut hub, fake) = hub_with_pad();
    hub.set_front(false);
    let _ = hub.poll(0);
    fake.set_state(
        PAD,
        DeviceState {
            keys: vec![BTN_B],
            axes: Vec::new(),
        },
    );
    hub.set_front(true);
    let _ = hub.poll(10);
    assert_eq!(fake.grabbed(), HashSet::from([PathBuf::from(PAD)]));
    assert!(press(&mut hub, &fake, 20, BTN_B, 2).is_empty());
    let _ = press(&mut hub, &fake, 30, BTN_B, 0);
    assert_eq!(press(&mut hub, &fake, 40, BTN_B, 1), vec![InputEvent::Back]);
}

#[test]
fn input_is_withheld_while_waiting_for_the_grab_except_the_chord() {
    let (mut hub, fake) = hub_with_pad();
    hub.set_front(false);
    let _ = hub.poll(0);
    // A stuck third button keeps the launcher waiting to grab the pad.
    let _ = press(&mut hub, &fake, 0, 0x133, 1);
    hub.set_front(true);
    let _ = hub.poll(10);
    assert!(fake.grabbed().is_empty());
    // A fresh A press while waiting must not act in the launcher.
    assert!(press(&mut hub, &fake, 20, BTN_A, 1).is_empty());
    let _ = press(&mut hub, &fake, 30, BTN_A, 0);
    // SELECT+START still works while waiting.
    assert!(press(&mut hub, &fake, 40, BTN_SELECT, 1).is_empty());
    assert_eq!(
        press(&mut hub, &fake, 40, BTN_START, 1),
        vec![InputEvent::Menu]
    );
    let _ = press(&mut hub, &fake, 50, BTN_START, 0);
    let _ = press(&mut hub, &fake, 50, BTN_SELECT, 0);
    // After the 1 s forced hand-over the pad is grabbed and A works again.
    let _ = hub.poll(1000);
    assert_eq!(fake.grabbed(), HashSet::from([PathBuf::from(PAD)]));
    assert_eq!(
        press(&mut hub, &fake, 1100, BTN_A, 1),
        vec![InputEvent::Accept]
    );

    // If the grab fails for good, input still works after the timeout.
    let (mut hub, fake) = hub_with_pad();
    fake.set_grab_fail(true);
    hub.set_front(false);
    let _ = hub.poll(0);
    let _ = press(&mut hub, &fake, 0, 0x133, 1);
    hub.set_front(true);
    let _ = hub.poll(10);
    assert!(fake.grabbed().is_empty());
    assert!(press(&mut hub, &fake, 20, BTN_A, 1).is_empty());
    let _ = press(&mut hub, &fake, 30, BTN_A, 0);
    let _ = hub.poll(1000);
    assert!(fake.grabbed().is_empty());
    assert_eq!(
        press(&mut hub, &fake, 1100, BTN_A, 1),
        vec![InputEvent::Accept]
    );
}
