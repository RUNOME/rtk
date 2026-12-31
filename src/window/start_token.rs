//! Lets programs that the window starts come to the front, even when they are open already.

use std::sync::{Mutex, PoisonError};

use smithay_client_toolkit::reexports::{
    client::{
        Connection, Dispatch, Proxy, QueueHandle,
        protocol::{wl_seat::WlSeat, wl_surface::WlSurface},
    },
    protocols::xdg::activation::v1::client::{
        xdg_activation_token_v1::{self, XdgActivationTokenV1},
        xdg_activation_v1::XdgActivationV1,
    },
};

/// The variable that hands a token to a new program.
pub const START_TOKEN: &str = "XDG_ACTIVATION_TOKEN";

/// What the desktop needs to know about the window that starts a program.
#[derive(Clone)]
struct Asker {
    connection: Connection,
    activation: XdgActivationV1,
    surface: WlSurface,
    /// The last key or button the user pressed in the window.
    press: Option<(WlSeat, u32)>,
}

/// The window of this program.
static ASKER: Mutex<Option<Asker>> = Mutex::new(None);

/// The token, once the desktop sent it.
#[derive(Default)]
struct Answer(Option<String>);

impl Dispatch<XdgActivationTokenV1, ()> for Answer {
    fn event(
        answer: &mut Self,
        _: &XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            answer.0 = Some(token);
        }
    }
}

/// Remembers the window as the one that starts programs.
pub(super) fn remember_window(connection: &Connection, activation: &XdgActivationV1, surface: &WlSurface) {
    *ASKER.lock().unwrap_or_else(PoisonError::into_inner) = Some(Asker {
        connection: connection.clone(),
        activation: activation.clone(),
        surface: surface.clone(),
        press: None,
    });
}

pub(super) fn remember_press(seat: Option<&WlSeat>, serial: u32) {
    if let Some(asker) = &mut *ASKER.lock().unwrap_or_else(PoisonError::into_inner) {
        asker.press = seat.map(|seat| (seat.clone(), serial));
    }
}

/// Asks the desktop for the right to come to the front, which only follows from something the user did.
pub(crate) fn new_token() -> Option<String> {
    let asker = ASKER.lock().unwrap_or_else(PoisonError::into_inner).clone()?;
    let (seat, serial) = asker.press.filter(|(seat, _)| seat.is_alive())?;
    let mut queue = asker.connection.new_event_queue::<Answer>();
    let token = asker.activation.get_activation_token(&queue.handle(), ());
    token.set_serial(serial, &seat);
    token.set_surface(&asker.surface);
    token.commit();
    let mut answer = Answer::default();
    if let Err(error) = queue.roundtrip(&mut answer) {
        tracing::warn!(%error, "A new program may open behind this window");
    }
    token.destroy();
    answer.0
}
