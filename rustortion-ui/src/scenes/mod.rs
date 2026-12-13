//! Scene library for the headless renderer (feature `render`).
//!
//! Each scene is a `SharedApp` built from fixed data, a shell (plugin or standalone
//! capabilities), a logical size and the messages sent through `update` before drawing.
//! See `rustortion-ui/scenes/README.md`.

pub mod backend;
#[cfg(test)]
mod checks;
pub mod dialogs;
pub mod hashes;
pub mod render;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced::widget::container;
use iced::{Element, Font, Length, Size};
use rustortion_core::amp::stages::StageMeter;
use rustortion_core::amp::stages::nam::NamConfig;
use rustortion_core::ir::cabinet::DEFAULT_IR_GAIN;
use rustortion_core::nam::{NamLoader, registry};
use rustortion_core::preset::{
    InputFilterConfig, MigrationReport, Preset, PresetLibrary, PresetRef,
};

use crate::app::SharedApp;
use crate::app::gate_meters::GateMeters;
use crate::backend::{NamCatalog, ParamBackend, Trim};
use crate::components::dialogs::common::over;
use crate::components::dialogs::settings;
use crate::components::ir_cabinet_control::IrCabinetControl;
use crate::components::nam_browser::{self, ListMode, NamBrowser};
use crate::components::peak_meter::PeakMeterDisplay;
use crate::components::pitch_shift_control::PitchShiftControl;
use crate::components::preset_bar::{Recording, ShareLooks};
use crate::components::status_slot::{HintKey, StatusAction, StatusKind, StatusSlot};
use crate::font::EMBEDDED_FONT;
use crate::handlers::hotkey::HotkeyHandler;
use crate::handlers::preset::{PresetHandler, report_preset_setup};
use crate::handlers::preset_io::PresetIo;
use crate::hotkey::HotkeySettings;
use crate::i18n::{self, Language};
use crate::messages::{
    LevelsMessage, Message, NamTabMessage, PresetGuiMessage, PresetMessage, StatusMessage, StoreOp,
    StoreOutcome,
};
use crate::stages::{NamMessage, StageConfig, StageMessage, StageType};
use crate::tabs::Tab;
use crate::theme::ColorTheme;
use crate::zoom::{UiZoom, ZoomState};
use backend::SceneBackend;

/// The model the scene chain's NAM stage loads (a file under `src/scenes/nam/`).
pub const SCENE_NAM_MODEL: &str = "Scene Amps/Crunch Plexi";
/// The preset shown as selected.
pub const SCENE_PRESET: &str = "Scene Crunch";
/// Number of `.nam` files under `src/scenes/nam/`.
pub const SCENE_NAM_MODEL_COUNT: usize = 5;
/// The chain index of the scene chain's NAM stage.
const SCENE_NAM_INDEX: usize = 2;
/// Where a NAM stage added to the scene chain lands: the end of the amp stages.
const SCENE_SECOND_NAM_INDEX: usize = 5;
/// A fixture at 44.1 kHz whose metadata says it includes a cab.
const SCENE_RATE_MODEL: &str = "Scene Amps/Lead 5150 Full Rig";
/// A fixture with no loudness in its metadata.
const SCENE_NO_LOUDNESS_MODEL: &str = "Bass/SVT Classic";
/// A name no fixture has.
const SCENE_MISSING_MODEL: &str = "Scene Amps/Deleted Capture";
/// A missing model whose leaf is long enough to wrap the NAM unit's title at 800 (NU-1, N5).
const SCENE_LONG_MISSING_MODEL: &str =
    "EVH 5150III Stealth/5150 Stealth 100w Red Mesa OS - jp_is_out_of_tune";

/// Which shell's capabilities, default font and root wrapper a scene uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    /// `rustortion-plugin/src/editor.rs`: `Capabilities::plugin()`, no font installed.
    Plugin,
    /// `rustortion-standalone/src/gui`: `Capabilities::standalone()`, Inter as default font.
    Standalone,
}

/// One render: app state, size and the messages that put the app in the state shown.
#[derive(Debug, Clone)]
pub struct Scene {
    pub id: &'static str,
    pub shell: Shell,
    /// Logical size in px: the layout size, also at a zoom.
    pub size: Size,
    /// The UI zoom drawn (ZM-2): the PNG is `size × scale`.
    pub scale: f32,
    /// Sent through `SharedApp::update`, in order, before drawing.
    pub messages: fn() -> Vec<Message>,
    /// The palette the app is set to.
    pub theme: ColorTheme,
    /// State no message can reach (no IR picked), applied before `messages`.
    pub prepare: Option<fn(&mut SharedApp<SceneBackend>)>,
    /// A standalone dialog drawn as a sheet over the window.
    pub overlay: Option<dialogs::Overlay>,
    /// The scrollable with this id is scrolled to its end before drawing.
    pub scrolled_to_end: Option<&'static str>,
    /// The process-wide language `app` sets: English except the [`zh_cn`] scenes.
    pub language: Language,
    /// The pointer rests here past the tooltip delay, so an open tooltip is drawn.
    pub hover: Option<iced::Point>,
}

impl Scene {
    const fn new(
        id: &'static str,
        shell: Shell,
        (width, height): (f32, f32),
        messages: fn() -> Vec<Message>,
    ) -> Self {
        Self {
            id,
            shell,
            size: Size::new(width, height),
            scale: 1.0,
            messages,
            theme: ColorTheme::DEFAULT,
            prepare: None,
            overlay: None,
            scrolled_to_end: None,
            language: Language::English,
            hover: None,
        }
    }

    /// The pointer resting at (`x`, `y`) in logical px, its tooltip open.
    const fn hovered_at(mut self, x: f32, y: f32) -> Self {
        self.hover = Some(iced::Point::new(x, y));
        self
    }

    const fn in_zh_cn(mut self) -> Self {
        self.language = Language::ZhCn;
        self
    }

    const fn with_overlay(mut self, overlay: dialogs::Overlay) -> Self {
        self.overlay = Some(overlay);
        self
    }

    const fn scrolled_to_end(mut self, id: &'static str) -> Self {
        self.scrolled_to_end = Some(id);
        self
    }

    /// Drawn at `zoom`; the scene's messages or `prepare` set the app's zoom to match.
    const fn zoomed(mut self, zoom: UiZoom) -> Self {
        self.scale = zoom.factor();
        self
    }

    const fn with_theme(mut self, theme: ColorTheme) -> Self {
        self.theme = theme;
        self
    }

    /// The app this scene draws. An app with a peak meter first takes one poll, as its
    /// subscription would within 20 ms of opening.
    const fn with_prepare(mut self, prepare: fn(&mut SharedApp<SceneBackend>)) -> Self {
        self.prepare = Some(prepare);
        self
    }

    pub fn app(&self) -> SharedApp<SceneBackend> {
        i18n::set_language(self.language);
        let backend = match self.shell {
            Shell::Plugin => SceneBackend::plugin(),
            Shell::Standalone => SceneBackend::standalone(),
        };
        let mut app = scene_app(backend);
        app.theme = self.theme;
        if app.backend.capabilities().has_peak_meter {
            let _ = app.update(Message::PeakMeterUpdate);
        }
        if let Some(prepare) = self.prepare {
            prepare(&mut app);
        }
        for message in (self.messages)() {
            let _ = app.update(message);
        }
        app
    }

    /// The root element, wrapped the way the scene's shell wraps `SharedApp::view`.
    pub fn root<'a>(&self, app: &'a SharedApp<SceneBackend>) -> Element<'a, Message> {
        match self.shell {
            Shell::Plugin => app.view(),
            // `AmplifierApp::view`: the window, and an open dialog's sheet over it.
            Shell::Standalone => {
                let main = container(app.view())
                    .width(Length::Fill)
                    .height(Length::Fill);
                match self.overlay.and_then(|overlay| overlay(app)) {
                    Some(sheet) => over(main, sheet.view, sheet.scrim),
                    None => main.into(),
                }
            }
        }
    }

    /// The default font the shell hands iced.
    pub const fn default_font(&self) -> Font {
        match self.shell {
            Shell::Plugin => Font::DEFAULT,
            Shell::Standalone => EMBEDDED_FONT,
        }
    }
}

fn tab(tab: Tab) -> Vec<Message> {
    vec![Message::TabSelected(tab)]
}

/// The plugin's ⚙ sheet over the NAM tab.
fn plugin_settings() -> Vec<Message> {
    vec![Message::TabSelected(Tab::Nam), Message::OpenSettingsSheet]
}

/// Every scene, in `--list` order.
pub fn all() -> Vec<Scene> {
    use Shell::{Plugin, Standalone};
    let mut scenes = vec![
        Scene::new("plugin-amp-900x700", Plugin, (900.0, 700.0), || {
            tab(Tab::Amp)
        }),
        Scene::new("plugin-nam-900x700", Plugin, (900.0, 700.0), || {
            tab(Tab::Nam)
        }),
        Scene::new("plugin-nam-1400x900", Plugin, (1400.0, 900.0), || {
            tab(Tab::Nam)
        }),
        Scene::new("plugin-effects-900x700", Plugin, (900.0, 700.0), || {
            tab(Tab::Effects)
        }),
        Scene::new("plugin-cabinet-900x700", Plugin, (900.0, 700.0), || {
            tab(Tab::Cabinet)
        }),
        Scene::new("plugin-io-900x700", Plugin, (900.0, 700.0), || tab(Tab::Io)),
        // PL-1 … PL-3: the ⚙ sheet open over the NAM tab, the chain's 48 kHz model at 1x.
        Scene::new(
            "plugin-settings-900x700",
            Plugin,
            (900.0, 700.0),
            plugin_settings,
        ),
        // PL-3: a 44.1 kHz model against the scene's 48 kHz, so the NAM note warns. Kept at 1x:
        // `SceneBackend` reports 1x to the NAM pane behind the sheet whatever the pick.
        Scene::new(
            "plugin-settings-mismatch-900x700",
            Plugin,
            (900.0, 700.0),
            || {
                vec![
                    Message::TabSelected(Tab::Nam),
                    Message::Nam(NamTabMessage::ModelClicked(SCENE_RATE_MODEL.into())),
                    Message::OpenSettingsSheet,
                ]
            },
        ),
        // ZM-1 … ZM-3, PL-2: the ⚙ sheet at 150 % in its 1350 × 1050 minimum, the row reading 150 %.
        Scene::new(
            "plugin-settings-zoom-150-1350x1050",
            Plugin,
            (900.0, 700.0),
            || {
                let mut messages = vec![Message::ZoomChanged(UiZoom::P150)];
                messages.extend(plugin_settings());
                messages
            },
        )
        .zoomed(UiZoom::P150),
        // TUNER-P: the Tuner sheet over the AMP tab, D-8's reading.
        Scene::new("plugin-tuner-900x700", Plugin, (900.0, 700.0), || {
            dialogs::tuner_open(tab(Tab::Amp))
        }),
        Scene::new("standalone-amp-800x600", Standalone, (800.0, 600.0), || {
            tab(Tab::Amp)
        }),
        Scene::new("standalone-nam-800x600", Standalone, (800.0, 600.0), || {
            tab(Tab::Nam)
        }),
        // K-4/K-5/K-6: collapsed Noise Gate, bypassed Preamp (with its pick list) and NAM row.
        Scene::new(
            "standalone-amp-bypassed-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Amp),
                    Message::ToggleStageCollapse(0),
                    Message::ToggleStageBypass(1),
                    Message::ToggleStageBypass(2),
                ]
            },
        ),
        // W-1: wider than 1080, so the column stops at 1040 and centres (330–1370).
        Scene::new(
            "standalone-amp-1700x800",
            Standalone,
            (1700.0, 800.0),
            || tab(Tab::Amp),
        ),
        // SG-15: 40 stages and `Pitch +2` wrap to three lines that grow the chain line upward;
        // struck words and a NAM warning.
        Scene::new(
            "standalone-chain-wrap-800x600",
            Standalone,
            (800.0, 600.0),
            chain_wrap,
        ),
        // RL-3g end state, layout C: the level blocks in row 2 (both hosts), the chain line
        // alone at the bottom.
        Scene::new(
            "standalone-signal-row-rail-800x600",
            Standalone,
            (800.0, 600.0),
            signal_row,
        )
        .with_theme(ColorTheme::Rail),
        Scene::new(
            "plugin-signal-row-rail-900x700",
            Plugin,
            (900.0, 700.0),
            signal_row,
        )
        .with_theme(ColorTheme::Rail),
        // RL-3i SG-5: both clip marks latched (OUT first, then IN, so the slot warns for IN),
        // the levels since dropped; IN trimmed +6, as `amp-clip-800x600.png`.
        Scene::new(
            "standalone-levels-clip-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Amp),
                    drag_trim(Trim::Input, 6.0),
                    Message::Levels(LevelsMessage::TrimReleased(Trim::Input)),
                ]
            },
        )
        .with_prepare(clip_both),
        // RL-3i SG-6: both trims moved by a drag, IN -12.5 dB and OUT +6.0 dB.
        Scene::new(
            "standalone-levels-trim-800x600",
            Standalone,
            (800.0, 600.0),
            trims_moved,
        ),
        Scene::new(
            "plugin-levels-trim-900x700",
            Plugin,
            (900.0, 700.0),
            trims_moved,
        ),
        // SG-16: no stages, so the chain line is `IN › HP/LP › CAB › OUT`.
        Scene::new(
            "standalone-chain-empty-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::SetStages(Vec::new()),
                    Message::TabSelected(Tab::Amp),
                ]
            },
        ),
        // RL-3 AM-5: NAM link rows loaded, model missing, empty, at another rate, and missing
        // but bypassed (only BYPASSED).
        Scene::new(
            "standalone-amp-nam-tags-800x600",
            Standalone,
            (800.0, 600.0),
            nam_tags,
        ),
        // 30 px taller, so Tone Stack's pick list starts just above the list's bottom edge:
        // tiny-skia draws its text past the clip (README, "Known renderer difference").
        Scene::new(
            "standalone-picklist-clip-800x630",
            Standalone,
            (800.0, 630.0),
            chain_wrap,
        ),
        // The same state in the Rail palette, to prove the switch (and to compare with DS-1).
        Scene::new(
            "standalone-amp-rail-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Amp),
                    Message::ToggleStageCollapse(0),
                    Message::ToggleStageBypass(1),
                    Message::ToggleStageBypass(2),
                ]
            },
        )
        .with_theme(ColorTheme::Rail),
        // TH-2: the same state in the two Sauce palettes, for the user to judge.
        Scene::new(
            "standalone-amp-sauce-dark-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Amp),
                    Message::ToggleStageCollapse(0),
                    Message::ToggleStageBypass(1),
                    Message::ToggleStageBypass(2),
                ]
            },
        )
        .with_theme(ColorTheme::SauceDark),
        Scene::new(
            "standalone-amp-sauce-light-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Amp),
                    Message::ToggleStageCollapse(0),
                    Message::ToggleStageBypass(1),
                    Message::ToggleStageBypass(2),
                ]
            },
        )
        .with_theme(ColorTheme::SauceLight),
        // NAM states (RL-2 N-8). Bypassed in Rail, to compare with the Rail mockups.
        Scene::new(
            "standalone-nam-bypassed-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Nam),
                    Message::ToggleStageBypass(SCENE_NAM_INDEX),
                ]
            },
        )
        .with_theme(ColorTheme::Rail),
        Scene::new(
            "standalone-nam-missing-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Nam),
                    Message::Stage(
                        SCENE_NAM_INDEX,
                        StageMessage::Nam(NamMessage::ModelSelected(SCENE_MISSING_MODEL.into())),
                    ),
                ]
            },
        ),
        // RL-4 NU-7: a missing model's two-line title and where its file is expected.
        Scene::new(
            "standalone-nam-missing-long-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Nam),
                    Message::Stage(
                        SCENE_NAM_INDEX,
                        StageMessage::Nam(NamMessage::ModelSelected(
                            SCENE_LONG_MISSING_MODEL.into(),
                        )),
                    ),
                ]
            },
        ),
        // A 44.1 kHz model with a cab, at 48 kHz with the IR on: the notice and the two-cab line.
        Scene::new(
            "standalone-nam-rate-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Nam),
                    Message::Nam(NamTabMessage::ModelClicked(SCENE_RATE_MODEL.into())),
                ]
            },
        ),
        // RL-4 RM-2, RM-3: the plugin's wording, the host owns the rate, so no `Open Settings`.
        Scene::new("plugin-nam-rate-900x700", Plugin, (900.0, 700.0), || {
            vec![
                Message::TabSelected(Tab::Nam),
                Message::Nam(NamTabMessage::ModelClicked(SCENE_RATE_MODEL.into())),
            ]
        }),
        // A second NAM stage, selected, holding a model with no loudness (Normalize disabled).
        Scene::new(
            "standalone-nam-two-stages-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::AddStage(StageType::Nam),
                    Message::TabSelected(Tab::Nam),
                    Message::Nam(NamTabMessage::StageFocused(SCENE_SECOND_NAM_INDEX)),
                    Message::Nam(NamTabMessage::ModelClicked(SCENE_NO_LOUDNESS_MODEL.into())),
                ]
            },
        ),
        // No NAM stage, with filter text (the flat list and its clear button).
        Scene::new("plugin-nam-none-900x700", Plugin, (900.0, 700.0), || {
            vec![
                Message::TabSelected(Tab::Nam),
                Message::RemoveStage(SCENE_NAM_INDEX),
                Message::Nam(NamTabMessage::FilterChanged("scene".into())),
            ]
        }),
        // RL-4 SW: the switcher row in Rail (`states.png` S1–S13).
        Scene::new(
            "standalone-nam-none-rail-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Nam),
                    Message::RemoveStage(SCENE_NAM_INDEX),
                ]
            },
        )
        .with_theme(ColorTheme::Rail),
        Scene::new(
            "standalone-nam-empty-rail-800x600",
            Standalone,
            (800.0, 600.0),
            || vec![Message::TabSelected(Tab::Nam), add_nam()],
        )
        .with_theme(ColorTheme::Rail),
        Scene::new(
            "standalone-nam-hint-rail-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Nam),
                    add_nam(),
                    Message::Status(StatusMessage::Hint {
                        key: HintKey::Indexed(nam_browser::WORD_HINT, SCENE_NAM_INDEX),
                        // The scene chain's NAM stage at the scene backend's 48 kHz.
                        text: nam_browser::word_hint(
                            SCENE_NAM_INDEX,
                            &NamConfig {
                                model_name: Some(SCENE_NAM_MODEL.to_owned()),
                                ..NamConfig::default()
                            },
                            48_000,
                        )
                        .into(),
                    }),
                ]
            },
        )
        .with_theme(ColorTheme::Rail),
        Scene::new(
            "standalone-nam-nine-rail-800x600",
            Standalone,
            (800.0, 600.0),
            nine_nam_stages,
        )
        .with_theme(ColorTheme::Rail),
        Scene::new(
            "plugin-nam-nine-rail-900x700",
            Plugin,
            (900.0, 700.0),
            nine_nam_stages,
        )
        .with_theme(ColorTheme::Rail),
        Scene::new(
            "standalone-nam-full-rail-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Nam),
                    Message::SetStages(full_chain()),
                    Message::Status(StatusMessage::Hint {
                        key: HintKey::Named(nam_browser::ADD_HINT),
                        text: crate::tr!(nam_chain_full).into(),
                    }),
                ]
            },
        )
        .with_theme(ColorTheme::Rail),
        // RL-4 CB, nam-cab-mem CM-7: the Cabinet IR unit under the NAM stage unit and its
        // claim line. Row 6: a cab-included model with the IR on (the 44.1 kHz fixture, so the
        // pane is scrolled past the rate notice).
        Scene::new(
            "standalone-nam-cab-two-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Nam),
                    Message::Nam(NamTabMessage::ModelClicked(SCENE_RATE_MODEL.into())),
                ]
            },
        )
        .scrolled_to_end(nam_browser::STAGE_SCROLL_ID),
        // Row 8: a no-cab model with the IR switched off; the line keeps its contrast (CM-6).
        Scene::new(
            "standalone-nam-cab-bypassed-800x600",
            Standalone,
            (800.0, 600.0),
            cab_bypassed,
        ),
        // CB-6: no IR chosen, the pick list on its placeholder (row 8 again, `CAB!`).
        Scene::new(
            "standalone-nam-cab-noir-800x600",
            Standalone,
            (800.0, 600.0),
            || tab(Tab::Nam),
        )
        .with_prepare(|app| app.ir_cabinet_control.set_selected_ir(None)),
        // CB-6, CB-7: the preset's IR is not in the list: its name warns, the note under Level.
        Scene::new(
            "standalone-nam-cab-missing-800x600",
            Standalone,
            (800.0, 600.0),
            || tab(Tab::Nam),
        )
        .with_prepare(preset_names_a_missing_ir),
        // CB-6: no IR files at all, the locked look-alike.
        Scene::new(
            "standalone-nam-cab-nofiles-800x600",
            Standalone,
            (800.0, 600.0),
            || tab(Tab::Nam),
        )
        .with_prepare(no_ir_files),
        // CM-5: the cab's stage is the second NAM stage (cab included), the first is selected,
        // so the line names it: `NAM 6 · …`.
        Scene::new(
            "standalone-nam-cab-other-stage-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::AddStage(StageType::Nam),
                    Message::TabSelected(Tab::Nam),
                    Message::Nam(NamTabMessage::StageFocused(SCENE_SECOND_NAM_INDEX)),
                    Message::Nam(NamTabMessage::ModelClicked(SCENE_RATE_MODEL.into())),
                    Message::Nam(NamTabMessage::StageFocused(SCENE_NAM_INDEX)),
                ]
            },
        ),
        // RL-4 LS: the list in IRs mode, the `.wav` IR picked from it (its folders open).
        Scene::new(
            "standalone-nam-irs-rail-800x600",
            Standalone,
            (800.0, 600.0),
            irs_mode_with_the_wav_ir,
        )
        .with_theme(ColorTheme::Rail),
        Scene::new(
            "standalone-nam-irs-800x600",
            Standalone,
            (800.0, 600.0),
            irs_mode_with_the_wav_ir,
        ),
        // A filter typed in IRs mode: flat rows, each with its folder; the preset's IR marked.
        Scene::new(
            "standalone-nam-irs-filtered-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Nam),
                    list_mode(ListMode::Irs),
                    Message::Nam(NamTabMessage::FilterChanged("4x12".into())),
                ]
            },
        ),
        // No IR files (LS-7): the hint at the list's top, `0 IRs`; as a start-up with an empty
        // folder, no IR is picked.
        Scene::new(
            "standalone-nam-irs-none-800x600",
            Standalone,
            (800.0, 600.0),
            || vec![Message::TabSelected(Tab::Nam), list_mode(ListMode::Irs)],
        )
        .with_prepare(|app| {
            app.ir_cabinet_control
                .replace_available_irs(Vec::new(), true);
            app.ir_cabinet_control.set_selected_ir(None);
        }),
        // NAM-EMPTY: no models, on NAM Starter's rig (the first-launch screen): the how-to
        // block in the list's place with no footer, the stage line pointing at it (NE-1…NE-17).
        Scene::new(
            "standalone-nam-nomodels-800x600",
            Standalone,
            (800.0, 600.0),
            nam_starter_rig,
        )
        .with_prepare(no_models),
        Scene::new(
            "plugin-nam-nomodels-900x700",
            Plugin,
            (900.0, 700.0),
            nam_starter_rig,
        )
        .with_prepare(no_models),
        // NE-25: a path too long for one line wraps and moves the words under it down.
        Scene::new(
            "standalone-nam-nomodels-longpath-800x600",
            Standalone,
            (800.0, 600.0),
            nam_starter_rig,
        )
        .with_prepare(|app| {
            no_models(app);
            app.backend.set_models_dir(backend::SCENE_LONG_NAM_DIR);
        }),
        // RL-2 I-2/I-3: Lowpass off (dim slider and value, full-contrast checkbox and name).
        Scene::new(
            "standalone-input-800x600",
            Standalone,
            (800.0, 600.0),
            input_lowpass_off,
        ),
        Scene::new(
            "standalone-input-rail-800x600",
            Standalone,
            (800.0, 600.0),
            input_lowpass_off,
        )
        .with_theme(ColorTheme::Rail),
        // RL-2 C-A: the cabinet as a rail unit; on, bypassed and with no IR (`states.png`).
        Scene::new(
            "standalone-cabinet-rail-800x600",
            Standalone,
            (800.0, 600.0),
            || tab(Tab::Cabinet),
        )
        .with_theme(ColorTheme::Rail),
        Scene::new(
            "standalone-cabinet-bypassed-rail-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Cabinet),
                    Message::IrBypassed(true),
                ]
            },
        )
        .with_theme(ColorTheme::Rail),
        Scene::new(
            "standalone-cabinet-noir-rail-800x600",
            Standalone,
            (800.0, 600.0),
            || tab(Tab::Cabinet),
        )
        .with_theme(ColorTheme::Rail)
        .with_prepare(|app| app.ir_cabinet_control.set_selected_ir(None)),
        // RL-3h CA-2: the preset's IR is not in the complete list; `CAB!` in the chain.
        Scene::new(
            "standalone-cabinet-missing-800x600",
            Standalone,
            (800.0, 600.0),
            || tab(Tab::Cabinet),
        )
        .with_prepare(preset_names_a_missing_ir),
        // RL-2 S-8 (`effects-800x600.png`): Graphic EQ, Delay, then Reverb bypassed and collapsed.
        Scene::new(
            "standalone-effects-rail-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Effects),
                    Message::AddStage(StageType::Eq),
                    Message::MoveStageUp(7),
                    Message::MoveStageUp(6),
                    Message::ToggleStageBypass(7),
                    Message::ToggleStageCollapse(7),
                ]
            },
        )
        .with_theme(ColorTheme::Rail),
        // RL-2 S-10 and S-11: Multiband Saturator and Compressor as stage 2, Noise Gate collapsed.
        Scene::new(
            "standalone-amp-multiband-800x600",
            Standalone,
            (800.0, 600.0),
            || amp_stage_second(StageType::MultibandSaturator),
        ),
        Scene::new(
            "standalone-amp-compressor-800x600",
            Standalone,
            (800.0, 600.0),
            || amp_stage_second(StageType::Compressor),
        ),
        // RL-2 §D: each standalone dialog as a sheet over the AMP tab, in Rail as drawn.
        dialog("standalone-settings-rail-800x600", dialogs::settings),
        dialog(
            "standalone-settings-mismatch-rail-800x600",
            dialogs::settings_mismatch,
        ),
        // RL-3 SE-11: the body scrolled to its end; an Audio row not applied, 2x with the
        // chain's 48 kHz model; a window tall enough that nothing scrolls.
        dialog("standalone-settings-end-rail-800x600", dialogs::settings)
            .scrolled_to_end(settings::BODY_ID),
        Scene::new(
            "standalone-settings-unapplied-rail-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                let mut messages = dialogs::under_sheet();
                messages.push(Message::OversamplingChanged(2));
                messages
            },
        )
        .with_theme(ColorTheme::Rail)
        .with_overlay(dialogs::settings_unapplied),
        Scene::new(
            "standalone-settings-rail-1280x800",
            Standalone,
            (1280.0, 800.0),
            dialogs::under_sheet,
        )
        .with_theme(ColorTheme::Rail)
        .with_overlay(dialogs::settings),
        // ZM-3: 150 % at its minimum window, `standalone-amp-rail-800x600`'s state.
        Scene::new(
            "standalone-zoom-150-rail-1200x900",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::ZoomChanged(UiZoom::P150),
                    Message::TabSelected(Tab::Amp),
                    Message::ToggleStageCollapse(0),
                    Message::ToggleStageBypass(1),
                    Message::ToggleStageBypass(2),
                ]
            },
        )
        .with_theme(ColorTheme::Rail)
        .zoomed(UiZoom::P150),
        // ZM-4: 200 % chosen in a 1200×900 window, so 150 % shown and the row says so.
        dialog(
            "standalone-settings-zoom-small-rail-1200x900",
            dialogs::settings,
        )
        .with_prepare(zoom_too_small)
        .zoomed(UiZoom::P150)
        .scrolled_to_end(settings::BODY_ID),
        dialog("standalone-midi-rail-800x600", dialogs::midi),
        dialog(
            "standalone-midi-learning-rail-800x600",
            dialogs::midi_learning,
        ),
        dialog(
            "standalone-midi-captured-rail-800x600",
            dialogs::midi_captured,
        ),
        // TUNER-P: the shared Tuner sheet, drawn by `SharedApp::view` in both shells.
        Scene::new(
            "standalone-tuner-rail-800x600",
            Standalone,
            (800.0, 600.0),
            || dialogs::tuner_open(dialogs::under_sheet()),
        )
        .with_theme(ColorTheme::Rail),
        Scene::new(
            "standalone-hotkeys-rail-800x600",
            Standalone,
            (800.0, 600.0),
            || dialogs::hotkey_capture(Some("Scene Lead")),
        )
        .with_theme(ColorTheme::Rail)
        .with_prepare(dialogs::hotkey_mappings)
        .with_overlay(dialogs::hotkeys),
        // D-7: captured, no preset yet, so Confirm Mapping is disabled.
        Scene::new(
            "standalone-hotkeys-unchosen-rail-800x600",
            Standalone,
            (800.0, 600.0),
            || dialogs::hotkey_capture(None),
        )
        .with_theme(ColorTheme::Rail)
        .with_prepare(dialogs::hotkey_mappings)
        .with_overlay(dialogs::hotkeys),
        // RL-3 §SS: the status slot in the tab row, one scene per kind (`amp-saved-…` etc.);
        // the recorded and error lines are cut at the slot's edge.
        status(
            "standalone-status-hint-rail-800x600",
            Shell::Standalone,
            |app| {
                app.active_tab = Tab::Amp;
                let _ = app.update(Message::Status(StatusMessage::Hint {
                    key: HintKey::Slider {
                        stage: Some(0),
                        field: "/threshold_db",
                    },
                    text: crate::tr!(hint_slider).into(),
                }));
            },
        ),
        status(
            "standalone-status-info-rail-800x600",
            Shell::Standalone,
            |app| {
                app.status.report(StatusKind::Info, SCENE_DESCRIPTION, None);
            },
        ),
        status(
            "standalone-status-saved-rail-800x600",
            Shell::Standalone,
            |app| {
                app.status
                    .report(StatusKind::Success, "Saved 'Scene Crunch'", None);
            },
        ),
        status(
            "standalone-status-recorded-rail-800x600",
            Shell::Standalone,
            |app| {
                let open_folder =
                    StatusAction::new(crate::tr!(nam_open_folder), Message::RebuildTick);
                app.status
                    .report(StatusKind::Success, SCENE_RECORDED, Some(open_folder));
            },
        ),
        status(
            "standalone-status-clip-rail-800x600",
            Shell::Standalone,
            |app| {
                app.status.report(StatusKind::Warning, SCENE_CLIPPED, None);
            },
        ),
        status(
            "standalone-status-error-rail-800x600",
            Shell::Standalone,
            |app| {
                app.status
                    .report(StatusKind::Error, SCENE_SAVE_FAILED, None);
            },
        ),
        status("plugin-status-error-rail-900x700", Shell::Plugin, |app| {
            app.status
                .report(StatusKind::Error, SCENE_SAVE_FAILED, None);
        }),
        // PS-4b: the first launch's one-time import, as start-up reports it.
        status(
            "standalone-status-imported-rail-800x600",
            Shell::Standalone,
            |app| report_preset_setup(&mut app.status, &scene_import(), None),
        ),
    ];
    scenes.extend(gate_scenes());
    scenes.extend(bar_scenes());
    scenes.extend(shared_bar_scenes());
    scenes.extend(tab_scenes());
    scenes
}

/// RL-3e: the tabs' content states (TR-2, IN-1…IN-4, AM-4), in Rail as drawn.
fn tab_scenes() -> Vec<Scene> {
    use Shell::{Plugin, Standalone};
    let input = |id, shell, messages: fn() -> Vec<Message>| {
        let size = match shell {
            Plugin => (900.0, 700.0),
            Standalone => (800.0, 600.0),
        };
        Scene::new(id, shell, size, messages).with_theme(ColorTheme::Rail)
    };
    vec![
        // TR-2: no saved tab, so the window opens on NAM.
        Scene::new(
            "standalone-first-launch-rail-800x600",
            Standalone,
            (800.0, 600.0),
            Vec::new,
        )
        .with_theme(ColorTheme::Rail)
        .with_prepare(|app| app.active_tab = Tab::default()),
        // IN-3 / IN-4: Pitch Off and both filters off: grey rails, dim titles, no tag.
        input("standalone-input-off-rail-800x600", Standalone, input_off),
        input("plugin-input-off-rail-900x700", Plugin, input_off),
        // IN-3: shifting lights the rail and adds the latency note (`input-pitch-800x600.png`).
        input(
            "standalone-input-shifted-rail-800x600",
            Standalone,
            input_shifted,
        ),
        input("plugin-input-shifted-rail-900x700", Plugin, input_shifted),
        // AM-4: no effects in the chain.
        Scene::new(
            "standalone-effects-empty-rail-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Effects),
                    Message::RemoveStage(6),
                    Message::RemoveStage(5),
                ]
            },
        )
        .with_theme(ColorTheme::Rail),
        // AM-4: 64 stages, so the add control is the locked look-alike.
        Scene::new(
            "standalone-amp-full-rail-800x600",
            Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Amp),
                    Message::SetStages(full_chain()),
                ]
            },
        )
        .with_theme(ColorTheme::Rail),
    ]
}

fn input_off() -> Vec<Message> {
    vec![
        Message::TabSelected(Tab::Io),
        Message::InputFilterHighpassToggle(false),
        Message::InputFilterLowpassToggle(false),
    ]
}

/// Pitch -2 with Lowpass off, as `input-pitch-800x600.png` draws it.
fn input_shifted() -> Vec<Message> {
    vec![
        Message::TabSelected(Tab::Io),
        Message::PitchShiftChanged(-2),
        Message::InputFilterLowpassToggle(false),
    ]
}

/// The NAM tab with the IR switched off (CB-2, CM-7 row 8).
fn cab_bypassed() -> Vec<Message> {
    vec![Message::TabSelected(Tab::Nam), Message::IrBypassed(true)]
}

/// A start-up with an empty IR folder: a complete list of none, and no IR picked.
fn no_ir_files(app: &mut SharedApp<SceneBackend>) {
    app.ir_cabinet_control
        .replace_available_irs(Vec::new(), true);
    app.ir_cabinet_control.set_selected_ir(None);
}

/// The backend says the models folder was read and holds no model; the registry keeps the
/// fixtures the other scenes list. No IR is picked, as NAM Starter stores none.
fn no_models(app: &mut SharedApp<SceneBackend>) {
    app.backend.set_nam_catalog(Some(NamCatalog::Empty));
    app.ir_cabinet_control.set_selected_ir(None);
}

/// The NAM tab on the shipped NAM Starter's rig: one empty NAM stage, the IR switched off
/// (the scene's input filters are already its HP 100 Hz and LP 8 kHz).
fn nam_starter_rig() -> Vec<Message> {
    vec![
        Message::SetStages(vec![StageConfig::from(StageType::Nam)]),
        Message::IrBypassed(true),
        Message::TabSelected(Tab::Nam),
    ]
}

/// `+ NAM` pressed: an empty stage after the selected one (SW-7, NU-6).
const fn add_nam() -> Message {
    Message::Nam(NamTabMessage::AddStage)
}

/// A part of the list's `Models | IRs` switch pressed (LS-1).
const fn list_mode(mode: ListMode) -> Message {
    Message::Nam(NamTabMessage::ListModeChosen(mode))
}

/// The NAM tab's list in IRs mode, the one IR stored with `.wav` picked from it (LS-4).
fn irs_mode_with_the_wav_ir() -> Vec<Message> {
    vec![
        Message::TabSelected(Tab::Nam),
        list_mode(ListMode::Irs),
        Message::IrSelected(backend::SCENE_IRS[5].to_owned()),
    ]
}

/// Nine NAM stages between a gate and an EQ, NAM 2 selected (`nam-many-800x600.png`, S11):
/// NAM 4 bypassed, NAM 6 missing its model, NAM 9 at 44.1 kHz, so the words wrap.
fn nine_nam_stages() -> Vec<Message> {
    let nam = |model: &str, bypassed: bool| {
        StageConfig::Nam(NamConfig {
            model_name: Some(model.to_owned()),
            bypassed,
            ..NamConfig::default()
        })
    };
    const TWIN: &str = "Scene Amps/Clean Twin";
    let chain = vec![
        StageConfig::from(StageType::NoiseGate),
        nam(SCENE_NAM_MODEL, false),
        nam(TWIN, false),
        nam(SCENE_NAM_MODEL, true),
        nam(SCENE_NO_LOUDNESS_MODEL, false),
        nam(SCENE_MISSING_MODEL, false),
        nam(TWIN, false),
        nam(SCENE_NAM_MODEL, false),
        nam(SCENE_RATE_MODEL, false),
        nam(TWIN, false),
        StageConfig::from(StageType::Eq),
    ];
    vec![
        Message::SetStages(chain),
        Message::TabSelected(Tab::Nam),
        Message::Nam(NamTabMessage::StageFocused(1)),
    ]
}

/// The scene chain padded with Levels to the chain's capacity.
fn full_chain() -> Vec<StageConfig> {
    let mut chain = scene_chain();
    chain.resize(
        rustortion_core::amp::chain::DEFAULT_CHAIN_CAPACITY,
        StageConfig::from(StageType::Level),
    );
    chain
}

/// NG-4 gate dot states (`claude/design/ng-gate/mockups`): the scene chain's gate at position 0,
/// Range at mute, read through two polls (the first is discarded).
fn gate_scenes() -> Vec<Scene> {
    use Shell::{Plugin, Standalone};
    vec![
        status("standalone-gate-rest-rail-800x600", Standalone, |app| {
            gate_reads(app, GATE_CLOSED);
        }),
        // The pointer on the dot: the slot names the state (D-7).
        status("standalone-gate-open-rail-800x600", Standalone, |app| {
            point_at_dot(app);
            gate_reads(app, GATE_OPEN);
        }),
        Scene::new(
            "standalone-gate-open-800x600",
            Standalone,
            (800.0, 600.0),
            || tab(Tab::Amp),
        )
        .with_prepare(|app| gate_reads(app, GATE_OPEN)),
        status("standalone-gate-closing-rail-800x600", Standalone, |app| {
            gate_reads(app, GATE_CLOSING);
        }),
        status(
            "standalone-gate-collapsed-rail-800x600",
            Standalone,
            |app| {
                let _ = app.update(Message::ToggleStageCollapse(0));
                gate_reads(app, GATE_OPEN);
            },
        ),
        status("standalone-gate-bypassed-rail-800x600", Standalone, |app| {
            let _ = app.update(Message::ToggleStageBypass(0));
            gate_reads(app, GATE_OPEN);
        }),
        // The plugin before the host activates: no reading at all.
        status("plugin-gate-nodata-rail-900x700", Plugin, |app| {
            point_at_dot(app);
            gate_reads(app, &[]);
        }),
        status("plugin-gate-open-rail-900x700", Plugin, |app| {
            gate_reads(app, GATE_OPEN);
        }),
        // TT-2a: the pointer on Key from input, its tooltip open.
        status("standalone-gate-key-tip-rail-800x600", Standalone, |app| {
            gate_reads(app, GATE_CLOSED);
        })
        .hovered_at(GATE_KEY_AT.0, GATE_KEY_AT.1),
    ]
}

/// The first gate's Key from input box in the 800×600 standalone AMP tab.
const GATE_KEY_AT: (f32, f32) = (230.0, 216.0);
/// Preamp's Gain label in the same tab.
const PREAMP_GAIN_AT: (f32, f32) = (42.0, 391.0);

const GATE_OPEN: &[Option<StageMeter>] = &[Some(StageMeter {
    gain: 1.0,
    level: 0.3,
    open: true,
})];
/// −26 dB on the way to the mute floor.
const GATE_CLOSING: &[Option<StageMeter>] = &[Some(StageMeter {
    gain: 0.05,
    level: 0.0007,
    open: false,
})];
const GATE_CLOSED: &[Option<StageMeter>] = &[Some(StageMeter {
    gain: 0.0,
    level: 0.0007,
    open: false,
})];

/// The backend reads `readings` from now on; two polls 33 ms apart show them.
fn gate_reads(app: &mut SharedApp<SceneBackend>, readings: &'static [Option<StageMeter>]) {
    app.backend.set_stage_meters(readings);
    let t0 = iced::time::Instant::now();
    let _ = app.update(Message::StageMeterPoll(t0));
    let _ = app.update(Message::StageMeterPoll(
        t0 + crate::app::gate_meters::POLL_INTERVAL,
    ));
}

/// The pointer entered the first gate's dot; the poll writes the state's sentence.
fn point_at_dot(app: &mut SharedApp<SceneBackend>) {
    let _ = app.update(Message::Status(StatusMessage::Hint {
        key: HintKey::GateDot { stage: 0 },
        text: "".into(),
    }));
}

/// The bar over the shared library (PS-4c): the looks come from the store, not from
/// `set_share_looks`. The four scene presets sit in the folder beside the shipped ones.
fn shared_bar_scenes() -> Vec<Scene> {
    vec![
        // One A-Z list: `Scene Lead` sorts after every shipped name, so › is off; no tag.
        bar("standalone-bar-shared-user-rail-800x600", |app| {
            shared_store(app, Some(PresetRef::user("Scene Lead")));
        }),
        // TB-15a: the selected file deleted elsewhere, as the next poll reads it.
        bar("standalone-bar-shared-gone-rail-800x600", |app| {
            let dir = shared_store(app, Some(PresetRef::user(SCENE_PRESET)));
            std::fs::remove_file(dir.join(format!("{SCENE_PRESET}.json"))).expect("scene preset");
            let list = PresetLibrary::open(&dir).expect("scene library").list();
            send_preset(
                app,
                PresetMessage::Stored(StoreOutcome {
                    seq: 1,
                    op: StoreOp::Poll,
                    list: Some(list),
                    result: Ok(None),
                }),
            );
        }),
        // TB-5a: Update on its way to disk past the 1 s tick.
        bar("standalone-bar-shared-busy-rail-800x600", |app| {
            shared_store(app, Some(PresetRef::user(SCENE_PRESET)));
            edit(app);
            send_preset(app, PresetMessage::Update);
            send_preset(app, PresetMessage::BusyTick);
        }),
    ]
}

/// Puts `app` on the shared library over a fresh folder holding the scene presets, `selected`
/// selected; the folder, for scenes that change it behind the store's back.
fn shared_store(app: &mut SharedApp<SceneBackend>, selected: Option<PresetRef>) -> PathBuf {
    let dir = scene_preset_dir();
    for preset in scene_presets() {
        let json = serde_json::to_string_pretty(&preset).expect("scene preset");
        std::fs::write(dir.join(format!("{}.json", preset.name)), json).expect("scene preset");
    }
    let library = PresetLibrary::open(&dir).expect("scene library");
    let list = library.list();
    app.preset_handler = PresetHandler::shared(PresetIo::spawn(library), list, selected);
    dir
}

/// A new, empty folder under `target/scene-presets/` (on disk); the first call in a process
/// clears the folders earlier runs left.
fn scene_preset_dir() -> PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let root = ROOT.get_or_init(|| {
        let root = hashes::check_dir().with_file_name("scene-presets");
        let _ = std::fs::remove_dir_all(&root);
        root
    });
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = root.join(format!("{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scene preset folder");
    dir
}

/// The preset bar's states (RL-3 §TB; rows of `states.png`, A1–A3 with the PS-SHARE looks).
fn bar_scenes() -> Vec<Scene> {
    vec![
        // The bar at rest on the scene preset as loaded: the reference the bar checks compare
        // with (`standalone-amp-rail-800x600` bypasses two stages, so it shows as edited).
        bar("standalone-bar-rest-rail-800x600", |_| {}),
        // Row 7: the first preset, so ‹ is off.
        bar("standalone-bar-first-rail-800x600", |app| {
            send_preset(app, PresetMessage::Select("Scene Clean".into()));
        }),
        // Row 8: no preset: the placeholder, only Save As... acts.
        bar("standalone-bar-empty-rail-800x600", |app| {
            app.preset_handler = PresetHandler::new_from_presets(Vec::new());
        }),
        // Rows 9 and 10: the name field, opened on the selected preset's copy, then typed.
        bar("standalone-bar-save-rail-800x600", |app| {
            send_gui(app, PresetGuiMessage::ShowSave);
        }),
        bar("standalone-bar-save-typed-rail-800x600", |app| {
            type_name(app, "Scene Crunch Lead");
        }),
        // Rows 11 and 12: the overwrite prompt locks the list; a long name is cut at 240 px.
        bar("standalone-bar-overwrite-rail-800x600", |app| {
            type_name(app, "Scene Lead");
            send_preset(app, PresetMessage::Save("Scene Lead".into()));
        }),
        bar("standalone-bar-overwrite-long-rail-800x600", |app| {
            let mut presets = scene_presets();
            presets.push(Preset {
                name: SCENE_LONG_NAME.to_owned(),
                ..Preset::default()
            });
            app.preset_handler = PresetHandler::new_from_presets(presets);
            app.preset_handler.load_preset_by_name(SCENE_PRESET);
            type_name(app, SCENE_LONG_NAME);
            send_preset(app, PresetMessage::Save(SCENE_LONG_NAME.into()));
        }),
        // Row 13: Delete asks in place.
        bar("standalone-bar-delete-rail-800x600", |app| {
            send_gui(app, PresetGuiMessage::AskDelete(SCENE_PRESET.into()));
        }),
        // Rows 14 and 15: the elapsed time, under and past an hour; the button keeps its width.
        bar("standalone-bar-recording-rail-800x600", |app| {
            record_for(app, 42);
        }),
        bar("standalone-bar-recording-hour-rail-800x600", |app| {
            record_for(app, 3723);
        }),
        // A1: a save in flight.
        bar("standalone-bar-busy-rail-800x600", |app| {
            looks(app, |l| l.busy = true);
        }),
        // A2: Update on a file changed elsewhere: the overwrite prompt, the slot says why.
        bar("standalone-bar-changed-elsewhere-rail-800x600", |app| {
            type_name(app, SCENE_PRESET);
            send_preset(app, PresetMessage::Save(SCENE_PRESET.into()));
            let why = i18n::fill(crate::tr!(status_changed_elsewhere), &[SCENE_PRESET]);
            app.status.report(StatusKind::Warning, why, None);
        }),
        // A3: the selected preset's file was deleted elsewhere.
        bar("standalone-bar-gone-rail-800x600", |app| {
            looks(app, |l| l.gone = true);
        }),
        // Row 4 (TB-8): edited: ` *` after the name, only the `*` accent; Update and Revert on.
        bar("standalone-bar-edited-rail-800x600", edit),
        bar("standalone-bar-edited-800x600", edit).with_theme(ColorTheme::DEFAULT),
        // TB-17 with TB-8: the locked look-alike while edited, its `*` disabled like the name.
        bar("standalone-bar-edited-locked-rail-800x600", |app| {
            edit(app);
            send_gui(app, PresetGuiMessage::AskDelete(SCENE_PRESET.into()));
        }),
        // UN-1: the history glyphs: only ↪ (an edit undone), both (two edits, one undone).
        bar("standalone-bar-redo-rail-800x600", |app| {
            edit(app);
            let _ = app.update(Message::Undo);
        }),
        bar("standalone-bar-undo-redo-rail-800x600", undo_and_redo),
        Scene::new(
            "plugin-bar-undo-redo-rail-900x700",
            Shell::Plugin,
            (900.0, 700.0),
            || tab(Tab::Amp),
        )
        .with_theme(ColorTheme::Rail)
        .with_prepare(undo_and_redo),
        // TB-5 (RL-3c-f4): a factory preset as loaded: `Update` is off, the pointer on it.
        bar("standalone-bar-update-hint-rail-800x600", |app| {
            let factory = rustortion_core::preset::load_factory_presets().expect("factory");
            let name = factory.first().expect("a factory preset").name.clone();
            shared_store(app, Some(PresetRef::factory(name)));
            let preset = app.preset_handler.get_selected_preset().expect("selected");
            for message in crate::handlers::preset::preset_load_messages(preset) {
                let _ = app.update(message);
            }
            let _ = app.update(Message::Status(StatusMessage::Hint {
                key: HintKey::Named("update"),
                text: crate::tr!(hint_nothing_to_save).into(),
            }));
        }),
        // UN-6: the pointer on ↩: the hint names the step.
        bar("standalone-bar-undo-hint-rail-800x600", |app| {
            let _ = app.update(scene_bass(1.4));
            point_at_undo(app);
        }),
        // AM-6, TB-10: result lines carrying `Undo` (SS-6).
        bar("standalone-status-removed-undo-rail-800x600", |app| {
            let _ = app.update(Message::RemoveStage(SCENE_TONE_STACK));
        }),
        bar("standalone-status-edits-kept-rail-800x600", |app| {
            edit(app);
            send_preset(app, PresetMessage::Select("Scene Lead".into()));
        }),
    ]
}

/// The scene chain's Tone Stack (`Tone Stack 4`).
const SCENE_TONE_STACK: usize = 3;

const fn scene_bass(value: f32) -> Message {
    Message::Stage(
        SCENE_TONE_STACK,
        StageMessage::ToneStack(crate::stages::ToneStackMessage::BassChanged(value)),
    )
}

/// Two steps, the second undone: both glyphs act.
fn undo_and_redo(app: &mut SharedApp<SceneBackend>) {
    edit(app);
    let _ = app.update(Message::PitchShiftChanged(-2));
    let _ = app.update(Message::Undo);
}

/// The pointer entered ↩, whose hint is the step it would take.
fn point_at_undo(app: &mut SharedApp<SceneBackend>) {
    let step = app.history.names().undo;
    let _ = app.update(Message::Status(StatusMessage::Hint {
        key: HintKey::Named(crate::components::preset_bar::UNDO_HINT),
        text: crate::history::hint_text(true, step.as_deref()).into(),
    }));
}

/// The edited scenes' one change: the IR level, which the AMP tab does not show, so only the
/// bar differs from the same scene unedited.
pub const SCENE_EDITED_IR_GAIN: f32 = 0.5;

fn edit(app: &mut SharedApp<SceneBackend>) {
    let _ = app.update(Message::IrGainChanged(SCENE_EDITED_IR_GAIN));
}

/// ZH_CN bar states (Z-1, rows 24–28, A7). Not in [`all`]: CJK needs a system font and the
/// language is process-wide, so they are rendered by hand with `--system-fonts --out-dir`.
pub fn zh_cn() -> Vec<Scene> {
    let zh = |id, prepare| bar(id, prepare).in_zh_cn();
    vec![
        // RL-4 SW-8 in ZH: `+ NAM` pressed, the pointer back on it.
        Scene::new(
            "standalone-nam-empty-zh-rail-800x600",
            Shell::Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Nam),
                    add_nam(),
                    Message::Status(StatusMessage::Hint {
                        key: HintKey::Named(nam_browser::ADD_HINT),
                        text: crate::tr!(nam_hint_add).into(),
                    }),
                ]
            },
        )
        .with_theme(ColorTheme::Rail)
        .in_zh_cn(),
        // RL-4 RM-1, Z-1: the rate notice in ZH, the fix sentence on one line at 800.
        Scene::new(
            "standalone-nam-rate-zh-800x600",
            Shell::Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Nam),
                    Message::Nam(NamTabMessage::ModelClicked(SCENE_RATE_MODEL.into())),
                ]
            },
        )
        .in_zh_cn(),
        // RL-4 CB, CM-7 row 8 in ZH: the IR off under a no-cab model.
        Scene::new(
            "standalone-nam-cab-bypassed-zh-800x600",
            Shell::Standalone,
            (800.0, 600.0),
            cab_bypassed,
        )
        .in_zh_cn(),
        // NAM-EMPTY NE-34: the how-to block and the stage line in ZH.
        Scene::new(
            "standalone-nam-nomodels-zh-800x600",
            Shell::Standalone,
            (800.0, 600.0),
            nam_starter_rig,
        )
        .with_prepare(no_models)
        .in_zh_cn(),
        // RL-4 LS-1 in ZH: the narrower switch, `模型 | IR` (Z-1, L11).
        Scene::new(
            "standalone-nam-irs-zh-rail-800x600",
            Shell::Standalone,
            (800.0, 600.0),
            irs_mode_with_the_wav_ir,
        )
        .with_theme(ColorTheme::Rail)
        .in_zh_cn(),
        zh("standalone-bar-zh-rail-800x600", |_| {}),
        zh("standalone-bar-zh-overwrite-rail-800x600", |app| {
            type_name(app, "Scene Lead");
            send_preset(app, PresetMessage::Save("Scene Lead".into()));
        }),
        zh("standalone-bar-zh-delete-rail-800x600", |app| {
            send_gui(app, PresetGuiMessage::AskDelete(SCENE_PRESET.into()));
        }),
        zh("standalone-bar-zh-recording-rail-800x600", |app| {
            record_for(app, 42);
        }),
        zh("standalone-bar-zh-gone-rail-800x600", |app| {
            looks(app, |l| l.gone = true);
        }),
        zh("standalone-bar-zh-edited-rail-800x600", edit),
        zh("standalone-bar-zh-undo-hint-rail-800x600", |app| {
            let _ = app.update(scene_bass(1.4));
            point_at_undo(app);
        }),
        zh("standalone-status-zh-removed-undo-rail-800x600", |app| {
            let _ = app.update(Message::RemoveStage(SCENE_TONE_STACK));
        }),
        zh("standalone-gate-zh-rail-800x600", |app| {
            point_at_dot(app);
            gate_reads(app, GATE_CLOSED);
        }),
        // TT-2a: the pointer on Preamp's Gain label, its tooltip open in ZH.
        zh("standalone-preamp-gain-tip-zh-rail-800x600", |_| {})
            .hovered_at(PREAMP_GAIN_AT.0, PREAMP_GAIN_AT.1),
        Scene::new(
            "plugin-amp-zh-900x700",
            Shell::Plugin,
            (900.0, 700.0),
            || tab(Tab::Amp),
        )
        .in_zh_cn(),
        // PL-1: the plugin's ⚙ sheet in ZH, `plugin-settings-900x700`'s state.
        Scene::new(
            "plugin-settings-zh-900x700",
            Shell::Plugin,
            (900.0, 700.0),
            plugin_settings,
        )
        .in_zh_cn(),
        // RL-3i Z-2: the widest values in the 58 px column (`-48.8 分贝`, `-60.0 分贝`,
        // `-30.0 分贝`), then `-∞ 分贝` at silence; the clip warning in ZH.
        Scene::new(
            "standalone-levels-widest-zh-800x600",
            Shell::Standalone,
            (800.0, 600.0),
            || {
                vec![
                    Message::TabSelected(Tab::Amp),
                    drag_trim(Trim::Input, -12.5),
                    drag_trim(Trim::Output, -30.0),
                ]
            },
        )
        .in_zh_cn()
        .with_prepare(|app| {
            app.backend.set_peaks_db(-48.8, -60.0);
            let _ = app.update(Message::PeakMeterUpdate);
        }),
        Scene::new(
            "standalone-levels-silence-zh-800x600",
            Shell::Standalone,
            (800.0, 600.0),
            || tab(Tab::Amp),
        )
        .in_zh_cn()
        .with_prepare(|app| {
            app.backend.set_peaks_db(-120.0, -120.0);
            let _ = app.update(Message::PeakMeterUpdate);
        }),
        Scene::new(
            "standalone-levels-clip-zh-800x600",
            Shell::Standalone,
            (800.0, 600.0),
            || tab(Tab::Amp),
        )
        .in_zh_cn()
        .with_prepare(clip_both),
        // ZM-4 in ZH: `standalone-settings-zoom-small-rail-1200x900`'s state.
        dialog(
            "standalone-settings-zoom-small-zh-rail-1200x900",
            dialogs::settings,
        )
        .in_zh_cn()
        .with_prepare(zoom_too_small)
        .zoomed(UiZoom::P150)
        .scrolled_to_end(settings::BODY_ID),
        // SG-2: `IN` / `OUT` translated (输入 / 输出) in row 2 and the chain line; the chain's
        // words are not.
        Scene::new(
            "standalone-amp-zh-800x600",
            Shell::Standalone,
            (800.0, 600.0),
            || tab(Tab::Amp),
        )
        .in_zh_cn(),
    ]
}

/// A name longer than the prompt's 240 px (row 12).
const SCENE_LONG_NAME: &str = "Dual Rectifier Lead Scooped Mids Drop C Rhythm Left";

/// The AMP tab in Rail, standalone at 800×600, with the bar put in a state by `prepare`.
const fn bar(id: &'static str, prepare: fn(&mut SharedApp<SceneBackend>)) -> Scene {
    status(id, Shell::Standalone, prepare)
}

fn send_preset(app: &mut SharedApp<SceneBackend>, message: PresetMessage) {
    let _ = app.update(Message::Preset(message));
}

fn send_gui(app: &mut SharedApp<SceneBackend>, message: PresetGuiMessage) {
    send_preset(app, PresetMessage::Gui(message));
}

fn type_name(app: &mut SharedApp<SceneBackend>, name: &str) {
    send_gui(app, PresetGuiMessage::ShowSave);
    send_gui(app, PresetGuiMessage::NameChanged(name.to_owned()));
}

fn looks(app: &mut SharedApp<SceneBackend>, set: fn(&mut ShareLooks)) {
    let mut looks = ShareLooks::default();
    set(&mut looks);
    app.preset_handler.set_share_looks(looks);
}

/// A recording `secs` in, as of the last tick.
fn record_for(app: &mut SharedApp<SceneBackend>, secs: u64) {
    let start = iced::time::Instant::now();
    let mut recording = Recording::started(start);
    recording.tick(start + iced::time::Duration::from_secs(secs));
    app.recording = Some(recording);
}

/// A preset description long enough to fill most of the slot (TB-18).
const SCENE_DESCRIPTION: &str = "Plexi crunch: push Gain for rhythm, back it off to clean up.";
const SCENE_RECORDED: &str = "Recorded 0:42 to ~/Music/rustortion/2026-12-07_14-32-08.wav";
const SCENE_CLIPPED: &str = "Input clipped. Lower IN, then click the meter to clear.";
const SCENE_SAVE_FAILED: &str = "Could not save 'Dual Rectifier': Permission denied (os error 13)";

/// A first launch that imported four presets from the old folder.
fn scene_import() -> MigrationReport {
    let imported = ["6505", "Dual Rectifier", "Jazz", "NAM"]
        .map(|name| (name.to_owned(), name.to_owned()))
        .to_vec();
    MigrationReport {
        imported,
        sources_read: vec![PathBuf::from(SCENE_OLD_PRESETS)],
        ..MigrationReport::default()
    }
}

const SCENE_OLD_PRESETS: &str = "/home/player/rustortion/presets";

/// The AMP tab in Rail with the status slot put in a state by `prepare`.
const fn status(
    id: &'static str,
    shell: Shell,
    prepare: fn(&mut SharedApp<SceneBackend>),
) -> Scene {
    let size = match shell {
        Shell::Plugin => (900.0, 700.0),
        Shell::Standalone => (800.0, 600.0),
    };
    Scene::new(id, shell, size, || tab(Tab::Amp))
        .with_theme(ColorTheme::Rail)
        .with_prepare(prepare)
}

/// The 40-stage chain on the AMP tab, shifted +2, with three stages bypassed.
fn chain_wrap() -> Vec<Message> {
    vec![
        Message::SetStages(long_chain()),
        Message::TabSelected(Tab::Amp),
        Message::PitchShiftChanged(2),
        Message::ToggleStageBypass(1),
        Message::ToggleStageBypass(11),
        Message::ToggleStageBypass(18),
    ]
}

/// The scene chain with a Graphic EQ before Delay, Noise Gate collapsed, Preamp and Reverb
/// bypassed, as `amp-chain-bottom-800x600.png` draws it.
fn signal_row() -> Vec<Message> {
    vec![
        Message::TabSelected(Tab::Amp),
        Message::AddStage(StageType::Eq),
        Message::MoveStageUp(7),
        Message::MoveStageUp(6),
        Message::ToggleStageCollapse(0),
        Message::ToggleStageBypass(1),
        Message::ToggleStageBypass(7),
    ]
}

/// A drag on `trim`'s slider setting `db`.
const fn drag_trim(trim: Trim, db: f32) -> Message {
    Message::Levels(LevelsMessage::TrimDragged(trim, db))
}

/// The AMP tab with IN dragged to -12.5 dB and OUT to +6.0 dB.
fn trims_moved() -> Vec<Message> {
    vec![
        Message::TabSelected(Tab::Amp),
        drag_trim(Trim::Input, -12.5),
        Message::Levels(LevelsMessage::TrimReleased(Trim::Input)),
        drag_trim(Trim::Output, 6.0),
        Message::Levels(LevelsMessage::TrimReleased(Trim::Output)),
    ]
}

/// OUT reaches 0 dB, then IN does; then both drop (-4.1 and -1.0 dB) and the marks stay.
fn clip_both(app: &mut SharedApp<SceneBackend>) {
    for (input, output) in [(-4.1, 0.0), (0.2, -1.0), (-4.1, -1.0)] {
        app.backend.set_peaks_db(input, output);
        let _ = app.update(Message::PeakMeterUpdate);
    }
}

/// Five NAM stages, one per link-row tag state (AM-5); the last is bypassed.
fn nam_tags() -> Vec<Message> {
    let nam = |model: Option<&str>| {
        StageConfig::Nam(NamConfig {
            model_name: model.map(str::to_owned),
            ..NamConfig::default()
        })
    };
    vec![
        Message::SetStages(vec![
            nam(Some(SCENE_NAM_MODEL)),
            nam(Some(SCENE_MISSING_MODEL)),
            nam(None),
            nam(Some(SCENE_RATE_MODEL)),
            nam(Some(SCENE_MISSING_MODEL)),
        ]),
        Message::TabSelected(Tab::Amp),
        Message::ToggleStageBypass(4),
    ]
}

/// 200 % picked, 150 % shown: what the standalone's fit leaves in a 1200×900 window (ZM-4).
const fn zoom_too_small(app: &mut SharedApp<SceneBackend>) {
    app.zoom = ZoomState {
        chosen: UiZoom::P200,
        shown: UiZoom::P150,
    };
}

/// A standalone scene with `overlay` open over the AMP tab, in Rail.
const fn dialog(id: &'static str, overlay: dialogs::Overlay) -> Scene {
    Scene::new(id, Shell::Standalone, (800.0, 600.0), dialogs::under_sheet)
        .with_theme(ColorTheme::Rail)
        .with_overlay(overlay)
}

fn input_lowpass_off() -> Vec<Message> {
    vec![
        Message::TabSelected(Tab::Io),
        Message::InputFilterLowpassToggle(false),
    ]
}

/// The AMP tab with a new `stage` moved up to position 2 (after the collapsed Noise Gate).
fn amp_stage_second(stage: StageType) -> Vec<Message> {
    // Added at the end of the amp stages (index 5), then moved up to index 1.
    vec![
        Message::TabSelected(Tab::Amp),
        Message::AddStage(stage),
        Message::MoveStageUp(5),
        Message::MoveStageUp(4),
        Message::MoveStageUp(3),
        Message::MoveStageUp(2),
        Message::ToggleStageCollapse(0),
    ]
}

/// The scene called `id`, the [`zh_cn`] ones included.
pub fn by_id(id: &str) -> Option<Scene> {
    all().into_iter().chain(zh_cn()).find(|s| s.id == id)
}

/// The scene chain: five amp stages (one NAM) and two effects, all at their defaults.
pub fn scene_chain() -> Vec<StageConfig> {
    vec![
        StageConfig::from(StageType::NoiseGate),
        StageConfig::from(StageType::Preamp),
        StageConfig::Nam(NamConfig {
            model_name: Some(SCENE_NAM_MODEL.to_owned()),
            ..NamConfig::default()
        }),
        StageConfig::from(StageType::ToneStack),
        StageConfig::from(StageType::PowerAmp),
        StageConfig::from(StageType::Delay),
        StageConfig::from(StageType::Reverb),
    ]
}

/// A model name that is not in the scene registry: its NAM block shows the warning colour.
pub const SCENE_MISSING_NAM_MODEL: &str = "Scene Amps/Not On This Machine";

/// Forty stages (43 chain words with Pitch, HP/LP and CAB), amp stages first.
fn long_chain() -> Vec<StageConfig> {
    use StageType::{
        Compressor, Delay, Eq, Level, MultibandSaturator, NoiseGate, PowerAmp, Preamp, Reverb,
        ToneStack, Tremolo,
    };
    let nam = |model: &str| {
        StageConfig::Nam(NamConfig {
            model_name: Some(model.to_owned()),
            ..NamConfig::default()
        })
    };
    let typed = |types: &[StageType]| types.iter().map(|&t| StageConfig::from(t)).collect();
    let mut chain: Vec<StageConfig> = typed(&[NoiseGate, Preamp]);
    chain.push(nam(SCENE_NAM_MODEL));
    chain.extend(typed(&[
        ToneStack,
        PowerAmp,
        Compressor,
        Preamp,
        Preamp,
        MultibandSaturator,
        Level,
    ]));
    chain.push(nam(SCENE_MISSING_NAM_MODEL));
    chain.extend(typed(&[
        Level, ToneStack, PowerAmp, Compressor, Eq, Tremolo, Delay, Delay, Reverb, Eq, Tremolo,
        Reverb,
    ]));
    chain.extend(typed(&[Eq, Tremolo, Delay, Reverb].repeat(5)[..17]));
    chain
}

fn scene_presets() -> Vec<Preset> {
    ["Scene Clean", SCENE_PRESET, "Scene Lead", "Scene Bass"]
        .into_iter()
        .map(|name| Preset {
            name: name.to_owned(),
            stages: scene_chain(),
            ir_name: Some(backend::SCENE_IRS[0].to_owned()),
            ..Preset::default()
        })
        .collect()
}

/// The scene presets naming [`backend::SCENE_MISSING_IR`], loaded as at start-up: the IR is
/// missing and the preset is not edited.
fn preset_names_a_missing_ir(app: &mut SharedApp<SceneBackend>) {
    let presets = scene_presets()
        .into_iter()
        .map(|p| Preset {
            ir_name: Some(backend::SCENE_MISSING_IR.to_owned()),
            ..p
        })
        .collect();
    app.preset_handler = PresetHandler::new_from_presets(presets);
    app.preset_handler.load_preset_by_name(SCENE_PRESET);
    app.ir_cabinet_control
        .set_selected_ir(Some(backend::SCENE_MISSING_IR.to_owned()));
}

/// Fills the process-global NAM registry from `src/scenes/nam/` once, and reports how many
/// models it holds (the directory is baked in at compile time).
pub fn install_nam_models() -> Result<usize, String> {
    static LOADED: OnceLock<Result<usize, String>> = OnceLock::new();
    LOADED
        .get_or_init(|| {
            let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/scenes/nam");
            let loader = NamLoader::new(&dir).map_err(|e| e.to_string())?;
            registry::init_from_loader(&loader);
            Ok(loader.available_names().len())
        })
        .clone()
}

fn scene_app(backend: SceneBackend) -> SharedApp<SceneBackend> {
    let stages = scene_chain();

    let mut ir_cabinet_control = IrCabinetControl::new(false, DEFAULT_IR_GAIN);
    let ir_list_complete = backend.ir_list_complete();
    ir_cabinet_control.set_available_irs(backend.get_available_irs(), ir_list_complete);

    let mut preset_handler = PresetHandler::new_from_presets(scene_presets());
    preset_handler.load_preset_by_name(SCENE_PRESET);

    SharedApp {
        oversampling_factor: backend.oversampling_factor(),
        backend,
        collapsed_stages: vec![false; stages.len()],
        stages,
        dirty_params: HashMap::new(),
        // As a shell restoring a saved tab; `standalone-first-launch-800x600` shows the default.
        active_tab: Tab::Amp,
        ir_cabinet_control,
        pitch_shift_control: PitchShiftControl::new(0),
        preset_handler,
        peak_meter_display: PeakMeterDisplay::new(),
        hotkey_handler: HotkeyHandler::new(HotkeySettings::default()),
        input_filter_config: InputFilterConfig::default(),
        recording: None,
        nam_browser: NamBrowser::default(),
        theme: ColorTheme::default(),
        show_settings: false,
        tuner: crate::components::dialogs::tuner::TunerSheet::default(),
        status: StatusSlot::default(),
        gate_meters: GateMeters::default(),
        history: crate::history::HistoryHandle::default(),
        zoom: crate::zoom::ZoomState::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_ids_are_unique_and_match_their_size() {
        let scenes = all();
        let mut ids: Vec<&str> = scenes.iter().map(|s| s.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), scenes.len(), "duplicate scene id");
        for s in scenes.iter().chain(&zh_cn()) {
            // The PNG's size: the layout size × the zoom.
            let (w, h) = (s.size.width * s.scale, s.size.height * s.scale);
            let suffix = format!("-{w}x{h}");
            assert!(s.id.ends_with(&suffix), "{} is not {suffix}", s.id);
            let zoom = UiZoom::ALL.into_iter().find(|z| z.factor() == s.scale);
            let zoom = zoom.unwrap_or_else(|| panic!("{}: {} is no zoom step", s.id, s.scale));
            assert_eq!(s.id.contains("-zoom-"), s.scale != 1.0, "{}", s.id);
            // The app draws at the zoom it is rasterised at (ZH scenes would switch the
            // process-wide language, so only the hashed ones are built).
            if s.language == Language::English {
                assert_eq!(s.app().zoom.shown, zoom, "{}", s.id);
            }
        }
    }

    #[test]
    fn spec_scenes_exist_with_their_shells() {
        for (id, shell) in [
            ("plugin-amp-900x700", Shell::Plugin),
            ("plugin-nam-900x700", Shell::Plugin),
            ("plugin-nam-1400x900", Shell::Plugin),
            ("standalone-amp-800x600", Shell::Standalone),
            ("standalone-nam-800x600", Shell::Standalone),
            ("standalone-amp-1700x800", Shell::Standalone),
            ("standalone-chain-wrap-800x600", Shell::Standalone),
        ] {
            let scene = by_id(id).unwrap_or_else(|| panic!("missing scene {id}"));
            assert_eq!(scene.shell, shell, "{id}");
        }
    }

    #[test]
    fn scene_app_applies_messages_and_shell_capabilities() {
        let nam = by_id("plugin-nam-900x700").expect("scene").app();
        assert_eq!(nam.active_tab, Tab::Nam);
        assert!(nam.backend.capabilities().has_peak_meter);

        let standalone = by_id("standalone-amp-800x600").expect("scene").app();
        assert_eq!(standalone.active_tab, Tab::Amp);
        assert!(standalone.backend.capabilities().has_peak_meter);
        assert_eq!(
            standalone.preset_handler.selected_preset_name(),
            Some(SCENE_PRESET)
        );
    }

    #[test]
    fn only_the_missing_ir_scenes_show_a_missing_ir() {
        use crate::components::ir_cabinet_control::IrStatus;
        assert!(!backend::SCENE_IRS.contains(&backend::SCENE_MISSING_IR));
        let expected = [
            "standalone-cabinet-missing-800x600",
            "standalone-nam-cab-missing-800x600",
        ];
        for s in all() {
            let missing = s.app().ir_cabinet_control.ir_status() == IrStatus::Missing;
            assert_eq!(missing, expected.contains(&s.id), "{}", s.id);
        }
    }

    #[test]
    fn only_the_settings_scenes_have_the_sheet_open() {
        const OPEN: [&str; 3] = [
            "plugin-settings-900x700",
            "plugin-settings-mismatch-900x700",
            "plugin-settings-zoom-150-1350x1050",
        ];
        for s in all() {
            let open = s.app().show_settings;
            assert_eq!(open, OPEN.contains(&s.id), "{}", s.id);
        }
        for id in OPEN {
            let settings = by_id(id).expect("scene");
            assert_eq!(settings.shell, Shell::Plugin, "{id}");
            assert_eq!(settings.app().active_tab, Tab::Nam, "{id}");
        }
        // Not built here, as it would switch the global language: the ZH twin sends the same.
        let zh = by_id("plugin-settings-zh-900x700").expect("scene");
        assert_eq!((zh.shell, zh.language), (Shell::Plugin, Language::ZhCn));
        let sent = |s: &Scene| format!("{:?}", (s.messages)());
        assert_eq!(sent(&zh), sent(&by_id(OPEN[0]).expect("scene")));
    }

    /// PL-3: the sheet's NAM note, as `SharedApp::view` builds it, plain at rest and warning
    /// with a 44.1 kHz model against the scene's 48 kHz.
    #[test]
    fn the_plugin_settings_scenes_show_the_nam_note_they_name() {
        use crate::components::dialogs::settings::NamNote;
        use crate::components::settings_sheet::SheetView;
        assert_eq!(install_nam_models(), Ok(SCENE_NAM_MODEL_COUNT));
        let note = |id: &str| {
            let app = by_id(id).expect("scene").app();
            let rate = app.backend.sample_rate();
            let zoom = app.zoom.chosen;
            SheetView::of(&app.stages, app.theme, zoom, app.oversampling_factor, rate).nam_note
        };
        assert_eq!(note("plugin-settings-900x700"), Some(NamNote::Info));
        assert_eq!(
            note("plugin-settings-mismatch-900x700"),
            Some(NamNote::Bypassed)
        );
        let model = registry::get(SCENE_RATE_MODEL).expect("fixture");
        assert_eq!(model.expected_sample_rate() as u32, 44_100);
    }

    #[test]
    fn dialog_scenes_draw_a_sheet_and_no_other_scene_does() {
        for s in all() {
            let app = s.app();
            let sheet = s.overlay.and_then(|overlay| overlay(&app)).is_some();
            let dialog = ["settings", "midi", "hotkeys"]
                .iter()
                .any(|d| s.id.starts_with(&format!("standalone-{d}-")));
            assert_eq!(sheet, dialog, "{}", s.id);
            if dialog {
                assert_eq!(s.shell, Shell::Standalone, "{}", s.id);
            }
            // The shared Tuner sheet is the app's own, in both shells (TUNER-P).
            let tuner = s.id.starts_with("standalone-tuner-") || s.id.starts_with("plugin-tuner-");
            assert_eq!(app.tuner.is_open(), tuner, "{}", s.id);
            if tuner {
                assert_eq!(app.tuner.info().note.as_deref(), Some("A"), "{}", s.id);
            }
        }
    }

    #[test]
    fn scenes_draw_the_default_theme_unless_their_id_names_another() {
        const RAIL_SCENES: [&str; 2] = [
            "standalone-amp-rail-800x600",
            "standalone-nam-bypassed-800x600",
        ];
        for s in all() {
            let expected = if s.id.contains("-sauce-dark-") {
                ColorTheme::SauceDark
            } else if s.id.contains("-sauce-light-") {
                ColorTheme::SauceLight
            } else if RAIL_SCENES.contains(&s.id) || s.id.contains("-rail-") {
                ColorTheme::Rail
            } else {
                ColorTheme::DEFAULT
            };
            assert_eq!(s.theme, expected, "{}", s.id);
            assert_eq!(s.app().theme, expected, "{}", s.id);
        }
    }

    #[test]
    fn nam_state_scenes_put_the_tab_in_the_state_they_name() {
        use crate::components::nam_browser::selection::{PaneState, pane_state};
        assert_eq!(install_nam_models(), Ok(SCENE_NAM_MODEL_COUNT));
        let state = |id: &str| {
            let app = by_id(id)
                .unwrap_or_else(|| panic!("missing scene {id}"))
                .app();
            assert_eq!(app.active_tab, Tab::Nam, "{id}");
            let focus = app.nam_browser.focused_stage(&app.stages);
            (app, focus)
        };
        let registered = |k: &str| registry::get(k).is_some();

        let (app, focus) = state("standalone-nam-bypassed-800x600");
        assert!(app.stages[SCENE_NAM_INDEX].bypassed());
        assert_eq!(focus, Some(SCENE_NAM_INDEX));

        let (app, focus) = state("standalone-nam-missing-800x600");
        assert!(matches!(
            pane_state(&app.stages, focus, registered),
            PaneState::Missing { .. }
        ));

        let (app, focus) = state("standalone-nam-rate-800x600");
        assert_eq!(
            pane_state(&app.stages, focus, registered),
            PaneState::Loaded {
                idx: SCENE_NAM_INDEX,
                key: SCENE_RATE_MODEL.into()
            }
        );
        let rate = registry::get(SCENE_RATE_MODEL).expect("fixture");
        assert_ne!(
            rate.expected_sample_rate() as u32,
            backend::SCENE_SAMPLE_RATE
        );

        let (app, focus) = state("standalone-nam-two-stages-800x600");
        assert_eq!(
            pane_state(&app.stages, focus, registered),
            PaneState::Loaded {
                idx: SCENE_SECOND_NAM_INDEX,
                key: SCENE_NO_LOUDNESS_MODEL.into()
            }
        );
        let info = registry::info(SCENE_NO_LOUDNESS_MODEL).expect("fixture");
        assert_eq!(info.loudness_dbfs, None);

        let (app, focus) = state("plugin-nam-none-900x700");
        assert_eq!(
            pane_state(&app.stages, focus, registered),
            PaneState::NoStage
        );
    }

    /// NAM-EMPTY: the no-models scenes show the state on the backend's word, on NAM Starter's
    /// rig, while the registry keeps the fixtures every other scene lists.
    #[test]
    fn no_models_scenes_have_an_empty_catalog_on_one_empty_nam_stage() {
        use crate::components::nam_browser::selection::{PaneState, pane_state};
        assert_eq!(install_nam_models(), Ok(SCENE_NAM_MODEL_COUNT));
        let ids = [
            "standalone-nam-nomodels-800x600",
            "plugin-nam-nomodels-900x700",
            "standalone-nam-nomodels-longpath-800x600",
        ];
        for id in ids {
            let app = by_id(id)
                .unwrap_or_else(|| panic!("missing scene {id}"))
                .app();
            assert_eq!(app.active_tab, Tab::Nam, "{id}");
            assert_eq!(app.nam_browser.mode(), ListMode::Models, "{id}");
            let ctx = app.nam_view_context();
            assert_eq!(ctx.catalog, NamCatalog::Empty, "{id}");
            assert!(matches!(ctx.stages, [StageConfig::Nam(cfg)] if cfg.model_name.is_none()));
            assert!(ctx.ir_bypassed && ctx.selected_ir.is_none(), "{id}");
            let focus = app.nam_browser.focused_stage(&app.stages);
            assert_eq!(
                pane_state(&app.stages, focus, |k| registry::get(k).is_some()),
                PaneState::Empty { idx: 0 },
                "{id}"
            );
        }
        let dir = |id: &str| by_id(id).expect("scene").app().backend.nam_models_dir();
        assert_eq!(
            dir(ids[0]).as_deref(),
            Some(Path::new("/home/player/rustortion/nam"))
        );
        assert_eq!(
            dir(ids[2]).as_deref(),
            Some(Path::new(backend::SCENE_LONG_NAM_DIR))
        );
        // The ZH twin is the same scene; it is not built here (the language is process-wide).
        let zh = by_id("standalone-nam-nomodels-zh-800x600").expect("scene");
        assert_eq!(zh.language, Language::ZhCn);
        assert!(zh.prepare.is_some());

        for scene in all().iter().filter(|s| !ids.contains(&s.id)) {
            let catalog = scene.app().nam_view_context().catalog;
            assert_eq!(catalog, NamCatalog::Listed, "{}", scene.id);
        }
    }

    #[test]
    fn cab_unit_scenes_put_the_cabinet_in_the_state_they_name() {
        use crate::components::ir_cabinet_control::IrStatus::{Missing, NoneSelected, Present};
        use crate::components::nam_browser::cab::{CabClaim, cab_claim};
        use crate::components::nam_browser::selection::cab_stage;
        use CabClaim::{IncludedTwo, NoCab, NoCabNone};
        assert_eq!(install_nam_models(), Ok(SCENE_NAM_MODEL_COUNT));
        let (first, second) = (SCENE_NAM_INDEX, SCENE_SECOND_NAM_INDEX);
        let files = backend::SCENE_IRS.len();
        // The fixtures: Crunch Plexi is `amp` (no cab), Lead 5150 Full Rig `amp_cab`.
        // (scene, the cab's stage, the selected stage, IR off, IR, IR files, CM-7's row)
        for (id, cab_at, selected, bypassed, ir, irs, claim) in [
            ("two", first, first, false, Present, files, IncludedTwo),
            ("bypassed", first, first, true, Present, files, NoCabNone),
            ("noir", first, first, false, NoneSelected, files, NoCabNone),
            ("missing", first, first, false, Missing, files, NoCab),
            ("nofiles", first, first, false, NoneSelected, 0, NoCabNone),
            (
                "other-stage",
                second,
                first,
                false,
                Present,
                files,
                IncludedTwo,
            ),
        ] {
            let id = format!("standalone-nam-cab-{id}-800x600");
            let app = by_id(&id)
                .unwrap_or_else(|| panic!("missing scene {id}"))
                .app();
            let cab = &app.ir_cabinet_control;
            assert_eq!(app.active_tab, Tab::Nam, "{id}");
            assert_eq!(cab_stage(&app.stages), Some(cab_at), "{id}");
            assert_eq!(
                app.nam_browser.focused_stage(&app.stages),
                Some(selected),
                "{id}"
            );
            assert_eq!(
                (
                    cab.is_bypassed(),
                    cab.ir_status(),
                    cab.available_irs().len()
                ),
                (bypassed, ir, irs),
                "{id}"
            );
            let Some(StageConfig::Nam(cfg)) = app.stages.get(cab_at) else {
                panic!("{id}: the cab's stage is a NAM stage");
            };
            let info =
                registry::info(cfg.model_name.as_deref().expect("a model")).expect("fixture");
            assert_eq!(
                cab_claim(info.includes_cab, info.cab_from_name, bypassed, ir),
                Some(claim),
                "{id}"
            );
        }
        // The ZH scene is the bypassed one's messages (its `app()` would switch the language).
        let zh = by_id("standalone-nam-cab-bypassed-zh-800x600").expect("scene");
        assert_eq!(zh.language, Language::ZhCn);
    }

    #[test]
    fn the_wrap_scene_has_40_stages_with_a_missing_model() {
        let chain = long_chain();
        assert_eq!(chain.len(), 40);
        let _ = install_nam_models();
        assert!(registry::get(SCENE_MISSING_NAM_MODEL).is_none());
        // Amp stages first, so the chain is in a state the app itself would build.
        let first_effect = chain
            .iter()
            .position(|s| s.category() == crate::stages::StageCategory::Effect)
            .expect("an effect");
        assert!(
            chain[first_effect..]
                .iter()
                .all(|s| s.category() == crate::stages::StageCategory::Effect)
        );
    }

    #[test]
    fn status_scenes_show_the_kind_they_name() {
        use crate::components::status_slot::Shown;
        for (id, want) in [
            ("standalone-status-hint-rail-800x600", None),
            (
                "standalone-status-info-rail-800x600",
                Some(StatusKind::Info),
            ),
            (
                "standalone-status-saved-rail-800x600",
                Some(StatusKind::Success),
            ),
            (
                "standalone-status-recorded-rail-800x600",
                Some(StatusKind::Success),
            ),
            (
                "standalone-status-clip-rail-800x600",
                Some(StatusKind::Warning),
            ),
            (
                "standalone-status-error-rail-800x600",
                Some(StatusKind::Error),
            ),
            ("plugin-status-error-rail-900x700", Some(StatusKind::Error)),
            (
                "standalone-status-imported-rail-800x600",
                Some(StatusKind::Info),
            ),
        ] {
            let app = by_id(id).unwrap_or_else(|| panic!("missing {id}")).app();
            let shown = app.status.shown(crate::components::status_slot::BarState {
                tab: Tab::Amp,
                ..Default::default()
            });
            let kind = match shown {
                Some(Shown::Line { kind, .. }) => Some(kind),
                Some(Shown::Hint(_)) => None,
                None => panic!("{id}: nothing shown"),
            };
            assert_eq!(kind, want, "{id}");
        }
    }

    #[test]
    fn bar_scenes_put_the_bar_in_the_state_they_name() {
        use crate::components::preset_bar::Prompt;
        let app = |id: &str| by_id(id).unwrap_or_else(|| panic!("missing {id}")).app();
        let bar = |id: &str| app(id).preset_handler;
        assert_eq!(
            bar("standalone-bar-first-rail-800x600").selected_preset_name(),
            Some("Scene Clean")
        );
        assert_eq!(
            bar("standalone-bar-empty-rail-800x600").selected_preset_name(),
            None
        );
        assert!(bar("standalone-bar-save-rail-800x600").is_save_input_visible());
        assert_eq!(
            bar("standalone-bar-overwrite-rail-800x600").prompt(),
            Some(&Prompt::Overwrite("Scene Lead".into()))
        );
        assert_eq!(
            bar("standalone-bar-overwrite-long-rail-800x600").prompt(),
            Some(&Prompt::Overwrite(SCENE_LONG_NAME.into()))
        );
        assert_eq!(
            bar("standalone-bar-delete-rail-800x600").prompt(),
            Some(&Prompt::Delete(SCENE_PRESET.into()))
        );
        let elapsed = |id: &str| app(id).recording.map(|r| r.elapsed().as_secs());
        assert_eq!(elapsed("standalone-bar-recording-rail-800x600"), Some(42));
        assert_eq!(
            elapsed("standalone-bar-recording-hour-rail-800x600"),
            Some(3723)
        );
        let edited = |id: &str| bar(id).shows_edited();
        assert!(!edited("standalone-bar-rest-rail-800x600"));
        assert!(
            edited("standalone-amp-rail-800x600"),
            "it bypasses two stages"
        );
        assert!(edited("standalone-bar-edited-rail-800x600"));
        assert!(edited("standalone-bar-edited-800x600"));
        let locked = bar("standalone-bar-edited-locked-rail-800x600");
        assert!(locked.shows_edited() && locked.prompt().is_some());
        let looks = |id: &str| bar(id).share_looks();
        assert!(looks("standalone-bar-busy-rail-800x600").busy);
        assert!(looks("standalone-bar-gone-rail-800x600").gone);
    }

    /// PS-4c: the shared scenes are in the state they name, their looks computed by the store
    /// (no scene forces one), with the status line each state reports.
    #[test]
    fn shared_bar_scenes_take_their_looks_from_the_store() {
        use crate::components::status_slot::{BarState, Shown};
        let app = |id: &str| by_id(id).unwrap_or_else(|| panic!("missing {id}")).app();
        let line = |app: &SharedApp<SceneBackend>| match app.status.shown(BarState::default()) {
            Some(Shown::Line { kind, text, .. }) => Some((kind, text.to_owned())),
            _ => None,
        };

        let user = app("standalone-bar-shared-user-rail-800x600");
        let h = &user.preset_handler;
        assert_eq!(h.share_looks(), ShareLooks::default());
        assert!(!h.shows_edited());
        let crunch = Some(PresetRef::user(SCENE_PRESET));
        assert_eq!(
            h.neighbours(),
            (crunch, None),
            "one A-Z list, Scene Lead last"
        );

        let gone = app("standalone-bar-shared-gone-rail-800x600");
        assert!(gone.preset_handler.share_looks().gone);
        assert_eq!(
            gone.preset_handler.selected_preset_name(),
            Some(SCENE_PRESET)
        );
        assert_eq!(
            line(&gone),
            Some((
                StatusKind::Warning,
                format!("'{SCENE_PRESET}' was deleted in another window. It is still loaded.")
            ))
        );

        let saving = app("standalone-bar-shared-busy-rail-800x600");
        assert!(saving.preset_handler.share_looks().busy && saving.is_edited());
        assert_eq!(
            line(&saving),
            Some((StatusKind::Info, "Saving...".to_owned()))
        );
    }

    /// ZH scenes are drawn by hand with system fonts; none is hashed, and building one here
    /// would switch the process-wide language under the other tests.
    #[test]
    fn zh_scenes_are_chinese_and_kept_out_of_the_hashed_set() {
        let hashed: Vec<&str> = all().iter().map(|s| s.id).collect();
        for s in zh_cn() {
            assert_eq!(s.language, Language::ZhCn, "{}", s.id);
            assert!(!hashed.contains(&s.id), "{}", s.id);
        }
        assert!(all().iter().all(|s| s.language == Language::English));
    }

    #[test]
    fn gate_scenes_show_the_dot_they_name_and_others_none() {
        use crate::components::status_slot::{BarState, Shown};
        use crate::components::widgets::gate_dot::DotState;
        for (id, want, hint) in [
            (
                "standalone-gate-rest-rail-800x600",
                Some(DotState::Closed),
                None,
            ),
            (
                "standalone-gate-open-rail-800x600",
                Some(DotState::Open),
                Some("Gate open: the signal is above the threshold."),
            ),
            ("standalone-gate-open-800x600", Some(DotState::Open), None),
            (
                "standalone-gate-closing-rail-800x600",
                Some(DotState::Closing),
                None,
            ),
            (
                "standalone-gate-collapsed-rail-800x600",
                Some(DotState::Open),
                None,
            ),
            ("standalone-gate-bypassed-rail-800x600", None, None),
            (
                "plugin-gate-nodata-rail-900x700",
                Some(DotState::NoData),
                Some("No audio is reaching the gate."),
            ),
            ("plugin-gate-open-rail-900x700", Some(DotState::Open), None),
            // D-4: no readings set, no dot.
            ("standalone-amp-800x600", None, None),
            ("plugin-amp-900x700", None, None),
        ] {
            let app = by_id(id)
                .unwrap_or_else(|| panic!("missing scene {id}"))
                .app();
            assert_eq!(app.gate_dot(0), want, "{id}");
            let shown = match app.status.shown(BarState {
                tab: app.active_tab,
                ..BarState::default()
            }) {
                Some(Shown::Hint(text)) => Some(text),
                _ => None,
            };
            assert_eq!(shown, hint, "{id}");
        }
        let collapsed = by_id("standalone-gate-collapsed-rail-800x600").expect("scene");
        assert!(collapsed.app().collapsed_stages[0]);
    }

    /// RL-3e: the tab scenes are in the state they name.
    #[test]
    fn tab_scenes_put_the_app_in_the_state_they_name() {
        use crate::components::input_filter_control;
        let app = |id: &str| by_id(id).unwrap_or_else(|| panic!("missing {id}")).app();

        assert_eq!(
            app("standalone-first-launch-rail-800x600").active_tab,
            Tab::Nam
        );
        for id in [
            "standalone-input-off-rail-800x600",
            "plugin-input-off-rail-900x700",
        ] {
            let off = app(id);
            assert_eq!(off.active_tab, Tab::Io, "{id}");
            assert!(off.pitch_shift_control.is_off(), "{id}");
            assert!(
                input_filter_control::is_off(&off.input_filter_config),
                "{id}"
            );
        }
        for id in [
            "standalone-input-shifted-rail-800x600",
            "plugin-input-shifted-rail-900x700",
        ] {
            let shifted = app(id);
            assert_eq!(shifted.pitch_shift_control.get_semitones(), -2, "{id}");
            assert!(!input_filter_control::is_off(&shifted.input_filter_config));
        }
        let empty = app("standalone-effects-empty-rail-800x600");
        assert_eq!(empty.active_tab, Tab::Effects);
        assert!(
            !empty
                .stages
                .iter()
                .any(|s| s.category() == crate::stages::StageCategory::Effect)
        );
        assert_eq!(
            app("standalone-amp-full-rail-800x600").stages.len(),
            rustortion_core::amp::chain::DEFAULT_CHAIN_CAPACITY
        );
    }

    fn rgb(color: iced::Color) -> [u8; 3] {
        let [r, g, b, _] = color.into_rgba8();
        [r, g, b]
    }

    fn pixel(r: &render::Rendered, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * r.width + x) * 4) as usize;
        [r.rgba[i], r.rgba[i + 1], r.rgba[i + 2]]
    }

    /// The longest run of `color` down the rail's column (the rail is the column's first 3 px).
    fn rail_run(scene_id: &str, color: fn(&crate::theme::Palette) -> iced::Color) -> u32 {
        let scene = by_id(scene_id).expect("scene");
        let want = rgb(color(scene.theme.palette()));
        let r = render::render(&scene).expect("render");
        let x = crate::theme::GUTTER as u32 + 1;
        let (mut best, mut run) = (0, 0);
        for y in 0..r.height {
            run = if pixel(&r, x, y) == want { run + 1 } else { 0 };
            best = best.max(run);
        }
        best
    }

    #[test]
    fn an_input_unit_out_of_the_path_has_a_grey_rail() {
        // IN-3 / IN-4: Off and both filters off draw grey rails and no accent; shifting
        // lights both (Highpass is still on). A unit is at least band, gap and row tall.
        let unit = (crate::theme::HEADER_HEIGHT + crate::theme::SPACE_XS) as u32;
        for host in [
            "standalone-input-{}-rail-800x600",
            "plugin-input-{}-rail-900x700",
        ] {
            let off = host.replace("{}", "off");
            assert_eq!(rail_run(&off, |p| p.accent), 0, "{off}: accent rail");
            assert!(rail_run(&off, |p| p.raised) > unit, "{off}: grey rail");
            let shifted = host.replace("{}", "shifted");
            assert!(rail_run(&shifted, |p| p.accent) > unit, "{shifted}");
        }
    }

    /// The box of `field`-coloured pixels that starts on the column's left edge: x, width,
    /// height. Only the add control's field starts there (stage fields start at 174).
    fn add_control_box(scene_id: &str) -> (u32, u32, u32) {
        let scene = by_id(scene_id).expect("scene");
        let field = rgb(scene.theme.palette().field);
        let r = render::render(&scene).expect("render");
        let left = crate::theme::GUTTER as u32;
        let rows: Vec<u32> = (0..r.height)
            .filter(|&y| (left..left + 4).any(|x| pixel(&r, x, y) == field))
            .collect();
        let (top, bottom) = (rows[0], rows[rows.len() - 1]);
        let xs: Vec<u32> = (top..=bottom)
            .flat_map(|y| (0..r.width / 2).map(move |x| (x, y)))
            .filter(|&(x, y)| pixel(&r, x, y) == field)
            .map(|(x, _)| x)
            .collect();
        let (x0, x1) = (xs.iter().min().copied(), xs.iter().max().copied());
        let (x0, x1) = (x0.expect("field"), x1.expect("field"));
        (x0, x1 + 1 - x0, bottom + 1 - top)
    }

    #[test]
    fn the_locked_add_control_is_the_live_one_s_box() {
        // AM-3: 164 px on the column edge, 22 px tall; AM-4 / F-5: the look-alike swaps in
        // without a pixel jump.
        let live = add_control_box("standalone-amp-rail-800x600");
        assert_eq!(live, (20, 164, 22));
        assert_eq!(add_control_box("standalone-amp-full-rail-800x600"), live);
    }

    fn nam_tab(app: &mut SharedApp<SceneBackend>, msg: NamTabMessage) {
        let _ = app.update(Message::Nam(msg));
    }

    /// LS-2 through `update`: each mode keeps its own filter and folders; only the switch and
    /// `+ NAM` move the mode, and neither is an undo step.
    /// LS-4: the cabinet's IR reaches the IRs list through the app's view context.
    #[test]
    fn the_apps_selected_ir_marks_its_row_in_the_irs_list() {
        let app = by_id("standalone-nam-irs-rail-800x600")
            .expect("scene")
            .app();
        assert_eq!(app.nam_browser.mode(), ListMode::Irs);
        let ctx = app.nam_view_context();
        // The scene picks `Jesterdyne/Engl/sm57-right-01.wav`; its row drops the `.wav`.
        assert_eq!(app.nam_browser.marked_ir_rows(&ctx), ["sm57-right-01"]);
    }

    /// N-1: each host's IR folder reaches the IRs footer; the Models footer keeps its own.
    #[test]
    fn the_irs_footer_shows_the_backends_ir_folder() {
        let app = by_id("standalone-nam-irs-rail-800x600")
            .expect("scene")
            .app();
        let spec = app.nam_browser.footer_spec(&app.nam_view_context(), 0);
        // Up to the count's word, which is in whatever language another test left set.
        let summary = format!("{} · 6 ", backend::SCENE_STANDALONE_IR_DIR);
        assert_eq!(summary, "/home/player/rustortion/impulse_responses · 6 ");
        assert!(spec.summary.starts_with(&summary), "{}", spec.summary);
        assert!(matches!(spec.open, Some(NamTabMessage::OpenIrFolder)));
        assert!(matches!(spec.rescan, NamTabMessage::RescanIrs));

        // Absolute, as the standalone hands its models folder over since NAM-EMPTY-a.
        let app = by_id("standalone-nam-800x600").expect("scene").app();
        let spec = app.nam_browser.footer_spec(&app.nam_view_context(), 13);
        assert!(
            spec.summary
                .starts_with("/home/player/rustortion/nam · 13 "),
            "{}",
            spec.summary
        );
        assert!(matches!(spec.open, Some(NamTabMessage::OpenFolder)));
        assert!(matches!(spec.rescan, NamTabMessage::Rescan));
    }

    #[test]
    fn the_list_mode_moves_only_by_the_switch_and_plus_nam() {
        let mut app = by_id("standalone-nam-800x600").expect("scene").app();
        assert_eq!(app.nam_browser.mode(), ListMode::Models);
        let steps = app.history.len();
        nam_tab(&mut app, NamTabMessage::FilterChanged("plexi".into()));
        nam_tab(&mut app, NamTabMessage::FolderToggled("Scene Amps".into()));

        nam_tab(&mut app, NamTabMessage::ListModeChosen(ListMode::Irs));
        assert_eq!(app.nam_browser.mode(), ListMode::Irs);
        assert_eq!(app.nam_browser.filter(), "");
        assert!(!app.nam_browser.folder_open("Scene Amps"));
        nam_tab(&mut app, NamTabMessage::FilterChanged("v30".into()));
        nam_tab(&mut app, NamTabMessage::FolderToggled("Jesterdyne".into()));
        assert_eq!(app.history.len(), steps, "browsing is not an edit");

        let _ = app.update(Message::IrSelected(backend::SCENE_IRS[1].to_owned()));
        nam_tab(
            &mut app,
            NamTabMessage::ModelClicked(SCENE_RATE_MODEL.into()),
        );
        nam_tab(&mut app, NamTabMessage::StageFocused(SCENE_NAM_INDEX));
        assert_eq!(app.nam_browser.mode(), ListMode::Irs, "picks keep the mode");
        assert_eq!(
            app.ir_cabinet_control.get_selected_ir().as_deref(),
            Some(backend::SCENE_IRS[1])
        );

        nam_tab(&mut app, NamTabMessage::ListModeChosen(ListMode::Models));
        assert_eq!(app.nam_browser.filter(), "plexi");
        assert!(app.nam_browser.folder_open("Scene Amps"));
        assert!(!app.nam_browser.folder_open("Jesterdyne"));
        nam_tab(&mut app, NamTabMessage::ListModeChosen(ListMode::Irs));
        assert_eq!(app.nam_browser.filter(), "v30");
        assert!(app.nam_browser.folder_open("Jesterdyne"));

        nam_tab(&mut app, NamTabMessage::AddStage);
        assert_eq!(
            app.nam_browser.mode(),
            ListMode::Models,
            "+ NAM wants a model"
        );
        assert_eq!(app.nam_browser.filter(), "plexi");
    }

    /// LS-1: the toolbar shares the stage pane's switcher row (126–150 at 800), and the switch
    /// ends on the list's right edge (353) with its open part raised.
    #[test]
    fn the_mode_switch_sits_on_the_toolbar_row_at_the_list_edge() {
        let scene = by_id("standalone-nam-irs-rail-800x600").expect("scene");
        let r = render::render(&scene).expect("render");
        let p = scene.theme.palette();
        let raised = rgb(p.raised);
        let field = rgb(p.field);
        // The IRs part is open: raised pixels in the list half, in the toolbar row only.
        let hits: Vec<(u32, u32)> = (100..200)
            .flat_map(|y| (200..360).map(move |x| (x, y)))
            .filter(|&(x, y)| pixel(&r, x, y) == raised)
            .collect();
        let xs = hits.iter().map(|h| h.0);
        let ys = hits.iter().map(|h| h.1);
        let (x1, y0, y1) = (xs.max(), ys.clone().min(), ys.max());
        assert_eq!(x1, Some(352), "the open part ends on the list edge");
        assert_eq!(
            (y0, y1),
            (Some(127), Some(148)),
            "22 px, centred on 126–150"
        );
        // The Models part starts at 254 on the field colour, 6 px past the filter field (248).
        assert_eq!(pixel(&r, 255, 138), field, "the closed part is the field");
        assert_eq!(
            pixel(&r, 251, 138),
            rgb(p.window),
            "the gap before the switch"
        );
        assert_eq!(pixel(&r, 246, 138), field, "the filter field");
    }

    #[test]
    fn fixture_models_load_and_include_the_chain_model() {
        assert_eq!(install_nam_models(), Ok(SCENE_NAM_MODEL_COUNT));
        assert!(registry::get(SCENE_NAM_MODEL).is_some());
        assert!(registry::get("Scene Amps/Lead 5150 Full Rig").is_some());
    }
}
