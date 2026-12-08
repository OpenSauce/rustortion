//! The plugin's own `Editor` wrapper, mapped from `SauceEQ` (SEQ below)
//! `sauceeq-plugin/src/window_editor.rs` @ 62cd609: forwarding, `adjust_size` and `AtLeast`;
//! no model, restore, floor or host ask.
//!
//! [`ZoomEditor`] sits in front of nice-plug-iced's editor. It answers the live minimum
//! (`EDITOR_SIZE` × zoom, at most 8192 native px) itself, reports `size()` with the zoom, and
//! forwards every other call. The zoom stays 1 until RL-3k-b3, so this behaves as before.
//! Baseview's static minimum is kept (`editor::create`, review R2). Threads: the host's GUI
//! thread calls in here; only atomics are read, no mutex is taken (review R10).

use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use nice_plug::context::gui::GuiContext;
use nice_plug::editor::dpi::{LogicalSize, NativeSize, Size as NativeOrLogical};
use nice_plug::editor::{
    Editor, EditorHandle, HostMethods, Modifiers, ParentWindowHandle, ResizeHint, SpawnedEditor,
    VirtualKeyCode,
};
use nice_plug::plugin::TrackInfo;
// iced's `advanced` feature is off here; these are the same items, from iced_core directly.
use nice_plug_iced::iced::core::layout::{self, Layout};
use nice_plug_iced::iced::core::widget::{Operation, Tree, Widget};
use nice_plug_iced::iced::core::{
    Clipboard, Element, Event, Length, Rectangle, Shell, Size, Vector, mouse, overlay, renderer,
};
use nice_plug_iced::{IcedEditor, IcedEditorState};

use crate::editor::EDITOR_SIZE;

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

/// The plugin's editor (module docs). SEQ `WindowEditor`, `window_editor.rs:807-972`, with one
/// inner editor for the instance's life.
pub struct ZoomEditor<E = IcedEditor> {
    inner: E,
    state: Arc<IcedEditorState>,
    scale: Arc<WindowScale>,
}

impl<E> ZoomEditor<E> {
    pub const fn new(inner: E, state: Arc<IcedEditorState>, scale: Arc<WindowScale>) -> Self {
        Self {
            inner,
            state,
            scale,
        }
    }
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
        // Seeded before the window builds, so its own report (on its thread) wins.
        self.scale.opening();
        if let Some(suggested) = fallback_scale_factor {
            self.scale.seed(suggested);
        }
        let spawned = self.inner.spawn(
            parent,
            wait_for_parent,
            fallback_scale_factor,
            gui_context,
            host,
        )?;
        Ok(SpawnedEditor {
            handle: ZoomHandle {
                inner: spawned.handle,
                state: Arc::clone(&self.state),
                scale: Arc::clone(&self.scale),
            },
            window: spawned.window,
        })
    }

    /// The last synced layout × the live zoom, in native px at the system scale.
    fn size(&self) -> NativeSize<u32> {
        let layout = self.state.logical_size();
        let zoom = self.state.user_scale_factor();
        NativeSize::from_size(
            LogicalSize::new(layout.width * zoom, layout.height * zoom).into(),
            self.scale.get(),
        )
    }

    fn resize_hint(&self) -> ResizeHint {
        self.inner.resize_hint()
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
}

impl<H: EditorHandle> EditorHandle for ZoomHandle<H> {
    type Window = H::Window;
    type Error = H::Error;

    fn run_until_closed(window: Self::Window) -> Result<(), Self::Error> {
        H::run_until_closed(window)
    }

    fn set_parent(
        &self,
        parent: ParentWindowHandle,
        window: &Self::Window,
    ) -> Result<(), Self::Error> {
        self.inner.set_parent(parent, window)
    }

    fn show(&self, window: &Self::Window) -> Result<(), Self::Error> {
        self.inner.show(window)
    }

    fn hide(&self, window: &Self::Window) -> Result<(), Self::Error> {
        self.inner.hide(window)
    }

    fn set_size(
        &self,
        new_size: NativeSize<u32>,
        window: &Self::Window,
    ) -> Result<(), Self::Error> {
        self.inner.set_size(new_size, window)
    }

    fn host_main_thread_callback(&self, window: &Self::Window) {
        self.inner.host_main_thread_callback(window);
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
        let forwarded = self.inner.set_fallback_scale_factor(scale_factor, window);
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
    use std::sync::Mutex;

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
    struct FakeWindow(Arc<Seen>);

    impl Editor for FakeEditor {
        type Handle = FakeHandle;
        fn spawn(
            &self,
            _: Option<ParentWindowHandle>,
            _: bool,
            fallback_scale_factor: Option<f64>,
            _: GuiContext,
            _: Option<HostMethods>,
        ) -> Result<SpawnedEditor<FakeHandle>, Box<dyn Error>> {
            self.0.push("spawn");
            self.0.fallback.lock().unwrap().push(fallback_scale_factor);
            Ok(SpawnedEditor {
                handle: FakeHandle(Arc::clone(&self.0)),
                window: FakeWindow(Arc::clone(&self.0)),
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
            window.0.push("run_until_closed");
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
        fn host_main_thread_callback(&self, _: &FakeWindow) {
            self.0.push("host_main_thread_callback");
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
        let seen = Arc::new(Seen::default());
        let state = IcedEditorState::from_size(LogicalSize::new(width, height), 1.0);
        let editor = ZoomEditor::new(
            FakeEditor(Arc::clone(&seen)),
            state,
            Arc::new(WindowScale::default()),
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

    /// `size()` = layout × zoom at the system scale (approach note §7 `size` rows).
    #[test]
    fn size_is_the_layout_times_the_zoom() {
        let (editor, seen) = fake(900.0, 700.0);
        assert_eq!(editor.size(), px(900, 700));
        editor.state.set_user_scale_factor(1.25);
        assert_eq!(editor.size(), px(1125, 875));
        assert_eq!(seen.count("size"), 0);
        let (editor, _) = fake(1000.0, 800.0);
        editor.state.set_user_scale_factor(1.5);
        assert_eq!(editor.size(), px(1500, 1200));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn size_is_in_physical_px_at_the_system_scale() {
        let (editor, _) = fake(900.0, 700.0);
        editor.state.set_user_scale_factor(2.0);
        editor.scale.seed(1.5);
        assert_eq!(editor.size(), px(2700, 2100));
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
}
