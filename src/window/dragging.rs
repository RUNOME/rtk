//! Carries files and text under the pointer, out of this window and into it.

use std::io;

use smithay_client_toolkit::{
    data_device_manager::{WritePipe, data_offer::DragOffer, data_source::DragSource},
    reexports::{
        client::{
            QueueHandle,
            protocol::{
                wl_data_device_manager::DndAction, wl_data_source::WlDataSource, wl_shm, wl_surface::WlSurface,
            },
        },
        protocols::wp::viewporter::client::wp_viewport::WpViewport,
    },
    shm::slot::SlotPool,
};
use tracing::warn;

use super::{
    backend::Backend,
    clipboard::{Arrival, Clipboard, first_offered, write},
    copied::{Copied, CopiedFiles, FILE_LIST, TEXT_TYPES, read},
    input::Event,
};
use crate::{Canvas, Point};

const BYTES_PER_PIXEL: i32 = 4;

/// What the pointer takes along, with the picture shown next to it.
#[derive(Clone, Debug, PartialEq)]
pub struct Dragged {
    pub content: Copied,
    pub picture: Canvas,
}

/// What a part of a window can take from the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropKind {
    Files,
    Text,
}

impl DropKind {
    fn types(self) -> &'static [&'static str] {
        match self {
            DropKind::Files => &[FILE_LIST],
            DropKind::Text => &TEXT_TYPES,
        }
    }

    pub(super) fn fits(self, content: &Copied) -> bool {
        match content {
            Copied::Files(_) => self == DropKind::Files,
            Copied::Text(_) => self == DropKind::Text,
        }
    }
}

/// Something the user holds over the window and has not dropped yet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hanging {
    pub at: Point,
    pub has_files: bool,
    pub has_text: bool,
}

impl Hanging {
    pub fn has(self, kind: DropKind) -> bool {
        match kind {
            DropKind::Files => self.has_files,
            DropKind::Text => self.has_text,
        }
    }
}

/// The small surface next to the pointer.
pub struct DragPicture {
    pub surface: WlSurface,
    pub viewport: Option<WpViewport>,
}

impl DragPicture {
    fn show(&self, picture: &Canvas, pool: &mut SlotPool) -> io::Result<()> {
        let (width, height) = (picture.width_px() as i32, picture.height_px() as i32);
        let (buffer, pixels) = pool
            .create_buffer(width, height, width * BYTES_PER_PIXEL, wl_shm::Format::Argb8888)
            .map_err(io::Error::other)?;
        let (own, _) = picture.pixels().as_chunks();
        let (out, _) = pixels.as_chunks_mut();
        for ([red, green, blue, alpha], pixel) in own.iter().zip(out) {
            *pixel = [*blue, *green, *red, *alpha];
        }
        let length = |pixels: i32| (pixels as f32 / picture.scale()).round().max(1.0) as i32;
        match &self.viewport {
            Some(viewport) => viewport.set_destination(length(width), length(height)),
            None => self.surface.set_buffer_scale(picture.scale() as i32),
        }
        self.surface.damage_buffer(0, 0, width, height);
        buffer.attach_to(&self.surface).map_err(io::Error::other)?;
        self.surface.commit();
        Ok(())
    }
}

impl Drop for DragPicture {
    fn drop(&mut self) {
        if let Some(viewport) = &self.viewport {
            viewport.destroy();
        }
        self.surface.destroy();
    }
}

/// What this window gave to the pointer.
pub struct Outgoing {
    source: DragSource,
    content: Copied,
    _picture: DragPicture,
}

impl Outgoing {
    pub fn is_from(&self, source: &WlDataSource) -> bool {
        self.source.inner() == source
    }

    pub fn send(&self, kind: &str, pipe: WritePipe) {
        write(pipe, self.content.write(kind));
    }
}

impl Clipboard {
    /// Gives something to the pointer, which needs the number of the press that started it.
    pub fn drag(
        &mut self,
        dragged: Dragged,
        from: &WlSurface,
        picture: DragPicture,
        pool: &mut SlotPool,
        serial: u32,
        queue: &QueueHandle<Backend>,
    ) {
        let Some(device) = &self.device else {
            return;
        };
        let actions = DndAction::Copy | DndAction::Move;
        let types = dragged.content.types();
        let source = self.manager.create_drag_and_drop_source(queue, types, actions);
        source.start_drag(device, from, Some(&picture.surface), serial);
        if let Err(error) = picture.show(&dragged.picture, pool) {
            warn!(%error, "Could not show what is dragged");
        }
        self.outgoing = Some(Outgoing {
            source,
            content: dragged.content,
            _picture: picture,
        });
    }

    fn hanging_offer(&self) -> Option<DragOffer> {
        let offer = self.device.as_ref()?.data().drag_offer()?;
        (!offer.left && !offer.dropped).then_some(offer)
    }

    /// Returns what hangs over the window at a place.
    pub fn hanging(&self, at: Point) -> Option<Hanging> {
        let offer = self.hanging_offer()?;
        let has = |kind: DropKind| {
            offer
                .with_mime_types(|offered| first_offered(kind.types(), offered))
                .is_some()
        };
        Some(Hanging {
            at,
            has_files: has(DropKind::Files),
            has_text: has(DropKind::Text),
        })
    }

    /// Tells the desktop whether what hangs over the window can be dropped there.
    pub fn answer_hanging(&mut self, accepted: Option<DropKind>) {
        let Some(offer) = self.hanging_offer() else {
            return;
        };
        let kind = accepted.and_then(|kind| offer.with_mime_types(|offered| first_offered(kind.types(), offered)));
        offer.accept_mime_type(offer.serial, kind.map(str::to_owned));
        let (possible, preferred) = match accepted {
            Some(DropKind::Files) => (DndAction::Copy | DndAction::Move, DndAction::Move),
            Some(DropKind::Text) => (DndAction::Copy, DndAction::Copy),
            None => (DndAction::empty(), DndAction::empty()),
        };
        offer.set_actions(possible, preferred);
        self.accepted = kind;
    }

    /// Reads what was dropped, which arrives later as an event.
    pub fn take_drop(&mut self, at: Point) {
        let Some(offer) = self.device.as_ref().and_then(|device| device.data().drag_offer()) else {
            return;
        };
        let Some(kind) = self.accepted.take() else {
            return;
        };
        let is_move = offer.selected_action.contains(DndAction::Move);
        let arrivals = self.arrivals.clone();
        let dropped = offer.clone();
        self.receive(
            Some(kind),
            |kind| offer.receive(kind),
            move |content| {
                let content = content.and_then(|content| read(kind, &content));
                let content = content.map(|content| match content {
                    Copied::Files(copied) => Copied::Files(CopiedFiles {
                        is_cut: is_move,
                        ..copied
                    }),
                    text @ Copied::Text(_) => text,
                });
                let event = content.map(|content| Event::Dropped { at, content });
                if arrivals.send(Arrival { event, ends_drop: true }).is_err() {
                    warn!("The window closed before it got what was dropped");
                }
            },
        );
        self.dropped = Some(dropped);
    }

    /// Tells the other program that everything was read.
    pub fn finish_drop(&mut self) {
        if let Some(offer) = self.dropped.take()
            && !offer.selected_action.is_empty()
        {
            offer.finish();
        }
    }
}
