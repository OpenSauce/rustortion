use std::borrow::Cow;

use crate::backend::Trim;
use crate::components::status_slot::HintKey;
use crate::i18n::Language;
use crate::stages::{StageConfig, StageType};
use crate::tabs::Tab;
use crate::theme::ColorTheme;
use crate::zoom::UiZoom;
use rustortion_core::preset::InputFilterConfig;

pub mod hotkey;
pub mod midi;
pub mod nam;
pub mod preset;
pub mod settings;
pub mod tuner;

pub use hotkey::*;
pub use midi::*;
pub use nam::*;
pub use preset::*;
pub use settings::*;
pub use tuner::*;

pub use crate::stages::{
    CompressorMessage, LevelMessage, MultibandSaturatorMessage, NoiseGateMessage, PowerAmpMessage,
    PreampMessage, StageMessage, ToneStackMessage,
};

#[derive(Debug, Clone)]
pub enum Message {
    // Tab navigation
    TabSelected(Tab),
    /// A chain word: open the stage's tab and bring its header to the top of the list (SG-17).
    OpenStage(usize),

    // App-level messages
    /// Add a stage of this type at the end of its tab's stages (AM-3).
    AddStage(StageType),
    RemoveStage(usize),
    MoveStageUp(usize),
    MoveStageDown(usize),
    ToggleStageCollapse(usize),
    ToggleAllStagesCollapse,
    ToggleStageBypass(usize),
    RebuildTick,
    SetStages(Vec<StageConfig>),

    // Input filter messages
    InputFilterHighpassToggle(bool),
    InputFilterHighpassCutoff(f32),
    InputFilterLowpassToggle(bool),
    InputFilterLowpassCutoff(f32),
    SetInputFilters(InputFilterConfig),

    // Preset settings
    Preset(PresetMessage),

    // Recording messages
    StartRecording,
    StopRecording,

    // Settings messages
    Settings(SettingsMessage),

    /// The palette both shells draw with; `SharedApp` applies it at once.
    ThemeChanged(ColorTheme),
    /// The plugin sheet's Language pick: applied at once and saved per user.
    LanguageChanged(Language),
    /// The Zoom row's pick (ZM-1); `SharedApp` stores it, the shell fits it to its window.
    ZoomChanged(UiZoom),
    /// The window opened or was resized: `size` in layout px, converted by iced at `zoom`.
    /// `SharedApp` leaves it to the shell.
    WindowResized {
        id: iced::window::Id,
        size: iced::Size,
        zoom: UiZoom,
        opened: bool,
    },
    /// The plugin's ⚙ settings sheet.
    OpenSettingsSheet,
    CloseSettingsSheet,

    // IR Cabinet messages
    IrSelected(String),
    IrBypassed(bool),
    IrGainChanged(f32),

    // Pitch shift messages
    PitchShiftChanged(i32),

    // Oversampling messages
    OversamplingChanged(u32),

    // Stage-specific messages
    Stage(usize, StageMessage),

    // NAM tab messages
    Nam(NamTabMessage),

    // Tuner messages
    Tuner(TunerMessage),

    // MIDI messages
    Midi(MidiMessage),

    // Hotkey messages
    Hotkey(HotkeyMessage),
    KeyPressed(iced::keyboard::Key, iced::keyboard::Modifiers),

    // Peak meter messages
    PeakMeterUpdate,
    /// The IN and OUT level blocks in row 2 (RL-3 SG-5, SG-6).
    Levels(LevelsMessage),
    /// The stage-meter poll's tick (NG-4), at the time it fired.
    StageMeterPoll(iced::time::Instant),

    /// The status and hint slot in the tab row.
    Status(StatusMessage),

    /// Take the last step back, or do the last undone step again (RL-3 §UN).
    Undo,
    Redo,
}

/// Messages to the status slot (RL-3 §SS); lines are shown with `StatusSlot::report`.
#[derive(Debug, Clone)]
pub enum StatusMessage {
    /// The 1 s timer that ends timed lines.
    Tick(iced::time::Instant),
    /// × or Esc on a warning or error.
    Dismiss,
    /// The pointer entered the control `key`, whose hint is `text`.
    Hint {
        key: HintKey,
        text: Cow<'static, str>,
    },
    /// The pointer left the control `key`.
    HintEnd(HintKey),
}

/// A level block's trim and clip mark; `Trim` names the block (IN or OUT).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LevelsMessage {
    /// The trim slider moved under a drag (or a key step) to this many dB.
    TrimDragged(Trim, f32),
    /// Ctrl/Cmd-click on the trim slider: back to 0 dB, no gesture (SG-6).
    TrimReset(Trim),
    /// The drag on the trim slider was released.
    TrimReleased(Trim),
    /// The pointer left the trim slider.
    TrimLeft(Trim),
    /// The latched clip mark was clicked (SG-5).
    ClearClip(Trim),
}

impl From<LevelsMessage> for Message {
    fn from(msg: LevelsMessage) -> Self {
        Self::Levels(msg)
    }
}

impl From<StatusMessage> for Message {
    fn from(msg: StatusMessage) -> Self {
        Self::Status(msg)
    }
}

impl From<PresetMessage> for Message {
    fn from(msg: PresetMessage) -> Self {
        Self::Preset(msg)
    }
}

impl From<HotkeyMessage> for Message {
    fn from(msg: HotkeyMessage) -> Self {
        Self::Hotkey(msg)
    }
}

impl From<MidiMessage> for Message {
    fn from(msg: MidiMessage) -> Self {
        Self::Midi(msg)
    }
}

impl From<SettingsMessage> for Message {
    fn from(msg: SettingsMessage) -> Self {
        Self::Settings(msg)
    }
}

impl From<TunerMessage> for Message {
    fn from(msg: TunerMessage) -> Self {
        Self::Tuner(msg)
    }
}
