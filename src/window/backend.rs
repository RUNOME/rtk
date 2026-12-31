//! Talks to the desktop on behalf of one window.

use std::{
    collections::VecDeque,
    error::Error,
    fmt,
    num::NonZeroU32,
    time::{Duration, Instant},
};

use smithay_client_toolkit::{
    activation::{ActivationHandler, ActivationState, RequestData},
    compositor::{CompositorHandler, CompositorState, FrameCallbackData, Region},
    data_device_manager::{
        DataDeviceManagerState, WritePipe,
        data_device::DataDeviceHandler,
        data_offer::{DataOfferHandler, DragOffer},
        data_source::DataSourceHandler,
    },
    delegate_dispatch2, delegate_registry,
    dispatch2::Dispatch2,
    globals::ProvidesBoundGlobal,
    output::{OutputHandler, OutputState},
    primary_selection::{
        PrimarySelectionManagerState, device::PrimarySelectionDeviceHandler, selection::PrimarySelectionSourceHandler,
    },
    reexports::{
        calloop::{EventLoop, LoopHandle, channel, ping},
        calloop_wayland_source::WaylandSource,
        client::{
            Connection, Proxy, QueueHandle,
            globals::registry_queue_init,
            protocol::{
                wl_data_device::WlDataDevice, wl_data_device_manager::DndAction, wl_data_source::WlDataSource,
                wl_keyboard::WlKeyboard, wl_output, wl_pointer::WlPointer, wl_seat::WlSeat, wl_shm,
                wl_surface::WlSurface, wl_touch::WlTouch,
            },
        },
        protocols::wp::{
            fractional_scale::v1::client::{
                wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
                wp_fractional_scale_v1::{self, WpFractionalScaleV1},
            },
            keyboard_shortcuts_inhibit::zv1::client::{
                zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1,
                zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1,
            },
            primary_selection::zv1::client::{
                zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1,
                zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1,
            },
            viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{self, KeyEvent, KeyboardHandler, RawModifiers},
        pointer::{AxisScroll, PointerEvent, PointerEventKind, PointerHandler, ThemeSpec, ThemedPointer},
    },
    shell::{
        WaylandSurface,
        xdg::{
            XdgShell, XdgSurface,
            window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use tracing::{error, warn};

use super::{
    App, WAYLAND_NAME, Waker, WindowOptions,
    clipboard::{Arrival, Clipboard},
    copied::{Copied, FILE_TYPES, TEXT_TYPES},
    dragging::{DragPicture, Dragged},
    family::{Family, SharedName},
    fling::{Fling, SpeedMeter},
    frame::{Frame, ShadowCache, edge_cursor},
    input::{Event, Input, KeyPress, Keysym, Modifiers, PointerButton, next_step},
    screens::Screen,
    start_token::{START_TOKEN, remember_press, remember_window},
    touch::Finger,
    typing::Typing,
    ui::{CursorIcon, Memory, Outcome, Request, Tools, Ui, WindowState},
};
use crate::{Canvas, IconLoader, Point, Rect, Size, TextEngine, reader::Reader};

/// How often a window is drawn again at once because a click changed it.
const MAX_PASSES: usize = 3;
/// How many steps of what the user did fit into one picture.
const MAX_STEPS: usize = 16;
const DOUBLE_CLICK_TIME: Duration = Duration::from_millis(400);
const DOUBLE_CLICK_DISTANCE: f32 = 5.0;
const PIXELS_PER_WHEEL_STEP: f32 = 60.0;
const WHEEL_UNITS_PER_STEP: f32 = 120.0;
const FRACTIONAL_SCALE_UNITS: f32 = 120.0;
const BYTES_PER_PIXEL: i32 = 4;
/// The code of the left mouse button in the Linux input system.
const BUTTON_LEFT: u32 = 0x110;

#[derive(Debug)]
pub struct WindowError {
    problem: &'static str,
    cause: Box<dyn Error + Send + Sync>,
}

impl fmt::Display for WindowError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.problem, self.cause)
    }
}

impl Error for WindowError {}

/// Explains a failure of the desktop connection.
fn failed<E: Into<Box<dyn Error + Send + Sync>>>(problem: &'static str) -> impl FnOnce(E) -> WindowError {
    move |cause| WindowError {
        problem,
        cause: cause.into(),
    }
}

/// Marks objects whose events need no answer.
pub(super) struct Silent;

impl<I: Proxy> Dispatch2<I, Backend> for Silent {
    fn event(&self, _: &mut Backend, _: &I, _: I::Event, _: &Connection, _: &QueueHandle<Backend>) {}
}

/// Marks the object that reports the scale of the window.
struct ScaleReport;

impl Dispatch2<WpFractionalScaleV1, Backend> for ScaleReport {
    fn event(
        &self,
        backend: &mut Backend,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &Connection,
        _: &QueueHandle<Backend>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            backend.set_scale(scale as f32 / FRACTIONAL_SCALE_UNITS);
        }
    }
}

/// The last press, to tell double clicks from two single ones.
struct LastPress {
    button: u32,
    at: Point,
    time: Instant,
    clicks: u32,
}

struct Pointer {
    themed: ThemedPointer,
    cursor: Option<CursorIcon>,
}

pub struct Backend {
    app: Box<dyn App>,
    text: TextEngine,
    icons: IconLoader,
    memory: Memory,
    pub(super) input: Input,
    pub(super) typing: Typing,
    reader: Reader,

    connection: Connection,
    queue: QueueHandle<Self>,
    pub(super) loop_handle: LoopHandle<'static, Self>,
    registry: RegistryState,
    seats: SeatState,
    outputs: OutputState,
    compositor: CompositorState,
    activation: Option<ActivationState>,
    shm: Shm,
    pool: SlotPool,
    clipboard: Clipboard,
    shadow: ShadowCache,
    /// The last picture the desktop got.
    shown: Option<(Frame, Canvas)>,
    pub(super) window: Window,
    /// Keeps the window connected to those of other programs.
    _family: Family,
    viewporter: Option<WpViewporter>,
    viewport: Option<WpViewport>,
    shortcuts_manager: Option<ZwpKeyboardShortcutsInhibitManagerV1>,
    /// Exists while the window gets the shortcuts of the desktop.
    shortcuts_inhibitor: Option<ZwpKeyboardShortcutsInhibitorV1>,

    keyboard: Option<WlKeyboard>,
    pointer: Option<Pointer>,
    touchscreen: Option<WlTouch>,
    /// The seat of the devices, which moving and resizing must name.
    seat: Option<WlSeat>,
    /// The finger that uses the window.
    pub(super) finger: Option<Finger>,
    /// Whether nothing points at the window any more once the finger's last event is drawn.
    pub(super) has_finger_left: bool,
    /// The parts of the window that scrolled in the last picture.
    pub(super) scroll_areas: Vec<Rect>,
    pub(super) speed: SpeedMeter,
    fling: Option<Fling>,
    last_press: Option<LastPress>,
    /// Buttons held down now, during which the window hears of the pointer everywhere.
    held_buttons: u32,
    /// The number of the last key or button press, which some requests must name.
    last_serial: u32,
    /// The number of the last button press, which moving and dragging must name.
    press_serial: u32,

    title: String,
    state: WindowState,
    size: Size,
    /// The size to return to after the window was maximized.
    floating_size: Size,
    scale: f32,
    is_configured: bool,
    is_waiting_for_frame: bool,
    pub(super) needs_drawing: bool,
    redraw_at: Option<Instant>,
    is_open: bool,
}

/// Says whether a window stands on its own.
enum Role<'a> {
    Main,
    /// Belongs to the window with this name, if it is known.
    Dialog(&'a str),
}

/// Shows a window until it is closed.
pub fn run<A: App + 'static, E>(
    options: WindowOptions,
    start: impl FnOnce(Waker) -> Result<A, E>,
) -> Result<(), WindowError>
where
    E: Into<Box<dyn Error + Send + Sync>>,
{
    run_as(options, Role::Main, start)
}

/// Shows a dialog over the window of another program, which the desktop portal names.
pub fn run_dialog<A: App + 'static, E>(
    options: WindowOptions,
    parent: &str,
    start: impl FnOnce(Waker) -> Result<A, E>,
) -> Result<(), WindowError>
where
    E: Into<Box<dyn Error + Send + Sync>>,
{
    run_as(options, Role::Dialog(parent), start)
}

fn run_as<A: App + 'static, E>(
    options: WindowOptions,
    role: Role,
    start: impl FnOnce(Waker) -> Result<A, E>,
) -> Result<(), WindowError>
where
    E: Into<Box<dyn Error + Send + Sync>>,
{
    let connection = Connection::connect_to_env().map_err(failed("there is no Wayland desktop"))?;
    let (globals, events) =
        registry_queue_init::<Backend>(&connection).map_err(failed("the desktop did not answer"))?;
    let queue = events.handle();
    let mut event_loop: EventLoop<'static, Backend> =
        EventLoop::try_new().map_err(failed("could not wait for events"))?;
    let handle = event_loop.handle();
    WaylandSource::new(connection.clone(), events)
        .insert(handle.clone())
        .map_err(|error| failed("could not follow the desktop")(error.error))?;

    let compositor = CompositorState::bind(&globals, &queue).map_err(failed("the desktop has no surfaces"))?;
    let shell = XdgShell::bind(&globals, &queue).map_err(failed("the desktop has no windows"))?;
    let shm = Shm::bind(&globals, &queue).map_err(failed("the desktop takes no pictures"))?;
    let data_devices =
        DataDeviceManagerState::bind(&globals, &queue).map_err(failed("the desktop has no clipboard"))?;
    let marked = PrimarySelectionManagerState::bind(&globals, &queue).ok();
    let viewporter: Option<WpViewporter> = globals.bind(&queue, 1..=1, Silent).ok();
    let scales: Option<WpFractionalScaleManagerV1> = globals.bind(&queue, 1..=1, Silent).ok();

    let surface = compositor.create_surface(&queue);
    let viewport = viewporter
        .as_ref()
        .map(|viewporter| viewporter.get_viewport(&surface, &queue, Silent));
    // A scale between whole numbers needs a way to stretch the picture to the exact size.
    if let Some(scales) = scales.filter(|_| viewport.is_some()) {
        scales.get_fractional_scale(&surface, &queue, ScaleReport);
    }
    let window = shell.create_window(surface, WindowDecorations::RequestClient, &queue);
    window.set_app_id(options.app_id);
    window.set_min_size(Some((options.min_size.width as u32, options.min_size.height as u32)));
    let name = SharedName::default();
    let family = match role {
        Role::Main => Family::of_main_window(&globals, &queue, window.wl_surface(), name.clone()),
        Role::Dialog(parent) => {
            let parent = parent.strip_prefix(WAYLAND_NAME).map(str::to_owned);
            Family::of_dialog(&globals, &queue, &window, parent)
        }
    };
    window.commit();

    let (ping, wakes) = ping::make_ping().map_err(failed("could not wait for the program"))?;
    handle
        .insert_source(wakes, |(), (), backend| backend.needs_drawing = true)
        .map_err(|error| failed("could not wait for the program")(error.error))?;
    let (arrivals, arrived) = channel::channel();
    handle
        .insert_source(arrived, |event, (), backend| {
            if let channel::Event::Msg(arrival) = event {
                backend.take_arrival(arrival);
            }
        })
        .map_err(|error| failed("could not wait for the clipboard")(error.error))?;

    let reader_waker = Waker::new(ping.clone(), name.clone());
    let reader = Reader::new(move || reader_waker.wake());
    let app = start(Waker::new(ping, name)).map_err(failed("the program could not start"))?;
    let first_bytes = (options.size.width * options.size.height) as usize * BYTES_PER_PIXEL as usize;
    let pool = SlotPool::new(first_bytes, &shm).map_err(failed("there is no memory for the window"))?;
    let mut backend = Backend {
        app: Box::new(app),
        text: TextEngine::new(),
        icons: IconLoader::new(),
        memory: Memory::default(),
        input: Input::new(Instant::now()),
        typing: Typing::new(&globals, &queue),
        reader,
        connection,
        queue: queue.clone(),
        loop_handle: handle,
        registry: RegistryState::new(&globals),
        seats: SeatState::new(&globals, &queue),
        outputs: OutputState::new(&globals, &queue),
        compositor,
        activation: ActivationState::bind(&globals, &queue).ok(),
        shm,
        pool,
        clipboard: Clipboard::new(data_devices, marked, arrivals),
        shadow: ShadowCache::default(),
        shown: None,
        window,
        _family: family,
        viewporter,
        viewport,
        shortcuts_manager: globals.bind(&queue, 1..=1, Silent).ok(),
        shortcuts_inhibitor: None,
        keyboard: None,
        pointer: None,
        touchscreen: None,
        seat: None,
        finger: None,
        has_finger_left: false,
        scroll_areas: Vec::new(),
        speed: SpeedMeter::default(),
        fling: None,
        last_press: None,
        held_buttons: 0,
        last_serial: 0,
        press_serial: 0,
        title: String::new(),
        state: WindowState::default(),
        size: options.size,
        floating_size: options.size,
        scale: 1.0,
        is_configured: false,
        is_waiting_for_frame: false,
        needs_drawing: true,
        redraw_at: None,
        is_open: true,
    };
    backend.use_start_token();
    if let Some(Ok(activation)) = backend.activation.as_ref().map(ProvidesBoundGlobal::bound_global) {
        remember_window(&backend.connection, &activation, backend.window.wl_surface());
    }
    while backend.is_open {
        let timeout = backend
            .redraw_at
            .map(|time| time.saturating_duration_since(Instant::now()));
        event_loop
            .dispatch(timeout, &mut backend)
            .map_err(failed("the desktop is gone"))?;
        backend.is_open &= backend.app.is_running();
        if backend.redraw_at.is_some_and(|time| time <= Instant::now()) {
            backend.redraw_at = None;
            backend.needs_drawing = true;
        }
        backend.draw_if_needed();
    }
    Ok(())
}

fn button_from_code(code: u32) -> Option<PointerButton> {
    const RIGHT: u32 = 0x111;
    const MIDDLE: u32 = 0x112;
    match code {
        BUTTON_LEFT => Some(PointerButton::Left),
        RIGHT => Some(PointerButton::Right),
        MIDDLE => Some(PointerButton::Middle),
        _ => None,
    }
}

/// Returns the key that does the same as a button at the side of a mouse.
fn key_from_button(code: u32) -> Option<Keysym> {
    const SIDE: u32 = 0x113;
    const EXTRA: u32 = 0x114;
    const FORWARD: u32 = 0x115;
    const BACK: u32 = 0x116;
    match code {
        SIDE | BACK => Some(Keysym::XF86_Back),
        EXTRA | FORWARD => Some(Keysym::XF86_Forward),
        _ => None,
    }
}

/// Returns how far an axis moved, from whole wheel steps or from a touchpad.
fn scroll_length(axis: &AxisScroll) -> f32 {
    if axis.value120 != 0 {
        return axis.value120 as f32 / WHEEL_UNITS_PER_STEP * PIXELS_PER_WHEEL_STEP;
    }
    if axis.discrete != 0 {
        return axis.discrete as f32 * PIXELS_PER_WHEEL_STEP;
    }
    axis.absolute as f32
}

impl Backend {
    /// Gets the focus when the program was started by a click.
    fn use_start_token(&self) {
        if let Ok(token) = std::env::var(START_TOKEN) {
            self.come_to_front(token);
        }
    }

    fn come_to_front(&self, token: String) {
        if let Some(activation) = &self.activation {
            activation.activate::<Self>(self.window.wl_surface(), token);
        }
    }

    pub(super) fn window_frame(&self) -> Frame {
        Frame::new(self.size, self.state.is_floating())
    }

    pub(super) fn push(&mut self, event: Event) {
        self.input.events.push(event);
        self.needs_drawing = true;
    }

    fn take_arrival(&mut self, arrival: Arrival) {
        if arrival.ends_drop {
            self.clipboard.finish_drop();
        }
        if let Some(event) = arrival.event {
            self.push(event);
        }
    }

    fn set_scale(&mut self, scale: f32) {
        if self.scale != scale {
            self.scale = scale;
            self.needs_drawing = true;
        }
    }

    fn draw_if_needed(&mut self) {
        if !self.needs_drawing || !self.is_configured || self.is_waiting_for_frame || !self.is_open {
            return;
        }
        self.needs_drawing = false;
        self.follow_reader();
        self.follow_fling();
        let canvas = self.draw_content();
        if self.has_finger_left && self.fling.is_none() {
            self.has_finger_left = false;
            self.input.is_finger_scrolling = false;
            self.input.pointer = None;
            self.needs_drawing = true;
        }
        if let Err(error) = self.present(canvas) {
            error!(%error, "Could not show the window");
        }
    }

    /// Takes over what the user did through a screen reader.
    fn follow_reader(&mut self) {
        self.input.has_reader = self.reader.is_active();
        let requests = self.reader.take_requests();
        self.input.events.extend(requests.into_iter().map(Event::Reader));
        self.reader.set_window_focus(self.input.has_focus);
    }

    /// Scrolls on after the fingers left.
    fn follow_fling(&mut self) {
        let Some(fling) = &mut self.fling else {
            return;
        };
        match fling.step(Instant::now()) {
            Some(step) => self.push(Event::Scroll { x: step.x, y: step.y }),
            None => self.fling = None,
        }
    }

    pub(super) fn start_fling(&mut self) {
        self.fling = self.speed.fling(Instant::now());
        self.needs_drawing |= self.fling.is_some();
    }

    pub(super) fn stop_fling(&mut self) {
        self.fling = None;
    }

    pub(super) fn memory_let_go(&mut self) {
        self.memory.let_go();
    }

    /// Lets the program draw until the picture shows everything that changed.
    fn draw_content(&mut self) -> Canvas {
        self.input.now = Instant::now();
        let area = Rect::from_size(self.size);
        let mut waiting = VecDeque::new();
        let mut steps = 0;
        let mut passes = 0;
        loop {
            // Things that happened while the last step was drawn come after everything older.
            waiting.extend(self.input.events.drain(..));
            if passes == 0 {
                self.input.events = next_step(&mut waiting);
                steps += 1;
            }
            passes += 1;
            let mut canvas = Canvas::new(self.size, self.scale);
            canvas.fill(area, self.app.background());
            let tools = Tools {
                text: &mut self.text,
                icons: &mut self.icons,
                memory: &mut self.memory,
            };
            let mut ui = Ui::new(&mut canvas, tools, &mut self.input, self.state, area);
            self.app.show(&mut ui);
            let mut outcome = ui.finish();
            self.input.events.clear();
            let is_settled = !outcome.is_outdated || passes == MAX_PASSES;
            let (parts, read_part) = (std::mem::take(&mut outcome.parts), outcome.read_part);
            self.follow(outcome);
            if !is_settled {
                continue;
            }
            self.reader.tell(&self.app.title(), parts, read_part);
            passes = 0;
            if waiting.is_empty() && self.input.events.is_empty() {
                return canvas;
            }
            if steps == MAX_STEPS {
                // The rest comes with the next picture, so the window never looks stuck.
                waiting.extend(self.input.events.drain(..));
                self.input.events = waiting.into();
                self.needs_drawing = true;
                return canvas;
            }
        }
    }

    /// Does what the program asked for.
    fn follow(&mut self, outcome: Outcome) {
        self.scroll_areas = outcome.scroll_areas;
        self.redraw_at = outcome.redraw_after.map(|time| self.input.now + time);
        let is_inside = self.input.pointer.is_some();
        if is_inside {
            self.show_cursor(outcome.cursor);
        }
        if self.input.hanging.is_some() {
            self.clipboard.answer_hanging(outcome.accepted);
        }
        let margin = self.window_frame().margin() as f32;
        if self.typing.tell(outcome.typing, margin) && !self.input.unfinished_text.is_empty() {
            self.input.unfinished_text.clear();
            self.needs_drawing = true;
        }
        for request in outcome.requests {
            self.do_request(request);
        }
    }

    fn do_request(&mut self, request: Request) {
        let seat = self.seat.clone();
        match request {
            Request::Move => {
                if let Some(seat) = seat {
                    self.window.move_(&seat, self.press_serial);
                }
            }
            Request::ShowMenu(at) => {
                if let Some(seat) = seat {
                    let position = (at.x as i32, at.y as i32);
                    self.window.show_window_menu(&seat, self.press_serial, position);
                }
            }
            Request::Minimize => self.window.set_minimized(),
            Request::ToggleMaximize if self.state.is_maximized => self.window.unset_maximized(),
            Request::ToggleMaximize => self.window.set_maximized(),
            Request::ToggleFullscreen if self.state.is_fullscreen => self.window.unset_fullscreen(),
            Request::ToggleFullscreen => self.window.set_fullscreen(None),
            Request::ComeToFront(token) => self.come_to_front(token),
            Request::Close => self.close(),
            Request::Copy(text) => self.clipboard.copy(Copied::Text(text), self.last_serial, &self.queue),
            Request::CopyFiles(files) => self.clipboard.copy(Copied::Files(files), self.last_serial, &self.queue),
            Request::Paste => self.clipboard.paste(&TEXT_TYPES),
            Request::OfferMarked(text) => self.clipboard.mark(text, self.last_serial, &self.queue),
            Request::PasteMarked => self.clipboard.paste_marked(),
            Request::PasteFiles => self.clipboard.paste(&FILE_TYPES),
            Request::TakeShortcuts(is_wanted) => self.take_shortcuts(is_wanted),
            Request::Drag(dragged) => self.start_drag(dragged),
        }
    }

    fn take_shortcuts(&mut self, is_wanted: bool) {
        if !is_wanted {
            if let Some(inhibitor) = self.shortcuts_inhibitor.take() {
                inhibitor.destroy();
            }
            return;
        }
        let Some((manager, seat)) = self.shortcuts_manager.as_ref().zip(self.seat.as_ref()) else {
            return;
        };
        if self.shortcuts_inhibitor.is_none() {
            let surface = self.window.wl_surface();
            self.shortcuts_inhibitor = Some(manager.inhibit_shortcuts(surface, seat, &self.queue, Silent));
        }
    }

    fn start_drag(&mut self, dragged: Dragged) {
        self.memory.let_go();
        self.held_buttons = 0;
        let surface = self.compositor.create_surface(&self.queue);
        let viewporter = self.viewporter.as_ref();
        let viewport = viewporter.map(|viewporter| viewporter.get_viewport(&surface, &self.queue, Silent));
        let picture = DragPicture { surface, viewport };
        let from = self.window.wl_surface();
        self.clipboard
            .drag(dragged, from, picture, &mut self.pool, self.press_serial, &self.queue);
    }

    /// Notes where a dragged thing hangs over the window.
    fn follow_hanging(&mut self, x: f64, y: f64) {
        let at = self.window_frame().content_point((x, y));
        self.input.hanging = self.clipboard.hanging(at);
        self.needs_drawing = true;
    }

    fn close(&mut self) {
        self.is_open = !self.app.may_close();
        self.needs_drawing = true;
    }

    fn show_cursor(&mut self, cursor: CursorIcon) {
        let Some(pointer) = self.pointer.as_mut().filter(|pointer| pointer.cursor != Some(cursor)) else {
            return;
        };
        pointer.cursor = Some(cursor);
        if let Err(error) = pointer.themed.set_cursor(&self.connection, cursor) {
            warn!(%error, "Could not change the pointer");
        }
    }

    fn show_title(&mut self) {
        let title = self.app.title();
        if title != self.title {
            self.window.set_title(title.clone());
            self.title = title;
        }
    }

    /// Hands the finished picture to the desktop.
    fn present(&mut self, mut content: Canvas) -> Result<(), Box<dyn Error>> {
        self.show_title();
        let frame = self.window_frame();
        content.clip_corners(frame.corner_radius());
        let margin_px = frame.margin_px(self.scale) as i32;
        let width_px = content.width_px() as i32 + margin_px * 2;
        let height_px = content.height_px() as i32 + margin_px * 2;
        let (damage_top, damage_height) = match &self.shown {
            Some((shown_frame, shown)) if *shown_frame == frame && shown.scale() == content.scale() => {
                let Some((first, last)) = content.changed_rows(shown) else {
                    // The desktop still waits for an answer when only the state of the window changed.
                    self.window.commit();
                    // The end of the content is reached when scrolling changes nothing.
                    self.stop_fling();
                    return Ok(());
                };
                (margin_px + first as i32, (last - first + 1) as i32)
            }
            _ => (0, height_px),
        };
        let row_bytes = width_px * BYTES_PER_PIXEL;
        let (buffer, pixels) = self
            .pool
            .create_buffer(width_px, height_px, row_bytes, wl_shm::Format::Argb8888)?;
        frame.compose(&content, &mut self.shadow, pixels);
        self.shown = Some((frame, content));
        let surface = self.window.wl_surface();
        let outer = frame.outer_size();
        match &self.viewport {
            Some(viewport) => viewport.set_destination(outer.width as i32, outer.height as i32),
            None => surface.set_buffer_scale(self.scale as i32),
        }
        let (width, height) = (self.size.width as u32, self.size.height as u32);
        let margin = frame.margin();
        self.window.set_window_geometry(margin, margin, width, height);
        let grab = frame.grab_area().translated(margin as f32, margin as f32);
        let region = Region::new(&self.compositor)?;
        region.add(grab.x as i32, grab.y as i32, grab.width as i32, grab.height as i32);
        surface.set_input_region(Some(region.wl_region()));
        surface.damage_buffer(0, damage_top, width_px, damage_height);
        surface.frame(&self.queue, FrameCallbackData(surface.clone()));
        self.is_waiting_for_frame = true;
        buffer.attach_to(surface)?;
        self.window.commit();
        Ok(())
    }

    /// Presses the left button where a finger is.
    pub(super) fn press_left(&mut self, at: Point) {
        self.press(BUTTON_LEFT, at);
    }

    /// Remembers the number of a press, which some requests must name.
    pub(super) fn note_press(&mut self, serial: u32) {
        self.last_serial = serial;
        remember_press(self.seat.as_ref(), serial);
        self.press_serial = serial;
    }

    /// Starts to resize the window when a finger is at its edge.
    pub(super) fn resize_from(&mut self, at: Point, serial: u32) -> bool {
        let Some((edge, seat)) = self.window_frame().edge_at(at).zip(self.seat.as_ref()) else {
            return false;
        };
        self.window.resize(seat, serial, edge);
        true
    }

    fn press(&mut self, code: u32, at: Point) {
        self.stop_fling();
        let now = Instant::now();
        let clicks = match &self.last_press {
            Some(last)
                if last.button == code
                    && now - last.time < DOUBLE_CLICK_TIME
                    && (last.at.x - at.x).hypot(last.at.y - at.y) < DOUBLE_CLICK_DISTANCE =>
            {
                last.clicks + 1
            }
            _ => 1,
        };
        self.last_press = Some(LastPress {
            button: code,
            at,
            time: now,
            clicks,
        });
        if let Some(button) = button_from_code(code) {
            self.push(Event::Press { button, at, clicks });
        }
        if let Some(key) = key_from_button(code) {
            self.push(Event::Key(KeyPress {
                key,
                text: None,
                modifiers: self.input.modifiers,
            }));
        }
    }

    fn follow_pointer(&mut self, event: &PointerEvent) {
        let frame = self.window_frame();
        let at = frame.content_point(event.position);
        let edge = frame.edge_at(at).filter(|_| self.held_buttons == 0);
        match event.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                if let PointerEventKind::Enter { .. } = event.kind
                    && let Some(pointer) = &mut self.pointer
                {
                    pointer.cursor = None;
                }
                self.input.pointer = edge.is_none().then_some(at);
                self.needs_drawing = true;
                if let Some(edge) = edge {
                    self.show_cursor(edge_cursor(edge));
                }
            }
            PointerEventKind::Leave { .. } => {
                self.stop_fling();
                self.held_buttons = 0;
                self.input.pointer = None;
                self.needs_drawing = true;
            }
            PointerEventKind::Press { button, serial, .. } => {
                self.note_press(serial);
                match (edge, self.seat.clone()) {
                    (Some(edge), Some(seat)) if button_from_code(button) == Some(PointerButton::Left) => {
                        self.window.resize(&seat, serial, edge);
                    }
                    (Some(_), _) => {}
                    (None, _) => {
                        self.held_buttons += 1;
                        self.press(button, at);
                    }
                }
            }
            PointerEventKind::Release { button, .. } => {
                self.held_buttons = self.held_buttons.saturating_sub(1);
                if let Some(button) = button_from_code(button) {
                    self.push(Event::Release { button, at });
                }
            }
            PointerEventKind::Axis {
                horizontal, vertical, ..
            } => {
                let (x, y) = (scroll_length(&horizontal), scroll_length(&vertical));
                let is_wheel = [&horizontal, &vertical]
                    .iter()
                    .any(|axis| axis.value120 != 0 || axis.discrete != 0);
                if is_wheel {
                    self.stop_fling();
                    self.speed.clear();
                } else if x != 0.0 || y != 0.0 {
                    self.stop_fling();
                    self.speed.note(Point::new(x, y), Instant::now());
                } else if horizontal.stop || vertical.stop {
                    self.start_fling();
                }
                if x != 0.0 || y != 0.0 {
                    self.push(Event::Scroll { x, y });
                }
            }
        }
    }

    fn press_key(&mut self, event: KeyEvent) {
        self.stop_fling();
        self.push(Event::Key(KeyPress {
            key: event.keysym,
            text: event.utf8,
            modifiers: self.input.modifiers,
        }));
    }
}

impl WindowHandler for Backend {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.close();
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &Window,
        configure: WindowConfigure,
        _serial: u32,
    ) {
        self.state = WindowState {
            is_active: configure.is_activated(),
            is_maximized: configure.is_maximized(),
            is_fullscreen: configure.is_fullscreen(),
            is_tiled: configure.is_tiled(),
        };
        let (max_width, max_height) = configure.suggested_bounds.unwrap_or((u32::MAX, u32::MAX));
        let length = |given: Option<NonZeroU32>, own: f32, max: u32| {
            given.map_or(own.min(max as f32), |length| length.get() as f32)
        };
        let (width, height) = configure.new_size;
        self.size = Size::new(
            length(width, self.floating_size.width, max_width),
            length(height, self.floating_size.height, max_height),
        );
        if self.state.is_floating() {
            self.floating_size = self.size;
        }
        self.is_configured = true;
        // The new size must be shown even if the last picture is not on the screen yet.
        self.is_waiting_for_frame = false;
        self.needs_drawing = true;
    }
}

impl CompositorHandler for Backend {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, scale: i32) {
        if self.viewport.is_none() {
            self.set_scale(scale as f32);
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _transform: wl_output::Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _time: u32) {
        self.is_waiting_for_frame = false;
    }

    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: &wl_output::WlOutput) {}

    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: &wl_output::WlOutput) {}
}

impl SeatHandler for Backend {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}

    fn new_capability(&mut self, _: &Connection, queue: &QueueHandle<Self>, seat: WlSeat, capability: Capability) {
        self.clipboard.follow_seat(&seat, queue);
        self.typing.follow_seat(&seat, queue);
        self.seat = Some(seat.clone());
        if capability == Capability::Touch && self.touchscreen.is_none() {
            match self.seats.get_touch(queue, &seat) {
                Ok(touchscreen) => self.touchscreen = Some(touchscreen),
                Err(error) => error!(%error, "The touchscreen does not work"),
            }
        }
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            let on_repeat = Box::new(|backend: &mut Self, _: &WlKeyboard, event| backend.press_key(event));
            let handle = self.loop_handle.clone();
            match self
                .seats
                .get_keyboard_with_repeat(queue, &seat, None, handle, on_repeat)
            {
                Ok(keyboard) => self.keyboard = Some(keyboard),
                Err(error) => error!(%error, "The keyboard does not work"),
            }
        }
        if capability == Capability::Pointer && self.pointer.is_none() {
            let surface = self.compositor.create_surface(queue);
            let theme = ThemeSpec::System;
            match self
                .seats
                .get_pointer_with_theme::<_, ()>(queue, &seat, self.shm.wl_shm(), surface, theme)
            {
                Ok(themed) => {
                    self.pointer = Some(Pointer { themed, cursor: None });
                }
                Err(error) => error!(%error, "The pointer does not work"),
            }
        }
    }

    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat, capability: Capability) {
        match capability {
            Capability::Keyboard => {
                if let Some(keyboard) = self.keyboard.take() {
                    keyboard.release();
                }
            }
            Capability::Pointer => self.pointer = None,
            Capability::Touch => {
                if let Some(touchscreen) = self.touchscreen.take() {
                    touchscreen.release();
                }
            }
            _ => {}
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {
        self.clipboard.leave_seat();
        self.typing.leave_seat();
    }
}

impl KeyboardHandler for Backend {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        _: &WlSurface,
        serial: u32,
        _raw: &[u32],
        _held: &[Keysym],
    ) {
        self.last_serial = serial;
        remember_press(self.seat.as_ref(), serial);
        self.input.has_focus = true;
        self.needs_drawing = true;
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, _: &WlSurface, _serial: u32) {
        self.input.has_focus = false;
        self.input.modifiers = Modifiers::NONE;
        self.needs_drawing = true;
    }

    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, serial: u32, event: KeyEvent) {
        self.last_serial = serial;
        remember_press(self.seat.as_ref(), serial);
        self.press_key(event);
    }

    /// Repeated keys come through the function given when the keyboard was opened.
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, _serial: u32, event: KeyEvent) {
        self.press_key(event);
    }

    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, _serial: u32, _event: KeyEvent) {}

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        _serial: u32,
        modifiers: keyboard::Modifiers,
        _raw: RawModifiers,
        _layout: u32,
    ) {
        self.input.modifiers = Modifiers {
            is_ctrl: modifiers.ctrl,
            is_alt: modifiers.alt,
            is_shift: modifiers.shift,
            is_super: modifiers.logo,
        };
    }
}

impl PointerHandler for Backend {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlPointer, events: &[PointerEvent]) {
        for event in events {
            if &event.surface == self.window.wl_surface() {
                self.follow_pointer(event);
            }
        }
    }
}

impl DataDeviceHandler for Backend {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, x: f64, y: f64, _: &WlSurface) {
        self.follow_hanging(x, y);
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        self.input.hanging = None;
        self.needs_drawing = true;
    }

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, x: f64, y: f64) {
        self.follow_hanging(x, y);
    }

    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}

    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        self.needs_drawing = true;
        if let Some(hanging) = self.input.hanging.take() {
            self.clipboard.take_drop(hanging.at);
        }
    }
}

impl DataOfferHandler for Backend {
    fn source_actions(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: DndAction) {}

    fn selected_action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: DndAction) {}
}

impl DataSourceHandler for Backend {
    fn accept_mime(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: Option<String>) {}

    fn send_request(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        source: &WlDataSource,
        kind: String,
        pipe: WritePipe,
    ) {
        self.clipboard.send(source, &kind, pipe);
    }

    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        self.clipboard.forget(source);
    }

    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}

    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        self.clipboard.forget(source);
    }

    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: DndAction) {}
}

impl PrimarySelectionDeviceHandler for Backend {
    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &ZwpPrimarySelectionDeviceV1) {}
}

impl PrimarySelectionSourceHandler for Backend {
    fn send_request(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &ZwpPrimarySelectionSourceV1,
        kind: String,
        pipe: WritePipe,
    ) {
        self.clipboard.send_marked(&kind, pipe);
    }

    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &ZwpPrimarySelectionSourceV1) {
        self.clipboard.forget_marked(source);
    }
}

impl ActivationHandler for Backend {
    type RequestUdata = ();

    fn new_token(&mut self, _token: String, _data: &RequestData<()>) {}
}

impl Backend {
    /// Looks at the screens again, of which one may be about to go.
    fn screens_changed(&mut self, gone: Option<&wl_output::WlOutput>) {
        let known = self.outputs.outputs().filter(|output| Some(output) != gone);
        let infos = known.filter_map(|output| self.outputs.info(&output));
        let screens: Vec<Screen> = infos.filter_map(|info| Screen::new(&info)).collect();
        if screens != self.input.screens {
            self.input.screens = screens;
            self.needs_drawing = true;
        }
    }
}

impl OutputHandler for Backend {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.screens_changed(None);
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.screens_changed(None);
    }

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, gone: wl_output::WlOutput) {
        self.screens_changed(Some(&gone));
    }
}

impl ShmHandler for Backend {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Backend {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }

    registry_handlers![OutputState, SeatState];
}

delegate_registry!(Backend);
delegate_dispatch2!(Backend);
