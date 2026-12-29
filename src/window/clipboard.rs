//! Copies text to other programs and gets it from them.

use std::{
    io::{Read, Write},
    sync::Arc,
    thread,
};

use smithay_client_toolkit::{
    data_device_manager::{
        DataDeviceManagerState, WritePipe, data_device::DataDevice, data_offer::SelectionOffer,
        data_source::CopyPasteSource,
    },
    reexports::{
        calloop::channel::Sender,
        client::{QueueHandle, protocol::wl_data_source::WlDataSource},
    },
};
use tracing::warn;

use super::backend::Backend;

const TEXT_TYPES: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
/// More text than this is not pasted, so another program cannot fill the memory.
const MAX_PASTE_BYTES: u64 = 64 * 1024 * 1024;

pub struct Clipboard {
    manager: DataDeviceManagerState,
    device: Option<DataDevice>,
    copied: Option<(CopyPasteSource, Arc<str>)>,
    pasted: Sender<String>,
}

impl Clipboard {
    /// Pasted text arrives on the channel.
    pub fn new(manager: DataDeviceManagerState, pasted: Sender<String>) -> Self {
        Self {
            manager,
            device: None,
            copied: None,
            pasted,
        }
    }

    pub fn manager(&self) -> &DataDeviceManagerState {
        &self.manager
    }

    pub fn has_device(&self) -> bool {
        self.device.is_some()
    }

    pub fn set_device(&mut self, device: Option<DataDevice>) {
        self.device = device;
    }

    /// Offers text, which needs the number of the key or button press that caused it.
    pub fn copy(&mut self, text: String, serial: u32, queue: &QueueHandle<Backend>) {
        let Some(device) = &self.device else {
            return;
        };
        let source = self.manager.create_copy_paste_source(queue, TEXT_TYPES);
        source.set_selection(device, serial);
        self.copied = Some((source, text.into()));
    }

    /// Drops copied text after another copy took its place.
    pub fn forget(&mut self, replaced: &WlDataSource) {
        self.copied.take_if(|(source, _)| source.inner() == replaced);
    }

    /// Hands the copied text to a program that wants it.
    pub fn send(&self, pipe: WritePipe) {
        let Some((_, text)) = &self.copied else {
            return;
        };
        let text = text.clone();
        in_background("copy", move || {
            let mut pipe = pipe;
            // The other program may stop reading, which is up to it.
            if let Err(error) = pipe.write_all(text.as_bytes()) {
                warn!(%error, "Another program did not take all the copied text");
            }
        });
    }

    pub fn paste(&self) {
        // Our own text needs no way through the desktop.
        if let Some((_, text)) = &self.copied {
            self.deliver(text.to_string());
            return;
        }
        let offer = self.device.as_ref().and_then(|device| device.data().selection_offer());
        if let Some(offer) = offer {
            self.receive(&offer);
        }
    }

    fn deliver(&self, text: String) {
        if self.pasted.send(text).is_err() {
            warn!("The window closed before the text was pasted");
        }
    }

    fn receive(&self, offer: &SelectionOffer) {
        let kind = offer.with_mime_types(|offered| {
            let is_offered = |kind: &&str| offered.iter().any(|other| other == *kind);
            TEXT_TYPES.into_iter().find(is_offered)
        });
        let Some(kind) = kind else {
            return;
        };
        let pipe = match offer.receive(kind.to_owned()) {
            Ok(pipe) => pipe,
            Err(error) => {
                warn!(%error, "Could not ask for the copied text");
                return;
            }
        };
        let pasted = self.pasted.clone();
        in_background("paste", move || {
            let mut bytes = Vec::new();
            match pipe.take(MAX_PASTE_BYTES + 1).read_to_end(&mut bytes) {
                Ok(_) if bytes.len() as u64 > MAX_PASTE_BYTES => warn!("The copied text is too long to paste"),
                Ok(_) => {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    if pasted.send(text).is_err() {
                        warn!("The window closed before the text was pasted");
                    }
                }
                Err(error) => warn!(%error, "Could not read the copied text"),
            }
        });
    }
}

/// Runs work that waits for another program.
fn in_background(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(error) = thread::Builder::new().name(name.to_owned()).spawn(work) {
        warn!(%error, "Could not start a thread for the clipboard");
    }
}
