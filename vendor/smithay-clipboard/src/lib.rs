//! Smithay Clipboard
//!
//! Provides access to the Wayland clipboard for gui applications. The user
//! should have surface around.

#![deny(clippy::all, clippy::if_not_else, clippy::enum_glob_use)]
use std::collections::HashMap;
use std::ffi::c_void;
use std::io::Result;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::sync::mpsc::{self, Receiver};

use sctk::reexports::calloop::channel::{self, Sender};
use sctk::reexports::client::Connection;
use sctk::reexports::client::backend::Backend;

mod mime;
mod state;
mod worker;

/// Access to a Wayland clipboard.
pub struct Clipboard {
    worker: Arc<ClipboardWorker>,
}

struct ClipboardWorker {
    request_sender: Sender<worker::Command>,
    request_receiver: Mutex<Receiver<Result<String>>>,
    clipboard_thread: Option<std::thread::JoinHandle<()>>,
}

impl Clipboard {
    /// Attach to the clipboard thread and event queue for this display.
    ///
    /// # Safety
    ///
    /// `display` must be a valid `*mut wl_display` pointer, and it must remain
    /// valid for as long as `Clipboard` object is alive.
    pub unsafe fn new(display: *mut c_void) -> Self {
        // egui-winit creates a clipboard for every viewport. Dropping a dialog's
        // guest queue while the compositor is sending selection offers can
        // invalidate the shared display. Only the last viewport shuts it down.
        // Weak references never extend the lifetime of the borrowed display.
        static WORKERS: LazyLock<Mutex<HashMap<usize, Weak<ClipboardWorker>>>> =
            LazyLock::new(|| Mutex::new(HashMap::new()));
        let mut workers = WORKERS.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(worker) = workers.get(&display.addr()).and_then(Weak::upgrade) {
            return Self { worker };
        }
        workers.retain(|_, worker| worker.strong_count() != 0);
        let backend = unsafe { Backend::from_foreign_display(display.cast()) };
        let connection = Connection::from_backend(backend);

        // Create channel to send data to clipboard thread.
        let (request_sender, rx_chan) = channel::channel();
        // Create channel to get data from the clipboard thread.
        let (clipboard_reply_sender, request_receiver) = mpsc::channel();

        let name = String::from("smithay-clipboard");
        let clipboard_thread = worker::spawn(name, connection, rx_chan, clipboard_reply_sender);

        let worker = Arc::new(ClipboardWorker {
            request_receiver: Mutex::new(request_receiver),
            request_sender,
            clipboard_thread,
        });
        workers.insert(display.addr(), Arc::downgrade(&worker));
        Self { worker }
    }

    /// Load clipboard data.
    ///
    /// Loads content from a clipboard on a last observed seat.
    pub fn load(&self) -> Result<String> {
        self.worker.load(worker::Command::Load)
    }

    /// Store to a clipboard.
    ///
    /// Stores to a clipboard on a last observed seat.
    pub fn store<T: Into<String>>(&self, text: T) {
        let request = worker::Command::Store(text.into());
        let _ = self.worker.request_sender.send(request);
    }

    /// Load primary clipboard data.
    ///
    /// Loads content from a  primary clipboard on a last observed seat.
    pub fn load_primary(&self) -> Result<String> {
        self.worker.load(worker::Command::LoadPrimary)
    }

    /// Store to a primary clipboard.
    ///
    /// Stores to a primary clipboard on a last observed seat.
    pub fn store_primary<T: Into<String>>(&self, text: T) {
        let request = worker::Command::StorePrimary(text.into());
        let _ = self.worker.request_sender.send(request);
    }
}

impl ClipboardWorker {
    fn load(&self, request: worker::Command) -> Result<String> {
        // Serialize each request with its reply so concurrent reads of the
        // primary selection and regular clipboard cannot receive each other's data.
        let replies = self.request_receiver.lock().unwrap_or_else(|err| err.into_inner());
        self.request_sender.send(request).map_err(|_| std::io::Error::other("clipboard is dead."))?;
        replies.recv().map_err(|_| std::io::Error::other("clipboard is dead."))?
    }
}

impl Drop for ClipboardWorker {
    fn drop(&mut self) {
        // Shutdown smithay-clipboard.
        let _ = self.request_sender.send(worker::Command::Exit);
        if let Some(clipboard_thread) = self.clipboard_thread.take() {
            let _ = clipboard_thread.join();
        }
    }
}
