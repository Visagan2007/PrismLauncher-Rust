//! Wayland requires the initiating seat, pointer serial and origin surface
//! to belong to the same client. Use a guest queue on winit's display.
use std::io::Write;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use eframe::native_window::Window;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, backend::Backend,
    delegate_noop, event_created_child,
    protocol::{
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::{DndAction, WlDataDeviceManager},
        wl_data_offer::WlDataOffer,
        wl_data_source::{self, WlDataSource},
        wl_pointer::{self, WlPointer},
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
        wl_surface::WlSurface,
    },
};

const URI_LIST: &str = "text/uri-list";

pub(super) struct Source {
    state: State,
    queue: EventQueue<State>,
    // The guest backend must drop before the owner of the foreign display.
    _window: Arc<Window>,
}

#[derive(Default)]
struct State {
    seat: Option<WlSeat>,
    manager: Option<WlDataDeviceManager>,
    device: Option<WlDataDevice>,
    pointer: Option<WlPointer>,
    surface: Option<WlSurface>,
    serial: Option<u32>,
    active: Option<WlDataSource>,
}

impl Source {
    pub(super) fn new(window: Arc<Window>) -> Result<Self> {
        let RawDisplayHandle::Wayland(display) = window.display_handle()?.as_raw() else {
            anyhow::bail!("Expected a Wayland display");
        };
        // winit owns the display. Retain its window for the life of the queue.
        let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        let mut queue = connection.new_event_queue();
        let mut state = State::default();
        connection.display().get_registry(&queue.handle(), ());
        queue.roundtrip(&mut state)?;
        let seat = state.seat.as_ref().context("Missing Wayland seat")?;
        let manager = state.manager.as_ref().context("Missing Wayland data device manager")?;
        state.device = Some(manager.get_data_device(seat, &queue.handle(), ()));
        queue.roundtrip(&mut state)?;
        Ok(Self { state, queue, _window: window })
    }

    pub(super) fn dispatch(&mut self) -> Result<bool> {
        self.queue.dispatch_pending(&mut self.state)?;
        self.queue.flush()?;
        Ok(self.state.active.is_some())
    }

    pub(super) fn start(&mut self, window: &Window, uris: String) -> Result<()> {
        self.dispatch()?;
        let RawWindowHandle::Wayland(raw) = window.window_handle()?.as_raw() else {
            anyhow::bail!("Expected a Wayland surface");
        };
        let state = &mut self.state;
        ensure!(state.active.is_none(), "A world drag is already active");
        let origin = state.surface.as_ref().filter(|surface| surface.id().as_ptr().cast() == raw.surface.as_ptr())
            .context("No pointer focus on the world editor")?;
        let serial = state.serial.take().context("Missing pointer press for the world drag")?;
        let manager = state.manager.as_ref().context("Missing Wayland data device manager")?;
        let device = state.device.as_ref().context("Missing Wayland data device")?;
        let source = manager.create_data_source(&self.queue.handle(), uris);
        source.offer(URI_LIST.to_owned());
        source.set_actions(DndAction::Copy | DndAction::Move);
        device.start_drag(Some(&source), origin, None, serial);
        state.active = Some(source);
        self.queue.flush()?;
        Ok(())
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        if let Some(source) = self.state.active.take() { source.destroy(); }
        if let Some(device) = self.state.device.take() { device.release(); }
        if let Some(pointer) = self.state.pointer.take() { pointer.release(); }
        if let Some(seat) = self.state.seat.take() { seat.release(); }
        let _ = self.queue.flush();
    }
}

impl Dispatch<WlRegistry, ()> for State {
    fn event(state: &mut Self, registry: &WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, q: &QueueHandle<Self>) {
        let wl_registry::Event::Global { name, interface, version } = event else { return };
        match interface.as_str() {
            "wl_seat" if state.seat.is_none() && version >= 5 => state.seat = Some(registry.bind(name, 5, q, ())),
            "wl_data_device_manager" if version >= 3 => state.manager = Some(registry.bind(name, 3, q, ())),
            _ => (),
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(state: &mut Self, seat: &WlSeat, event: wl_seat::Event, _: &(), _: &Connection, q: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(caps) } = event {
            if caps.contains(wl_seat::Capability::Pointer) {
                state.pointer.get_or_insert_with(|| seat.get_pointer(q, ()));
            } else if let Some(pointer) = state.pointer.take() {
                pointer.release();
                state.surface = None;
                state.serial = None;
            }
        }
    }
}

impl Dispatch<WlPointer, ()> for State {
    fn event(state: &mut Self, _: &WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_pointer::Event::Enter { surface, .. } => state.surface = Some(surface),
            wl_pointer::Event::Leave { .. } => {
                state.surface = None;
                state.serial = None;
            }
            wl_pointer::Event::Button { button: 0x110, serial, state: button_state, .. } => {
                state.serial = (button_state == WEnum::Value(wl_pointer::ButtonState::Pressed)).then_some(serial);
            }
            _ => (),
        }
    }
}

impl Dispatch<WlDataSource, String> for State {
    fn event(state: &mut Self, source: &WlDataSource, event: wl_data_source::Event, uris: &String, _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } if mime_type == URI_LIST => {
                // The receiver may read slowly. Never block the render loop on its pipe.
                let bytes = uris.clone();
                std::thread::spawn(move || {
                    if let Err(error) = std::fs::File::from(fd).write_all(bytes.as_bytes()) {
                        log::warn!(target: "launcher::drag", "Write dragged world URLs: {error}");
                    }
                });
            }
            wl_data_source::Event::Cancelled | wl_data_source::Event::DndFinished => {
                source.destroy();
                state.active = None;
            }
            _ => (),
        }
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    event_created_child!(State, WlDataDevice, [0 => (WlDataOffer, ())]);

    fn event(_: &mut Self, _: &WlDataDevice, event: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        // Winit's own data device handles incoming offers.
        if let wl_data_device::Event::DataOffer { id } = event {
            id.destroy();
        }
    }
}

delegate_noop!(State: ignore WlDataOffer);
delegate_noop!(State: ignore WlDataDeviceManager);
