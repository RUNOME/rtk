//! Copies text and files to other programs and gets them from there.

use std::{
    io::{Read, Write},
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

use super::{
    backend::Backend,
    copied::{Copied, read},
    input::Event,
};

/// More than this is not pasted, so another program cannot fill the memory.
const MAX_PASTE_BYTES: u64 = 64 * 1024 * 1024;

pub struct Clipboard {
    manager: DataDeviceManagerState,
    device: Option<DataDevice>,
    copied: Option<(CopyPasteSource, Copied)>,
    pasted: Sender<Event>,
}

impl Clipboard {
    /// What is pasted arrives on the channel.
    pub fn new(manager: DataDeviceManagerState, pasted: Sender<Event>) -> Self {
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

    /// Offers something, which needs the number of the key or button press that caused it.
    pub fn copy(&mut self, copied: Copied, serial: u32, queue: &QueueHandle<Backend>) {
        let Some(device) = &self.device else {
            return;
        };
        let source = self.manager.create_copy_paste_source(queue, copied.types());
        source.set_selection(device, serial);
        self.copied = Some((source, copied));
    }

    /// Drops what was copied after another copy took its place.
    pub fn forget(&mut self, replaced: &WlDataSource) {
        self.copied.take_if(|(source, _)| source.inner() == replaced);
    }

    /// Hands what was copied to a program that wants it.
    pub fn send(&self, kind: &str, pipe: WritePipe) {
        let Some((_, copied)) = &self.copied else {
            return;
        };
        let content = copied.write(kind);
        in_background("copy", move || {
            let mut pipe = pipe;
            // The other program may stop reading, which is up to it.
            if let Err(error) = pipe.write_all(content.as_bytes()) {
                warn!(%error, "Another program did not take everything that was copied");
            }
        });
    }

    /// Asks for what was copied last, in the first of the given forms there is.
    pub fn paste(&self, kinds: &[&'static str]) {
        // What this program copied needs no way through the desktop.
        if let Some((_, copied)) = &self.copied {
            let offered = copied.types();
            if let Some(kind) = kinds.iter().find(|kind| offered.contains(*kind)) {
                deliver(&self.pasted, kind, &copied.write(kind));
            }
            return;
        }
        let offer = self.device.as_ref().and_then(|device| device.data().selection_offer());
        if let Some(offer) = offer {
            self.receive(&offer, kinds);
        }
    }

    fn receive(&self, offer: &SelectionOffer, kinds: &[&'static str]) {
        let kind = offer.with_mime_types(|offered| {
            let is_offered = |kind: &&&str| offered.iter().any(|other| other == **kind);
            kinds.iter().find(is_offered).copied()
        });
        let Some(kind) = kind else {
            return;
        };
        let pipe = match offer.receive(kind.to_owned()) {
            Ok(pipe) => pipe,
            Err(error) => {
                warn!(%error, "Could not ask for what was copied");
                return;
            }
        };
        let pasted = self.pasted.clone();
        in_background("paste", move || {
            let mut bytes = Vec::new();
            match pipe.take(MAX_PASTE_BYTES + 1).read_to_end(&mut bytes) {
                Ok(_) if bytes.len() as u64 > MAX_PASTE_BYTES => warn!("The copied text is too long to paste"),
                Ok(_) => deliver(&pasted, kind, &String::from_utf8_lossy(&bytes)),
                Err(error) => warn!(%error, "Could not read what was copied"),
            }
        });
    }
}

fn deliver(pasted: &Sender<Event>, kind: &str, content: &str) {
    let event = read(kind, content);
    if event.is_some_and(|event| pasted.send(event).is_err()) {
        warn!("The window closed before anything was pasted");
    }
}

/// Runs work that waits for another program.
fn in_background(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(error) = thread::Builder::new().name(name.to_owned()).spawn(work) {
        warn!(%error, "Could not start a thread for the clipboard");
    }
}
