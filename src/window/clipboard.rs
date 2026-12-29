//! Copies text and files to other programs and gets them from there.

use std::{
    io::{self, Read, Write},
    thread,
};

use smithay_client_toolkit::{
    data_device_manager::{
        DataDeviceManagerState, ReadPipe, WritePipe, data_device::DataDevice, data_source::CopyPasteSource,
    },
    primary_selection::{
        PrimarySelectionManagerState, device::PrimarySelectionDevice, selection::PrimarySelectionSource,
    },
    reexports::{
        calloop::channel::Sender,
        client::{
            QueueHandle,
            protocol::{wl_data_source::WlDataSource, wl_seat::WlSeat},
        },
        protocols::wp::primary_selection::zv1::client::zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1,
    },
};
use tracing::warn;

use super::{
    backend::Backend,
    copied::{Copied, TEXT_TYPES, read},
    input::Event,
};

/// More than this is not pasted, so another program cannot fill the memory.
const MAX_PASTE_BYTES: u64 = 64 * 1024 * 1024;

pub struct Clipboard {
    manager: DataDeviceManagerState,
    device: Option<DataDevice>,
    copied: Option<(CopyPasteSource, Copied)>,
    /// None on desktops that do not paste with the middle button.
    marked: Option<Marked>,
    pasted: Sender<Event>,
}

/// The text that the middle button pastes.
struct Marked {
    manager: PrimarySelectionManagerState,
    device: Option<PrimarySelectionDevice>,
    offered: Option<(PrimarySelectionSource, Copied)>,
}

impl Clipboard {
    /// What is pasted arrives on the channel.
    pub fn new(
        manager: DataDeviceManagerState,
        marked_manager: Option<PrimarySelectionManagerState>,
        pasted: Sender<Event>,
    ) -> Self {
        Self {
            manager,
            device: None,
            copied: None,
            marked: marked_manager.map(|manager| Marked {
                manager,
                device: None,
                offered: None,
            }),
            pasted,
        }
    }

    /// Uses the first keyboard and pointer there are.
    pub fn follow_seat(&mut self, seat: &WlSeat, queue: &QueueHandle<Backend>) {
        if self.device.is_some() {
            return;
        }
        self.device = Some(self.manager.get_data_device(queue, seat));
        if let Some(marked) = &mut self.marked {
            marked.device = Some(marked.manager.get_selection_device(queue, seat));
        }
    }

    pub fn leave_seat(&mut self) {
        self.device = None;
        if let Some(marked) = &mut self.marked {
            marked.device = None;
        }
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

    /// Offers marked text to the middle button.
    pub fn mark(&mut self, text: String, serial: u32, queue: &QueueHandle<Backend>) {
        let Some(marked) = &mut self.marked else {
            return;
        };
        let Some(device) = &marked.device else {
            return;
        };
        let text = Copied::Text(text);
        let source = marked.manager.create_selection_source(queue, text.types());
        source.set_selection(device, serial);
        marked.offered = Some((source, text));
    }

    /// Drops marked text after another program marked some.
    pub fn forget_marked(&mut self, replaced: &ZwpPrimarySelectionSourceV1) {
        if let Some(marked) = &mut self.marked {
            marked.offered.take_if(|(source, _)| source.inner() == replaced);
        }
    }

    pub fn send_marked(&self, kind: &str, pipe: WritePipe) {
        let offered = self.marked.as_ref().and_then(|marked| marked.offered.as_ref());
        if let Some((_, text)) = offered {
            write(pipe, text.write(kind));
        }
    }

    /// Asks for the text that was marked last.
    pub fn paste_marked(&self) {
        let Some(marked) = &self.marked else {
            return;
        };
        if let Some((_, text)) = &marked.offered {
            let kind = TEXT_TYPES[0];
            deliver(&self.pasted, kind, &text.write(kind));
            return;
        }
        let offer = marked
            .device
            .as_ref()
            .and_then(|device| device.data().selection_offer());
        if let Some(offer) = offer {
            let kind = offer.with_mime_types(|offered| first_offered(&TEXT_TYPES, offered));
            self.receive(kind, |kind| offer.receive(kind));
        }
    }

    /// Hands what was copied to a program that wants it.
    pub fn send(&self, kind: &str, pipe: WritePipe) {
        if let Some((_, copied)) = &self.copied {
            write(pipe, copied.write(kind));
        }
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
            let kind = offer.with_mime_types(|offered| first_offered(kinds, offered));
            self.receive(kind, |kind| offer.receive(kind).map_err(io::Error::other));
        }
    }

    fn receive(&self, kind: Option<&'static str>, open: impl FnOnce(String) -> io::Result<ReadPipe>) {
        let Some(kind) = kind else {
            return;
        };
        let pipe = match open(kind.to_owned()) {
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

/// Returns the first of the wanted forms that another program offers.
fn first_offered(kinds: &[&'static str], offered: &[String]) -> Option<&'static str> {
    let is_offered = |kind: &&&str| offered.iter().any(|other| other == **kind);
    kinds.iter().find(is_offered).copied()
}

fn write(mut pipe: WritePipe, content: String) {
    in_background("copy", move || {
        // The other program may stop reading, which is up to it.
        if let Err(error) = pipe.write_all(content.as_bytes()) {
            warn!(%error, "Another program did not take everything that was copied");
        }
    });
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
