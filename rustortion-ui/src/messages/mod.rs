use std::borrow::Cow;

use crate::components::status_slot::HintKey;
use crate::stages::{StageConfig, StageType};
use crate::tabs::Tab;
use crate::theme::ColorTheme;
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
