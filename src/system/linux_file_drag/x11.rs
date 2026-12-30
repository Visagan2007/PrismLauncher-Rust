//! XDND source for the selected world folders. The private X connection owns
//! the selection and grabs, so disconnecting also cleans up aborted drags.
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use eframe::native_window::Window;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::{Event, xproto::*};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        XdndAware, XdndProxy, XdndSelection, XdndEnter, XdndLeave, XdndPosition,
        XdndStatus, XdndDrop, XdndFinished, XdndActionCopy, XdndActionMove,
        XdndActionList, TARGETS, URI_LIST: b"text/uri-list",
    }
}

const PROTOCOL_VERSION: u32 = 5;
const DROP_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) fn start(window: &Window, uris: String) -> Result<()> {
    let source = match window.window_handle()?.as_raw() {
        RawWindowHandle::Xlib(handle) => u32::try_from(handle.window)?,
        RawWindowHandle::Xcb(handle) => handle.window.get(),
        _ => anyhow::bail!("Expected an X11 window"),
    };
    let mut drag = Drag::new(source, uris)?;
    let mut status = drag.grab()?;
    if status == GrabStatus::ALREADY_GRABBED {
        // A button press can give winit an implicit grab. Only its owning
        // connection can release it before our dedicated source takes over.
        release_implicit_grab(window)?;
        status = drag.grab()?;
    }
    ensure!(status == GrabStatus::SUCCESS, "Could not start the X11 file drag");
    if !button_down(drag.connection.query_pointer(drag.root)?.reply()?.mask) {
        return Ok(());
    }
    std::thread::Builder::new().name("world-drag-x11".into()).spawn(move || {
        if let Err(error) = drag.run() {
            log::warn!(target: "launcher::drag", "X11 world drag ended: {error:#}");
        }
    })?;
    Ok(())
}

fn release_implicit_grab(window: &Window) -> Result<()> {
    let handle = window.display_handle()?;
    let RawDisplayHandle::Xlib(display) = handle.as_raw() else {
        anyhow::bail!("Could not release the X11 window's implicit pointer grab");
    };
    let display = display.display.context("Missing X11 display")?.as_ptr();
    // SAFETY: winit supplies a live Xlib Display for this borrowed window.
    // Call only on its UI thread, keep the library loaded for both calls, and
    // never pass a borrowed display pointer to the background worker.
    unsafe {
        let xlib = libloading::Library::new("libX11.so.6")?;
        let ungrab = xlib.get::<unsafe extern "C" fn(*mut libc::c_void, libc::c_ulong) -> libc::c_int>(b"XUngrabPointer")?;
        let sync = xlib.get::<unsafe extern "C" fn(*mut libc::c_void, libc::c_int) -> libc::c_int>(b"XSync")?;
        ungrab(display, 0);
        sync(display, 0);
    }
    Ok(())
}

fn button_down(mask: KeyButMask) -> bool {
    u16::from(mask) & u16::from(KeyButMask::BUTTON1) != 0
}

#[derive(Clone, Copy, PartialEq)]
struct Target {
    window: u32,
    receiver: u32,
    version: u32,
}

struct Drag {
    connection: RustConnection,
    atoms: Atoms,
    root: u32,
    source: u32,
    uris: String,
    target: Option<Target>,
    accepted: bool,
    awaiting_status: bool,
    pending_motion: bool,
    dropped: Option<Instant>,
    timestamp: Timestamp,
}

impl Drag {
    fn new(window: u32, uris: String) -> Result<Self> {
        let (connection, _) = x11rb::connect(None)?;
        let root = connection.get_geometry(window)?.reply()?.root;
        let atoms = Atoms::new(&connection)?.reply()?;
        let source = connection.generate_id()?;
        connection.create_window(
            COPY_DEPTH_FROM_PARENT, source, root, 0, 0, 1, 1, 0, WindowClass::INPUT_ONLY,
            NONE, &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?.check()?;
        // An oversized property would require incremental X selection transfer.
        ensure!(uris.len() <= connection.maximum_request_bytes().saturating_sub(32),
            "The selected world paths exceed the X11 transfer limit");
        connection.change_property32(
            PropMode::REPLACE, source, atoms.XdndActionList, AtomEnum::ATOM,
            &[atoms.XdndActionCopy, atoms.XdndActionMove],
        )?.check()?;
        // Use the server's clock, including for a drag that starts over a target.
        let timestamp = loop {
            if let Event::PropertyNotify(event) = connection.wait_for_event()?
                && event.atom == atoms.XdndActionList
            {
                break event.time;
            }
        };
        Ok(Self {
            connection, atoms, root, source, uris, target: None,
            accepted: false, awaiting_status: false, pending_motion: false,
            dropped: None, timestamp,
        })
    }

    fn grab(&self) -> Result<GrabStatus> {
        let reply = self.connection.grab_pointer(
            false, self.root, EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION,
            GrabMode::ASYNC, GrabMode::ASYNC, NONE, NONE, CURRENT_TIME,
        )?.reply()?;
        Ok(reply.status)
    }

    fn property(&self, window: u32, atom: Atom, kind: AtomEnum) -> Option<u32> {
        let reply = self.connection.get_property(false, window, atom, kind, 0, 1)
            .ok()?.reply().ok()?;
        reply.value32()?.next()
    }

    fn find_target(&self, mut window: u32) -> Result<Option<Target>> {
        // Walk through window-manager decorations to the XDND-aware client.
        // A proxy is valid only when its own XdndProxy property points to itself.
        for _ in 0..32 {
            if window == NONE {
                break;
            }
            let receiver = self.property(window, self.atoms.XdndProxy, AtomEnum::WINDOW)
                .filter(|proxy| self.property(*proxy, self.atoms.XdndProxy, AtomEnum::WINDOW) == Some(*proxy))
                .unwrap_or(window);
            if let Some(version) = self.property(receiver, self.atoms.XdndAware, AtomEnum::ATOM)
                && version >= 3
            {
                return Ok(Some(Target { window, receiver, version: version.min(PROTOCOL_VERSION) }));
            }
            let Ok(reply) = self.connection.query_pointer(window)?.reply() else { break };
            window = reply.child;
        }
        Ok(None)
    }

    fn message(&self, target: Target, kind: Atom, data: [u32; 4]) -> Result<()> {
        let event = ClientMessageEvent::new(
            32, target.window, kind, [self.source, data[0], data[1], data[2], data[3]],
        );
        self.connection.send_event(false, target.receiver, EventMask::NO_EVENT, event)?.ignore_error();
        self.connection.flush()?;
        Ok(())
    }

    fn leave(&mut self) -> Result<()> {
        if let Some(target) = self.target.take() {
            self.message(target, self.atoms.XdndLeave, [0; 4])?;
        }
        self.accepted = false;
        self.awaiting_status = false;
        self.pending_motion = false;
        Ok(())
    }

    fn position(&mut self) -> Result<()> {
        let pointer = self.connection.query_pointer(self.root)?.reply()?;
        let target = self.find_target(pointer.child)?;
        if target != self.target {
            self.leave()?;
            self.target = target;
            if let Some(target) = target {
                self.message(target, self.atoms.XdndEnter, [
                    target.version << 24, self.atoms.URI_LIST, 0, 0,
                ])?;
            }
        }
        if let Some(target) = target {
            // XDND allows only one outstanding position per target. Collapse
            // motion events while a busy file manager evaluates the previous one.
            if self.awaiting_status {
                self.pending_motion = true;
                return Ok(());
            }
            self.awaiting_status = true;
            self.pending_motion = false;
            let action = if u16::from(pointer.mask) & u16::from(KeyButMask::CONTROL) != 0 {
                self.atoms.XdndActionCopy
            } else {
                self.atoms.XdndActionMove
            };
            let xy = u32::from(pointer.root_x as u16) << 16 | u32::from(pointer.root_y as u16);
            self.message(target, self.atoms.XdndPosition, [0, xy, self.timestamp, action])?;
        }
        Ok(())
    }

    fn transfer(&self, request: SelectionRequestEvent) -> Result<()> {
        let mut property = request.property;
        let conn = &self.connection;
        if request.selection != self.atoms.XdndSelection || property == NONE {
            property = NONE;
        } else if request.target == self.atoms.URI_LIST {
            conn.change_property8(
                PropMode::REPLACE, request.requestor, property, self.atoms.URI_LIST, self.uris.as_bytes(),
            )?.ignore_error();
        } else if request.target == self.atoms.TARGETS {
            conn.change_property32(
                PropMode::REPLACE, request.requestor, property, AtomEnum::ATOM,
                &[self.atoms.TARGETS, self.atoms.URI_LIST],
            )?.ignore_error();
        } else {
            property = NONE;
        }
        let event = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT, sequence: 0, time: request.time,
            requestor: request.requestor, selection: request.selection, target: request.target, property,
        };
        conn.send_event(false, request.requestor, EventMask::NO_EVENT, event)?.ignore_error();
        conn.flush()?;
        Ok(())
    }

    fn run(&mut self) -> Result<()> {
        self.connection.set_selection_owner(self.source, self.atoms.XdndSelection, self.timestamp)?.check()?;
        self.connection.grab_keyboard(
            false, self.root, CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC,
        )?.reply()?;
        self.position()?;
        let mut last_activity = Instant::now();
        while self.dropped.is_none_or(|when| when.elapsed() < DROP_TIMEOUT) {
            let Some(event) = self.connection.poll_for_event()? else {
                // Recover even if a device disappears without a release event.
                if self.dropped.is_none() && last_activity.elapsed() >= Duration::from_secs(1) {
                    if !button_down(self.connection.query_pointer(self.root)?.reply()?.mask) {
                        break;
                    }
                    last_activity = Instant::now();
                }
                std::thread::sleep(Duration::from_millis(8));
                continue;
            };
            match event {
                Event::SelectionClear(_) => break,
                Event::SelectionRequest(request) => self.transfer(request)?,
                Event::ClientMessage(event) if event.format == 32 => {
                    let data = event.data.as_data32();
                    if self.target.is_some_and(|target| data[0] == target.window) {
                        if event.type_ == self.atoms.XdndStatus {
                            self.awaiting_status = false;
                            self.accepted = data[1] & 1 != 0;
                            if self.pending_motion && self.dropped.is_none() {
                                self.position()?;
                            }
                        } else if event.type_ == self.atoms.XdndFinished && self.dropped.is_some() {
                            break;
                        }
                    }
                }
                Event::MotionNotify(event) if self.dropped.is_none() => {
                    self.timestamp = event.time;
                    self.position()?;
                }
                Event::KeyPress(event) | Event::KeyRelease(event) if self.dropped.is_none() => {
                    // XK_Escape. Respect the server's keymap rather than assuming keycode 9.
                    let keys = self.connection.get_keyboard_mapping(event.detail, 1)?.reply()?;
                    if keys.keysyms.first() == Some(&0xff1b) {
                        break;
                    }
                    self.timestamp = event.time;
                    self.position()?;
                }
                Event::ButtonRelease(event) if event.detail == 1 && self.dropped.is_none() => {
                    self.connection.ungrab_pointer(event.time)?.ignore_error();
                    self.connection.ungrab_keyboard(event.time)?.ignore_error();
                    self.connection.flush()?;
                    if let Some(target) = self.target.filter(|_| self.accepted) {
                        self.message(target, self.atoms.XdndDrop, [0, event.time, 0, 0])?;
                        self.dropped = Some(Instant::now());
                    } else {
                        break;
                    }
                }
                _ => {}
            }
        }
        if self.dropped.is_none() {
            self.leave()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn mouse(args: &[&str]) -> Result<()> {
        ensure!(Command::new("xdotool").args(args).status()?.success(), "Send X11 mouse event");
        Ok(())
    }

    #[test]
    #[ignore = "requires a private X11 display and xdotool"]
    fn x11_world_drag_delivers_multiple_uris_to_an_xdnd_target() -> Result<()> {
        let (conn, screen) = x11rb::connect(None)?;
        let root = conn.setup().roots[screen].root;
        let atoms = Atoms::new(&conn)?.reply()?;
        let target = conn.generate_id()?;
        conn.create_window(
            COPY_DEPTH_FROM_PARENT, target, root, 90, 90, 100, 100, 0, WindowClass::INPUT_OUTPUT,
            NONE, &CreateWindowAux::new().override_redirect(1),
        )?.check()?;
        conn.change_property32(PropMode::REPLACE, target, atoms.XdndAware, AtomEnum::ATOM, &[5])?.check()?;
        conn.map_window(target)?.check()?;

        let uris = "file:///tmp/World%201\r\nfile:///tmp/World%202\r\n";
        let mut drag = Drag::new(root, uris.into())?;
        mouse(&["mousemove", "10", "10", "mousedown", "1"])?;
        let grab = drag.grab()?;
        ensure!(grab == GrabStatus::SUCCESS, "Acquire the test drag");
        let worker = std::thread::spawn(move || drag.run());
        mouse(&["mousemove", "100", "100"])?;
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut accepted = false;
        let mut received = false;
        while Instant::now() < deadline {
            match conn.poll_for_event()? {
                Some(Event::ClientMessage(event)) => {
                    let data = event.data.as_data32();
                    if event.type_ == atoms.XdndEnter {
                        assert_eq!(data[2], atoms.URI_LIST);
                    } else if event.type_ == atoms.XdndPosition && !accepted {
                        assert_eq!(data[4], atoms.XdndActionMove);
                        let status = ClientMessageEvent::new(
                            32, data[0], atoms.XdndStatus, [target, 1, 0, 0, atoms.XdndActionMove],
                        );
                        conn.send_event(false, data[0], EventMask::NO_EVENT, status)?.check()?;
                        accepted = true;
                        // The target response is delivered on the source's event thread.
                        std::thread::sleep(Duration::from_millis(50));
                        mouse(&["mouseup", "1"])?;
                    } else if event.type_ == atoms.XdndDrop {
                        conn.convert_selection(target, atoms.XdndSelection, atoms.URI_LIST, atoms.URI_LIST, data[2])?.check()?;
                    }
                }
                Some(Event::SelectionNotify(event)) => {
                    assert_eq!(event.property, atoms.URI_LIST);
                    let value = conn.get_property(false, target, event.property, atoms.URI_LIST, 0, 1024)?.reply()?.value;
                    assert_eq!(value, uris.as_bytes());
                    let owner = conn.get_selection_owner(atoms.XdndSelection)?.reply()?.owner;
                    let finished = ClientMessageEvent::new(
                        32, owner, atoms.XdndFinished, [target, 1, atoms.XdndActionMove, 0, 0],
                    );
                    conn.send_event(false, owner, EventMask::NO_EVENT, finished)?.check()?;
                    received = true;
                    break;
                }
                _ => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        if !accepted {
            mouse(&["mouseup", "1"])?;
        }
        ensure!(received, "The X11 test target did not receive the world folders");
        worker.join().expect("X11 drag worker")?;
        assert_eq!(conn.get_selection_owner(atoms.XdndSelection)?.reply()?.owner, NONE);
        Ok(())
    }
}
