use std::cell::RefCell;
use std::ffi::OsString;
use std::sync::mpsc::{self, Receiver, Sender};

use anyhow::{Context, Result};
use eframe::egui::{self, ViewportId};
use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, define_class, msg_send, sel};
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager, NSObject};

use super::desktop_open::DesktopOpen;

const CORE_EVENTS: u32 = u32::from_be_bytes(*b"aevt");
const INTERNET_EVENTS: u32 = u32::from_be_bytes(*b"GURL");
const OPEN_DOCUMENTS: u32 = u32::from_be_bytes(*b"odoc");
const REOPEN_APPLICATION: u32 = u32::from_be_bytes(*b"rapp");
const DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
const EVENTS: [(u32, u32); 3] = [
    (CORE_EVENTS, OPEN_DOCUMENTS),
    (INTERNET_EVENTS, INTERNET_EVENTS),
    (CORE_EVENTS, REOPEN_APPLICATION),
];

struct HandlerState {
    events: Sender<DesktopOpen>,
    egui: RefCell<Option<egui::Context>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = objc2::MainThreadOnly]
    #[ivars = HandlerState]
    struct PrismOpenEventHandler;

    impl PrismOpenEventHandler {
        #[unsafe(method(handlePrismEvent:withReplyEvent:))]
        fn handle_event(
            &self,
            event: &NSAppleEventDescriptor,
            _reply: Option<&NSAppleEventDescriptor>,
        ) {
            let request = match (event.eventClass(), event.eventID()) {
                (CORE_EVENTS, REOPEN_APPLICATION) => DesktopOpen::Reopen,
                (CORE_EVENTS, OPEN_DOCUMENTS) => {
                    let Some(list) = event.paramDescriptorForKeyword(DIRECT_OBJECT) else { return };
                    let paths = (1..=list.numberOfItems())
                        .filter_map(|index| list.descriptorAtIndex(index))
                        .filter_map(|value| value.fileURLValue())
                        .filter_map(|url| url.absoluteString())
                        .map(|url| OsString::from(url.to_string()))
                        .collect();
                    DesktopOpen::Import(paths)
                }
                (INTERNET_EVENTS, INTERNET_EVENTS) => {
                    let Some(text) = event.paramDescriptorForKeyword(DIRECT_OBJECT)
                        .and_then(|value| value.stringValue()) else { return };
                    DesktopOpen::Import(vec![OsString::from(text.to_string())])
                }
                _ => return,
            };
            let state = self.ivars();
            if state.events.send(request).is_ok()
                && let Some(ctx) = &*state.egui.borrow()
            {
                ctx.request_repaint_of(ViewportId::ROOT);
            }
        }
    }
);

pub(crate) struct MacOpenEvents {
    receiver: Receiver<DesktopOpen>,
    handler: Retained<PrismOpenEventHandler>,
    manager: Retained<NSAppleEventManager>,
}

impl MacOpenEvents {
    pub(crate) fn register() -> Result<Self> {
        let main_thread =
            MainThreadMarker::new().context("Register macOS open events on the main thread")?;
        // Initialize AppKit before replacing its document handlers. Register
        // before eframe starts the run loop so Finder cold opens are queued.
        let _app = NSApplication::sharedApplication(main_thread);
        let (events, receiver) = mpsc::channel();
        let handler = main_thread
            .alloc::<PrismOpenEventHandler>()
            .set_ivars(HandlerState {
                events,
                egui: RefCell::default(),
            });
        // NSObject's initializer takes ownership of the allocated instance.
        let handler: Retained<PrismOpenEventHandler> = unsafe { msg_send![super(handler), init] };
        let manager = NSAppleEventManager::sharedAppleEventManager();
        for (event_class, event_id) in EVENTS {
            // The registered method accepts the descriptor and optional reply
            // descriptor called for by NSAppleEventManager, and lives until drop.
            unsafe {
                manager.setEventHandler_andSelector_forEventClass_andEventID(
                    &handler,
                    sel!(handlePrismEvent:withReplyEvent:),
                    event_class,
                    event_id,
                );
            }
        }
        Ok(Self {
            receiver,
            handler,
            manager,
        })
    }

    pub(crate) fn wake(&self, ctx: &egui::Context) {
        *self.handler.ivars().egui.borrow_mut() = Some(ctx.clone());
        ctx.request_repaint_of(ViewportId::ROOT);
    }

    pub(crate) fn try_recv(&self) -> Option<DesktopOpen> {
        self.receiver.try_recv().ok()
    }
}

impl Drop for MacOpenEvents {
    fn drop(&mut self) {
        for (event_class, event_id) in EVENTS {
            self.manager
                .removeEventHandlerForEventClass_andEventID(event_class, event_id);
        }
    }
}
