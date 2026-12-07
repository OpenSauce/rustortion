use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nice_plug::context::gui::GuiContext;
use nice_plug::editor::ResizeHint;
use nice_plug::editor::dpi::LogicalSize;
use nice_plug_iced::iced::{self, PollSubNotifier, Subscription, Task, Theme};
use nice_plug_iced::{
    IcedEditor, IcedEditorState, IcedNiceContext, IcedNiceSettings, PersistentState, application,
    create_iced_editor,
};

use crate::SharedState;
use crate::backend::{PluginBackend, gains_match};
use crate::host_state::shown_ref;
use crate::params::RustortionParams;

use rustortion_core::preset::InputFilterConfig;
use rustortion_ui::app::{SharedApp, UpdateResult};
use rustortion_ui::backend::ParamBackend;
use rustortion_ui::components::ir_cabinet_control::IrCabinetControl;
use rustortion_ui::components::nam_browser::NamBrowser;
use rustortion_ui::components::peak_meter::PeakMeterDisplay;
use rustortion_ui::components::pitch_shift_control::PitchShiftControl;
use rustortion_ui::font::{EMBEDDED_FONT, EMBEDDED_FONT_BYTES, ICON_FONT_BYTES};
use rustortion_ui::handlers::hotkey::HotkeyHandler;
use rustortion_ui::handlers::preset::PresetHandler;
use rustortion_ui::hotkey::HotkeySettings;
use rustortion_ui::messages::Message;
use rustortion_ui::stages::StageType;
use rustortion_ui::tabs::Tab;
use rustortion_ui::theme::ColorTheme;

/// Initial and minimum editor size in logical pixels; the host may resize larger.
const EDITOR_SIZE: LogicalSize<f32> = LogicalSize::new(900.0, 700.0);

/// Sizes closer than this (logical px) count as the same size.
const SIZE_TOLERANCE: f32 = 0.5;

/// Window size and scale shared by every editor this plugin instance opens.
pub fn editor_state() -> Arc<IcedEditorState> {
    IcedEditorState::from_size(EDITOR_SIZE, 1.0)
}

/// Largest logical side we restore to, so a stale or hand-edited state can't request a huge window.
const MAX_EDITOR_SIDE: f32 = 8192.0;

/// `size` held within `EDITOR_SIZE..=MAX_EDITOR_SIDE`; a non-finite side falls back to the minimum.
fn clamp_editor_size((width, height): (f32, f32)) -> (f32, f32) {
    let side = |v: f32, min: f32| {
        if v.is_finite() {
            v.clamp(min, MAX_EDITOR_SIDE)
        } else {
            min
        }
    };
    (
        side(width, EDITOR_SIZE.width),
        side(height, EDITOR_SIZE.height),
    )
}

fn sizes_differ(a: (f32, f32), b: (f32, f32)) -> bool {
    (a.0 - b.0).abs() > SIZE_TOLERANCE || (a.1 - b.1).abs() > SIZE_TOLERANCE
}

/// The size to persist after a resize, or `None` if `stored` already holds it.
fn size_to_store(current: (f32, f32), stored: Option<(f32, f32)>) -> Option<(f32, f32)> {
    let current = clamp_editor_size(current);
    let stored = stored.unwrap_or((EDITOR_SIZE.width, EDITOR_SIZE.height));
    sizes_differ(current, stored).then_some(current)
}

/// The size to ask the host for on open, if the saved one differs from the window's.
fn resize_request(saved: Option<(f32, f32)>, current: (f32, f32)) -> Option<(f32, f32)> {
    let saved = clamp_editor_size(saved?);
    sizes_differ(saved, current).then_some(saved)
}

/// Sizes the open handshake can produce: the window's size at boot and the size boot requested.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RestorePhase {
    boot: (f32, f32),
    requested: Option<(f32, f32)>,
}

impl RestorePhase {
    fn new(boot: (f32, f32), requested: Option<(f32, f32)>) -> Self {
        Self {
            boot: clamp_editor_size(boot),
            requested: requested.map(clamp_editor_size),
        }
    }
}

/// Like `size_to_store`, but ignores handshake sizes until the first other size (a user drag) ends `phase`.
/// A host refusal reverts to the boot size, so reaching the requested size must not end it.
fn store_after_resize(
    current: (f32, f32),
    stored: Option<(f32, f32)>,
    phase: &mut Option<RestorePhase>,
) -> Option<(f32, f32)> {
    if let Some(p) = *phase {
        let clamped = clamp_editor_size(current);
        let from_handshake = !sizes_differ(clamped, p.boot)
            || p.requested.is_some_and(|r| !sizes_differ(clamped, r));
        if from_handshake {
            return None;
        }
        *phase = None;
    }
    size_to_store(current, stored)
}

/// Inter as the default font plus the icon font, matching the standalone.
fn iced_settings() -> iced::Settings {
    iced::Settings {
        fonts: vec![EMBEDDED_FONT_BYTES.into(), ICON_FONT_BYTES.into()],
        default_font: EMBEDDED_FONT,
        default_text_size: rustortion_ui::theme::TYPE_BODY.into(),
        ..iced::Settings::default()
    }
}

/// What the editor needs from the plugin, handed to every window it opens.
struct EditorFlags {
    params: Arc<RustortionParams>,
    shared_state: Arc<SharedState>,
}

pub fn create(
    params: Arc<RustortionParams>,
    shared_state: Arc<SharedState>,
    editor_state: Arc<IcedEditorState>,
    notifier: PollSubNotifier,
) -> Option<IcedEditor> {
    // The derived default poll interval is zero, not the documented 1/64 s.
    let settings = IcedNiceSettings::new()
        .with_tile("Rustortion")
        .with_poll_interval(Duration::from_secs_f64(1.0 / 64.0))
        .with_resize_hint(ResizeHint::resizable().with_min_logical_size(EDITOR_SIZE));

    create_iced_editor(
        editor_state,
        EditorFlags {
            params,
            shared_state,
        },
        notifier,
        settings,
        |flags, ctx| {
            Ok(application(flags, ctx, boot, update, view)
                .settings(iced_settings())
                .theme(theme)
                .subscription(subscription)
                .run())
        },
    )
}

#[derive(Debug, Clone)]
enum EditorMessage {
    Ui(Message),
    WindowResized,
    /// The plugin may have changed what plays; see [`host_sync`].
    HostSync,
}

struct PluginApp {
    shared: SharedApp<PluginBackend>,
    params: Arc<RustortionParams>,
    ctx: IcedNiceContext,
    restore: Option<RestorePhase>,
}

fn boot(
    flags: PersistentState<EditorFlags>,
    ctx: IcedNiceContext,
) -> (PluginApp, Task<EditorMessage>) {
    // Release the shared slot at once so a later spawn never finds it taken.
    let params = flags.params.clone();
    let shared_state = flags.shared_state.clone();
    drop(flags);

    // Host frame size comes from this state, so sync it to the real scale first.
    ctx.sync_window_size();

    // First open after a project load: the shared state still holds the default size.
    let saved_size = params.editor_size.lock().ok().and_then(|s| *s);
    let boot_size = logical_window_size(&ctx);
    let requested = resize_request(saved_size, boot_size);
    if let Some((width, height)) = requested {
        ctx.request_window_resize(LogicalSize::new(width, height));
    }
    let restore = Some(RestorePhase::new(boot_size, requested));

    let shared = startup(&params, &shared_state, ctx.nice_context.clone());

    (
        PluginApp {
            shared,
            params,
            ctx,
            restore,
        },
        Task::none(),
    )
}

/// The editor's state, seeded from what the plugin already applied.
///
/// Opening the editor sends nothing to the engine or the host: a preset replay here
/// would rebuild the chain while it plays and overwrite host-set params.
pub fn startup(
    params: &Arc<RustortionParams>,
    shared_state: &Arc<SharedState>,
    gui_context: GuiContext,
) -> SharedApp<PluginBackend> {
    // NOTE: no engine state is captured here — not the engine handle, not
    // the IR loader, not the sample rate. All three are owned by the engine,
    // all three are replaced by a `deactivate()`/`activate()` cycle, and
    // this window outlives that cycle. `PluginBackend` resolves each of them
    // from `SharedState` per call instead; `host_sync` follows later changes.

    // The chain, current preset and revision in one read, then the preset index: a load
    // landing in between moves the counters, and the next sync catches it.
    let generation = params.chain_state.generation();
    let view = params.chain_state.snapshot();
    let restored_preset_idx = params.preset_idx.value();

    // Read the live IR parameters. These are what `process()` actually runs on —
    // the host restores them with the project and may have automated them — so
    // they, not a default, are what the freshly-opened editor has to agree with.
    let ir_bypassed = params.ir_bypass.value();
    let ir_gain = params.ir_gain.value();

    let backend = PluginBackend::new(params.clone(), gui_context, shared_state.clone());

    let available_irs = backend.get_available_irs();

    // The list `load_resources` uses too; built here if the editor opens first.
    let presets = shared_state.embedded();
    let mut preset_handler = PresetHandler::new_from_presets(presets.display_presets());

    // Seeded from the params rather than `default()`: the NAM tab renders the IR
    // state as a coloured verdict about the signal chain, so a stale `false` here
    // means reopening a project with the IR bypassed shows a warning that the
    // audio contradicts — and the button offered to fix it would write the value
    // the parameter already held.
    let mut ir_cabinet = IrCabinetControl::new(ir_bypassed, ir_gain);
    ir_cabinet.set_available_irs(available_irs);

    // The preset the restore rules say plays (chainless) or was picked (chained). With
    // none, the handler keeps its first entry selected.
    let shown = view.shown_preset(restored_preset_idx, presets);

    // Show the IR the engine is running. `set_available_irs` picked the first one.
    let preset_ir = shown.as_ref().and_then(|c| c.preset.ir_name.clone());
    ir_cabinet.set_selected_ir(params.saved_ir_or(preset_ir));

    // Select the preset for display only; `Select` would load it again.
    if let Some(current) = &shown {
        preset_handler.load_preset_by_name(&current.preset_ref.name);
    }

    let revision = view.revision;
    let stages = view
        .stages
        .or_else(|| shown.map(|c| c.preset.stages))
        .unwrap_or_default();

    // What the engine was last sent; the params differ on a chainless instance,
    // which plays the preset's pitch and filters.
    let pitch = shared_state
        .applied_pitch()
        .unwrap_or_else(|| params.pitch_shift.value());
    let input_filters = shared_state
        .applied_filters()
        .unwrap_or_else(|| params.input_filters());

    let oversampling_factor = backend.oversampling_factor();
    backend.adopt_view(generation, revision);
    SharedApp {
        backend,
        collapsed_stages: vec![false; stages.len()],
        stages,
        dirty_params: HashMap::new(),
        active_tab: params
            .active_tab
            .lock()
            .map_or_else(|_| Tab::default(), |t| *t),
        selected_stage_type: StageType::ALL.first().copied().unwrap_or(StageType::Preamp),
        ir_cabinet_control: ir_cabinet,
        pitch_shift_control: PitchShiftControl::new(pitch),
        preset_handler,
        peak_meter_display: PeakMeterDisplay::default(),
        hotkey_handler: HotkeyHandler::new(HotkeySettings::default()),
        input_filter_config: input_filters,
        oversampling_factor,
        recording: None,
        nam_browser: NamBrowser::default(),
        theme: params
            .color_theme
            .lock()
            .map_or(ColorTheme::DEFAULT, |t| *t),
        show_settings: false,
        status: rustortion_ui::components::status_slot::StatusSlot::default(),
        gate_meters: rustortion_ui::app::gate_meters::GateMeters::default(),
        // The editor holds the history until RL-3d3 moves it into `SharedState`.
        history: rustortion_ui::history::HistoryHandle::default(),
    }
}

/// Input filters equal up to the host's cutoff rounding.
fn filters_match(a: &InputFilterConfig, b: &InputFilterConfig) -> bool {
    a.hp_enabled == b.hp_enabled
        && a.lp_enabled == b.lp_enabled
        && (a.hp_cutoff - b.hp_cutoff).abs() < 0.01
        && (a.lp_cutoff - b.lp_cutoff).abs() < 0.01
}

/// Bring an open editor in line with what the plugin plays, telling the plugin nothing.
///
/// Cheap and idempotent: the chain is re-read only when its counters moved, and each
/// control only when its value differs. A host param the GUI just wrote is left alone
/// until the host echoes it (or [`crate::backend::PENDING_WRITE_TIMEOUT`] passes).
pub fn host_sync(app: &mut SharedApp<PluginBackend>, now: Instant) {
    let params = app.backend.params().clone();
    let shared = app.backend.shared_state().clone();
    let generation = params.chain_state.generation();
    if app
        .backend
        .view_is_stale(generation, params.chain_state.revision())
    {
        let view = params.chain_state.snapshot();
        let shown = view.shown_preset(params.preset_idx.value(), shared.embedded());
        let preset_ir = shown.as_ref().and_then(|c| c.preset.ir_name.clone());
        app.show_stages(
            view.stages
                .or_else(|| shown.map(|c| c.preset.stages))
                .unwrap_or_default(),
        );
        app.ir_cabinet_control
            .set_selected_ir(params.saved_ir_or(preset_ir));
        app.backend.adopt_view(generation, view.revision);
    }

    let pending = app.backend.pending_writes(now);
    let gain = params.ir_gain.value();
    if !pending.ir_gain && !gains_match(gain, app.ir_cabinet_control.get_gain()) {
        app.ir_cabinet_control.set_gain(gain);
    }
    let bypassed = params.ir_bypass.value();
    if !pending.ir_bypass && bypassed != app.ir_cabinet_control.is_bypassed() {
        app.ir_cabinet_control.set_bypassed(bypassed);
    }
    // Selected by identity, not by index. Read after `pending_writes` released the sync lock.
    if !pending.preset_idx {
        let (identity, chained) = params.chain_state.identity();
        let target = shown_ref(
            identity.as_ref().map(|(r, i)| (r, *i)),
            chained,
            params.preset_idx.value(),
            shared.embedded(),
        );
        if let Some(target) = target
            && app.preset_handler.selected_preset_name() != Some(target.name.as_str())
        {
            app.preset_handler.load_preset_by_name(&target.name);
        }
    }
    // What the engine was last sent; nothing to follow while it is deactivated.
    if let Some(pitch) = shared.applied_pitch()
        && pitch != app.pitch_shift_control.get_semitones()
    {
        app.pitch_shift_control.set_semitones(pitch);
    }
    if let Some(filters) = shared.applied_filters()
        && !filters_match(&filters, &app.input_filter_config)
    {
        app.input_filter_config = filters;
    }
    // Outside `update`, so the edited mark is brought up to date here (TB-8).
    app.refresh_edited();
}

fn update(app: &mut PluginApp, message: EditorMessage) -> Task<EditorMessage> {
    let message = match message {
        EditorMessage::Ui(message) => message,
        EditorMessage::HostSync => {
            host_sync(&mut app.shared, Instant::now());
            // Poll again next tick until every GUI write is echoed or timed out (bounded).
            if app.shared.backend.has_pending_writes() {
                app.shared.backend.shared_state().notify_editor();
            }
            return Task::none();
        }
        EditorMessage::WindowResized => {
            app.ctx.sync_window_size();
            if let Ok(mut stored) = app.params.editor_size.lock()
                && let Some(size) =
                    store_after_resize(logical_window_size(&app.ctx), *stored, &mut app.restore)
            {
                *stored = Some(size);
            }
            return Task::none();
        }
    };
    let task = match app.shared.update(message) {
        UpdateResult::Handled(task) => task.map(EditorMessage::Ui),
        UpdateResult::Unhandled(_msg) => {
            // Standalone-only messages (Settings, Midi, Tuner, Recording)
            // are silently dropped in plugin mode.
            Task::none()
        }
    };
    store_view_state(&app.params, &app.shared);
    task
}

/// The tab and theme the editor shows, into the persisted fields the project saves.
fn store_view_state(params: &RustortionParams, shared: &SharedApp<PluginBackend>) {
    if let Ok(mut tab) = params.active_tab.lock() {
        *tab = shared.active_tab;
    }
    if let Ok(mut theme) = params.color_theme.lock() {
        *theme = shared.theme;
    }
}

#[allow(clippy::cast_possible_truncation)] // window sizes are far inside f32 range
fn logical_window_size(ctx: &IcedNiceContext) -> (f32, f32) {
    let logical = ctx.window_size().logical;
    (logical.width as f32, logical.height as f32)
}

fn view(app: &PluginApp) -> iced::Element<'_, EditorMessage> {
    app.shared.view().map(EditorMessage::Ui)
}

fn theme(app: &PluginApp) -> Theme {
    app.shared.iced_theme()
}

fn subscription(app: &PluginApp) -> Subscription<EditorMessage> {
    Subscription::batch([
        app.shared.subscription().map(EditorMessage::Ui),
        iced::window_resized().map(|()| EditorMessage::WindowResized),
        // Woken by host state loads, host param moves and background tasks (the notifier).
        iced::poll_events().map(|()| EditorMessage::HostSync),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use nice_plug::params::Params;

    const MIN: (f32, f32) = (900.0, 700.0);

    #[test]
    fn clamp_raises_each_side_to_the_minimum() {
        assert_eq!(clamp_editor_size((1200.0, 900.0)), (1200.0, 900.0));
        assert_eq!(clamp_editor_size((800.0, 900.0)), (900.0, 900.0));
        assert_eq!(clamp_editor_size((1200.0, 600.0)), (1200.0, 700.0));
        assert_eq!(clamp_editor_size((0.0, 0.0)), MIN);
        assert_eq!(clamp_editor_size((f32::NAN, f32::INFINITY)), MIN);
    }

    #[test]
    fn store_only_a_size_that_differs_from_the_stored_one() {
        // Never resized: the default size is not written, so the project keeps `None`.
        assert_eq!(size_to_store(MIN, None), None);
        assert_eq!(size_to_store((900.3, 699.8), None), None);
        assert_eq!(size_to_store((1200.0, 900.0), None), Some((1200.0, 900.0)));

        let stored = Some((1200.0, 900.0));
        assert_eq!(size_to_store((1200.4, 900.0), stored), None);
        assert_eq!(
            size_to_store((1201.0, 900.0), stored),
            Some((1201.0, 900.0))
        );
        assert_eq!(size_to_store(MIN, stored), Some(MIN));
    }

    #[test]
    fn stored_size_is_clamped_to_the_minimum() {
        assert_eq!(
            size_to_store((500.0, 400.0), Some((1200.0, 900.0))),
            Some(MIN)
        );
        assert_eq!(size_to_store((500.0, 400.0), None), None);
    }

    #[test]
    fn resize_request_only_when_saved_differs_by_more_than_half_a_pixel() {
        assert_eq!(resize_request(None, MIN), None);
        assert_eq!(resize_request(None, (1200.0, 900.0)), None);
        assert_eq!(
            resize_request(Some((1200.0, 900.0)), MIN),
            Some((1200.0, 900.0))
        );
        assert_eq!(resize_request(Some((1200.0, 900.0)), (1200.5, 899.5)), None);
        assert_eq!(
            resize_request(Some((1200.0, 900.0)), (1200.6, 900.0)),
            Some((1200.0, 900.0))
        );
        assert_eq!(
            resize_request(Some((1200.0, 900.0)), (1200.0, 899.4)),
            Some((1200.0, 900.0))
        );
    }

    #[test]
    fn resize_request_is_clamped_to_the_minimum() {
        assert_eq!(
            resize_request(Some((600.0, 400.0)), (1200.0, 900.0)),
            Some(MIN)
        );
        assert_eq!(resize_request(Some((600.0, 400.0)), MIN), None);
    }

    #[test]
    fn restored_size_is_capped_at_8192_per_side() {
        assert_eq!(clamp_editor_size((10_000.0, 9_000.0)), (8192.0, 8192.0));
        assert_eq!(
            resize_request(Some((20_000.0, 900.0)), MIN),
            Some((8192.0, 900.0))
        );
        assert_eq!(
            resize_request(Some((1200.0, 1e9)), MIN),
            Some((1200.0, 8192.0))
        );
    }

    #[test]
    fn no_saved_size_then_user_drag_stores_it() {
        let mut phase = Some(RestorePhase::new(MIN, None));
        assert_eq!(store_after_resize(MIN, None, &mut phase), None);
        assert!(phase.is_some());
        assert_eq!(
            store_after_resize((1200.0, 900.0), None, &mut phase),
            Some((1200.0, 900.0))
        );
        assert_eq!(phase, None);
        // Phase over: dragging back to the minimum is a real change and is stored.
        assert_eq!(
            store_after_resize(MIN, Some((1200.0, 900.0)), &mut phase),
            Some(MIN)
        );
    }

    #[test]
    fn host_applying_the_saved_size_stores_nothing_until_a_user_drag() {
        let saved = Some((1200.0, 900.0));
        let mut phase = Some(RestorePhase::new(MIN, saved));
        assert_eq!(store_after_resize((1200.0, 900.0), saved, &mut phase), None);
        assert!(
            phase.is_some(),
            "reaching the requested size must not end the phase"
        );
        assert_eq!(
            store_after_resize((1300.0, 1000.0), saved, &mut phase),
            Some((1300.0, 1000.0))
        );
        assert_eq!(phase, None);
    }

    #[test]
    fn host_refusal_reverting_to_the_boot_size_keeps_the_saved_size() {
        let saved = Some((1200.0, 900.0));
        let mut phase = Some(RestorePhase::new(MIN, saved));
        // baseview applies the request to the plugin window first, then reverts on refusal.
        assert_eq!(store_after_resize((1200.0, 900.0), saved, &mut phase), None);
        assert_eq!(store_after_resize(MIN, saved, &mut phase), None);
        // A later host push of the default size is still ignored.
        assert_eq!(store_after_resize(MIN, saved, &mut phase), None);
        assert!(phase.is_some());
    }

    #[test]
    fn sub_half_pixel_jitter_during_the_handshake_stores_nothing() {
        let saved = Some((1200.0, 900.0));
        let mut phase = Some(RestorePhase::new(MIN, saved));
        assert_eq!(store_after_resize((900.4, 699.6), saved, &mut phase), None);
        assert_eq!(store_after_resize((1200.3, 899.7), saved, &mut phase), None);
        assert!(phase.is_some());

        let mut phase = Some(RestorePhase::new(MIN, None));
        assert_eq!(store_after_resize((900.4, 700.3), None, &mut phase), None);
        assert!(phase.is_some());
    }

    #[test]
    fn editor_loads_inter_and_the_icon_font_with_inter_as_default() {
        let settings = iced_settings();
        let has = |bytes: &[u8]| settings.fonts.iter().any(|f| f.as_ref() == bytes);
        assert!(has(rustortion_ui::font::EMBEDDED_FONT_BYTES));
        assert!(has(rustortion_ui::font::ICON_FONT_BYTES));
        assert_eq!(settings.default_font, iced::Font::with_name("Inter"));
    }

    /// A host that ignores every write: these tests only read the editor's own state.
    struct SilentHost;

    impl nice_plug::context::gui::GuiContextInner for SilentHost {
        fn plugin_api(&self) -> nice_plug::prelude::PluginApi {
            nice_plug::prelude::PluginApi::Clap
        }
        unsafe fn raw_begin_set_parameter(&self, _: nice_plug::prelude::ParamPtr) {}
        unsafe fn raw_set_parameter_normalized(&self, _: nice_plug::prelude::ParamPtr, _: f32) {}
        unsafe fn raw_end_set_parameter(&self, _: nice_plug::prelude::ParamPtr) {}
        fn get_state(&self) -> nice_plug::prelude::PluginState {
            unreachable!("no test reads the state")
        }
        fn set_state(&self, _: nice_plug::prelude::PluginState) {}
        fn request_restart(&self) {}
    }

    fn editor_for(params: &Arc<RustortionParams>) -> SharedApp<PluginBackend> {
        let gui = GuiContext::new(Arc::new(SilentHost));
        startup(params, &Arc::new(SharedState::default()), gui)
    }

    #[test]
    fn the_editor_opens_in_the_saved_theme_and_writes_a_pick_back() {
        let params = Arc::new(RustortionParams::default());
        *params.color_theme.lock().unwrap() = ColorTheme::Rail;
        let mut app = editor_for(&params);
        assert_eq!(app.theme, ColorTheme::Rail);
        assert!(!app.show_settings);

        let _ = app.update(Message::ThemeChanged(ColorTheme::TokyoNight));
        store_view_state(&params, &app);
        assert_eq!(*params.color_theme.lock().unwrap(), ColorTheme::TokyoNight);
        assert_eq!(params.serialize_fields()["color_theme"], r#""tokyo_night""#);
    }

    #[test]
    fn two_instances_keep_their_own_themes() {
        let (a, b) = (
            Arc::new(RustortionParams::default()),
            Arc::new(RustortionParams::default()),
        );
        let mut first = editor_for(&a);
        let second = editor_for(&b);
        let _ = first.update(Message::ThemeChanged(ColorTheme::Rail));
        store_view_state(&a, &first);
        store_view_state(&b, &second);
        assert_eq!(*a.color_theme.lock().unwrap(), ColorTheme::Rail);
        assert_eq!(*b.color_theme.lock().unwrap(), ColorTheme::TokyoNight);
        assert_eq!(editor_for(&b).theme, ColorTheme::TokyoNight);
    }

    #[test]
    fn the_plugin_editor_opens_the_sheet_from_the_gear() {
        let mut app = editor_for(&Arc::new(RustortionParams::default()));
        let _ = app.update(Message::OpenSettingsSheet);
        assert!(app.show_settings);
        let _ = app.update(Message::CloseSettingsSheet);
        assert!(!app.show_settings);
    }
}
