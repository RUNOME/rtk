//! Copies text and files to other programs and gets them from there.

use std::{
    io::{self, Read, Write},
    thread,
};

use smithay_client_toolkit::{
    data_device_manager::{
        DataDeviceManagerState, ReadPipe, WritePipe, data_device::DataDevice, data_offer::DragOffer,
        data_source::CopyPasteSource,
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
    dragging::Outgoing,
    input::Event,
};

/// More than this is not pasted, so another program cannot fill the memory.
const MAX_PASTE_BYTES: u64 = 64 * 1024 * 1024;

/// What another program handed over.
pub struct Arrival {
    pub event: Option<Event>,
    /// Whether the other program waits to hear that everything was read.
    pub ends_drop: bool,
}

pub struct Clipboard {
    pub(super) manager: DataDeviceManagerState,
    pub(super) device: Option<DataDevice>,
    copied: Option<(CopyPasteSource, Copied)>,
    /// None on desktops that do not paste with the middle button.
    marked: Option<Marked>,
    pub(super) arrivals: Sender<Arrival>,
    pub(super) outgoing: Option<Outgoing>,
    /// The form in which the window takes what hangs over it.
    pub(super) accepted: Option<&'static str>,
    pub(super) dropped: Option<DragOffer>,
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
        arrivals: Sender<Arrival>,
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
            arrivals,
            outgoing: None,
            accepted: None,
            dropped: None,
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

    /// Drops what was copied or dragged once nobody can ask for it any more.
    pub fn forget(&mut self, ended: &WlDataSource) {
        self.copied.take_if(|(source, _)| source.inner() == ended);
        self.outgoing.take_if(|outgoing| outgoing.is_from(ended));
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
            deliver(&self.arrivals, kind, &text.write(kind));
            return;
        }
        let offer = marked
            .device
            .as_ref()
            .and_then(|device| device.data().selection_offer());
        if let Some(offer) = offer {
            let kind = offer.with_mime_types(|offered| first_offered(&TEXT_TYPES, offered));
            self.receive_paste(kind, |kind| offer.receive(kind));
        }
    }

    /// Hands what was copied or dragged to a program that wants it.
    pub fn send(&self, source: &WlDataSource, kind: &str, pipe: WritePipe) {
        if let Some(outgoing) = self.outgoing.as_ref().filter(|outgoing| outgoing.is_from(source)) {
            outgoing.send(kind, pipe);
        } else if let Some((_, copied)) = &self.copied {
            write(pipe, copied.write(kind));
        }
    }

    /// Asks for what was copied last, in the first of the given forms there is.
    pub fn paste(&self, kinds: &[&'static str]) {
        // What this program copied needs no way through the desktop.
        if let Some((_, copied)) = &self.copied {
            let offered = copied.types();
            if let Some(kind) = kinds.iter().find(|kind| offered.contains(*kind)) {
                deliver(&self.arrivals, kind, &copied.write(kind));
            }
            return;
        }
        let offer = self.device.as_ref().and_then(|device| device.data().selection_offer());
        if let Some(offer) = offer {
            let kind = offer.with_mime_types(|offered| first_offered(kinds, offered));
            self.receive_paste(kind, |kind| offer.receive(kind).map_err(io::Error::other));
        }
    }

    fn receive_paste(&self, kind: Option<&'static str>, open: impl FnOnce(String) -> io::Result<ReadPipe>) {
        let arrivals = self.arrivals.clone();
        self.receive(kind, open, move |content| {
            if let (Some(kind), Some(content)) = (kind, content) {
                deliver(&arrivals, kind, &content);
            }
        });
    }

    /// Reads from another program without stopping the window and hands on what came.
    pub(super) fn receive(
        &self,
        kind: Option<&'static str>,
        open: impl FnOnce(String) -> io::Result<ReadPipe>,
        hand_on: impl FnOnce(Option<String>) + Send + 'static,
    ) {
        let Some(kind) = kind else {
            return;
        };
        let pipe = match open(kind.to_owned()) {
            Ok(pipe) => pipe,
            Err(error) => {
                warn!(%error, "Could not ask for what another program offers");
                return;
            }
        };
        in_background("paste", move || {
            let mut bytes = Vec::new();
            let content = match pipe.take(MAX_PASTE_BYTES + 1).read_to_end(&mut bytes) {
                Ok(_) if bytes.len() as u64 > MAX_PASTE_BYTES => {
                    warn!("The text of another program is too long");
                    None
                }
                Ok(_) => Some(String::from_utf8_lossy(&bytes).into_owned()),
                Err(error) => {
                    warn!(%error, "Could not read what another program offers");
                    None
                }
            };
            hand_on(content);
        });
    }
}

/// Returns the first of the wanted forms that another program offers.
pub(super) fn first_offered(kinds: &[&'static str], offered: &[String]) -> Option<&'static str> {
    let is_offered = |kind: &&&str| offered.iter().any(|other| other == **kind);
    kinds.iter().find(is_offered).copied()
}

pub(super) fn write(mut pipe: WritePipe, content: String) {
    in_background("copy", move || {
        // The other program may stop reading, which is up to it.
        if let Err(error) = pipe.write_all(content.as_bytes()) {
            warn!(%error, "Another program did not take everything that was copied");
        }
    });
}

fn deliver(arrivals: &Sender<Arrival>, kind: &str, content: &str) {
    let event = match read(kind, content) {
        Some(Copied::Text(text)) => Event::Pasted(text),
        Some(Copied::Files(files)) => Event::PastedFiles(files),
        None => return,
    };
    let arrival = Arrival {
        event: Some(event),
        ends_drop: false,
    };
    if arrivals.send(arrival).is_err() {
        warn!("The window closed before anything was pasted");
    }
}

/// Runs work that waits for another program.
fn in_background(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(error) = thread::Builder::new().name(name.to_owned()).spawn(work) {
        warn!(%error, "Could not start a thread for the clipboard");
    }
}
