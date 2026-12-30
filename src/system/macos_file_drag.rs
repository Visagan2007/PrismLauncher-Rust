use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSDragOperation, NSDraggingContext, NSDraggingItem, NSDraggingSession, NSDraggingSource, NSEvent,
    NSEventType, NSWorkspace,
};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSURL};

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct PrismWorldDragSource;

    unsafe impl NSObjectProtocol for PrismWorldDragSource {}

    unsafe impl NSDraggingSource for PrismWorldDragSource {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn source_operation_mask(
            &self,
            _session: &NSDraggingSession,
            _context: NSDraggingContext,
        ) -> NSDragOperation {
            NSDragOperation::Move | NSDragOperation::Copy
        }
    }
);

fn folder_items(paths: &[PathBuf], point: NSPoint) -> Result<Retained<NSArray<NSDraggingItem>>> {
    ensure!(!paths.is_empty(), "Select a world folder to drag");
    let mut items = Vec::with_capacity(paths.len());
    for folder in paths {
        ensure!(folder.is_dir(), "World folder is unavailable: {}", folder.display());
        let url = NSURL::from_directory_path(std::path::absolute(folder)?)
            .context("Create a file URL for the selected world")?;
        let path = url.path().context("Read the world URL path")?;
        let item = NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), ProtocolObject::from_ref(&*url));
        let icon = NSWorkspace::sharedWorkspace().iconForFile(&path);
        let frame = NSRect::new(NSPoint::new(point.x - 16.0, point.y - 16.0), NSSize::new(32.0, 32.0));
        // AppKit requires NSImage contents when setting a file item's drag frame.
        unsafe { item.setDraggingFrame_contents(frame, Some(&icon)) };
        items.push(item);
    }
    Ok(NSArray::from_retained_slice(&items))
}

pub(crate) fn drag_folders(paths: &[PathBuf]) -> Result<()> {
    let main = MainThreadMarker::new().context("Start Finder drag on the main thread")?;
    let app = NSApplication::sharedApplication(main);
    let window = app.keyWindow().context("Find the active world editor window")?;
    let event = app.currentEvent().context("Get the mouse drag event")?;
    // egui handles motion on the following redraw. AppKit's current event can
    // already be a redraw event by then. Keep the drag tied to the key window.
    if NSEvent::pressedMouseButtons() & 1 == 0 {
        return Ok(());
    }
    let event = if event.r#type() == NSEventType::LeftMouseDragged && event.windowNumber() == window.windowNumber() {
        event
    } else {
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            NSEventType::LeftMouseDragged, window.mouseLocationOutsideOfEventStream(), NSEvent::modifierFlags_class(),
            event.timestamp(), window.windowNumber(), None, 0, 1, 1.0,
        ).context("Prepare the mouse drag event")?
    };
    let items = folder_items(paths, event.locationInWindow())?;
    // The AppKit session is asynchronous. Keep a stateless source alive
    // across redraws for as long as the application runs.
    thread_local! {
        static SOURCE: std::cell::OnceCell<Retained<PrismWorldDragSource>> = const { std::cell::OnceCell::new() };
    }
    SOURCE.with(|source| {
        let source = source.get_or_init(|| {
            let allocated = main.alloc::<PrismWorldDragSource>().set_ivars(());
            // NSObject init takes ownership of the allocated, main-thread-only source.
            unsafe { msg_send![super(allocated), init] }
        });
        let _session =
            window.beginDraggingSessionWithItems_event_source(&items, &event, ProtocolObject::from_ref(&**source));
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finder_drag_requires_existing_folders() {
        assert!(folder_items(&[], NSPoint::ZERO).is_err());
        let root = tempfile::tempdir().unwrap();
        assert!(folder_items(&[root.path().join("missing")], NSPoint::ZERO).is_err());
    }
}
