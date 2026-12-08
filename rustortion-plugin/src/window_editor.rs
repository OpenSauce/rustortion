//! The plugin's own `Editor` wrapper, mapped from `SauceEQ` (SEQ below)
//! `sauceeq-plugin/src/window_editor.rs` @ 62cd609: forwarding, `adjust_size`, `AtLeast` and,
//! in Ardour only, the host ask and the VST3 floor ask (SEQ module docs `:43-108`).
//!
//! [`ZoomEditor`] answers the live minimum (`EDITOR_SIZE` × zoom, at most 8192 native px) and
//! `size()` with the zoom itself, and forwards every other call. Threads: see [`HostRoute`].

use std::cell::{Cell, RefCell};
use std::error::Error;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use nice_plug::context::gui::GuiContext;
use nice_plug::editor::dpi::{LogicalSize, NativeSize, Size as NativeOrLogical};
use nice_plug::editor::{
    Editor, EditorHandle, HostCallbacks, HostMainThreadCaller, HostMethods, Modifiers,
    ParentWindowHandle, ResizeHint, SpawnedEditor, VirtualKeyCode,
};
use nice_plug::plugin::TrackInfo;
use nice_plug::prelude::PluginApi;
// iced's `advanced` feature is off here; these are the same items, from iced_core directly.
use nice_plug_iced::iced::core::layout::{self, Layout};
use nice_plug_iced::iced::core::widget::{Operation, Tree, Widget};
use nice_plug_iced::iced::core::{
    Clipboard, Element, Event, Length, Rectangle, Shell, Size, Vector, mouse, overlay, renderer,
};
use nice_plug_iced::{IcedEditor, IcedEditorState};

use rustortion_ui::zoom::UiZoom;

use crate::editor::{EDITOR_SIZE, saved_editor_size};
use crate::params::RustortionParams;

/// Largest native side `adjust_size` answers (SEQ's `CEILING_PX`).
pub const MAX_NATIVE_SIDE: u32 = 8192;

/// The f32 bits of the system scale, plus a flag: the open window has reported its own scale.
const REPORTED: u64 = 1 << 32;

/// The system scale baseview draws at (zoom excluded), for the host thread's `size` and
/// `adjust_size`. 1.0 until a host suggestion or the window says otherwise.
#[derive(Debug)]
pub struct WindowScale(AtomicU64);

impl Default for WindowScale {
    fn default() -> Self {
        Self(AtomicU64::new(u64::from(1.0_f32.to_bits())))
    }
}

impl WindowScale {
    #[must_use]
    pub fn get(&self) -> f64 {
        f64::from(f32::from_bits(low_bits(self.0.load(Ordering::Acquire))))
    }

    /// A window is opening: host suggestions count again until it reports.
    fn opening(&self) {
        self.0.fetch_and(!REPORTED, Ordering::AcqRel);
    }

    /// A host suggestion (`spawn`'s fallback, `set_fallback_scale_factor`). Taken only before the
    /// window reports, since baseview ignores it where the desktop sets a scale (review R4).
    pub fn seed(&self, suggested: f64) {
        let Some(scale) = sane(suggested) else { return };
        let _ = self
            .0
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |bits| {
                (bits & REPORTED == 0).then_some(u64::from(scale.to_bits()))
            });
    }

    /// The window thread: `total` is iced's window scale, system × `zoom`.
    pub fn report(&self, total: f64, zoom: f32) {
        let scale = system_scale(total, zoom);
        self.0
            .store(REPORTED | u64::from(scale.to_bits()), Ordering::Release);
    }
}

#[allow(clippy::cast_possible_truncation)] // the low 32 bits, masked
const fn low_bits(bits: u64) -> u32 {
    (bits & 0xFFFF_FFFF) as u32
}

#[allow(clippy::cast_possible_truncation)] // scales are far inside f32 range
fn sane(scale: f64) -> Option<f32> {
    (scale.is_finite() && scale > 0.0).then_some(scale as f32)
}

/// System scale = iced's window scale ÷ the zoom; 1.0 when either is unusable.
#[must_use]
pub fn system_scale(total: f64, zoom: f32) -> f32 {
    sane(total / f64::from(zoom)).unwrap_or(1.0)
}

/// The minimum layout at `zoom`, in logical (pre-system-scale) px: `EDITOR_SIZE` × zoom.
#[must_use]
pub fn min_logical(zoom: f32) -> (f64, f64) {
    let zoom = f64::from(zoom);
    (
        f64::from(EDITOR_SIZE.width) * zoom,
        f64::from(EDITOR_SIZE.height) * zoom,
    )
}

/// The closest size the window takes to `requested` (native px): at least `EDITOR_SIZE` × `zoom`
/// at `system`, rounded up, and at most [`MAX_NATIVE_SIDE`] per side. SEQ `window_editor.rs:383-397`.
#[must_use]
pub fn adjusted(requested: NativeSize<u32>, zoom: f32, system: f64) -> NativeSize<u32> {
    let (width, height) = min_logical(zoom);
    // Native is physical on Linux/Windows and logical points on macOS (nice-plug's `from_size`).
    let min = NativeSize::<f64>::from_size(
        NativeOrLogical::Logical(LogicalSize::new(width, height)),
        system,
    );
    let max = f64::from(MAX_NATIVE_SIDE);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to 1..=8192
    let side = |requested: u32, min: f64| {
        let min = at_least_px(min).clamp(1.0, max);
        f64::from(requested).clamp(min, max) as u32
    };
    NativeSize::new(
        side(requested.width, min.width),
        side(requested.height, min.height),
    )
}

/// The smallest whole px at or above `px`, ignoring float noise below 1e-6. SEQ
/// `window_editor.rs:570-577`.
fn at_least_px(px: f64) -> f64 {
    let nearest = px.round();
    if (px - nearest).abs() < 1e-6 {
        nearest
    } else {
        px.ceil()
    }
}

/// `layout` logical px × `zoom` in native px at `system`, whole px as [`Editor::size`] reports.
#[must_use]
pub fn native_px(layout: LogicalSize<f32>, zoom: f32, system: f64) -> NativeSize<u32> {
    NativeSize::from_size(
        LogicalSize::new(layout.width * zoom, layout.height * zoom).into(),
        system,
    )
}

/// How long a sent ask holds the echo guard, from the send or the host's last `set_size` at it
/// (SEQ `CHOICE_WAIT`, `backend.rs:128-131`).
const ECHO_WAIT: Duration = Duration::from_millis(250);

/// Whether this process is Ardour or a sister build, by `/proc/self/exe`, read once. SEQ
/// `editor.rs:316-340`.
#[cfg(target_os = "linux")]
fn ardour_process() -> bool {
    static ARDOUR: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ARDOUR.get_or_init(|| {
        std::fs::read_link("/proc/self/exe")
            .ok()
            .and_then(|exe| exe.file_name().map(|n| n.to_string_lossy().into_owned()))
            .is_some_and(|name| is_ardour_exe(&name))
    })
}

#[cfg(not(target_os = "linux"))]
const fn ardour_process() -> bool {
    false
}

/// `ardour`, `mixbus`, `mixbusvbm` or `livetrax` (any case), `-`, then a version that starts
/// with a digit: Ardour's GUI builds, not its scanners or `hardour`. SEQ `editor.rs:342-355`.
#[cfg(any(test, target_os = "linux"))]
fn is_ardour_exe(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["ardour", "mixbus", "mixbusvbm", "livetrax"]
        .iter()
        .any(|exe| {
            name.strip_prefix(exe)
                .and_then(|rest| rest.strip_prefix('-'))
                .is_some_and(|version| version.starts_with(|c: char| c.is_ascii_digit()))
        })
}

fn unpoisoned<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // Plain values, consistent after any panic.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One ask to the host: native px and the system scale they go with. SEQ `:584-589`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ask {
    size: NativeSize<u32>,
    scale: f64,
}

/// The window-thread half of one open's route: the host's caller (shared with baseview) and
/// the latest ask not yet sent. SEQ `HostAsk`, `:591-620`.
struct HostAsk {
    caller: Mutex<Box<dyn HostMainThreadCaller>>,
    slot: Mutex<Option<Ask>>,
}

impl HostAsk {
    /// Wakes the host's main thread; the caller posts and never waits.
    fn wake(&self) {
        unpoisoned(&self.caller).call_main_thread();
    }

    fn take(&self) -> Option<Ask> {
        unpoisoned(&self.slot).take()
    }
}

/// The caller baseview gets: the host's, shared with our asks. SEQ `:622-629`.
struct ForwardCaller(Arc<HostAsk>);

impl HostMainThreadCaller for ForwardCaller {
    fn call_main_thread(&mut self) {
        self.0.wake();
    }
}

/// One editor's route to the host (review R3). Ardour's `GtkSocket` answers baseview's own resize
/// at the old size, so baseview never asks the host (BV `x11/sizing.rs:51-77`). In Ardour only,
/// the window thread asks it itself ([`HostRoute::ask`]); the ask goes out from the next
/// `host_main_thread_callback`. Every other host keeps baseview's route untouched. Its VST3 build
/// also gets the floor ask (SEQ module docs `:56-108`). No lock here is held across a host call.
pub struct HostRoute {
    ardour: bool,
    /// The open window's half (SEQ `Model::host`).
    open: Mutex<Option<Arc<HostAsk>>>,
    /// The floor ask in flight, `width << 32 | height`; 0 = none. Host GUI thread only.
    floor: AtomicU64,
}

impl HostRoute {
    #[must_use]
    pub const fn new(ardour: bool) -> Self {
        Self {
            ardour,
            open: Mutex::new(None),
            floor: AtomicU64::new(0),
        }
    }

    #[must_use]
    pub fn for_this_process() -> Self {
        Self::new(ardour_process())
    }

    /// The window thread asks for `size` native px at `scale`: latest only. No open route (any
    /// host but Ardour, or no window): nothing. SEQ `WindowModel::ask_host`, `:293-313`.
    pub fn ask(&self, size: NativeSize<u32>, scale: f64) {
        let Some(open) = unpoisoned(&self.open).clone() else {
            return;
        };
        *unpoisoned(&open.slot) = Some(Ask { size, scale });
        open.wake();
    }

    /// [`HostRoute::ask`] for `layout` logical px × `zoom` at the `system` scale (the zoom left
    /// out: a pick changes it before the window's scale follows; b2 review m1).
    pub fn ask_layout(&self, layout: LogicalSize<f32>, zoom: f32, system: f64) {
        self.ask(native_px(layout, zoom, system), system);
    }

    fn set_open(&self, open: Option<Arc<HostAsk>>) {
        *unpoisoned(&self.open) = open;
    }

    /// The window `mine` closed: no more asks reach its host, and its floor flight ends.
    fn close(&self, mine: &Arc<HostAsk>) {
        let mut open = unpoisoned(&self.open);
        if open.as_ref().is_some_and(|now| Arc::ptr_eq(now, mine)) {
            *open = None;
            drop(open);
            self.floor.store(0, Ordering::Release);
        }
    }

    fn floor_flying(&self) -> bool {
        self.floor.load(Ordering::Acquire) != 0
    }

    /// The host sized the window to `size`: whether that is the floor ask's echo, which ends the
    /// flight. SEQ `floor_echo`, `:428-440`.
    fn floor_echo(&self, size: NativeSize<u32>) -> bool {
        // 0 means no flight, so a 0×0 size is never the echo (review M1).
        let size = packed(size);
        size != 0
            && self
                .floor
                .compare_exchange(size, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
    }

    /// Posts `floor` through `link` with the flight set first (`resize_hint` answers not
    /// resizable while it flies); a refused post ends it. SEQ `:919-928`, `:1047-1053`.
    fn post_floor(&self, link: &HostLink, floor: Ask) {
        self.floor.store(packed(floor.size), Ordering::Release);
        if !link.post_floor(floor) {
            self.floor.store(0, Ordering::Release);
        }
    }
}

fn packed(size: NativeSize<u32>) -> u64 {
    u64::from(size.width) << 32 | u64::from(size.height)
}

/// The floor ask: the drag floor at the live zoom and system scale, as `adjust_size` answers it.
fn floor_ask(state: &IcedEditorState, scale: &WindowScale) -> Ask {
    let scale = scale.get();
    Ask {
        size: adjusted(NativeSize::new(1, 1), state.user_scale_factor(), scale),
        scale,
    }
}

/// The host-thread half of one open's route: the host's callbacks (shared with baseview) and the
/// ask in flight. Lives in [`HostedWindow`], on the thread that spawned it. SEQ `HostLink`,
/// `:631-719`.
struct HostLink {
    callbacks: RefCell<Box<dyn HostCallbacks>>,
    /// The ask in flight and when the echo guard was last armed.
    in_flight: Cell<Option<(NativeSize<u32>, Instant)>>,
    /// Ardour's VST3 build: baseview's own requests are never forwarded, and a floor ask follows
    /// every ask the host sizes the window to.
    floor_host: bool,
    floor_due: Cell<bool>,
}

impl HostLink {
    fn new(callbacks: Box<dyn HostCallbacks>, floor_host: bool) -> Self {
        Self {
            callbacks: RefCell::new(callbacks),
            in_flight: Cell::new(None),
            floor_host,
            floor_due: Cell::new(false),
        }
    }

    /// Arms the echo guard for `size` (before baseview's queue is drained, so a request of its
    /// own in the same drain is not a second ask).
    fn arm(&self, size: NativeSize<u32>, now: Instant) {
        self.in_flight.set(Some((size, now)));
    }

    /// Sends `ask`. Busy callbacks (re-entry only) or a refusal drop it: no retry. SEQ `:666-682`.
    fn send(&self, ask: Ask, now: Instant) {
        let Ok(mut callbacks) = self.callbacks.try_borrow_mut() else {
            self.in_flight.set(None);
            return;
        };
        // Armed before the call: a host that answers inside it (CLAP) finds it.
        self.arm(ask.size, now);
        self.floor_due.set(self.floor_host);
        if callbacks
            .request_resize(ask.size.into(), ask.scale)
            .is_err()
        {
            self.in_flight.set(None);
            self.floor_due.set(false);
        }
    }

    /// Posts the floor ask; not an ask, so the echo guard stays as it is. SEQ `:684-692`.
    fn post_floor(&self, floor: Ask) -> bool {
        self.callbacks.try_borrow_mut().is_ok_and(|mut callbacks| {
            callbacks
                .request_resize(floor.size.into(), floor.scale)
                .is_ok()
        })
    }

    /// The host sized the window to `size`: at the ask in flight the guard is re-armed (the echo
    /// follows this `set_size`). Whether a floor ask follows now. SEQ `:694-705`.
    fn host_sized(&self, size: NativeSize<u32>, now: Instant) -> bool {
        if let Some((ask, _)) = self.in_flight.get()
            && ask == size
        {
            self.arm(ask, now);
            return self.floor_due.replace(false);
        }
        false
    }

    /// Whether a baseview request goes to the host: not while an ask flies. SEQ `:707-718`
    /// drops only other sizes; one at the ask would be the same request twice.
    fn admits(&self, now: Instant) -> bool {
        match self.in_flight.get() {
            Some((_, armed)) if now.saturating_duration_since(armed) < ECHO_WAIT => false,
            Some(_) => {
                self.in_flight.set(None);
                true
            }
            None => true,
        }
    }
}

/// The callbacks baseview gets: the host's behind the echo guard, never in a floor host. SEQ
/// `ForwardCallbacks`, `:721-755`.
struct ForwardCallbacks(Rc<HostLink>);

impl HostCallbacks for ForwardCallbacks {
    fn request_resize(
        &mut self,
        new_size: NativeOrLogical,
        scale_factor: f64,
    ) -> Result<(), Box<dyn Error>> {
        // Not forwarded, and not an error: an error makes baseview resize back.
        if self.0.floor_host || !self.0.admits(Instant::now()) {
            return Ok(());
        }
        // Busy: a host calling back inside our own ask; dropped.
        self.0
            .callbacks
            .try_borrow_mut()
            .map_or(Ok(()), |mut callbacks| {
                callbacks.request_resize(new_size, scale_factor)
            })
    }

    fn destroyed(&mut self) {
        if let Ok(mut callbacks) = self.0.callbacks.try_borrow_mut() {
            callbacks.destroyed();
        }
    }
}

/// The window of one open: the inner editor's, and in Ardour the host-thread half of its route.
/// SEQ `HostedWindow`, `:757-762`.
pub struct HostedWindow<W> {
    inner: W,
    link: Option<Rc<HostLink>>,
}

/// The plugin's editor (module docs). SEQ `WindowEditor`, `window_editor.rs:807-972`, with one
/// inner editor for the instance's life.
pub struct ZoomEditor<E = IcedEditor> {
    inner: E,
    state: Arc<IcedEditorState>,
    /// The saved editor size and zoom, which `size()` reports while no window is open (b1 review N1).
    params: Arc<RustortionParams>,
    scale: Arc<WindowScale>,
    route: Arc<HostRoute>,
    /// A window is open: `size()` follows it.
    open: Arc<AtomicBool>,
}

impl<E> ZoomEditor<E> {
    pub fn new(
        inner: E,
        state: Arc<IcedEditorState>,
        params: Arc<RustortionParams>,
        scale: Arc<WindowScale>,
        route: Arc<HostRoute>,
    ) -> Self {
        Self {
            inner,
            state,
            params,
            scale,
            route,
            open: Arc::new(AtomicBool::new(false)),
        }
    }

    fn saved_zoom(&self) -> UiZoom {
        *unpoisoned(&self.params.ui_zoom)
    }
}

/// The window opens at `zoom`, so the program's first `scale_factor` (the same saved zoom) finds
/// nothing to change and asks for no resize (RL-3k-b approach C10).
fn spawn_zoom(state: &IcedEditorState, zoom: UiZoom) {
    state.set_user_scale_factor(zoom.factor());
}

impl<E: Editor> Editor for ZoomEditor<E> {
    type Handle = ZoomHandle<E::Handle>;

    fn spawn(
        &self,
        parent: Option<ParentWindowHandle>,
        wait_for_parent: bool,
        fallback_scale_factor: Option<f64>,
        gui_context: GuiContext,
        host: Option<HostMethods>,
    ) -> Result<SpawnedEditor<Self::Handle>, Box<dyn Error>> {
        spawn_zoom(&self.state, self.saved_zoom());
        // Seeded before the window builds, so its own report (on its thread) wins.
        self.scale.opening();
        if let Some(suggested) = fallback_scale_factor {
            self.scale.seed(suggested);
        }
        // Forwarding adapters for baseview in Ardour only; elsewhere the host's own. SEQ `:888-908`.
        let floor_host = gui_context.plugin_api() == PluginApi::Vst3;
        let (host, open, link) = match host {
            Some(HostMethods {
                callbacks,
                main_thread_caller,
            }) if self.route.ardour => {
                let open = Arc::new(HostAsk {
                    caller: Mutex::new(main_thread_caller),
                    slot: Mutex::new(None),
                });
                let link = Rc::new(HostLink::new(callbacks, floor_host));
                let forward = HostMethods {
                    callbacks: Box::new(ForwardCallbacks(Rc::clone(&link))),
                    main_thread_caller: Box::new(ForwardCaller(Arc::clone(&open))),
                };
                (Some(forward), Some(open), Some(link))
            }
            host => (host, None, None),
        };
        // Open before the build: the open restore asks from inside it.
        self.route.set_open(open.clone());
        let spawned = match self.inner.spawn(
            parent,
            wait_for_parent,
            fallback_scale_factor,
            gui_context,
            host,
        ) {
            Ok(spawned) => {
                self.open.store(true, Ordering::Release);
                spawned
            }
            Err(error) => {
                if let Some(open) = &open {
                    self.route.close(open);
                }
                return Err(error);
            }
        };
        // Ardour realizes the frame with `size()` as its minimum: lower it (SEQ `:919-928`). The
        // post only queues a task, so the host cannot call back inside `spawn`.
        if let Some(link) = link.as_deref().filter(|link| link.floor_host) {
            let floor = floor_ask(&self.state, &self.scale);
            if self.size() != floor.size {
                self.route.post_floor(link, floor);
            }
        }
        Ok(SpawnedEditor {
            handle: ZoomHandle {
                inner: spawned.handle,
                state: Arc::clone(&self.state),
                scale: Arc::clone(&self.scale),
                route: Arc::clone(&self.route),
                open,
                window_open: Arc::clone(&self.open),
            },
            window: HostedWindow {
                inner: spawned.window,
                link,
            },
        })
    }

    /// Layout × zoom in native px at the system scale: the open window's last synced layout and
    /// live zoom, else the saved size and zoom, so the host's first frame is the window's.
    fn size(&self) -> NativeSize<u32> {
        if self.open.load(Ordering::Acquire) {
            return native_px(
                self.state.logical_size(),
                self.state.user_scale_factor(),
                self.scale.get(),
            );
        }
        // One lock at a time, never nested (review R10).
        let (width, height) = saved_editor_size(&self.params);
        let zoom = self.saved_zoom().factor();
        native_px(LogicalSize::new(width, height), zoom, self.scale.get())
    }

    /// The inner hint, except not resizable while a floor ask flies (SEQ `:952-961`).
    fn resize_hint(&self) -> ResizeHint {
        let hint = self.inner.resize_hint();
        if self.route.floor_flying() {
            ResizeHint::NON_RESIZABLE
        } else {
            hint
        }
    }

    fn track_info_updated(&self, info: TrackInfo) {
        self.inner.track_info_updated(info);
    }

    unsafe fn assume_standalone_in_process(&self) {
        // SAFETY: forwarded under the caller's invariants, which are the inner editor's.
        unsafe { self.inner.assume_standalone_in_process() }
    }
}

/// One open window's handle. SEQ `WindowHandle`, `window_editor.rs:975-1112`: every method is
/// forwarded except `adjust_size`, which this answers (review R4).
pub struct ZoomHandle<H> {
    inner: H,
    state: Arc<IcedEditorState>,
    scale: Arc<WindowScale>,
    route: Arc<HostRoute>,
    /// This open's window-thread half, in Ardour.
    open: Option<Arc<HostAsk>>,
    window_open: Arc<AtomicBool>,
}

impl<H> Drop for ZoomHandle<H> {
    /// The window closed: nothing more is asked of its host, and `size()` reads the saved size
    /// again. SEQ `:981-999`.
    fn drop(&mut self) {
        self.window_open.store(false, Ordering::Release);
        if let Some(open) = &self.open {
            self.route.close(open);
        }
    }
}

impl<H: EditorHandle> EditorHandle for ZoomHandle<H> {
    type Window = HostedWindow<H::Window>;
    type Error = H::Error;

    fn run_until_closed(window: Self::Window) -> Result<(), Self::Error> {
        H::run_until_closed(window.inner)
    }

    fn set_parent(
        &self,
        parent: ParentWindowHandle,
        window: &Self::Window,
    ) -> Result<(), Self::Error> {
        self.inner.set_parent(parent, &window.inner)
    }

    fn show(&self, window: &Self::Window) -> Result<(), Self::Error> {
        self.inner.show(&window.inner)
    }

    fn hide(&self, window: &Self::Window) -> Result<(), Self::Error> {
        self.inner.hide(&window.inner)
    }

    /// The floor ask's echo goes nowhere; any other size goes to the window, and a floor ask
    /// follows an ask the host sized the window to. SEQ `:1026-1055`.
    fn set_size(
        &self,
        new_size: NativeSize<u32>,
        window: &Self::Window,
    ) -> Result<(), Self::Error> {
        if self.route.floor_echo(new_size) {
            return Ok(());
        }
        let follow = window
            .link
            .as_ref()
            .is_some_and(|link| link.host_sized(new_size, Instant::now()));
        let result = self.inner.set_size(new_size, &window.inner);
        if follow
            && let Some(link) = &window.link
            && !self.route.floor_flying()
        {
            let floor = floor_ask(&self.state, &self.scale);
            if floor.size != new_size {
                self.route.post_floor(link, floor);
            }
        }
        result
    }

    /// The inner handle drains baseview's queue first, then our ask goes out, once. SEQ
    /// `:1057-1068`; the guard is armed before the drain.
    fn host_main_thread_callback(&self, window: &Self::Window) {
        let pending = self.open.as_ref().and_then(|open| open.take());
        let now = Instant::now();
        if let (Some(ask), Some(link)) = (pending, &window.link) {
            link.arm(ask.size, now);
        }
        self.inner.host_main_thread_callback(&window.inner);
        if let (Some(ask), Some(link)) = (pending, &window.link) {
            link.send(ask, now);
        }
    }

    /// The live minimum, read from atomics only (CLAP `gui_adjust_size`, VST3
    /// `checkSizeConstraint`).
    fn adjust_size(
        &self,
        new_size: NativeSize<u32>,
        _window: &Self::Window,
    ) -> Option<NativeSize<u32>> {
        Some(adjusted(
            new_size,
            self.state.user_scale_factor(),
            self.scale.get(),
        ))
    }

    fn set_fallback_scale_factor(
        &self,
        scale_factor: f64,
        window: &Self::Window,
    ) -> Result<(), Self::Error> {
        let forwarded = self
            .inner
            .set_fallback_scale_factor(scale_factor, &window.inner);
        self.scale.seed(scale_factor);
        forwarded
    }

    fn on_virtual_key_from_host(
        &self,
        key_code: VirtualKeyCode,
        is_down: bool,
        modifiers: Modifiers,
    ) -> bool {
        self.inner
            .on_virtual_key_from_host(key_code, is_down, modifiers)
    }

    fn state_changed(&self) {
        self.inner.state_changed();
    }

    fn param_value_changed(&self, id: &str, normalized_value: f32) {
        self.inner.param_value_changed(id, normalized_value);
    }

    fn param_modulation_changed(&self, id: &str, modulation_offset: f32) {
        self.inner.param_modulation_changed(id, modulation_offset);
    }
}

/// Lays its content out at least `EDITOR_SIZE` large, from the top-left: below it the frame clips
/// the right and bottom edges; at or above it this is transparent. SEQ `window_editor.rs:1114-1280`.
pub struct AtLeast<'a, Message, Theme, Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
}

impl<'a, Message, Theme, Renderer> AtLeast<'a, Message, Theme, Renderer> {
    pub fn new(content: impl Into<Element<'a, Message, Theme, Renderer>>) -> Self {
        Self {
            content: content.into(),
        }
    }
}

/// The size the content is laid out at for a window of `size` layout px.
#[must_use]
pub const fn layout_size(size: Size) -> Size {
    Size::new(
        size.width.max(EDITOR_SIZE.width),
        size.height.max(EDITOR_SIZE.height),
    )
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for AtLeast<'_, Message, Theme, Renderer>
where
    Renderer: renderer::Renderer,
{
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let size = layout_size(limits.max());
        let child = self.content.as_widget_mut().layout(
            &mut tree.children[0],
            renderer,
            &layout::Limits::new(Size::ZERO, size),
        );
        layout::Node::with_children(size, vec![child])
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if let Some(child) = layout.children().next() {
            self.content.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
                child,
                cursor,
                viewport,
            );
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(child) = layout.children().next() {
            self.content
                .as_widget_mut()
                .operate(&mut tree.children[0], child, renderer, operation);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if let Some(child) = layout.children().next() {
            self.content.as_widget_mut().update(
                &mut tree.children[0],
                event,
                child,
                cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            );
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        layout
            .children()
            .next()
            .map_or(mouse::Interaction::None, |child| {
                self.content.as_widget().mouse_interaction(
                    &tree.children[0],
                    child,
                    cursor,
                    viewport,
                    renderer,
                )
            })
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        let child = layout.children().next()?;
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            child,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message: 'a, Theme: 'a, Renderer> From<AtLeast<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Renderer: renderer::Renderer + 'a,
{
    fn from(widget: AtLeast<'a, Message, Theme, Renderer>) -> Self {
        Element::new(widget)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicUsize;

    use nice_plug::params::internals::ParamPtr;
    use nice_plug::prelude::{GuiContextInner, PluginApi, PluginState};
    use nice_plug_iced::iced::core::Point;

    use super::*;

    /// What the fakes saw, shared by the fake editor, handle and window of one test.
    #[derive(Default)]
    struct Seen {
        calls: Mutex<Vec<&'static str>>,
        fallback: Mutex<Vec<Option<f64>>>,
        set_size: Mutex<Option<NativeSize<u32>>>,
        /// Runs inside `spawn`, as the window's build (and its open restore) does.
        build: Mutex<Option<Box<dyn Fn() + Send>>>,
    }

    impl Seen {
        fn push(&self, call: &'static str) {
            self.calls.lock().unwrap().push(call);
        }
        fn count(&self, call: &str) -> usize {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|c| **c == call)
                .count()
        }
    }

    /// A hint no real editor returns, so a forwarded one is recognisable.
    const FAKE_HINT: ResizeHint =
        ResizeHint::resizable().with_min_logical_size(LogicalSize::new(123.0, 45.0));

    struct FakeEditor(Arc<Seen>);
    struct FakeHandle(Arc<Seen>);
    /// Keeps the host methods baseview was given, and baseview's own requests not yet drained.
    struct FakeWindow {
        seen: Arc<Seen>,
        host: RefCell<Option<HostMethods>>,
        queued: RefCell<Vec<NativeSize<u32>>>,
    }

    impl Editor for FakeEditor {
        type Handle = FakeHandle;
        fn spawn(
            &self,
            _: Option<ParentWindowHandle>,
            _: bool,
            fallback_scale_factor: Option<f64>,
            _: GuiContext,
            host: Option<HostMethods>,
        ) -> Result<SpawnedEditor<FakeHandle>, Box<dyn Error>> {
            self.0.push("spawn");
            self.0.fallback.lock().unwrap().push(fallback_scale_factor);
            if let Some(build) = &*self.0.build.lock().unwrap() {
                build();
            }
            Ok(SpawnedEditor {
                handle: FakeHandle(Arc::clone(&self.0)),
                window: FakeWindow {
                    seen: Arc::clone(&self.0),
                    host: RefCell::new(host),
                    queued: RefCell::new(Vec::new()),
                },
            })
        }
        fn size(&self) -> NativeSize<u32> {
            self.0.push("size");
            NativeSize::new(1, 1)
        }
        fn resize_hint(&self) -> ResizeHint {
            self.0.push("resize_hint");
            FAKE_HINT
        }
        fn track_info_updated(&self, _: TrackInfo) {
            self.0.push("track_info_updated");
        }
        unsafe fn assume_standalone_in_process(&self) {
            self.0.push("assume_standalone_in_process");
        }
    }

    impl EditorHandle for FakeHandle {
        type Window = FakeWindow;
        type Error = std::fmt::Error;
        fn run_until_closed(window: FakeWindow) -> Result<(), Self::Error> {
            window.seen.push("run_until_closed");
            Ok(())
        }
        fn set_parent(&self, _: ParentWindowHandle, _: &FakeWindow) -> Result<(), Self::Error> {
            self.0.push("set_parent");
            Ok(())
        }
        fn show(&self, _: &FakeWindow) -> Result<(), Self::Error> {
            self.0.push("show");
            Ok(())
        }
        fn hide(&self, _: &FakeWindow) -> Result<(), Self::Error> {
            self.0.push("hide");
            Ok(())
        }
        fn set_size(&self, size: NativeSize<u32>, _: &FakeWindow) -> Result<(), Self::Error> {
            self.0.push("set_size");
            *self.0.set_size.lock().unwrap() = Some(size);
            Ok(())
        }
        /// Drains baseview's queue through the callbacks it was given, as baseview does.
        fn host_main_thread_callback(&self, window: &FakeWindow) {
            self.0.push("host_main_thread_callback");
            let queued = std::mem::take(&mut *window.queued.borrow_mut());
            if let Some(host) = &mut *window.host.borrow_mut() {
                for size in queued {
                    let _ = host.callbacks.request_resize(size.into(), 1.0);
                }
            }
        }
        fn adjust_size(&self, _: NativeSize<u32>, _: &FakeWindow) -> Option<NativeSize<u32>> {
            self.0.push("adjust_size");
            None
        }
        fn set_fallback_scale_factor(&self, scale: f64, _: &FakeWindow) -> Result<(), Self::Error> {
            self.0.push("set_fallback_scale_factor");
            self.0.fallback.lock().unwrap().push(Some(scale));
            Ok(())
        }
        fn on_virtual_key_from_host(&self, _: VirtualKeyCode, _: bool, _: Modifiers) -> bool {
            self.0.push("on_virtual_key_from_host");
            true
        }
        fn state_changed(&self) {
            self.0.push("state_changed");
        }
        fn param_value_changed(&self, _: &str, _: f32) {
            self.0.push("param_value_changed");
        }
        fn param_modulation_changed(&self, _: &str, _: f32) {
            self.0.push("param_modulation_changed");
        }
    }

    struct NoHost;

    impl GuiContextInner for NoHost {
        fn plugin_api(&self) -> PluginApi {
            PluginApi::Clap
        }
        unsafe fn raw_begin_set_parameter(&self, _: ParamPtr) {}
        unsafe fn raw_set_parameter_normalized(&self, _: ParamPtr, _: f32) {}
        unsafe fn raw_end_set_parameter(&self, _: ParamPtr) {}
        fn get_state(&self) -> PluginState {
            unreachable!("no test reads the state")
        }
        fn set_state(&self, _: PluginState) {}
        fn request_restart(&self) {}
    }

    fn px(width: u32, height: u32) -> NativeSize<u32> {
        NativeSize::new(width, height)
    }

    fn fake(width: f32, height: f32) -> (ZoomEditor<FakeEditor>, Arc<Seen>) {
        fake_in(width, height, false)
    }

    /// A fake editor whose state holds `width` × `height`, in Ardour or not.
    fn fake_in(width: f32, height: f32, ardour: bool) -> (ZoomEditor<FakeEditor>, Arc<Seen>) {
        let seen = Arc::new(Seen::default());
        let state = IcedEditorState::from_size(LogicalSize::new(width, height), 1.0);
        let editor = ZoomEditor::new(
            FakeEditor(Arc::clone(&seen)),
            state,
            Arc::new(RustortionParams::default()),
            Arc::new(WindowScale::default()),
            Arc::new(HostRoute::new(ardour)),
        );
        (editor, seen)
    }

    fn spawn(
        editor: &ZoomEditor<FakeEditor>,
        fallback: Option<f64>,
    ) -> SpawnedEditor<ZoomHandle<FakeHandle>> {
        let gui = GuiContext::new(Arc::new(NoHost));
        editor.spawn(None, false, fallback, gui, None).unwrap()
    }

    fn same(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    /// Review R4: every `Editor` and `EditorHandle` method reaches the inner one once, the
    /// defaulted ones included; `adjust_size` and `size` are answered here, never forwarded.
    #[test]
    fn every_editor_and_handle_method_is_forwarded() {
        let (editor, seen) = fake(900.0, 700.0);
        let spawned = spawn(&editor, Some(1.25));
        let (h, w) = (&spawned.handle, &spawned.window);
        h.set_parent(ParentWindowHandle::XlibWindow(5), w).unwrap();
        h.show(w).unwrap();
        h.hide(w).unwrap();
        h.set_size(px(1200, 900), w).unwrap();
        assert_eq!(*seen.set_size.lock().unwrap(), Some(px(1200, 900)));
        h.host_main_thread_callback(w);
        h.set_fallback_scale_factor(2.0, w).unwrap();
        assert!(h.on_virtual_key_from_host(VirtualKeyCode::Backspace, true, Modifiers::empty()));
        h.state_changed();
        h.param_value_changed("output_level", 0.5);
        h.param_modulation_changed("output_level", 0.1);
        assert!(h.adjust_size(px(1, 1), w).is_some());
        assert_eq!(editor.resize_hint(), FAKE_HINT);
        let _ = editor.size();
        editor.track_info_updated(TrackInfo::default());
        // SAFETY: the fake does nothing with the call.
        unsafe { editor.assume_standalone_in_process() };
        let SpawnedEditor { window, .. } = spawned;
        ZoomHandle::<FakeHandle>::run_until_closed(window).unwrap();

        for call in [
            "spawn",
            "set_parent",
            "show",
            "hide",
            "set_size",
            "host_main_thread_callback",
            "set_fallback_scale_factor",
            "on_virtual_key_from_host",
            "state_changed",
            "param_value_changed",
            "param_modulation_changed",
            "resize_hint",
            "track_info_updated",
            "assume_standalone_in_process",
            "run_until_closed",
        ] {
            assert_eq!(seen.count(call), 1, "{call}");
        }
        assert_eq!(seen.count("adjust_size"), 0);
        assert_eq!(seen.count("size"), 0);
        // The host's scales reach the inner editor unchanged.
        assert_eq!(*seen.fallback.lock().unwrap(), [Some(1.25), Some(2.0)]);
    }

    /// Review R4: a host suggestion is the scale until the window reports its own; then the
    /// window's wins until the next open.
    #[test]
    fn host_suggestions_seed_the_scale_until_the_window_reports() {
        let (editor, _) = fake(900.0, 700.0);
        assert!(same(editor.scale.get(), 1.0));
        let spawned = spawn(&editor, Some(1.5));
        assert!(same(editor.scale.get(), 1.5));
        spawned
            .handle
            .set_fallback_scale_factor(2.0, &spawned.window)
            .unwrap();
        assert!(same(editor.scale.get(), 2.0));

        // The desktop's scale (Xft.dpi) wins over the host's, so the window reports 1.0.
        editor.scale.report(1.0, 1.0);
        spawned
            .handle
            .set_fallback_scale_factor(3.0, &spawned.window)
            .unwrap();
        assert!(same(editor.scale.get(), 1.0));
        drop(spawned);

        let _reopened = spawn(&editor, Some(1.25));
        assert!(same(editor.scale.get(), 1.25));
    }

    #[test]
    fn unusable_scales_are_never_taken() {
        let scale = WindowScale::default();
        for bad in [f64::NAN, 0.0, -1.0, f64::INFINITY] {
            scale.seed(bad);
        }
        assert!(same(scale.get(), 1.0));
        // RL-3k-b approach note §7: system = window scale ÷ zoom; unusable → 1.0.
        let system = |total, zoom| f64::from(system_scale(total, zoom));
        assert!(same(system(2.5, 1.25), 2.0));
        assert!(same(system(1.5, 1.0), 1.5));
        assert!(same(system(f64::NAN, 1.0), 1.0));
        assert!(same(system(0.0, 1.0), 1.0));
        assert!(same(system(1.0, 0.0), 1.0));
    }

    /// The spec's table at zoom 1: below 900 × 700 a side is raised to it, at or above it is
    /// kept, and no side passes 8192. At system 1.0 native = logical on every platform.
    #[test]
    fn adjust_size_holds_900_by_700_at_zoom_1() {
        let (editor, _) = fake(900.0, 700.0);
        let spawned = spawn(&editor, None);
        let adjust = |w, h| spawned.handle.adjust_size(px(w, h), &spawned.window);
        assert_eq!(adjust(1, 1), Some(px(900, 700)));
        assert_eq!(adjust(800, 600), Some(px(900, 700)));
        assert_eq!(adjust(1000, 600), Some(px(1000, 700)));
        assert_eq!(adjust(800, 900), Some(px(900, 900)));
        assert_eq!(adjust(899, 699), Some(px(900, 700)));
        assert_eq!(adjust(900, 700), Some(px(900, 700)));
        assert_eq!(adjust(1200, 900), Some(px(1200, 900)));
        assert_eq!(adjust(9000, 9000), Some(px(8192, 8192)));
    }

    /// The minimum follows the live zoom (ZM-3: 125 % stops at 1125 × 875), read at each query.
    #[test]
    fn adjust_size_reads_the_live_zoom() {
        let (editor, _) = fake(900.0, 700.0);
        let spawned = spawn(&editor, None);
        editor.state.set_user_scale_factor(1.25);
        let got = spawned.handle.adjust_size(px(1, 1), &spawned.window);
        assert_eq!(got, Some(px(1125, 875)));
        assert_eq!(min_logical(1.5), (1350.0, 1050.0));
        assert_eq!(min_logical(2.0), (1800.0, 1400.0));
    }

    /// RL-3k-b approach note §7 `adjusted` rows at system 1.0.
    #[test]
    fn adjusted_rows_at_system_1() {
        assert_eq!(adjusted(px(1000, 800), 1.25, 1.0), px(1125, 875));
        assert_eq!(adjusted(px(2000, 1500), 1.25, 1.0), px(2000, 1500));
        assert_eq!(adjusted(px(1300, 1000), 1.5, 1.0), px(1350, 1050));
        assert_eq!(adjusted(px(100, 100), 2.0, 1.0), px(1800, 1400));
        assert_eq!(adjusted(px(9000, 9000), 1.0, 1.0), px(8192, 8192));
    }

    /// Physical px: the baseview minimum at 1.5 is 1350 × 1050; 1687.5 and 1312.5 round up;
    /// float noise (900 × 1.1 = 990.0000000000001) does not.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn adjusted_rows_at_a_system_scale() {
        assert_eq!(adjusted(px(1, 1), 1.0, 1.5), px(1350, 1050));
        assert_eq!(adjusted(px(1000, 800), 1.25, 1.5), px(1688, 1313));
        assert_eq!(adjusted(px(1, 1), 1.0, 1.1), px(990, 770));
        // 933.1 rounds up to 934, not to the nearest 933.
        assert_eq!(adjusted(px(1, 1), 1.0, 1.333), px(1200, 934));
    }

    /// The saved size and zoom of a closed editor (b1 review N1).
    fn save(editor: &ZoomEditor<FakeEditor>, size: Option<(f32, f32)>, zoom: UiZoom) {
        *editor.params.editor_size.lock().unwrap() = size;
        *editor.params.ui_zoom.lock().unwrap() = zoom;
    }

    /// b1 review N1, approach note §7 `size` rows: while closed, `size()` is the saved size × the
    /// saved zoom, whatever the iced state holds from the last open (here 1200 × 900 at 100 %).
    #[test]
    fn a_closed_editor_reports_the_saved_size_times_the_saved_zoom() {
        let (editor, seen) = fake(1200.0, 900.0);
        assert_eq!(
            editor.size(),
            px(900, 700),
            "nothing saved: 900 × 700 at 100 %"
        );
        save(&editor, None, UiZoom::P125);
        assert_eq!(editor.size(), px(1125, 875));
        save(&editor, Some((1000.0, 800.0)), UiZoom::P150);
        assert_eq!(editor.size(), px(1500, 1200));
        save(&editor, Some((1000.0, 800.0)), UiZoom::P200);
        assert_eq!(editor.size(), px(2000, 1600));
        assert_eq!(seen.count("size"), 0);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_closed_editor_reports_physical_px_at_the_system_scale() {
        let (editor, _) = fake(1200.0, 900.0);
        save(&editor, None, UiZoom::P200);
        editor.scale.seed(1.5);
        assert_eq!(editor.size(), px(2700, 2100));
    }

    /// An open editor reports its window: the last synced layout × the live zoom; closing it
    /// goes back to the saved size.
    #[test]
    fn an_open_editor_reports_its_window_and_a_closed_one_the_saved_size() {
        let (editor, _) = fake(1200.0, 900.0);
        save(&editor, Some((1000.0, 800.0)), UiZoom::P125);
        let spawned = spawn(&editor, None);
        assert_eq!(editor.size(), px(1500, 1125), "1200 × 900 at 125 %");
        editor.state.set_user_scale_factor(1.5);
        assert_eq!(editor.size(), px(1800, 1350), "a pick's live zoom");
        drop(spawned);
        assert_eq!(
            editor.size(),
            px(1250, 1000),
            "1000 × 800 at the saved 125 %"
        );
    }

    /// C10: the window opens at the saved zoom, so the program's first `scale_factor` matches it.
    #[test]
    fn the_window_opens_at_the_saved_zoom() {
        let state = IcedEditorState::from_size(LogicalSize::new(900.0, 700.0), 1.0);
        spawn_zoom(&state, UiZoom::P150);
        assert!(same(f64::from(state.user_scale_factor()), 1.5));

        let (editor, _) = fake(900.0, 700.0);
        save(&editor, None, UiZoom::P200);
        let _spawned = spawn(&editor, None);
        assert!(same(f64::from(editor.state.user_scale_factor()), 2.0));
        assert_eq!(
            spawned_adjust(&editor),
            px(1800, 1400),
            "the live minimum at 200 % (ZM-3)"
        );
    }

    fn spawned_adjust(editor: &ZoomEditor<FakeEditor>) -> NativeSize<u32> {
        adjusted(
            px(1, 1),
            editor.state.user_scale_factor(),
            editor.scale.get(),
        )
    }

    /// The real editor at 100 %: review R2's baseview minimum is kept, and the host sees the
    /// size nice-plug-iced reports today.
    #[test]
    fn the_plugin_editor_keeps_the_baseview_minimum_and_todays_size() {
        let editor = crate::editor::create(
            Arc::new(crate::params::RustortionParams::default()),
            Arc::new(crate::SharedState::default()),
            crate::editor::editor_state(),
            nice_plug_iced::iced::PollSubNotifier::new(),
        )
        .unwrap();
        assert_eq!(
            editor.resize_hint(),
            ResizeHint::resizable().with_min_logical_size(LogicalSize::new(900.0, 700.0))
        );
        assert_eq!(editor.size(), px(900, 700));
        assert_eq!(editor.size(), editor.inner.size());
    }

    #[test]
    fn layout_size_raises_each_side_to_900_by_700() {
        assert_eq!(
            layout_size(Size::new(800.0, 600.0)),
            Size::new(900.0, 700.0)
        );
        assert_eq!(
            layout_size(Size::new(1200.0, 900.0)),
            Size::new(1200.0, 900.0)
        );
        assert_eq!(
            layout_size(Size::new(1000.0, 600.0)),
            Size::new(1000.0, 700.0)
        );
    }

    /// A child that takes all it is given.
    struct Probe;

    impl Widget<(), (), ()> for Probe {
        fn size(&self) -> Size<Length> {
            Size::new(Length::Fill, Length::Fill)
        }
        fn layout(&mut self, _: &mut Tree, &(): &(), limits: &layout::Limits) -> layout::Node {
            layout::Node::new(limits.max())
        }
        fn draw(
            &self,
            _: &Tree,
            &mut (): &mut (),
            &(): &(),
            _: &renderer::Style,
            _: Layout<'_>,
            _: mouse::Cursor,
            _: &Rectangle,
        ) {
        }
    }

    /// Below 900 × 700 the content is laid out at the minimum from the top-left (SEQ test
    /// `window_editor.rs:1854`); at or above it nothing changes.
    #[test]
    fn at_least_lays_out_at_900_by_700_below_it_and_is_transparent_above() {
        let laid = |w: f32, h: f32| {
            let mut widget = AtLeast::new(Element::new(Probe));
            let mut tree = Tree::new(&widget as &dyn Widget<(), (), ()>);
            let limits = layout::Limits::new(Size::ZERO, Size::new(w, h));
            let node = Widget::<(), (), ()>::layout(&mut widget, &mut tree, &(), &limits);
            (node.size(), node.children()[0].bounds())
        };
        let (size, child) = laid(800.0, 600.0);
        assert_eq!(size, Size::new(900.0, 700.0));
        assert_eq!(
            child,
            Rectangle::new(Point::ORIGIN, Size::new(900.0, 700.0))
        );
        let (size, child) = laid(1400.0, 300.0);
        assert_eq!(size, Size::new(1400.0, 700.0));
        assert_eq!(child.size(), size);
        for (w, h) in [(900.0, 700.0), (1200.0, 900.0)] {
            let (size, child) = laid(w, h);
            assert_eq!(size, Size::new(w, h));
            assert_eq!(child, Rectangle::new(Point::ORIGIN, size));
        }
    }

    // --- The host link (review R3) -------------------------------------------------------

    /// A size the open restore asks for.
    const SAVED: NativeSize<u32> = NativeSize {
        width: 1200,
        height: 900,
    };
    /// The drag floor at 100 %, system 1: `EDITOR_SIZE`.
    const FLOOR: NativeSize<u32> = NativeSize {
        width: 900,
        height: 700,
    };
    /// The window's size at the default state.
    const MIN: (f32, f32) = (900.0, 700.0);

    /// A host that records each size asked of it; `refuse` answers each with an error (CLAP
    /// `request_resize` → false).
    struct Recorder {
        asked: Arc<Mutex<Vec<NativeSize<u32>>>>,
        refuse: bool,
    }

    impl HostCallbacks for Recorder {
        fn request_resize(
            &mut self,
            new_size: NativeOrLogical,
            scale_factor: f64,
        ) -> Result<(), Box<dyn Error>> {
            let size = NativeSize::from_size(new_size, scale_factor);
            self.asked.lock().unwrap().push(size);
            if self.refuse {
                return Err("refused".into());
            }
            Ok(())
        }
        fn destroyed(&mut self) {}
    }

    /// Counts the host main-thread wakes.
    struct Poke(Arc<AtomicUsize>);

    impl HostMainThreadCaller for Poke {
        fn call_main_thread(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// A GUI context for plug-in API `0`.
    struct ApiHost(PluginApi);

    impl GuiContextInner for ApiHost {
        fn plugin_api(&self) -> PluginApi {
            self.0
        }
        unsafe fn raw_begin_set_parameter(&self, _: ParamPtr) {}
        unsafe fn raw_set_parameter_normalized(&self, _: ParamPtr, _: f32) {}
        unsafe fn raw_end_set_parameter(&self, _: ParamPtr) {}
        fn get_state(&self) -> PluginState {
            unreachable!("no test reads the state")
        }
        fn set_state(&self, _: PluginState) {}
        fn request_restart(&self) {}
    }

    /// One open window with host methods whose `request_resize` answers at once (CLAP-like).
    /// SEQ test `Hosted`, `window_editor.rs:2074-2159`.
    struct Hosted {
        editor: ZoomEditor<FakeEditor>,
        spawned: Option<SpawnedEditor<ZoomHandle<FakeHandle>>>,
        asked: Arc<Mutex<Vec<NativeSize<u32>>>>,
        pokes: Arc<AtomicUsize>,
    }

    impl Hosted {
        fn new(ardour: bool, api: PluginApi, refuse: bool, opens_at: (f32, f32)) -> Self {
            let (editor, _) = fake_in(opens_at.0, opens_at.1, ardour);
            let asked = Arc::new(Mutex::new(Vec::new()));
            let pokes = Arc::new(AtomicUsize::new(0));
            let host = HostMethods {
                callbacks: Box::new(Recorder {
                    asked: Arc::clone(&asked),
                    refuse,
                }),
                main_thread_caller: Box::new(Poke(Arc::clone(&pokes))),
            };
            let gui = GuiContext::new(Arc::new(ApiHost(api)));
            let spawned = editor.spawn(None, false, None, gui, Some(host)).unwrap();
            Self {
                editor,
                spawned: Some(spawned),
                asked,
                pokes,
            }
        }

        fn ardour_clap() -> Self {
            Self::new(true, PluginApi::Clap, false, MIN)
        }

        fn route(&self) -> &HostRoute {
            &self.editor.route
        }

        fn handle(&self) -> &ZoomHandle<FakeHandle> {
            &self.spawned.as_ref().unwrap().handle
        }

        fn window(&self) -> &HostedWindow<FakeWindow> {
            &self.spawned.as_ref().unwrap().window
        }

        fn link(&self) -> &HostLink {
            self.window().link.as_deref().unwrap()
        }

        /// The host's main thread runs the callback a wake asked for.
        fn callback(&self) {
            self.handle().host_main_thread_callback(self.window());
        }

        fn asked(&self) -> Vec<NativeSize<u32>> {
            self.asked.lock().unwrap().clone()
        }

        fn pokes(&self) -> usize {
            self.pokes.load(Ordering::Relaxed)
        }

        /// baseview's own request, drained on the host's thread, through the callbacks it got.
        fn baseview_asks(&self, size: NativeSize<u32>) -> Result<(), Box<dyn Error>> {
            let mut host = self.window().inner.host.borrow_mut();
            host.as_mut()
                .unwrap()
                .callbacks
                .request_resize(size.into(), 1.0)
        }
    }

    /// Review C5 (SEQ `editor.rs:774-815`): Ardour's GUI builds, not its tools or other hosts.
    #[test]
    fn ardour_is_known_by_the_executable_name() {
        for name in [
            "ardour-9.10.0",
            "ardour-8.12",
            "Ardour-9.10.0",
            "mixbus-11.0.1",
            "mixbusvbm-11.0.1",
            "LiveTrax-1.2",
        ] {
            assert!(is_ardour_exe(name), "{name}");
        }
        for name in [
            "hardour-9.10.0",
            "ardour-vst3-scanner",
            "ardour-avahi",
            "ardour9-lua",
            "ardour-",
            "ardour",
            "reaper",
            "bitwig-studio",
            "carla",
        ] {
            assert!(!is_ardour_exe(name), "{name}");
        }
    }

    /// Review R3: one wake and one ask per request, sent from the host's next callback; two
    /// requests before it give one ask, for the latest.
    #[test]
    fn one_ask_per_request() {
        let h = Hosted::ardour_clap();
        h.route().ask(SAVED, 1.0);
        assert_eq!(h.pokes(), 1);
        assert!(h.asked().is_empty(), "nothing before the host's callback");
        h.callback();
        h.callback();
        assert_eq!(h.asked(), [SAVED]);
        h.route().ask(px(1000, 800), 1.0);
        h.route().ask(px(1300, 1000), 1.0);
        h.callback();
        h.callback();
        assert_eq!(h.asked(), [SAVED, px(1300, 1000)]);
        assert_eq!(h.pokes(), 3);
    }

    /// Review R3: a refused ask is dropped: no second ask, no new wake, nothing in flight, so
    /// baseview's own requests reach the host again. SEQ test `:2203-2217`.
    #[test]
    fn a_refused_ask_is_not_retried() {
        let h = Hosted::new(true, PluginApi::Clap, true, MIN);
        h.route().ask(SAVED, 1.0);
        h.callback();
        h.callback();
        h.callback();
        assert_eq!(h.asked(), [SAVED], "asked once, refused");
        assert_eq!(h.pokes(), 1, "no re-wake");
        assert_eq!(h.link().in_flight.get(), None);
        assert!(h.baseview_asks(FLOOR).is_err(), "forwarded, refused");
        assert_eq!(h.asked(), [SAVED, FLOOR]);
    }

    /// Busy host callbacks (re-entry only) drop the ask; it is not kept for later.
    #[test]
    fn an_ask_meeting_busy_callbacks_is_dropped() {
        let h = Hosted::ardour_clap();
        h.route().ask(SAVED, 1.0);
        {
            let _busy = h.link().callbacks.borrow_mut();
            h.callback();
        }
        h.callback();
        assert!(h.asked().is_empty());
        assert_eq!(h.link().in_flight.get(), None, "never sent: not in flight");
    }

    /// Review R3's echo guard: while the ask flies, baseview's own request is dropped, and not as
    /// an error (that makes baseview resize back): the socket's old size and the asked size alike.
    /// After `ECHO_WAIT` it passes again.
    #[test]
    fn the_echo_is_suppressed_while_an_ask_flies() {
        let h = Hosted::ardour_clap();
        h.route().ask(SAVED, 1.0);
        h.callback();
        h.baseview_asks(FLOOR).expect("dropped, Ok");
        h.baseview_asks(SAVED).expect("dropped, Ok");
        assert_eq!(h.asked(), [SAVED]);
        let expired = Instant::now().checked_sub(ECHO_WAIT).unwrap();
        h.link().in_flight.set(Some((SAVED, expired)));
        h.baseview_asks(FLOOR).unwrap();
        assert_eq!(h.asked(), [SAVED, FLOOR]);
        assert_eq!(h.link().in_flight.get(), None, "expired: cleared");
    }

    /// The host's `set_size` at the ask re-arms the guard (the echo follows it); another size
    /// does not. SEQ test `:2332-2358`.
    #[test]
    fn the_hosts_size_at_the_ask_re_arms_the_guard() {
        let h = Hosted::ardour_clap();
        h.route().ask(SAVED, 1.0);
        h.callback();
        let expired = Instant::now().checked_sub(ECHO_WAIT).unwrap();
        h.link().in_flight.set(Some((SAVED, expired)));
        h.handle().set_size(SAVED, h.window()).unwrap();
        h.baseview_asks(FLOOR).expect("dropped, Ok");
        assert_eq!(h.asked(), [SAVED]);
        h.link().in_flight.set(Some((SAVED, expired)));
        h.handle().set_size(px(1100, 800), h.window()).unwrap();
        h.baseview_asks(FLOOR).unwrap();
        assert_eq!(h.asked(), [SAVED, FLOOR]);
    }

    /// The guard holds for 250 ms exactly (SEQ `CHOICE_WAIT`, test `:2360-2373`).
    #[test]
    fn the_echo_guard_holds_250_ms() {
        let link = HostLink::new(
            Box::new(Recorder {
                asked: Arc::default(),
                refuse: false,
            }),
            false,
        );
        let t0 = Instant::now();
        link.arm(SAVED, t0);
        let inside = t0 + Duration::from_nanos(249_999_999);
        assert!(!link.admits(inside));
        assert!(link.admits(t0 + Duration::from_millis(250)));
        assert_eq!(link.in_flight.get(), None);
    }

    /// baseview's own request already queued when the host's callback runs (its drain comes
    /// first): one ask, not two.
    #[test]
    fn baseviews_request_in_the_same_drain_is_not_a_second_ask() {
        let h = Hosted::ardour_clap();
        h.window().inner.queued.borrow_mut().push(SAVED);
        h.route().ask(SAVED, 1.0);
        h.callback();
        assert_eq!(h.asked(), [SAVED]);
        assert_eq!(h.pokes(), 1);
    }

    /// Review R3's scoping: any host but Ardour (REAPER) keeps baseview's route untouched: the
    /// restore wakes and asks nothing, baseview's own request is the one ask, no floor ask even
    /// opening above the floor in VST3, and `canResize` is the inner hint.
    #[test]
    fn a_reaper_like_host_gets_no_double_ask() {
        for api in [PluginApi::Clap, PluginApi::Vst3] {
            let h = Hosted::new(false, api, false, (1200.0, 900.0));
            assert!(h.window().link.is_none());
            assert!(h.asked().is_empty(), "{api:?}: no floor ask");
            h.window().inner.queued.borrow_mut().push(SAVED);
            h.route().ask(SAVED, 1.0);
            assert_eq!(h.pokes(), 0, "{api:?}");
            h.callback();
            assert_eq!(h.asked(), [SAVED], "{api:?}: baseview's own, once");
            h.baseview_asks(SAVED).unwrap();
            assert_eq!(h.asked(), [SAVED, SAVED], "{api:?}: never guarded");
            assert_eq!(h.editor.resize_hint(), FAKE_HINT);
        }
    }

    /// Review M1: with no floor in flight a host `set_size(0×0)` is no floor echo; it reaches the
    /// inner window in any host.
    #[test]
    fn a_zero_size_from_the_host_is_never_taken_for_the_floor_echo() {
        for ardour in [false, true] {
            let h = Hosted::new(ardour, PluginApi::Vst3, false, MIN);
            h.handle().set_size(px(0, 0), h.window()).unwrap();
            assert_eq!(h.editor.inner.0.count("set_size"), 1, "ardour: {ardour}");
            assert_eq!(*h.editor.inner.0.set_size.lock().unwrap(), Some(px(0, 0)));
        }
    }

    /// Once the window closes nothing is asked; a reopen without host methods asks nothing.
    #[test]
    fn nothing_is_asked_after_the_window_closes() {
        let mut h = Hosted::ardour_clap();
        drop(h.spawned.take());
        h.route().ask(SAVED, 1.0);
        assert_eq!(h.pokes(), 0);
        let reopened = spawn(&h.editor, None);
        h.route().ask(SAVED, 1.0);
        reopened.handle.host_main_thread_callback(&reopened.window);
        assert!(reopened.window.link.is_none());
        assert!(reopened.window.inner.host.borrow().is_none());
        assert_eq!(h.pokes(), 0);
        assert!(h.asked().is_empty());
    }

    /// The open restore asks from inside the window's build, before `spawn` returns: the route
    /// is open by then.
    #[test]
    fn the_open_restore_inside_the_build_reaches_the_host() {
        let (editor, seen) = fake_in(MIN.0, MIN.1, true);
        restore_in_build(&editor, &seen, SAVED);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let pokes = Arc::new(AtomicUsize::new(0));
        let host = HostMethods {
            callbacks: Box::new(Recorder {
                asked: Arc::clone(&asked),
                refuse: false,
            }),
            main_thread_caller: Box::new(Poke(Arc::clone(&pokes))),
        };
        let gui = GuiContext::new(Arc::new(ApiHost(PluginApi::Clap)));
        let spawned = editor.spawn(None, false, None, gui, Some(host)).unwrap();
        assert_eq!(pokes.load(Ordering::Relaxed), 1);
        spawned.handle.host_main_thread_callback(&spawned.window);
        assert_eq!(*asked.lock().unwrap(), [SAVED]);
    }

    /// The restore asks its layout in native px, as `size()` reports them.
    #[test]
    fn the_restore_asks_its_layout_in_native_px() {
        let h = Hosted::ardour_clap();
        h.route()
            .ask_layout(LogicalSize::new(1200.0, 900.0), 1.0, 1.0);
        h.callback();
        assert_eq!(h.asked(), [SAVED]);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn the_restore_asks_physical_px_at_the_system_scale() {
        let h = Hosted::ardour_clap();
        h.route()
            .ask_layout(LogicalSize::new(1000.0, 800.0), 1.0, 1.5);
        h.callback();
        // 125 % at system 2: 1000 × 1.25 × 2.
        h.route()
            .ask_layout(LogicalSize::new(1000.0, 800.0), 1.25, 2.0);
        h.callback();
        assert_eq!(h.asked(), [px(1500, 1200), px(2500, 2000)]);
    }

    /// Ardour's CLAP build gets the ask but no floor ask: `canResize` stays the inner hint and
    /// the host's size at the ask posts nothing more.
    #[test]
    fn ardour_clap_gets_the_ask_without_the_floor() {
        let h = Hosted::new(true, PluginApi::Clap, false, (1200.0, 900.0));
        assert!(h.asked().is_empty());
        assert_eq!(h.editor.resize_hint(), FAKE_HINT);
        h.route().ask(SAVED, 1.0);
        h.callback();
        h.handle().set_size(SAVED, h.window()).unwrap();
        assert_eq!(h.asked(), [SAVED]);
        assert_eq!(h.editor.resize_hint(), FAKE_HINT);
    }

    /// The fake's build asks the host for `size`, as the open restore does.
    fn restore_in_build(editor: &ZoomEditor<FakeEditor>, seen: &Seen, size: NativeSize<u32>) {
        let route = Arc::clone(&editor.route);
        *seen.build.lock().unwrap() = Some(Box::new(move || route.ask(size, 1.0)));
    }

    // --- Ardour's VST3 floor ---------------------------------------------------------------

    /// One task on nice-plug's `IRunLoop` queue, FIFO (SEQ test `:2394-2401`).
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Task {
        Resize(NativeSize<u32>),
        CallMainThread,
    }

    #[derive(Default)]
    struct RunLoop {
        tasks: VecDeque<Task>,
        asked: Vec<NativeSize<u32>>,
        /// Posting fails (nice-plug `ResizeError::FailedToPostTask`).
        refuse: bool,
    }

    /// nice-plug's VST3 callbacks: `request_resize` posts a task and returns (`view.rs:500-522`).
    struct PostingCallbacks(Arc<Mutex<RunLoop>>);

    impl HostCallbacks for PostingCallbacks {
        fn request_resize(
            &mut self,
            new_size: NativeOrLogical,
            scale_factor: f64,
        ) -> Result<(), Box<dyn Error>> {
            let size = NativeSize::from_size(new_size, scale_factor);
            let mut run_loop = self.0.lock().unwrap();
            run_loop.asked.push(size);
            if run_loop.refuse {
                return Err("failed to post the task".into());
            }
            run_loop.tasks.push_back(Task::Resize(size));
            drop(run_loop);
            Ok(())
        }
        fn destroyed(&mut self) {}
    }

    /// nice-plug's VST3 main-thread caller: posts `Task::CallMainThread` (`view.rs:538-552`).
    struct PostingCaller(Arc<Mutex<RunLoop>>);

    impl HostMainThreadCaller for PostingCaller {
        fn call_main_thread(&mut self) {
            self.0.lock().unwrap().tasks.push_back(Task::CallMainThread);
        }
    }

    /// Which `resize_callback` the fake runs (SEQ test `:2444-2454`).
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Requisition {
        /// Before Ardour 9.10: `_req_ = n` only when `canResize` is false.
        OnRefusal,
        /// Ardour 9.10+: `_req_ = n` first, always: every `resizeView` becomes the minimum.
        Always,
    }

    const BOTH: [Requisition; 2] = [Requisition::OnRefusal, Requisition::Always];

    /// Ardour's VST3 X11 window cut down to its requisition `_req_` (the frame's minimum), after
    /// SEQ's `Ardour` fake (test `:2464-2698`). Realize stores `getSize`; `resizeView(n)` is
    /// `resize_callback(n)`, then `onSize(n)`.
    struct Ardour<'a> {
        editor: &'a ZoomEditor<FakeEditor>,
        requisition: Requisition,
        run_loop: Arc<Mutex<RunLoop>>,
        spawned: Option<SpawnedEditor<ZoomHandle<FakeHandle>>>,
        /// Every `resize_callback`: its size and what `canResize` answered.
        resizes: Vec<(NativeSize<u32>, bool)>,
        req: NativeSize<u32>,
    }

    impl<'a> Ardour<'a> {
        fn open(editor: &'a ZoomEditor<FakeEditor>, requisition: Requisition) -> Self {
            Self::open_on(editor, requisition, Arc::default())
        }

        fn open_on(
            editor: &'a ZoomEditor<FakeEditor>,
            requisition: Requisition,
            run_loop: Arc<Mutex<RunLoop>>,
        ) -> Self {
            let methods = HostMethods {
                callbacks: Box::new(PostingCallbacks(Arc::clone(&run_loop))),
                main_thread_caller: Box::new(PostingCaller(Arc::clone(&run_loop))),
            };
            let gui = GuiContext::new(Arc::new(ApiHost(PluginApi::Vst3)));
            let spawned = editor.spawn(None, false, None, gui, Some(methods)).unwrap();
            Self {
                editor,
                requisition,
                run_loop,
                spawned: Some(spawned),
                resizes: Vec::new(),
                // Realize → `attached` → `getSize` → `_req_` (x11ui:63-86).
                req: editor.size(),
            }
        }

        fn can_resize(&self) -> bool {
            self.editor.resize_hint().can_resize
        }

        /// Every task, those posted during the pass too. Bounded: a loop fails the test.
        fn pump(&mut self) {
            for _ in 0..64 {
                let task = self.run_loop.lock().unwrap().tasks.pop_front();
                let Some(task) = task else { return };
                if self.spawned.is_none() {
                    // A closed editor skips every task (`inner.rs:735-760`).
                    continue;
                }
                if let Task::Resize(n) = task {
                    let can_resize = self.can_resize();
                    self.resizes.push((n, can_resize));
                    if self.requisition == Requisition::Always || !can_resize {
                        self.req = n;
                    }
                }
                let s = self.spawned.as_ref().unwrap();
                match task {
                    Task::Resize(n) => s.handle.set_size(n, &s.window).unwrap(),
                    Task::CallMainThread => s.handle.host_main_thread_callback(&s.window),
                }
            }
            panic!("the run loop never empties: a resize loop");
        }

        fn asked(&self) -> Vec<NativeSize<u32>> {
            self.run_loop.lock().unwrap().asked.clone()
        }

        fn baseview_asks(&self, size: NativeSize<u32>) {
            let s = self.spawned.as_ref().unwrap();
            let mut host = s.window.inner.host.borrow_mut();
            let host = host.as_mut().unwrap();
            host.callbacks.request_resize(size.into(), 1.0).unwrap();
        }
    }

    /// A window opening above the floor (state 1200 × 900 from an earlier open): realize makes
    /// 1200 × 900 the minimum; the floor ask lowers it to 900 × 700 while `canResize` answers
    /// false, and its echo reaches neither the window nor `size()`.
    #[test]
    fn ardour_floor_ask_lowers_the_minimum_at_open() {
        for kind in BOTH {
            let (editor, seen) = fake_in(1200.0, 900.0, true);
            let mut ardour = Ardour::open(&editor, kind);
            assert_eq!(ardour.req, SAVED, "{kind:?}");
            assert_eq!(ardour.asked(), [FLOOR], "{kind:?}: one floor ask, posted");
            assert!(
                !ardour.can_resize(),
                "{kind:?}: not resizable while it flies"
            );
            ardour.pump();
            assert_eq!(ardour.req, FLOOR, "{kind:?}");
            assert_eq!(ardour.resizes, [(FLOOR, false)], "{kind:?}");
            assert!(ardour.can_resize(), "{kind:?}: the echo ended the flight");
            assert_eq!(seen.count("set_size"), 0, "{kind:?}: the echo is swallowed");
            assert_eq!(editor.size(), SAVED, "{kind:?}");
            assert_eq!(ardour.asked(), [FLOOR], "{kind:?}: nothing else asked");
        }
    }

    /// The open restore at a first open after a project load (the window opens at the floor, the
    /// project saved 1200 × 900): the ask meets `canResize` true and reaches the window, then the
    /// floor ask follows, so 9.10+ keeps 900 × 700 as the minimum, not 1200 × 900.
    #[test]
    fn ardour_restore_is_asked_and_the_floor_follows() {
        for kind in BOTH {
            let (editor, seen) = fake_in(MIN.0, MIN.1, true);
            restore_in_build(&editor, &seen, SAVED);
            let mut ardour = Ardour::open(&editor, kind);
            assert!(ardour.asked().is_empty(), "{kind:?}: opens at the floor");
            ardour.pump();
            assert_eq!(ardour.asked(), [SAVED, FLOOR], "{kind:?}");
            assert_eq!(ardour.resizes, [(SAVED, true), (FLOOR, false)], "{kind:?}");
            assert_eq!(ardour.req, FLOOR, "{kind:?}");
            assert_eq!(seen.count("set_size"), 1, "{kind:?}");
            assert_eq!(*seen.set_size.lock().unwrap(), Some(SAVED), "{kind:?}");
            assert!(ardour.can_resize(), "{kind:?}");
        }
    }

    /// Both at one open (opens at 1200 × 900, restores 1000 × 800): the open's floor ask runs
    /// first, the restore meets `canResize` true, and a floor ask follows it.
    #[test]
    fn ardour_floor_then_restore_then_floor() {
        let restored = px(1000, 800);
        for kind in BOTH {
            let (editor, seen) = fake_in(1200.0, 900.0, true);
            restore_in_build(&editor, &seen, restored);
            let mut ardour = Ardour::open(&editor, kind);
            ardour.pump();
            assert_eq!(ardour.asked(), [FLOOR, restored, FLOOR], "{kind:?}");
            assert_eq!(
                ardour.resizes,
                [(FLOOR, false), (restored, true), (FLOOR, false)],
                "{kind:?}"
            );
            assert_eq!(ardour.req, FLOOR, "{kind:?}");
            assert_eq!(*seen.set_size.lock().unwrap(), Some(restored), "{kind:?}");
            assert_eq!(seen.count("set_size"), 1, "{kind:?}");
        }
    }

    /// A restore to exactly the floor posts no floor ask after it.
    #[test]
    fn ardour_restore_at_the_floor_posts_no_floor_after_it() {
        let (editor, seen) = fake_in(1200.0, 900.0, true);
        restore_in_build(&editor, &seen, FLOOR);
        let mut ardour = Ardour::open(&editor, Requisition::Always);
        ardour.pump();
        assert_eq!(ardour.asked(), [FLOOR, FLOOR]);
        assert_eq!(ardour.req, FLOOR);
        assert!(ardour.can_resize());
    }

    /// "× zoom later": at a saved 125 % the floor asked is 1125 × 875.
    #[test]
    fn the_floor_ask_follows_the_zoom() {
        let (editor, _) = fake_in(1200.0, 900.0, true);
        save(&editor, None, UiZoom::P125);
        let ardour = Ardour::open(&editor, Requisition::Always);
        assert_eq!(ardour.asked(), [px(1125, 875)]);
    }

    /// Only `set_size` at the floor ends the flight, once, and reaches nothing; another size goes
    /// the normal way and the flight goes on. SEQ test `:2884-2910`.
    #[test]
    fn the_floor_echo_is_swallowed_once() {
        let (editor, seen) = fake_in(1200.0, 900.0, true);
        let ardour = Ardour::open(&editor, Requisition::Always);
        let s = ardour.spawned.as_ref().unwrap();
        s.handle.set_size(px(1000, 800), &s.window).unwrap();
        assert_eq!(seen.count("set_size"), 1, "another size: the normal way");
        assert!(!ardour.can_resize(), "the flight goes on");
        s.handle.set_size(FLOOR, &s.window).unwrap();
        assert_eq!(seen.count("set_size"), 1, "the echo: not forwarded");
        assert!(ardour.can_resize(), "the flight ended");
        s.handle.set_size(FLOOR, &s.window).unwrap();
        assert_eq!(seen.count("set_size"), 2, "once only");
    }

    /// A host that never runs the floor ask: `canResize` stays false until the window closes.
    #[test]
    fn a_floor_ask_never_run_holds_until_the_close() {
        let (editor, _) = fake_in(1200.0, 900.0, true);
        let mut ardour = Ardour::open(&editor, Requisition::Always);
        ardour.run_loop.lock().unwrap().tasks.clear();
        assert!(!ardour.can_resize());
        ardour.spawned = None;
        assert!(ardour.can_resize(), "the close ends the flight");
    }

    /// A refused post ends the flight at once.
    #[test]
    fn a_refused_floor_post_ends_the_flight() {
        let (editor, _) = fake_in(1200.0, 900.0, true);
        let run_loop = Arc::new(Mutex::new(RunLoop {
            refuse: true,
            ..RunLoop::default()
        }));
        let ardour = Ardour::open_on(&editor, Requisition::Always, run_loop);
        assert_eq!(ardour.asked(), [FLOOR]);
        assert!(ardour.can_resize());
    }

    /// In Ardour's VST3 build baseview's own requests are never forwarded (each would raise the
    /// minimum in 9.10+): not while the floor flies, not after.
    #[test]
    fn ardour_vst3_never_forwards_baseviews_requests() {
        let (editor, _) = fake_in(1200.0, 900.0, true);
        let mut ardour = Ardour::open(&editor, Requisition::Always);
        ardour.baseview_asks(px(1500, 900));
        assert_eq!(ardour.asked(), [FLOOR]);
        ardour.pump();
        ardour.baseview_asks(px(1500, 900));
        assert_eq!(ardour.asked(), [FLOOR]);
    }
}
