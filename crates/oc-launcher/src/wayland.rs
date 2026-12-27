//! Thin Wayland foreign-toplevel client. All decisions live in
//! [`crate::windows::WindowPolicy`]; this module only translates protocol
//! events and activation requests.

use crate::windows::WindowEvent;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{event_created_child, Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

pub(crate) enum ProtocolCommand {
    Activate(u64),
    Stop,
}

pub struct WaylandHandle {
    commands: Sender<ProtocolCommand>,
    wake: UnixStream,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl WaylandHandle {
    pub fn activate(&mut self, id: u64) {
        let _ = self.commands.send(ProtocolCommand::Activate(id));
        let _ = self.wake.write_all(b"x");
    }

    pub fn shutdown(mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.commands.send(ProtocolCommand::Stop);
        let _ = self.wake.write_all(b"x");
    }
}

impl Drop for WaylandHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(crate) fn spawn_wayland(events: UnboundedSender<WindowEvent>) -> Option<WaylandHandle> {
    let (read_end, write_end) = UnixStream::pair().ok()?;
    read_end.set_nonblocking(true).ok()?;
    write_end.set_nonblocking(true).ok()?;
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = stop.clone();
    let thread = std::thread::Builder::new()
        .name("oc-wayland".into())
        .spawn(move || {
            run_wayland(events, cmd_rx, read_end, stop_thread);
        })
        .ok()?;
    Some(WaylandHandle {
        commands: cmd_tx,
        wake: write_end,
        stop,
        thread: Some(thread),
    })
}

struct WaylandState {
    events: UnboundedSender<WindowEvent>,
    next_id: u64,
    proto_to_id: HashMap<u32, u64>,
    handles: HashMap<u64, ZwlrForeignToplevelHandleV1>,
    pending: HashMap<u32, PendingToplevel>,
    seat: Option<wl_seat::WlSeat>,
    manager: Option<ZwlrForeignToplevelManagerV1>,
}

#[derive(Default, Clone)]
struct PendingToplevel {
    app_id: String,
    activated: bool,
    minimized: bool,
}

fn state_flags(st: &[u8]) -> (bool, bool) {
    // Protocol enum state: maximized=0, minimized=1, activated=2,
    // fullscreen=3; the wire array carries native u32 entries.
    let mut activated = false;
    let mut minimized = false;
    for chunk in st.as_chunks::<4>().0 {
        match u32::from_ne_bytes(*chunk) {
            1 => minimized = true,
            2 => activated = true,
            _ => {}
        }
    }
    (activated, minimized)
}

impl WaylandState {
    fn new(events: UnboundedSender<WindowEvent>) -> Self {
        Self {
            events,
            next_id: 1,
            proto_to_id: HashMap::new(),
            handles: HashMap::new(),
            pending: HashMap::new(),
            seat: None,
            manager: None,
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for WaylandState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            if interface == "wl_seat" {
                let seat = registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(9), qh, ());
                state.seat = Some(seat);
            } else if interface == "zwlr_foreign_toplevel_manager_v1" {
                let manager = registry.bind::<ZwlrForeignToplevelManagerV1, _, _>(
                    name,
                    version.min(3),
                    qh,
                    (),
                );
                state.manager = Some(manager);
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } => {
                let proto = toplevel.id().protocol_id();
                let id = state.next_id;
                state.next_id += 1;
                state.proto_to_id.insert(proto, id);
                state.handles.insert(id, toplevel);
                state.pending.insert(proto, PendingToplevel::default());
            }
            zwlr_foreign_toplevel_manager_v1::Event::Finished => {
                let _ = state.events.send(WindowEvent::Disconnected);
            }
            _ => {}
        }
    }

    event_created_child!(WaylandState, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        handle: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let proto = handle.id().protocol_id();
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                if let Some(p) = state.pending.get_mut(&proto) {
                    p.app_id = app_id;
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::State { state: st } => {
                let (activated, minimized) = state_flags(&st);
                if let Some(p) = state.pending.get_mut(&proto) {
                    p.activated = activated;
                    p.minimized = minimized;
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::Done => {
                if let (Some(&id), Some(p)) =
                    (state.proto_to_id.get(&proto), state.pending.get(&proto))
                {
                    let _ = state.events.send(WindowEvent::Toplevel {
                        id,
                        app_id: p.app_id.clone(),
                        activated: p.activated,
                        minimized: p.minimized,
                    });
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::Closed => {
                if let Some(id) = state.proto_to_id.remove(&proto) {
                    state.handles.remove(&id);
                    state.pending.remove(&proto);
                    let _ = state.events.send(WindowEvent::Closed { id });
                }
            }
            _ => {}
        }
    }
}

fn drain_commands(
    conn: &Connection,
    state: &WaylandState,
    commands: &Receiver<ProtocolCommand>,
) -> bool {
    loop {
        match commands.try_recv() {
            Ok(ProtocolCommand::Activate(id)) => {
                if let (Some(handle), Some(seat)) = (state.handles.get(&id), state.seat.as_ref()) {
                    for request in activation_plan() {
                        match request {
                            ToplevelRequest::UnsetMinimized => handle.unset_minimized(),
                            ToplevelRequest::Activate => handle.activate(seat),
                        }
                    }
                    let _ = conn.flush();
                }
            }
            Ok(ProtocolCommand::Stop) => return false,
            Err(TryRecvError::Empty) => return true,
            Err(TryRecvError::Disconnected) => return false,
        }
    }
}

fn drain_wake(stream: &mut UnixStream) {
    let mut buf = [0u8; 64];
    while let Ok(n) = stream.read(&mut buf) {
        if n == 0 {
            break;
        }
    }
}

fn run_wayland(
    events: UnboundedSender<WindowEvent>,
    commands: Receiver<ProtocolCommand>,
    mut wake: UnixStream,
    stop: Arc<AtomicBool>,
) {
    let Ok(conn) = Connection::connect_to_env() else {
        let _ = events.send(WindowEvent::Disconnected);
        return;
    };
    let mut queue = conn.new_event_queue::<WaylandState>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut state = WaylandState::new(events.clone());

    // Initial global discovery then existing toplevel enumeration.
    for _ in 0..3 {
        if queue.roundtrip(&mut state).is_err() {
            let _ = events.send(WindowEvent::Disconnected);
            return;
        }
    }
    let _ = events.send(WindowEvent::Ready);

    while !stop.load(Ordering::SeqCst) {
        if queue.dispatch_pending(&mut state).is_err() {
            break;
        }
        if let Err(err) = conn.flush() {
            let _ = err;
        }
        if !drain_commands(&conn, &state, &commands) {
            break;
        }
        let mut guard = conn.prepare_read();
        let wl_fd = guard
            .as_ref()
            .map(|g| g.connection_fd().as_raw_fd())
            .unwrap_or(-1);
        let wake_fd = wake.as_raw_fd();
        let mut fds = [
            libc::pollfd {
                fd: wl_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), 2, 100) };
        if rc > 0 && fds[1].revents & libc::POLLIN != 0 {
            drain_wake(&mut wake);
        }
        if rc > 0 && fds[0].revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP) != 0 {
            if let Some(g) = guard.take() {
                if let Err(err) = g.read() {
                    match err {
                        wayland_client::backend::WaylandError::Io(io)
                            if io.kind() == std::io::ErrorKind::WouldBlock => {}
                        _ => break,
                    }
                }
            }
        } else {
            drop(guard.take());
        }
        if queue.dispatch_pending(&mut state).is_err() {
            break;
        }
        if conn.protocol_error().is_some() {
            break;
        }
        if !drain_commands(&conn, &state, &commands) {
            break;
        }
    }
    let _ = events.send(WindowEvent::Disconnected);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToplevelRequest {
    UnsetMinimized,
    Activate,
}

/// Requests needed to bring a toplevel to the front even if the policy
/// believes it is already active: unminimize first, then activate.
pub(crate) fn activation_plan() -> &'static [ToplevelRequest] {
    &[ToplevelRequest::UnsetMinimized, ToplevelRequest::Activate]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activating_a_toplevel_requests_unset_minimized_before_activate() {
        assert_eq!(
            activation_plan(),
            &[ToplevelRequest::UnsetMinimized, ToplevelRequest::Activate]
        );
    }

    #[test]
    fn state_event_tracks_minimized_and_activated_bits() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&1u32.to_ne_bytes());
        bytes.extend_from_slice(&2u32.to_ne_bytes());
        assert_eq!(state_flags(&bytes), (true, true));
        assert_eq!(state_flags(&2u32.to_ne_bytes()), (true, false));
        assert_eq!(state_flags(&[]), (false, false));
    }
}
