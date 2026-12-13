use serde::{Deserialize, Serialize};
use std::fmt::Display;
use std::sync::atomic::{AtomicU8, Ordering};

static CURRENT_LANGUAGE: AtomicU8 = AtomicU8::new(0); // 0 = English, 1 = ZhCn

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Language {
    #[default]
    #[serde(alias = "en")]
    English,
    #[serde(rename = "zh-CN", alias = "Chinese")]
    ZhCn,
}

impl Language {
    const fn to_u8(self) -> u8 {
        match self {
            Self::English => 0,
            Self::ZhCn => 1,
        }
    }

    const fn from_u8(val: u8) -> Self {
        match val {
            1 => Self::ZhCn,
            _ => Self::English,
        }
    }
}

impl Display for Language {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::English => write!(f, "English"),
            Self::ZhCn => write!(f, "中文（简体）"),
        }
    }
}

pub const LANGUAGES: &[Language] = &[Language::English, Language::ZhCn];

/// Set the current language globally
pub fn set_language(lang: Language) {
    CURRENT_LANGUAGE.store(lang.to_u8(), Ordering::SeqCst);
}

/// Get the current language
pub fn get_language() -> Language {
    Language::from_u8(CURRENT_LANGUAGE.load(Ordering::SeqCst))
}

/// Get the current translations based on the global language setting
#[inline]
pub fn translations() -> &'static Translations {
    Translations::for_language(get_language())
}

/// `template` with each `{}` replaced by the next of `args`, in order; extra `{}` stay.
pub fn fill(template: &str, args: &[&str]) -> String {
    let mut out =
        String::with_capacity(template.len() + args.iter().map(|a| a.len()).sum::<usize>());
    let mut rest = template;
    for arg in args {
        let Some(at) = rest.find("{}") else { break };
        out.push_str(&rest[..at]);
        out.push_str(arg);
        rest = &rest[at + 2..];
    }
    out.push_str(rest);
    out
}

/// Macro to access translations without importing
/// Usage: `tr!().field_name` or `tr!(field_name)`
#[macro_export]
macro_rules! tr {
    () => {
        $crate::i18n::translations()
    };
    ($field:ident) => {
        $crate::i18n::translations().$field
    };
}

/// All translatable strings in the application
#[derive(Debug, Clone)]
pub struct Translations {
    // Top bar buttons
    pub midi: &'static str,
    pub tuner: &'static str,
    pub settings: &'static str,

    // Audio Settings dialog
    pub audio_settings: &'static str,
    pub input_port: &'static str,
    pub output_left_port: &'static str,
    pub output_right_port: &'static str,
    pub buffer_size_requested: &'static str,
    pub sample_rate_requested: &'static str,
    pub oversampling_factor: &'static str,
    pub actual_latency: &'static str,
    pub changes_require_restart: &'static str,
    pub jack_server_status: &'static str,
    pub sample_rate: &'static str,
    pub buffer_size: &'static str,
    pub jack_different_settings: &'static str,
    pub refresh_ports: &'static str,
    pub nam_models_dir: &'static str,
    pub nam_rescan_models: &'static str,
    pub nam_open_folder: &'static str,
    pub nam_gear: &'static str,
    pub nam_tone_type: &'static str,
    pub nam_modeled_by: &'static str,
    pub nam_loudness: &'static str,
    pub nam_enable_ir: &'static str,
    pub nam_bypass_ir: &'static str,
    pub cancel: &'static str,
    pub apply: &'static str,
    pub language: &'static str,
    /// The Settings sheet's last section head (RL-2 §L).
    pub general_section: &'static str,
    /// Theme picker label and the two theme names (P-1: proper names in every language).
    pub theme: &'static str,
    pub theme_tokyo_night: &'static str,
    pub theme_rail: &'static str,
    pub theme_sauce_dark: &'static str,
    pub theme_sauce_light: &'static str,

    // Tuner dialog
    pub tuner_title: &'static str,
    pub in_tune: &'static str,
    pub adjust: &'static str,
    pub play_a_note: &'static str,
    pub close: &'static str,
    pub flat: &'static str,
    pub sharp: &'static str,

    // MIDI dialog
    pub midi_settings: &'static str,
    pub controller: &'static str,
    pub connected: &'static str,
    pub not_connected: &'static str,
    pub device: &'static str,
    pub select_midi_controller: &'static str,
    pub disconnect: &'static str,
    pub input_mappings: &'static str,
    pub add_mapping: &'static str,
    pub press_midi_device: &'static str,
    pub captured: &'static str,
    pub assign_to: &'static str,
    pub select_preset: &'static str,
    pub confirm_mapping: &'static str,
    pub no_mappings_configured: &'static str,
    pub debug_log: &'static str,
    pub no_midi_messages: &'static str,
    pub refresh_controllers: &'static str,

    // Control bar
    pub add_stage: &'static str,
    pub collapse_all: &'static str,
    pub expand_all: &'static str,
    pub stop_recording: &'static str,
    pub start_recording: &'static str,
    pub recording: &'static str,

    // IR Cabinet control
    pub cabinet_ir: &'static str,
    pub ir: &'static str,
    pub bypassed: &'static str,
    pub gain: &'static str,
    pub active: &'static str,
    pub no_ir_loaded: &'static str,

    // Preset bar
    pub preset: &'static str,
    pub overwrite_preset: &'static str,
    pub yes: &'static str,
    pub no: &'static str,
    pub preset_name_placeholder: &'static str,
    pub save: &'static str,
    pub save_as: &'static str,
    pub update: &'static str,
    pub delete: &'static str,

    // Stage names
    pub stage_filter: &'static str,
    pub stage_preamp: &'static str,
    pub stage_compressor: &'static str,
    pub stage_tone_stack: &'static str,
    pub stage_power_amp: &'static str,
    pub stage_level: &'static str,
    pub stage_noise_gate: &'static str,
    pub stage_multiband_saturator: &'static str,
    pub stage_delay: &'static str,
    pub stage_reverb: &'static str,
    pub stage_eq: &'static str,
    pub stage_tremolo: &'static str,
    pub stage_nam: &'static str,
    pub nam_native_rate: &'static str,
    pub nam_rate_mismatch_title: &'static str,
    pub nam_rate_mismatch_short: &'static str,
    pub nam_rate_mismatch_explain: &'static str,
    pub nam_rate_mismatch_tooltip: &'static str,
    pub nam_rate_model: &'static str,
    pub nam_rate_engine: &'static str,
    pub nam_rate_fix_os: &'static str,
    pub nam_rate_fix_rate: &'static str,
    pub nam_rate_fix_both: &'static str,
    pub nam_rate_fix_host_rate: &'static str,
    pub nam_rate_fix_host_both: &'static str,
    pub open_settings: &'static str,
    pub nam_model_not_found: &'static str,
    pub nam_model_not_in_folder: &'static str,
    pub nam_input_gain: &'static str,
    pub nam_output_gain: &'static str,
    pub nam_mix: &'static str,
    pub nam_normalize: &'static str,
    pub nam_normalize_unavailable: &'static str,
    pub nam_filter_placeholder: &'static str,
    pub nam_no_model_loaded: &'static str,
    pub nam_click_to_load: &'static str,
    pub nam_chain_full: &'static str,
    // NAM-EMPTY: the how-to block in the empty list's place, and the stage line beside it.
    pub nam_empty_head: &'static str,
    pub nam_empty_step_get: &'static str,
    pub nam_empty_step_put: &'static str,
    pub nam_empty_step_scan: &'static str,
    pub nam_add_models_first: &'static str,
    pub nam_add_models_first_irs: &'static str,
    pub nam_not_scanned: &'static str,
    pub nam_models_count: &'static str,
    pub nam_open: &'static str,
    pub stage_bypass: &'static str,
    pub stage_bypass_tooltip: &'static str,

    // Stage parameters
    pub clipper: &'static str,
    pub bias: &'static str,
    pub threshold: &'static str,
    pub ratio: &'static str,
    pub range: &'static str,
    pub gate_mute: &'static str,
    pub gate_key_from_input: &'static str,
    pub hint_gate_open: &'static str,
    pub hint_gate_closing: &'static str,
    pub hint_gate_closed: &'static str,
    pub hint_gate_no_data: &'static str,
    pub attack: &'static str,
    pub release: &'static str,
    pub makeup: &'static str,
    pub model: &'static str,
    pub bass: &'static str,
    pub mid: &'static str,
    pub treble: &'static str,
    pub presence: &'static str,
    pub type_label: &'static str,
    pub drive: &'static str,
    pub sag: &'static str,
    pub sag_release: &'static str,
    pub cutoff: &'static str,
    pub hold: &'static str,
    pub low_band: &'static str,
    pub mid_band: &'static str,
    pub high_band: &'static str,
    pub low_freq: &'static str,
    pub high_freq: &'static str,
    pub level: &'static str,
    pub crossover: &'static str,
    pub delay_time: &'static str,
    pub feedback: &'static str,
    pub dry_wet: &'static str,
    pub room_size: &'static str,
    pub damping: &'static str,
    pub rate: &'static str,
    pub depth: &'static str,
    pub shape: &'static str,

    // Filter types
    pub filter_highpass: &'static str,
    pub filter_lowpass: &'static str,

    // Clipper types
    pub clipper_soft: &'static str,
    pub clipper_medium: &'static str,
    pub clipper_hard: &'static str,
    pub clipper_asymmetric: &'static str,
    pub clipper_class_a: &'static str,
    pub clipper_triode: &'static str,

    // Power amp types
    pub poweramp_class_a: &'static str,
    pub poweramp_class_ab: &'static str,
    pub poweramp_class_b: &'static str,

    // Tone stack models
    pub tonestack_modern: &'static str,
    pub tonestack_british: &'static str,
    pub tonestack_american: &'static str,
    pub tonestack_flat: &'static str,

    // Pitch shift control
    pub pitch_shift: &'static str,
    pub semitones: &'static str,
    pub pitch_bypass: &'static str,

    // Misc UI labels
    pub output: &'static str,
    pub samples: &'static str,
    pub requested: &'static str,
    pub hz: &'static str,
    pub db: &'static str,
    pub ms: &'static str,

    // Hotkey dialog
    pub hotkey_settings: &'static str,
    pub hotkeys: &'static str,
    pub press_any_key: &'static str,

    // Tabs
    pub tab_amp: &'static str,
    pub tab_nam: &'static str,
    pub tab_effects: &'static str,
    pub tab_cabinet: &'static str,
    pub tab_io: &'static str,

    // Input filters
    pub input_filters: &'static str,
    pub highpass: &'static str,
    pub lowpass: &'static str,

    // Tab content (RL-3e): the INPUT units, the add control, an empty tab
    pub pitch_semitones: &'static str,
    pub pitch_off: &'static str,
    pub pitch_latency: &'static str,
    pub add_stage_pick: &'static str,
    pub chain_full: &'static str,
    pub stages_empty: &'static str,

    // Peak meter / status
    pub xruns: &'static str,
    pub cpu: &'static str,

    // Top bar
    pub record_button: &'static str,
    pub stop_button: &'static str,
    pub meter_in: &'static str,
    pub meter_out: &'static str,

    // Tabs (Design A)
    pub tab_output: &'static str,

    // NAM tab: Models / IRs list
    pub list_models: &'static str,
    pub list_irs: &'static str,
    pub ir_filter_placeholder: &'static str,
    pub ir_count: &'static str,
    pub ir_empty_hint: &'static str,
    pub ir_rescan: &'static str,

    // NAM tab: stage card
    pub nam_add_stage: &'static str,
    pub nam_after: &'static str,
    pub nam_before: &'static str,
    pub nam_edge_input: &'static str,
    pub nam_edge_output: &'static str,
    pub nam_edge_cab: &'static str,
    pub nam_goes_after: &'static str,
    pub nam_hint_add: &'static str,
    pub nam_hint_add_first: &'static str,
    pub nam_cab_section: &'static str,
    pub nam_ir_not_found: &'static str,
    pub nam_ir_previous_playing: &'static str,

    // NAM tab: Cabinet IR unit (RL-4 CB) and its claim line (nam-cab-mem CM-7)
    pub ir_choose: &'static str,
    pub cab_line_stage: &'static str,
    pub cab_claim_included: &'static str,
    pub cab_claim_name: &'static str,
    pub cab_claim_no_cab: &'static str,
    pub cab_claim_included_two: &'static str,
    pub cab_claim_name_two: &'static str,
    pub cab_claim_no_cab_none: &'static str,
    pub hint_cab_claim: &'static str,

    // NAM tab: tooltips (TT-1)
    pub nam_input_gain_tip: &'static str,
    pub nam_output_gain_tip: &'static str,
    pub nam_mix_tip: &'static str,
    pub nam_normalize_tip: &'static str,
    pub nam_loudness_tip: &'static str,
    pub nam_native_rate_tip: &'static str,
    pub nam_remove_stage_tip: &'static str,
    pub nam_open_folder_tip: &'static str,
    pub nam_rescan_tip: &'static str,
    pub nam_models_link_tip: &'static str,
    pub ir_open_folder_tip: &'static str,
    pub ir_rescan_tip: &'static str,

    // Settings dialog: Engine and Controls
    pub engine_section: &'static str,
    pub applies_immediately: &'static str,
    pub controls_section: &'static str,
    pub open_hotkeys: &'static str,
    pub open_midi: &'static str,
    pub controls_hint: &'static str,
    pub settings_unapplied: &'static str,
    pub nam_rate_note: &'static str,
    pub nam_rate_bypassed: &'static str,
    pub recordings_dir: &'static str,
    /// The Zoom row (ZM-1) and its note while the window cannot hold the pick (ZM-4).
    pub ui_zoom: &'static str,
    pub zoom_too_small: &'static str,

    // Status slot hints (RL-3 §SS)
    pub hint_slider: &'static str,

    // Level blocks (RL-3 SG-5, SG-6)
    pub hint_trim_in: &'static str,
    pub hint_trim_out: &'static str,
    pub hint_clip_clear: &'static str,
    pub status_in_clipped: &'static str,
    pub status_out_clipped: &'static str,

    // Preset bar and its status lines (RL-3 §TB, §L); `{}` is filled by `i18n::fill`
    pub revert: &'static str,
    pub undo: &'static str,
    pub redo: &'static str,
    pub preset_gone: &'static str,
    pub prev_preset: &'static str,
    pub next_preset: &'static str,
    pub delete_prompt: &'static str,
    pub hint_nothing_to_save: &'static str,
    pub hint_nothing_to_revert: &'static str,
    pub hint_gone_no_delete: &'static str,
    pub status_saved: &'static str,
    pub status_deleted: &'static str,
    pub status_save_failed: &'static str,
    pub status_delete_failed: &'static str,
    pub status_changed_elsewhere: &'static str,
    pub status_name_taken: &'static str,
    pub status_folder_unreadable: &'static str,
    pub status_preset_io_stopped: &'static str,
    pub status_saving: &'static str,
    pub status_deleted_elsewhere: &'static str,
    pub status_gone_from_folder: &'static str,
    pub preset_copy_name: &'static str,
    pub status_read_only: &'static str,
    pub status_imported: &'static str,
    pub status_unreadable: &'static str,
    pub status_seed_failed: &'static str,
    pub status_removed: &'static str,
    pub status_reverted: &'static str,
    pub status_recorded: &'static str,
    pub status_record_failed: &'static str,
    pub status_models_found: &'static str,
    pub status_models_rescan_failed: &'static str,
    pub status_no_models_found: &'static str,
    pub status_irs_found: &'static str,
    pub status_irs_rescan_failed: &'static str,
    pub status_settings_discarded: &'static str,
    pub status_language_not_saved: &'static str,

    // A preset that leaves the IR switch unset (RL-4 PR-3)
    pub status_ir_still_off: &'static str,
    pub action_turn_on: &'static str,

    // Undo / Redo (RL-3 UN-1, UN-6); step names fill the hint and the result
    pub status_edits_kept: &'static str,
    pub status_undid: &'static str,
    pub status_redid: &'static str,
    pub status_hotkey_reserved: &'static str,
    pub hint_undo: &'static str,
    pub hint_redo: &'static str,
    pub step_add: &'static str,
    pub step_remove: &'static str,
    pub step_move: &'static str,
    pub step_on: &'static str,
    pub step_off: &'static str,
    pub step_model: &'static str,
    pub step_cabinet_ir: &'static str,
    pub step_pitch_shift: &'static str,
    pub step_input_filters: &'static str,
    pub step_load: &'static str,

    // Stage parameter label tooltips (TT-2a)
    pub tip_preamp_clipper: &'static str,
    pub tip_preamp_gain: &'static str,
    pub tip_preamp_bias: &'static str,
    pub tip_compressor_threshold: &'static str,
    pub tip_compressor_ratio: &'static str,
    pub tip_compressor_attack: &'static str,
    pub tip_compressor_release: &'static str,
    pub tip_compressor_makeup: &'static str,
    pub tip_tonestack_model: &'static str,
    pub tip_tonestack_bass: &'static str,
    pub tip_tonestack_mid: &'static str,
    pub tip_tonestack_treble: &'static str,
    pub tip_tonestack_presence: &'static str,
    pub tip_poweramp_type: &'static str,
    pub tip_poweramp_drive: &'static str,
    pub tip_poweramp_sag: &'static str,
    pub tip_poweramp_sag_release: &'static str,
    pub tip_level_gain: &'static str,
    pub tip_noise_gate_threshold: &'static str,
    pub tip_noise_gate_range: &'static str,
    pub tip_noise_gate_attack: &'static str,
    pub tip_noise_gate_hold: &'static str,
    pub tip_noise_gate_release: &'static str,
    pub tip_noise_gate_key_from_input: &'static str,
    pub tip_multiband_saturator_low_freq: &'static str,
    pub tip_multiband_saturator_high_freq: &'static str,
    pub tip_multiband_saturator_drive: &'static str,
    pub tip_multiband_saturator_level: &'static str,
    pub tip_delay_time: &'static str,
    pub tip_delay_feedback: &'static str,
    pub tip_delay_mix: &'static str,
    pub tip_reverb_room_size: &'static str,
    pub tip_reverb_damping: &'static str,
    pub tip_reverb_mix: &'static str,
    pub tip_eq_band: &'static str,
    pub tip_tremolo_rate: &'static str,
    pub tip_tremolo_depth: &'static str,
    pub tip_tremolo_shape: &'static str,
}

impl Translations {
    pub fn for_language(lang: Language) -> &'static Self {
        match lang {
            Language::English => &EN,
            Language::ZhCn => &ZH_CN,
        }
    }
}

pub static EN: Translations = Translations {
    // Top bar buttons
    midi: "Midi",
    tuner: "Tuner",
    settings: "Settings",

    // Audio Settings dialog
    audio_settings: "Audio Settings",
    input_port: "Input Port:",
    output_left_port: "Output Left Port:",
    output_right_port: "Output Right Port:",
    buffer_size_requested: "Buffer Size* (requested):",
    sample_rate_requested: "Sample Rate* (requested):",
    oversampling_factor: "Oversampling Factor:",
    actual_latency: "Actual Latency:",
    changes_require_restart: "* Changes require restart",
    jack_server_status: "JACK Server Status",
    sample_rate: "Sample Rate:",
    buffer_size: "Buffer Size:",
    jack_different_settings: "JACK is using different settings than requested. This may be controlled by PipeWire/JACK server configuration.",
    refresh_ports: "Refresh Ports",
    nam_models_dir: "NAM Models Directory",
    nam_rescan_models: "Rescan Models",
    nam_open_folder: "Open Folder",
    nam_gear: "Gear",
    nam_tone_type: "Tone type",
    nam_modeled_by: "By",
    nam_loudness: "Loudness",
    nam_enable_ir: "Enable IR",
    nam_bypass_ir: "Bypass IR",
    cancel: "Cancel",
    apply: "Apply",
    language: "Language:",
    general_section: "General",
    theme: "Theme",
    theme_tokyo_night: "Tokyo Night",
    theme_rail: "Rail",
    theme_sauce_dark: "Sauce Dark",
    theme_sauce_light: "Sauce Light",

    // Tuner dialog
    tuner_title: "Tuner",
    in_tune: "IN TUNE",
    adjust: "ADJUST",
    play_a_note: "PLAY A NOTE",
    close: "Close",
    flat: "FLAT",
    sharp: "SHARP",

    // MIDI dialog
    midi_settings: "MIDI Settings",
    controller: "Controller",
    connected: "Connected",
    not_connected: "Not connected",
    device: "Device:",
    select_midi_controller: "Select a MIDI controller...",
    disconnect: "Disconnect",
    input_mappings: "Input Mappings",
    add_mapping: "Add Mapping",
    press_midi_device: "Press a button or move a control on your MIDI device...",
    captured: "Captured:",
    assign_to: "Assign to:",
    select_preset: "Select a preset...",
    confirm_mapping: "Confirm Mapping",
    no_mappings_configured: "No mappings configured",
    debug_log: "Debug Log",
    no_midi_messages: "No MIDI messages received yet",
    refresh_controllers: "Refresh Controllers",

    // Control bar
    add_stage: "Add Stage",
    collapse_all: "Collapse All",
    expand_all: "Expand All",
    stop_recording: "Stop Recording",
    start_recording: "Start Recording",
    recording: "Recording...",

    // IR Cabinet control
    cabinet_ir: "Cabinet IR",
    ir: "IR:",
    bypassed: "Bypassed",
    gain: "Gain",
    active: "Active:",
    no_ir_loaded: "No IR loaded",

    // Preset bar
    preset: "Preset:",
    overwrite_preset: "Overwrite",
    yes: "Yes",
    no: "No",
    preset_name_placeholder: "Preset name...",
    save: "Save",
    save_as: "Save As...",
    update: "Update",
    delete: "Delete",

    // Stage names
    stage_filter: "Filter",
    stage_preamp: "Preamp",
    stage_compressor: "Compressor",
    stage_tone_stack: "Tone Stack",
    stage_power_amp: "Power Amp",
    stage_level: "Level",
    stage_noise_gate: "Noise Gate",
    stage_multiband_saturator: "Multiband Saturator",
    stage_delay: "Delay",
    stage_reverb: "Reverb",
    stage_eq: "Graphic EQ",
    stage_tremolo: "Tremolo",
    stage_nam: "NAM",
    nam_native_rate: "Native rate",
    nam_rate_mismatch_title: "BYPASSED: sample rate mismatch",
    nam_rate_mismatch_short: "Sample rate mismatch",
    nam_rate_mismatch_explain: "NAM models are not resampled: the dry signal passes through.",
    nam_rate_mismatch_tooltip: "Different rate from the engine: this model would be bypassed",
    nam_rate_model: "Model",
    nam_rate_engine: "Engine",
    nam_rate_fix_os: "To use it: set Oversampling to {}× in Settings.",
    nam_rate_fix_rate: "To use it: set Sample Rate to {} in Settings (needs a restart).",
    nam_rate_fix_both: "To use it: set Sample Rate to {} (needs a restart) and Oversampling to 1× in Settings.",
    nam_rate_fix_host_rate: "To use it: set your host's sample rate to {}.",
    nam_rate_fix_host_both: "To use it: set your host's sample rate to {}, and Oversampling to 1× in Settings.",
    open_settings: "Open Settings",
    nam_model_not_found: "Model not found",
    nam_model_not_in_folder: "{} is not in the models folder.",
    nam_input_gain: "Input",
    nam_output_gain: "Output",
    nam_mix: "Mix",
    nam_normalize: "Normalize",
    nam_normalize_unavailable: "No loudness data in this model",
    nam_filter_placeholder: "Filter models…",
    nam_no_model_loaded: "No model loaded",
    nam_click_to_load: "Click a model on the left to load it.",
    nam_chain_full: "The chain is full. Remove a stage to add NAM.",
    nam_empty_head: "No models yet.",
    nam_empty_step_get: "Get .nam models from TONE3000",
    nam_empty_step_put: "Put the files in your models folder",
    nam_empty_step_scan: "Then scan the folder",
    nam_add_models_first: "Add models to get started: see the list on the left.",
    nam_add_models_first_irs: "Add models to get started: switch the list to Models.",
    nam_not_scanned: "Models are read when the host starts the plugin. Rescan Models reads them now.",
    nam_models_count: "models",
    nam_open: "Open",
    stage_bypass: "Bypass",
    stage_bypass_tooltip: "Toggle stage bypass",

    // Stage parameters
    clipper: "Clipper:",
    bias: "Bias",
    threshold: "Threshold",
    ratio: "Ratio",
    range: "Range",
    gate_mute: "Mute",
    gate_key_from_input: "Key from input",
    hint_gate_open: "Gate open: the signal is above the threshold.",
    hint_gate_closing: "Gate closing: fading out over the Release time.",
    hint_gate_closed: "Gate closed: below the threshold, so turned down.",
    hint_gate_no_data: "No audio is reaching the gate.",
    attack: "Attack",
    release: "Release",
    makeup: "Makeup",
    model: "Model:",
    bass: "Bass",
    mid: "Mid",
    treble: "Treble",
    presence: "Presence",
    type_label: "Type:",
    drive: "Drive",
    sag: "Sag",
    sag_release: "Sag Release",
    cutoff: "Cutoff",
    hold: "Hold",
    low_band: "Low Band",
    mid_band: "Mid Band",
    high_band: "High Band",
    low_freq: "Low Crossover",
    high_freq: "High Crossover",
    level: "Level",
    crossover: "Crossover",
    delay_time: "Delay Time",
    feedback: "Feedback",
    dry_wet: "Dry/Wet",
    room_size: "Room Size",
    damping: "Damping",
    rate: "Rate",
    depth: "Depth",
    shape: "Shape",

    // Filter types
    filter_highpass: "Highpass",
    filter_lowpass: "Lowpass",

    // Clipper types
    clipper_soft: "Soft Clipping",
    clipper_medium: "Medium Clipping",
    clipper_hard: "Hard Clipping",
    clipper_asymmetric: "Asymmetric Clipping",
    clipper_class_a: "Class A Tube Preamp",
    clipper_triode: "12AX7 Triode",

    // Power amp types
    poweramp_class_a: "Class A",
    poweramp_class_ab: "Class AB",
    poweramp_class_b: "Class B",

    // Tone stack models
    tonestack_modern: "Modern",
    tonestack_british: "British",
    tonestack_american: "American",
    tonestack_flat: "Flat",

    // Pitch shift control
    pitch_shift: "Pitch Shift",
    semitones: "st",
    pitch_bypass: "Bypass (no shift)",

    // Misc UI labels
    output: "Output:",
    samples: "samples",
    requested: "requested:",
    hz: "Hz",
    db: "dB",
    ms: "ms",

    // Hotkey dialog
    hotkey_settings: "Hotkey Settings",
    hotkeys: "Hotkeys",
    press_any_key: "Press any key...",

    // Tabs
    tab_amp: "AMP",
    tab_nam: "NAM",
    tab_effects: "EFFECTS",
    tab_cabinet: "CABINET",
    tab_io: "INPUT",

    // Input filters
    input_filters: "Input Filters",
    highpass: "Highpass",
    lowpass: "Lowpass",

    // Tab content (RL-3e)
    pitch_semitones: "Semitones",
    pitch_off: "Off",
    pitch_latency: "Adds {} ms latency",
    add_stage_pick: "+ Add Stage...",
    chain_full: "Chain full",
    stages_empty: "No stages on this tab yet. Add one below.",

    // Peak meter / status
    xruns: "xruns",
    cpu: "CPU",

    // Top bar
    record_button: "Record",
    stop_button: "■ Stop",
    meter_in: "IN",
    meter_out: "OUT",

    // Tabs (Design A)
    tab_output: "OUTPUT",

    // NAM tab: Models / IRs list
    list_models: "Models",
    list_irs: "IRs",
    ir_filter_placeholder: "Filter IRs…",
    ir_count: "IRs",
    ir_empty_hint: "No IRs found.",
    ir_rescan: "Rescan IRs",

    // NAM tab: stage card
    nam_add_stage: "+ NAM",
    nam_after: "After",
    nam_before: "Before",
    nam_edge_input: "Input",
    nam_edge_output: "Output",
    nam_edge_cab: "Cab IR",
    nam_goes_after: "It will go after:",
    nam_hint_add: "Add an empty NAM stage after this one",
    nam_hint_add_first: "Add an empty NAM stage",
    nam_cab_section: "CAB",
    nam_ir_not_found: "IR not found",
    nam_ir_previous_playing: "The previous cab may still be playing.",

    // NAM tab: Cabinet IR unit (RL-4 CB) and its claim line (nam-cab-mem CM-7)
    ir_choose: "Choose an IR…",
    cab_line_stage: "{} · {}",
    cab_claim_included: "The file says: cab included",
    cab_claim_name: "Its name says: cab included",
    cab_claim_no_cab: "The file says: no cab",
    cab_claim_included_two: "The file says: cab included · with the IR on, two cabs",
    cab_claim_name_two: "Its name says: cab included · with the IR on, two cabs",
    cab_claim_no_cab_none: "The file says: no cab · with no IR playing, no cab",
    hint_cab_claim: "The file's claim, often wrong. It never switches the cab.",

    // NAM tab: tooltips (TT-1)
    nam_input_gain_tip: "Level going into the model. Higher drives it harder; a capture responds to input level like the real amp.",
    nam_output_gain_tip: "Level of the model's output. The unprocessed signal that Mix blends in is not changed.",
    nam_mix_tip: "Blend of the model (100 %) with the unprocessed signal (0 %).",
    nam_normalize_tip: "Brings the model to −18 dBFS using the loudness stored in the model file, so models switch at a similar level. The change applied is shown beside it.",
    nam_loudness_tip: "The model's output level as measured when it was made. Normalize uses it.",
    nam_native_rate_tip: "The sample rate the model was trained at. If the engine runs at a different rate, the model is skipped and the signal passes through unprocessed.",
    nam_remove_stage_tip: "Remove this NAM stage from the chain.",
    nam_open_folder_tip: "Open the models folder in your file manager.",
    nam_rescan_tip: "Look for new or changed .nam files in the folder and reload the models in use.",
    nam_models_link_tip: "Opens tone3000.com in your web browser. TONE3000 is a separate site that hosts NAM captures.",
    ir_open_folder_tip: "Open the IR folder in your file manager.",
    ir_rescan_tip: "Look for new or removed IR files in the folder.",

    // Settings dialog: Engine and Controls
    engine_section: "Engine",
    applies_immediately: "Applies immediately",
    controls_section: "Controls",
    open_hotkeys: "Hotkeys...",
    open_midi: "MIDI...",
    controls_hint: "Map preset changes to keys or MIDI controls.",
    settings_unapplied: "Not applied yet",
    nam_rate_note: "NAM models run only at their own rate.",
    nam_rate_bypassed: "NAM stages are bypassed at this rate.",
    recordings_dir: "Recordings Folder",
    ui_zoom: "Zoom",
    zoom_too_small: "Window too small for {}: showing {}.",

    // Status slot hints (RL-3 §SS)
    hint_slider: "Ctrl-click resets to the default",

    // Level blocks (RL-3 SG-5, SG-6)
    hint_trim_in: "Input level, before everything",
    hint_trim_out: "Output level, after everything",
    hint_clip_clear: "Clipped. Click to clear.",
    status_in_clipped: "Input clipped. Lower IN, then click the meter to clear.",
    status_out_clipped: "Output clipped. Lower OUT, then click the meter to clear.",

    // Preset bar and its status lines (RL-3 §TB, §L)
    revert: "Revert",
    undo: "Undo",
    redo: "Redo",
    preset_gone: "Deleted",
    prev_preset: "Previous preset",
    next_preset: "Next preset",
    delete_prompt: "Delete '{}'?",
    hint_nothing_to_save: "No changes to save.",
    hint_nothing_to_revert: "Nothing to revert.",
    hint_gone_no_delete: "The file is already gone.",
    status_saved: "Saved '{}'",
    status_deleted: "Deleted '{}'",
    status_save_failed: "Could not save '{}': {}",
    status_delete_failed: "Could not delete '{}': {}",
    status_changed_elsewhere: "'{}' was changed in another window.",
    status_name_taken: "'{}' was just saved in another window.",
    status_folder_unreadable: "Could not read the preset folder: {}",
    status_preset_io_stopped: "Presets can no longer be saved or deleted. Restart Rustortion.",
    status_saving: "Saving...",
    status_deleted_elsewhere: "'{}' was deleted in another window. It is still loaded.",
    status_gone_from_folder: "'{}' is no longer in the preset folder. The project's saved settings are loaded.",
    preset_copy_name: "{} copy",
    status_read_only: "'{}' is read-only: the preset folder could not be written.",
    status_imported: "Imported {} presets from {}",
    status_unreadable: "{} preset files could not be read. See the log.",
    status_seed_failed: "Could not set up the preset folder: {}",
    status_removed: "Removed {}",
    status_reverted: "Reverted to '{}'",
    status_recorded: "Recorded {} to {}",
    status_record_failed: "Could not start recording: {}",
    status_models_found: "Found {} models",
    status_models_rescan_failed: "Could not rescan the models folder: {}",
    status_no_models_found: "No models could be loaded from the models folder.",
    status_irs_found: "Found {} IRs",
    status_irs_rescan_failed: "Could not rescan the IR folder: {}",
    status_settings_discarded: "Changes were not applied",
    status_language_not_saved: "Could not save the language: {}",

    // RL-4 PR-3
    status_ir_still_off: "Cabinet IR is still off: not set by this preset.",
    action_turn_on: "Turn On",

    // Undo / Redo (RL-3 UN-1, UN-6)
    status_edits_kept: "Edits to '{}' are kept in Undo",
    status_undid: "Undid: {}",
    status_redid: "Redid: {}",
    status_hotkey_reserved: "{} is now Undo / Redo. Its preset hotkey was removed.",
    hint_undo: "Undo: {}",
    hint_redo: "Redo: {}",
    step_add: "Add {}",
    step_remove: "Remove {}",
    step_move: "Move {}",
    step_on: "{} on",
    step_off: "{} off",
    step_model: "Model",
    step_cabinet_ir: "Cabinet IR",
    step_pitch_shift: "Pitch Shift",
    step_input_filters: "Input Filters",
    step_load: "Load '{}'",

    // TT-2a
    tip_preamp_clipper: "How the preamp clips: Soft is round and smooth, Hard is edgy; the tube types add warmth.",
    tip_preamp_gain: "Higher: the preamp is driven harder, for more distortion and sustain.",
    tip_preamp_bias: "Away from 0, one side clips before the other, for a warmer, fuller break-up.",
    tip_compressor_threshold: "Lower: compression starts on quieter playing, so more of it gets evened out.",
    tip_compressor_ratio: "Higher: loud notes are held down harder; 1:1 does nothing.",
    tip_compressor_attack: "Higher: it reacts more slowly, so more of each note's pick attack gets through.",
    tip_compressor_release: "Higher: it lets go more slowly after a loud note, for a smoother, less pumping sound.",
    tip_compressor_makeup: "Sets the output level after compression: boost to make up the loss, or cut it.",
    tip_tonestack_model: "Moves where Bass, Treble and Presence act: lowest on American, highest on Modern.",
    tip_tonestack_bass: "Low end: 1.00 is flat, lower thins it out, higher adds weight.",
    tip_tonestack_mid: "Midrange: 1.00 is flat, lower scoops it, higher pushes the guitar forward.",
    tip_tonestack_treble: "Highs: 1.00 is flat, lower darkens the tone, higher adds bite and sparkle.",
    tip_tonestack_presence: "Very top end: 1.00 is flat, higher adds air and edge, lower smooths it.",
    tip_poweramp_type: "Output tube style: Class A is smooth, AB and B add grit to quiet notes.",
    tip_poweramp_drive: "Higher: the power section is pushed harder, for more compression and break-up.",
    tip_poweramp_sag: "Higher: hard hits squash the amp's headroom, for a softer, spongier feel.",
    tip_poweramp_sag_release: "Higher: headroom comes back more slowly after a hard hit, for a spongier feel.",
    tip_level_gain: "Volume at this point in the chain; 1.00 leaves it unchanged.",
    tip_noise_gate_threshold: "Opens above this level, shuts a little below it; Key from input reads your guitar instead.",
    tip_noise_gate_range: "How far a closed gate turns the sound down; Mute silences it.",
    tip_noise_gate_attack: "Higher: the gate opens more slowly, softening the start of each note.",
    tip_noise_gate_hold: "How long the gate stays open after you go quiet, before it starts to close.",
    tip_noise_gate_release: "Higher: a slower fade once the gate closes, so the ends of notes sound natural.",
    tip_noise_gate_key_from_input: "The gate listens to your guitar as it enters the chain, not to the signal at this point. Use it when a boost or NAM stage before the gate changes the level.",
    tip_multiband_saturator_low_freq: "Where the low band ends and the mid band starts.",
    tip_multiband_saturator_high_freq: "Where the mid band ends and the high band starts.",
    tip_multiband_saturator_drive: "Higher: more saturation in this band only.",
    tip_multiband_saturator_level: "This band's volume in the mix; 1.00 leaves it unchanged.",
    tip_delay_time: "Time between your note and each echo.",
    tip_delay_feedback: "Higher: more repeats, each echo fading more slowly.",
    tip_delay_mix: "Balance of your dry signal and the echoes; 100% is echoes only.",
    tip_reverb_room_size: "Higher: a bigger space with a longer tail.",
    tip_reverb_damping: "Higher: the tail loses its highs faster, for a darker, softer room.",
    tip_reverb_mix: "Balance of your dry signal and the reverb; 100% is reverb only.",
    tip_eq_band: "Boosts or cuts the sound around this frequency; 0 leaves it flat.",
    tip_tremolo_rate: "How fast the volume pulses.",
    tip_tremolo_depth: "Higher: deeper dips in volume; at 100% each dip goes silent.",
    tip_tremolo_shape: "Higher: the smooth wave turns into a hard on-off chop.",
};

pub static ZH_CN: Translations = Translations {
    // Top bar buttons
    midi: "MIDI",
    tuner: "调音器",
    settings: "设置",

    // Audio Settings dialog
    audio_settings: "音频设置",
    input_port: "输入端口:",
    output_left_port: "左输出端口:",
    output_right_port: "右输出端口:",
    buffer_size_requested: "缓冲区大小* (请求):",
    sample_rate_requested: "采样率* (请求):",
    oversampling_factor: "过采样倍数:",
    actual_latency: "实际延迟:",
    changes_require_restart: "* 更改需要重启",
    jack_server_status: "JACK 服务器状态",
    sample_rate: "采样率:",
    buffer_size: "缓冲区大小:",
    jack_different_settings: "JACK 使用的设置与请求的不同。这可能由 PipeWire/JACK 服务器配置控制。",
    refresh_ports: "刷新端口",
    nam_models_dir: "NAM 模型目录",
    nam_rescan_models: "重新扫描模型",
    nam_open_folder: "打开文件夹",
    nam_gear: "设备",
    nam_tone_type: "音色类型",
    nam_modeled_by: "制作者",
    nam_loudness: "响度",
    nam_enable_ir: "启用 IR",
    nam_bypass_ir: "旁通 IR",
    cancel: "取消",
    apply: "应用",
    language: "语言:",
    general_section: "通用",
    theme: "主题",
    theme_tokyo_night: "Tokyo Night",
    theme_rail: "Rail",
    theme_sauce_dark: "Sauce Dark",
    theme_sauce_light: "Sauce Light",

    // Tuner dialog
    tuner_title: "调音器",
    in_tune: "已调准",
    adjust: "调整",
    play_a_note: "请弹奏",
    close: "关闭",
    flat: "偏低",
    sharp: "偏高",

    // MIDI dialog
    midi_settings: "MIDI 设置",
    controller: "控制器",
    connected: "已连接",
    not_connected: "未连接",
    device: "设备:",
    select_midi_controller: "选择 MIDI 控制器...",
    disconnect: "断开",
    input_mappings: "输入映射",
    add_mapping: "添加映射",
    press_midi_device: "请按下 MIDI 设备上的按钮或移动控制器...",
    captured: "已捕获:",
    assign_to: "分配到:",
    select_preset: "选择预设...",
    confirm_mapping: "确认映射",
    no_mappings_configured: "未配置映射",
    debug_log: "调试日志",
    no_midi_messages: "尚未收到 MIDI 消息",
    refresh_controllers: "刷新控制器",

    // Control bar
    add_stage: "添加级",
    collapse_all: "全部折叠",
    expand_all: "全部展开",
    stop_recording: "停止录音",
    start_recording: "开始录音",
    recording: "录音中...",

    // IR Cabinet control
    cabinet_ir: "箱体脉冲响应",
    ir: "IR:",
    bypassed: "已旁通",
    gain: "增益",
    active: "当前:",
    no_ir_loaded: "未加载 IR",

    // Preset bar
    preset: "预设:",
    overwrite_preset: "覆盖",
    yes: "是",
    no: "否",
    preset_name_placeholder: "预设名称...",
    save: "保存",
    save_as: "另存为...",
    update: "更新",
    delete: "删除",

    // Stage names
    stage_filter: "滤波器",
    stage_preamp: "前级放大",
    stage_compressor: "压缩器",
    stage_tone_stack: "音色堆栈",
    stage_power_amp: "功率放大",
    stage_level: "电平",
    stage_noise_gate: "噪声门",
    stage_multiband_saturator: "多段饱和器",
    stage_delay: "延迟",
    stage_reverb: "混响",
    stage_eq: "图形均衡器",
    stage_tremolo: "颤音",
    stage_nam: "NAM",
    nam_native_rate: "原始采样率",
    nam_rate_mismatch_title: "已旁通：采样率不匹配",
    nam_rate_mismatch_short: "采样率不匹配",
    nam_rate_mismatch_explain: "NAM 模型不会被重采样，因此该模块会直接输出未处理的干信号。",
    nam_rate_mismatch_tooltip: "与引擎采样率不同：该模型将被旁通",
    nam_rate_model: "模型",
    nam_rate_engine: "引擎",
    nam_rate_fix_os: "启用方法：在设置中将过采样设为 {}×。",
    nam_rate_fix_rate: "启用方法：在设置中将采样率设为 {}（需要重启）。",
    nam_rate_fix_both: "启用方法：在设置中将采样率设为 {}（需要重启），并将过采样设为 1×。",
    nam_rate_fix_host_rate: "启用方法：将宿主的采样率设为 {}。",
    nam_rate_fix_host_both: "启用方法：将宿主的采样率设为 {}，并在设置中将过采样设为 1×。",
    open_settings: "打开设置",
    nam_model_not_found: "未找到模型",
    nam_model_not_in_folder: "模型文件夹中没有 {}。",
    nam_input_gain: "输入",
    nam_output_gain: "输出",
    nam_mix: "混合",
    nam_normalize: "响度归一化",
    nam_normalize_unavailable: "此模型没有响度数据",
    nam_filter_placeholder: "筛选模型…",
    nam_no_model_loaded: "未加载模型",
    nam_click_to_load: "点击左侧的模型即可加载。",
    nam_chain_full: "信号链已满。请先移除一个级，再添加 NAM。",
    nam_empty_head: "还没有模型。",
    nam_empty_step_get: "从 TONE3000 获取 .nam 模型",
    nam_empty_step_put: "将文件放入模型文件夹",
    nam_empty_step_scan: "然后扫描该文件夹",
    nam_add_models_first: "先添加模型即可开始：参见左侧列表中的说明。",
    nam_add_models_first_irs: "先添加模型即可开始：请将列表切换到“模型”。",
    nam_not_scanned: "宿主启动插件时会读取模型。点击“重新扫描模型”可立即读取。",
    nam_models_count: "个模型",
    nam_open: "打开",
    stage_bypass: "旁路",
    stage_bypass_tooltip: "切换旁路",

    // Stage parameters
    clipper: "削波器:",
    bias: "偏置",
    threshold: "阈值",
    ratio: "比率",
    range: "范围",
    gate_mute: "静音",
    gate_key_from_input: "从输入检测",
    hint_gate_open: "门已打开：信号高于阈值。",
    hint_gate_closing: "门正在关闭：在释放时间内淡出。",
    hint_gate_closed: "门已关闭：低于阈值，已被压低。",
    hint_gate_no_data: "没有音频到达噪声门。",
    attack: "启动",
    release: "释放",
    makeup: "补偿",
    model: "模型:",
    bass: "低音",
    mid: "中音",
    treble: "高音",
    presence: "临场",
    type_label: "类型:",
    drive: "驱动",
    sag: "下垂",
    sag_release: "下垂释放",
    cutoff: "截止",
    hold: "保持",
    low_band: "低频段",
    mid_band: "中频段",
    high_band: "高频段",
    low_freq: "低频分频点",
    high_freq: "高频分频点",
    level: "电平",
    crossover: "分频",
    delay_time: "延迟时间",
    feedback: "反馈",
    dry_wet: "干/湿",
    room_size: "房间大小",
    damping: "阻尼",
    rate: "速率",
    depth: "深度",
    shape: "波形",

    // Filter types
    filter_highpass: "高通",
    filter_lowpass: "低通",

    // Clipper types
    clipper_soft: "柔和削波",
    clipper_medium: "中等削波",
    clipper_hard: "硬削波",
    clipper_asymmetric: "非对称削波",
    clipper_class_a: "A类电子管前级",
    clipper_triode: "12AX7 三极管",

    // Power amp types
    poweramp_class_a: "A类",
    poweramp_class_ab: "AB类",
    poweramp_class_b: "B类",

    // Tone stack models
    tonestack_modern: "现代",
    tonestack_british: "英式",
    tonestack_american: "美式",
    tonestack_flat: "平直",

    // Pitch shift control
    pitch_shift: "音高移位",
    semitones: "半音",
    pitch_bypass: "旁通（无移位）",

    // Misc UI labels
    output: "输出:",
    samples: "采样",
    requested: "请求:",
    hz: "赫兹",
    db: "分贝",
    ms: "毫秒",

    // Hotkey dialog
    hotkey_settings: "快捷键设置",
    hotkeys: "快捷键",
    press_any_key: "请按任意键...",

    // Tabs
    tab_amp: "音箱",
    tab_nam: "NAM",
    tab_effects: "效果",
    tab_cabinet: "箱体",
    tab_io: "输入",

    // Input filters
    input_filters: "输入滤波器",
    highpass: "高通",
    lowpass: "低通",

    // Tab content (RL-3e)
    pitch_semitones: "半音",
    pitch_off: "关",
    pitch_latency: "增加 {} 毫秒延迟",
    add_stage_pick: "+ 添加级...",
    chain_full: "信号链已满",
    stages_empty: "此页还没有级。请在下方添加。",

    // Peak meter / status
    xruns: "欠载",
    cpu: "CPU",

    // Top bar
    record_button: "录音",
    stop_button: "■ 停止",
    meter_in: "输入",
    meter_out: "输出",

    // Tabs (Design A)
    tab_output: "输出",

    // NAM tab: Models / IRs list
    list_models: "模型",
    list_irs: "IR",
    ir_filter_placeholder: "筛选 IR…",
    ir_count: "个 IR",
    ir_empty_hint: "未找到 IR。",
    ir_rescan: "重新扫描 IR",

    // NAM tab: stage card
    nam_add_stage: "+ NAM",
    nam_after: "前",
    nam_before: "后",
    nam_edge_input: "输入",
    nam_edge_output: "输出",
    nam_edge_cab: "箱体 IR",
    nam_goes_after: "将插入到以下模块之后：",
    nam_hint_add: "在此模块之后添加一个空的 NAM 模块",
    nam_hint_add_first: "添加一个空的 NAM 模块",
    nam_cab_section: "箱体",
    nam_ir_not_found: "未找到 IR",
    nam_ir_previous_playing: "之前的箱体可能仍在播放。",

    // NAM tab: Cabinet IR unit (RL-4 CB) and its claim line (nam-cab-mem CM-7)
    ir_choose: "选择 IR…",
    cab_line_stage: "{} · {}",
    cab_claim_included: "文件标注：含箱体",
    cab_claim_name: "文件名显示：含箱体",
    cab_claim_no_cab: "文件标注：不含箱体",
    cab_claim_included_two: "文件标注：含箱体 · IR 开启时为两个箱体",
    cab_claim_name_two: "文件名显示：含箱体 · IR 开启时为两个箱体",
    cab_claim_no_cab_none: "文件标注：不含箱体 · 没有 IR 播放时没有箱体",
    hint_cab_claim: "文件的自述，常有错误，不会据此切换箱体。",

    // NAM tab: tooltips (TT-1)
    nam_input_gain_tip: "进入模型的电平。调高会推得更狠；采样会像真实音箱一样对输入电平作出反应。",
    nam_output_gain_tip: "模型输出的电平。通过混合比例混入的未处理信号不受影响。",
    nam_mix_tip: "模型（100%）与未处理信号（0%）的混合比例。",
    nam_normalize_tip: "根据模型文件中记录的响度，把模型调整到 −18 dBFS，使切换模型时音量相近。旁边显示实际应用的增益变化。",
    nam_loudness_tip: "模型制作时测得的输出电平。标准化会用到它。",
    nam_native_rate_tip: "模型训练时的采样率。如果引擎采样率不同，该模型会被跳过，信号不经处理直接通过。",
    nam_remove_stage_tip: "从链路中移除这个 NAM 模块。",
    nam_open_folder_tip: "在文件管理器中打开模型文件夹。",
    nam_rescan_tip: "重新扫描文件夹中新增或修改的 .nam 文件，并重新加载正在使用的模型。",
    nam_models_link_tip: "在浏览器中打开 tone3000.com。TONE3000 是提供 NAM 采样的独立网站。",
    ir_open_folder_tip: "在文件管理器中打开 IR 文件夹。",
    ir_rescan_tip: "重新查找文件夹中新增或删除的 IR 文件。",

    // Settings dialog: Engine and Controls
    engine_section: "引擎",
    applies_immediately: "立即生效",
    controls_section: "控制",
    open_hotkeys: "快捷键...",
    open_midi: "MIDI...",
    controls_hint: "将预设切换映射到按键或 MIDI 控制。",
    settings_unapplied: "尚未应用",
    nam_rate_note: "NAM 模型只能在其自身的采样率下运行。",
    nam_rate_bypassed: "当前采样率下 NAM 级已被旁通。",
    recordings_dir: "录音文件夹",
    ui_zoom: "缩放",
    zoom_too_small: "窗口太小，无法以 {} 显示：当前为 {}。",

    // Status slot hints (RL-3 §SS)
    hint_slider: "Ctrl+单击恢复默认值",

    // Level blocks (RL-3 SG-5, SG-6)
    hint_trim_in: "输入电平（位于所有处理之前）",
    hint_trim_out: "输出电平（位于所有处理之后）",
    hint_clip_clear: "已削波。单击清除。",
    status_in_clipped: "输入削波。请调低输入，然后单击电平表清除。",
    status_out_clipped: "输出削波。请调低输出，然后单击电平表清除。",

    // Preset bar and its status lines (RL-3 §TB, §L)
    revert: "还原",
    undo: "撤销",
    redo: "重做",
    preset_gone: "已删除",
    prev_preset: "上一个预设",
    next_preset: "下一个预设",
    delete_prompt: "删除 '{}'?",
    hint_nothing_to_save: "没有需要保存的更改。",
    hint_nothing_to_revert: "没有需要还原的更改。",
    hint_gone_no_delete: "文件已不存在。",
    status_saved: "已保存 '{}'",
    status_deleted: "已删除 '{}'",
    status_save_failed: "无法保存 '{}'：{}",
    status_delete_failed: "无法删除 '{}'：{}",
    status_changed_elsewhere: "'{}' 已在另一个窗口中被更改。",
    status_name_taken: "'{}' 刚刚在另一个窗口中被保存。",
    status_folder_unreadable: "无法读取预设文件夹：{}",
    status_preset_io_stopped: "预设已无法保存或删除，请重启 Rustortion。",
    status_saving: "正在保存...",
    status_deleted_elsewhere: "'{}' 已在另一个窗口中被删除，但仍处于载入状态。",
    status_gone_from_folder: "预设文件夹中已没有 '{}'。已载入工程保存的设置。",
    preset_copy_name: "{} 副本",
    status_read_only: "'{}' 为只读：无法写入预设文件夹。",
    status_imported: "已导入 {} 个预设（来自 {}）",
    status_unreadable: "{} 个预设文件无法读取，详见日志。",
    status_seed_failed: "无法初始化预设文件夹：{}",
    status_removed: "已移除 {}",
    status_reverted: "已还原为 '{}'",
    status_recorded: "已录制 {}，保存到 {}",
    status_record_failed: "无法开始录音：{}",
    status_models_found: "找到 {} 个模型",
    status_models_rescan_failed: "无法重新扫描模型文件夹：{}",
    status_no_models_found: "未能从模型文件夹加载任何模型。",
    status_irs_found: "找到 {} 个 IR",
    status_irs_rescan_failed: "无法重新扫描 IR 文件夹：{}",
    status_settings_discarded: "更改未应用",
    status_language_not_saved: "无法保存语言：{}",

    // RL-4 PR-3
    status_ir_still_off: "箱体 IR 仍为关闭：此预设未设置该开关。",
    action_turn_on: "开启",

    // Undo / Redo (RL-3 UN-1, UN-6)
    status_edits_kept: "对 '{}' 的修改已保留在撤销记录中",
    status_undid: "已撤销：{}",
    status_redid: "已重做：{}",
    status_hotkey_reserved: "{} 现用于撤销/重做，原预设快捷键已移除。",
    hint_undo: "撤销：{}",
    hint_redo: "重做：{}",
    step_add: "添加 {}",
    step_remove: "移除 {}",
    step_move: "移动 {}",
    step_on: "开启 {}",
    step_off: "关闭 {}",
    step_model: "模型",
    step_cabinet_ir: "箱体 IR",
    step_pitch_shift: "音高移位",
    step_input_filters: "输入滤波器",
    step_load: "载入 '{}'",

    // TT-2a
    tip_preamp_clipper: "前级的削波方式：Soft 圆润平滑，Hard 尖锐；各电子管类型更添温暖。",
    tip_preamp_gain: "调高：前级推得更狠，失真和延音更多。",
    tip_preamp_bias: "偏离 0 时，一侧先于另一侧削波，破音更温暖、更饱满。",
    tip_compressor_threshold: "调低：较轻的演奏也会被压缩，更多音符被拉平。",
    tip_compressor_ratio: "调高：响亮的音符被压得更狠；1:1 时不起作用。",
    tip_compressor_attack: "调高：反应更慢，每个音的拨弦起音保留更多。",
    tip_compressor_release: "调高：响亮音符过后松开得更慢，声音更平滑、抽吸感更少。",
    tip_compressor_makeup: "设定压缩后的输出电平：可提升以补回损失，也可衰减。",
    tip_tonestack_model: "低音、高音和临场感的作用频点：American 最低，Modern 最高。",
    tip_tonestack_bass: "低频：1.00 为平直，调低更单薄，调高更厚重。",
    tip_tonestack_mid: "中频：1.00 为平直，调低挖空中频，调高让吉他更靠前。",
    tip_tonestack_treble: "高频：1.00 为平直，调低更暗，调高更有咬劲和光泽。",
    tip_tonestack_presence: "最高频段：1.00 为平直，调高更通透锐利，调低更柔和。",
    tip_poweramp_type: "功放管类型：Class A 平滑，AB 和 B 在小音量时带颗粒感。",
    tip_poweramp_drive: "调高：功放部分推得更狠，压缩感和破音更多。",
    tip_poweramp_sag: "调高：重拨时功放余量被压低，手感更软、更有弹性。",
    tip_poweramp_sag_release: "调高：重拨后余量恢复得更慢，手感更有弹性。",
    tip_level_gain: "效果链此处的音量；1.00 表示不变。",
    tip_noise_gate_threshold: "高于此电平时打开，略低于此电平时关闭；开启“从输入检测”后改为读取吉他信号。",
    tip_noise_gate_range: "噪声门关闭时把声音压低多少；静音则完全无声。",
    tip_noise_gate_attack: "调高：噪声门打开得更慢，使每个音的起音更柔和。",
    tip_noise_gate_hold: "停止演奏后噪声门保持打开的时间，之后才开始关闭。",
    tip_noise_gate_release: "调高：噪声门关闭时淡出更慢，音尾更自然。",
    tip_noise_gate_key_from_input: "门限检测的是进入效果链时的吉他信号，而不是此处的信号。当噪声门之前的增益或 NAM 模块改变了电平时使用。",
    tip_multiband_saturator_low_freq: "低频段结束、中频段开始的位置。",
    tip_multiband_saturator_high_freq: "中频段结束、高频段开始的位置。",
    tip_multiband_saturator_drive: "调高：仅增加此频段的饱和度。",
    tip_multiband_saturator_level: "此频段在混合中的音量；1.00 表示不变。",
    tip_delay_time: "弹奏与每次回声之间的时间。",
    tip_delay_feedback: "调高：重复次数更多，每次回声衰减更慢。",
    tip_delay_mix: "干信号与回声的平衡；100% 时只有回声。",
    tip_reverb_room_size: "调高：空间更大，尾音更长。",
    tip_reverb_damping: "调高：尾音的高频衰减更快，空间更暗、更柔和。",
    tip_reverb_mix: "干信号与混响的平衡；100% 时只有混响。",
    tip_eq_band: "提升或衰减此频率附近的声音；0 为平直。",
    tip_tremolo_rate: "音量起伏的速度。",
    tip_tremolo_depth: "调高：音量下沉更深；100% 时每次下沉都会静音。",
    tip_tremolo_shape: "调高：平滑的波形变成硬切的开关效果。",
};

#[cfg(test)]
mod tests {
    use super::*;

    type Getter = fn(&Translations) -> &'static str;

    /// Design A keys (nam-first-a DESIGN.md §15), with the EN text that section gives.
    const DESIGN_A_KEYS: &[(&str, Getter, &str)] = &[
        // RL-3 §L: the mark is drawn apart, in red.
        ("record_button", |t| t.record_button, "Record"),
        ("stop_button", |t| t.stop_button, "■ Stop"),
        ("meter_in", |t| t.meter_in, "IN"),
        ("meter_out", |t| t.meter_out, "OUT"),
        ("tab_output", |t| t.tab_output, "OUTPUT"),
        ("list_models", |t| t.list_models, "Models"),
        ("list_irs", |t| t.list_irs, "IRs"),
        (
            "ir_filter_placeholder",
            |t| t.ir_filter_placeholder,
            "Filter IRs…",
        ),
        ("ir_count", |t| t.ir_count, "IRs"),
        ("ir_empty_hint", |t| t.ir_empty_hint, "No IRs found."),
        ("ir_rescan", |t| t.ir_rescan, "Rescan IRs"),
        ("nam_add_stage", |t| t.nam_add_stage, "+ NAM"),
        ("nam_after", |t| t.nam_after, "After"),
        ("nam_before", |t| t.nam_before, "Before"),
        ("nam_edge_input", |t| t.nam_edge_input, "Input"),
        ("nam_edge_output", |t| t.nam_edge_output, "Output"),
        ("nam_edge_cab", |t| t.nam_edge_cab, "Cab IR"),
        ("nam_goes_after", |t| t.nam_goes_after, "It will go after:"),
        ("nam_cab_section", |t| t.nam_cab_section, "CAB"),
        ("nam_ir_not_found", |t| t.nam_ir_not_found, "IR not found"),
        (
            "nam_ir_previous_playing",
            |t| t.nam_ir_previous_playing,
            "The previous cab may still be playing.",
        ),
        ("engine_section", |t| t.engine_section, "Engine"),
        (
            "applies_immediately",
            |t| t.applies_immediately,
            "Applies immediately",
        ),
        ("controls_section", |t| t.controls_section, "Controls"),
        ("open_hotkeys", |t| t.open_hotkeys, "Hotkeys..."),
        ("open_midi", |t| t.open_midi, "MIDI..."),
        (
            "controls_hint",
            |t| t.controls_hint,
            "Map preset changes to keys or MIDI controls.",
        ),
    ];

    #[test]
    fn design_a_keys_match_the_spec_in_english() {
        assert_eq!(DESIGN_A_KEYS.len(), 27);
        for (key, get, en) in DESIGN_A_KEYS {
            assert_eq!(get(&EN), *en, "{key}");
        }
    }

    #[test]
    fn design_a_keys_are_filled_in_every_language() {
        for lang in LANGUAGES {
            let t = Translations::for_language(*lang);
            for (key, get, _) in DESIGN_A_KEYS {
                let value = get(t);
                assert!(!value.trim().is_empty(), "{key} is empty in {lang}");
                assert_eq!(value, value.trim(), "{key} has stray whitespace in {lang}");
            }
        }
    }

    /// The NAM tab tooltips (TT-1).
    const TIP_KEYS: &[(&str, Getter)] = &[
        ("nam_input_gain_tip", |t| t.nam_input_gain_tip),
        ("nam_output_gain_tip", |t| t.nam_output_gain_tip),
        ("nam_mix_tip", |t| t.nam_mix_tip),
        ("nam_normalize_tip", |t| t.nam_normalize_tip),
        ("nam_loudness_tip", |t| t.nam_loudness_tip),
        ("nam_native_rate_tip", |t| t.nam_native_rate_tip),
        ("nam_remove_stage_tip", |t| t.nam_remove_stage_tip),
        ("nam_open_folder_tip", |t| t.nam_open_folder_tip),
        ("nam_rescan_tip", |t| t.nam_rescan_tip),
        ("nam_models_link_tip", |t| t.nam_models_link_tip),
        ("ir_open_folder_tip", |t| t.ir_open_folder_tip),
        ("ir_rescan_tip", |t| t.ir_rescan_tip),
        ("hint_cab_claim", |t| t.hint_cab_claim),
    ];

    #[test]
    fn tip_keys_are_filled_and_translated() {
        assert_eq!(TIP_KEYS.len(), 13);
        for (key, get) in TIP_KEYS {
            for lang in LANGUAGES {
                let value = get(Translations::for_language(*lang));
                assert!(!value.trim().is_empty(), "{key} is empty in {lang}");
                assert_eq!(value, value.trim(), "{key} has stray whitespace in {lang}");
            }
            assert_ne!(get(&EN), get(&ZH_CN), "{key} is untranslated");
        }
    }

    #[test]
    fn normalize_tip_names_the_core_target() {
        let target = format!(
            "\u{2212}{} dBFS",
            -rustortion_core::amp::stages::nam::NORMALIZE_TARGET_DBFS
        );
        assert!(EN.nam_normalize_tip.contains(&target), "{target}");
        assert!(ZH_CN.nam_normalize_tip.contains(&target), "{target}");
    }

    #[test]
    fn theme_keys_match_rl2_section_l() {
        assert_eq!(
            (EN.theme, EN.theme_tokyo_night, EN.theme_rail),
            ("Theme", "Tokyo Night", "Rail")
        );
        assert_eq!(
            (ZH_CN.theme, ZH_CN.theme_tokyo_night, ZH_CN.theme_rail),
            ("主题", "Tokyo Night", "Rail")
        );
    }

    #[test]
    fn sauce_theme_names_are_the_same_in_every_language() {
        // TH-2: proper names are not translated (P-1).
        for t in [&EN, &ZH_CN] {
            assert_eq!(
                (t.theme_sauce_dark, t.theme_sauce_light),
                ("Sauce Dark", "Sauce Light")
            );
        }
    }

    #[test]
    fn settings_sheet_keys_match_rl3_section_l() {
        let keys: [(Getter, &str, &str); 6] = [
            (|t| t.settings_unapplied, "Not applied yet", "尚未应用"),
            (
                |t| t.nam_rate_note,
                "NAM models run only at their own rate.",
                "NAM 模型只能在其自身的采样率下运行。",
            ),
            (
                |t| t.nam_rate_bypassed,
                "NAM stages are bypassed at this rate.",
                "当前采样率下 NAM 级已被旁通。",
            ),
            (|t| t.recordings_dir, "Recordings Folder", "录音文件夹"),
            (|t| t.ui_zoom, "Zoom", "缩放"),
            (
                |t| t.zoom_too_small,
                "Window too small for {}: showing {}.",
                "窗口太小，无法以 {} 显示：当前为 {}。",
            ),
        ];
        for (get, en, zh) in keys {
            assert_eq!((get(&EN), get(&ZH_CN)), (en, zh));
        }
    }

    #[test]
    fn general_section_matches_rl2_section_l() {
        assert_eq!(
            (EN.general_section, ZH_CN.general_section),
            ("General", "通用")
        );
    }

    #[test]
    fn status_slot_keys_match_rl3_section_l() {
        assert_eq!(EN.hint_slider, "Ctrl-click resets to the default");
        assert_eq!(ZH_CN.hint_slider, "Ctrl+单击恢复默认值");
    }

    #[test]
    fn fill_puts_args_in_order() {
        assert_eq!(
            fill("Recorded {} to {}", &["0:42", "~/a.wav"]),
            "Recorded 0:42 to ~/a.wav"
        );
        assert_eq!(fill("Saved '{}'", &["Lead"]), "Saved 'Lead'");
        assert_eq!(fill("a {} b {}", &["1"]), "a 1 b {}");
        assert_eq!(fill("none", &["x"]), "none");
    }

    #[test]
    fn preset_bar_keys_match_rl3_section_l() {
        let keys: [(Getter, &str, &str); 13] = [
            (|t| t.revert, "Revert", "还原"),
            (|t| t.prev_preset, "Previous preset", "上一个预设"),
            (|t| t.next_preset, "Next preset", "下一个预设"),
            (|t| t.delete_prompt, "Delete '{}'?", "删除 '{}'?"),
            (
                |t| t.hint_nothing_to_save,
                "No changes to save.",
                "没有需要保存的更改。",
            ),
            (|t| t.status_saved, "Saved '{}'", "已保存 '{}'"),
            (|t| t.status_deleted, "Deleted '{}'", "已删除 '{}'"),
            (
                |t| t.status_save_failed,
                "Could not save '{}': {}",
                "无法保存 '{}'：{}",
            ),
            (
                |t| t.status_recorded,
                "Recorded {} to {}",
                "已录制 {}，保存到 {}",
            ),
            (|t| t.status_removed, "Removed {}", "已移除 {}"),
            (|t| t.status_reverted, "Reverted to '{}'", "已还原为 '{}'"),
            (|t| t.preset_gone, "Deleted", "已删除"),
            (
                |t| t.hint_gone_no_delete,
                "The file is already gone.",
                "文件已不存在。",
            ),
        ];
        for (get, en, zh) in keys {
            assert_eq!((get(&EN), get(&ZH_CN)), (en, zh));
        }
        assert_eq!((EN.record_button, ZH_CN.record_button), ("Record", "录音"));
    }

    /// RL-3 §L: the undo lines and step names (UN-6), and the dropped-hotkey warning (UN-1).
    #[test]
    fn undo_keys_match_rl3_section_l() {
        let keys: [(Getter, &str, &str); 17] = [
            (|t| t.undo, "Undo", "撤销"),
            (|t| t.redo, "Redo", "重做"),
            (
                |t| t.status_edits_kept,
                "Edits to '{}' are kept in Undo",
                "对 '{}' 的修改已保留在撤销记录中",
            ),
            (|t| t.status_undid, "Undid: {}", "已撤销：{}"),
            (|t| t.status_redid, "Redid: {}", "已重做：{}"),
            (
                |t| t.status_hotkey_reserved,
                "{} is now Undo / Redo. Its preset hotkey was removed.",
                "{} 现用于撤销/重做，原预设快捷键已移除。",
            ),
            (|t| t.step_add, "Add {}", "添加 {}"),
            (|t| t.step_remove, "Remove {}", "移除 {}"),
            (|t| t.step_move, "Move {}", "移动 {}"),
            (|t| t.step_on, "{} on", "开启 {}"),
            (|t| t.step_off, "{} off", "关闭 {}"),
            (|t| t.step_model, "Model", "模型"),
            (|t| t.step_cabinet_ir, "Cabinet IR", "箱体 IR"),
            (|t| t.step_pitch_shift, "Pitch Shift", "音高移位"),
            (|t| t.step_input_filters, "Input Filters", "输入滤波器"),
            (|t| t.step_load, "Load '{}'", "载入 '{}'"),
            (|t| t.revert, "Revert", "还原"),
        ];
        for (get, en, zh) in keys {
            assert_eq!((get(&EN), get(&ZH_CN)), (en, zh));
        }
    }

    /// RL-3l-b: the plugin sheet's one new line.
    #[test]
    fn language_not_saved_matches_the_rl3l_spec() {
        assert_eq!(
            (
                EN.status_language_not_saved,
                ZH_CN.status_language_not_saved
            ),
            ("Could not save the language: {}", "无法保存语言：{}")
        );
    }

    /// NAM-EMPTY-a: what a rescan from the NAM tab says (N-3).
    #[test]
    fn rescan_status_keys_match_the_nam_empty_spec() {
        let keys: [(Getter, &str, &str); 4] = [
            (
                |t| t.status_models_found,
                "Found {} models",
                "找到 {} 个模型",
            ),
            (
                |t| t.status_models_rescan_failed,
                "Could not rescan the models folder: {}",
                "无法重新扫描模型文件夹：{}",
            ),
            (|t| t.status_irs_found, "Found {} IRs", "找到 {} 个 IR"),
            (
                |t| t.status_irs_rescan_failed,
                "Could not rescan the IR folder: {}",
                "无法重新扫描 IR 文件夹：{}",
            ),
        ];
        for (get, en, zh) in keys {
            assert_eq!((get(&EN), get(&ZH_CN)), (en, zh));
        }
    }

    /// NAM-EMPTY-b: the how-to block, the stage line beside it and the slot's line, as the
    /// design's §L and the task's rulings give them.
    #[test]
    fn no_models_keys_match_the_nam_empty_spec() {
        let keys: [(Getter, &str, &str); 9] = [
            (|t| t.nam_empty_head, "No models yet.", "还没有模型。"),
            (
                |t| t.nam_empty_step_get,
                "Get .nam models from TONE3000",
                "从 TONE3000 获取 .nam 模型",
            ),
            (
                |t| t.nam_empty_step_put,
                "Put the files in your models folder",
                "将文件放入模型文件夹",
            ),
            (
                |t| t.nam_empty_step_scan,
                "Then scan the folder",
                "然后扫描该文件夹",
            ),
            (
                |t| t.nam_models_link_tip,
                "Opens tone3000.com in your web browser. TONE3000 is a separate site that hosts NAM captures.",
                "在浏览器中打开 tone3000.com。TONE3000 是提供 NAM 采样的独立网站。",
            ),
            (
                |t| t.nam_add_models_first,
                "Add models to get started: see the list on the left.",
                "先添加模型即可开始：参见左侧列表中的说明。",
            ),
            (
                |t| t.nam_add_models_first_irs,
                "Add models to get started: switch the list to Models.",
                "先添加模型即可开始：请将列表切换到“模型”。",
            ),
            (
                |t| t.nam_not_scanned,
                "Models are read when the host starts the plugin. Rescan Models reads them now.",
                "宿主启动插件时会读取模型。点击“重新扫描模型”可立即读取。",
            ),
            (
                |t| t.status_no_models_found,
                "No models could be loaded from the models folder.",
                "未能从模型文件夹加载任何模型。",
            ),
        ];
        for (get, en, zh) in keys {
            assert_eq!((get(&EN), get(&ZH_CN)), (en, zh));
        }
    }

    /// RL-4 §L: the line for a preset that leaves the IR off, and its action (PR-3).
    #[test]
    fn preset_ir_keys_match_rl4_section_l() {
        let keys: [(Getter, &str, &str); 2] = [
            (
                |t| t.status_ir_still_off,
                "Cabinet IR is still off: not set by this preset.",
                "箱体 IR 仍为关闭：此预设未设置该开关。",
            ),
            (|t| t.action_turn_on, "Turn On", "开启"),
        ];
        for (get, en, zh) in keys {
            assert_eq!((get(&EN), get(&ZH_CN)), (en, zh));
        }
    }

    /// RL-3i: the level blocks' hints and clip warnings, as RL-3 §L has them.
    #[test]
    fn level_block_keys_match_rl3_section_l() {
        let keys: [(Getter, &str, &str); 5] = [
            (
                |t| t.hint_trim_in,
                "Input level, before everything",
                "输入电平（位于所有处理之前）",
            ),
            (
                |t| t.hint_trim_out,
                "Output level, after everything",
                "输出电平（位于所有处理之后）",
            ),
            (
                |t| t.hint_clip_clear,
                "Clipped. Click to clear.",
                "已削波。单击清除。",
            ),
            (
                |t| t.status_in_clipped,
                "Input clipped. Lower IN, then click the meter to clear.",
                "输入削波。请调低输入，然后单击电平表清除。",
            ),
            (
                |t| t.status_out_clipped,
                "Output clipped. Lower OUT, then click the meter to clear.",
                "输出削波。请调低输出，然后单击电平表清除。",
            ),
        ];
        for (get, en, zh) in keys {
            assert_eq!((get(&EN), get(&ZH_CN)), (en, zh));
        }
    }

    /// RL-3e: the INPUT units and the add control, as RL-3 §L has them.
    #[test]
    fn tab_content_keys() {
        let keys: [(Getter, &str, &str); 6] = [
            (|t| t.pitch_semitones, "Semitones", "半音"),
            (|t| t.pitch_off, "Off", "关"),
            (
                |t| t.pitch_latency,
                "Adds {} ms latency",
                "增加 {} 毫秒延迟",
            ),
            (|t| t.add_stage_pick, "+ Add Stage...", "+ 添加级..."),
            (|t| t.chain_full, "Chain full", "信号链已满"),
            (
                |t| t.stages_empty,
                "No stages on this tab yet. Add one below.",
                "此页还没有级。请在下方添加。",
            ),
        ];
        for (get, en, zh) in keys {
            assert_eq!((get(&EN), get(&ZH_CN)), (en, zh));
        }
    }

    /// nam-cab-mem §L: the claim line (CM-5, CM-7 rows 6–11) and its tooltip (CM-12); RL-4 §L:
    /// the pick list's placeholder (CB-6).
    #[test]
    fn cab_line_keys_match_nam_cab_mem_section_l() {
        let keys: [(Getter, &str, &str); 9] = [
            (|t| t.cab_line_stage, "{} · {}", "{} · {}"),
            (
                |t| t.cab_claim_included,
                "The file says: cab included",
                "文件标注：含箱体",
            ),
            (
                |t| t.cab_claim_name,
                "Its name says: cab included",
                "文件名显示：含箱体",
            ),
            (
                |t| t.cab_claim_no_cab,
                "The file says: no cab",
                "文件标注：不含箱体",
            ),
            (
                |t| t.cab_claim_included_two,
                "The file says: cab included · with the IR on, two cabs",
                "文件标注：含箱体 · IR 开启时为两个箱体",
            ),
            (
                |t| t.cab_claim_name_two,
                "Its name says: cab included · with the IR on, two cabs",
                "文件名显示：含箱体 · IR 开启时为两个箱体",
            ),
            (
                |t| t.cab_claim_no_cab_none,
                "The file says: no cab · with no IR playing, no cab",
                "文件标注：不含箱体 · 没有 IR 播放时没有箱体",
            ),
            (
                |t| t.hint_cab_claim,
                "The file's claim, often wrong. It never switches the cab.",
                "文件的自述，常有错误，不会据此切换箱体。",
            ),
            (|t| t.ir_choose, "Choose an IR…", "选择 IR…"),
        ];
        for (get, en, zh) in keys {
            assert_eq!((get(&EN), get(&ZH_CN)), (en, zh));
        }
    }

    /// RL-4 §L: `+ NAM`'s hints (SW-8), ZH as the designer drafted them; the rate words of a
    /// word's hint (SW-5, orchestrator ruling on RL-4a taste 2).
    #[test]
    fn nam_switcher_keys_match_rl4_section_l() {
        let keys: [(Getter, &str, &str); 3] = [
            (
                |t| t.nam_rate_mismatch_short,
                "Sample rate mismatch",
                "采样率不匹配",
            ),
            (
                |t| t.nam_hint_add,
                "Add an empty NAM stage after this one",
                "在此模块之后添加一个空的 NAM 模块",
            ),
            (
                |t| t.nam_hint_add_first,
                "Add an empty NAM stage",
                "添加一个空的 NAM 模块",
            ),
        ];
        for (get, en, zh) in keys {
            assert_eq!((get(&EN), get(&ZH_CN)), (en, zh));
        }
    }

    /// RL-4 §L: the NAM stage unit's missing line and rate fix sentences (NU-7, RM-1…RM-3).
    #[test]
    fn nam_stage_unit_keys_match_rl4_section_l() {
        let keys: [(Getter, &str, &str); 8] = [
            (
                |t| t.nam_model_not_in_folder,
                "{} is not in the models folder.",
                "模型文件夹中没有 {}。",
            ),
            (
                |t| t.nam_rate_fix_os,
                "To use it: set Oversampling to {}× in Settings.",
                "启用方法：在设置中将过采样设为 {}×。",
            ),
            (
                |t| t.nam_rate_fix_rate,
                "To use it: set Sample Rate to {} in Settings (needs a restart).",
                "启用方法：在设置中将采样率设为 {}（需要重启）。",
            ),
            (
                |t| t.nam_rate_fix_both,
                "To use it: set Sample Rate to {} (needs a restart) and Oversampling to 1× in Settings.",
                "启用方法：在设置中将采样率设为 {}（需要重启），并将过采样设为 1×。",
            ),
            (
                |t| t.nam_rate_fix_host_rate,
                "To use it: set your host's sample rate to {}.",
                "启用方法：将宿主的采样率设为 {}。",
            ),
            (
                |t| t.nam_rate_fix_host_both,
                "To use it: set your host's sample rate to {}, and Oversampling to 1× in Settings.",
                "启用方法：将宿主的采样率设为 {}，并在设置中将过采样设为 1×。",
            ),
            (|t| t.open_settings, "Open Settings", "打开设置"),
            (
                |t| t.nam_rate_mismatch_explain,
                "NAM models are not resampled: the dry signal passes through.",
                "NAM 模型不会被重采样，因此该模块会直接输出未处理的干信号。",
            ),
        ];
        for (get, en, zh) in keys {
            assert_eq!((get(&EN), get(&ZH_CN)), (en, zh));
        }
    }

    /// PS-4 Q3: the failure lines §L has no text for (PS-SEED M1: the read-only fallback).
    #[test]
    fn preset_store_failure_keys() {
        let keys: [(Getter, &str, &str); 4] = [
            (
                |t| t.status_name_taken,
                "'{}' was just saved in another window.",
                "'{}' 刚刚在另一个窗口中被保存。",
            ),
            (
                |t| t.status_folder_unreadable,
                "Could not read the preset folder: {}",
                "无法读取预设文件夹：{}",
            ),
            (
                |t| t.status_preset_io_stopped,
                "Presets can no longer be saved or deleted. Restart Rustortion.",
                "预设已无法保存或删除，请重启 Rustortion。",
            ),
            (
                |t| t.status_read_only,
                "'{}' is read-only: the preset folder could not be written.",
                "'{}' 为只读：无法写入预设文件夹。",
            ),
        ];
        for (get, en, zh) in keys {
            assert_eq!((get(&EN), get(&ZH_CN)), (en, zh));
        }
    }

    /// PS-4b: the start-up lines. §L's ZH for `status_imported` puts the folder first, but
    /// `fill` is positional, so the count comes first (Q1); `status_seed_failed` has no §L row.
    #[test]
    fn preset_setup_keys() {
        let keys: [(Getter, &str, &str); 3] = [
            (
                |t| t.status_imported,
                "Imported {} presets from {}",
                "已导入 {} 个预设（来自 {}）",
            ),
            (
                |t| t.status_unreadable,
                "{} preset files could not be read. See the log.",
                "{} 个预设文件无法读取，详见日志。",
            ),
            (
                |t| t.status_seed_failed,
                "Could not set up the preset folder: {}",
                "无法初始化预设文件夹：{}",
            ),
        ];
        for (get, en, zh) in keys {
            assert_eq!((get(&EN), get(&ZH_CN)), (en, zh));
        }
    }

    /// PS-4c: `Saving...` and the deleted-elsewhere line as §L has them; the Save As prefill
    /// (TB-12 gives "<name> copy"; §L has no row for it).
    #[test]
    fn shared_preset_look_keys() {
        let keys: [(Getter, &str, &str); 3] = [
            (|t| t.status_saving, "Saving...", "正在保存..."),
            (
                |t| t.status_deleted_elsewhere,
                "'{}' was deleted in another window. It is still loaded.",
                "'{}' 已在另一个窗口中被删除，但仍处于载入状态。",
            ),
            (|t| t.preset_copy_name, "{} copy", "{} 副本"),
        ];
        for (get, en, zh) in keys {
            assert_eq!((get(&EN), get(&ZH_CN)), (en, zh));
        }
    }

    /// PS-5b Q5: the plugin's line for a restored preset whose file is gone.
    #[test]
    fn gone_from_folder_key() {
        assert_eq!(
            (EN.status_gone_from_folder, ZH_CN.status_gone_from_folder),
            (
                "'{}' is no longer in the preset folder. The project's saved settings are loaded.",
                "预设文件夹中已没有 '{}'。已载入工程保存的设置。",
            )
        );
    }

    #[test]
    fn design_a_keys_are_translated_in_zh_cn() {
        // §15 keeps these two identical in both languages.
        let same = ["nam_add_stage", "open_midi"];
        for (key, get, _) in DESIGN_A_KEYS {
            assert_eq!(get(&ZH_CN) == get(&EN), same.contains(key), "{key}");
        }
    }

    /// The stage parameter label tooltips (TT-2a).
    const STAGE_TIP_KEYS: &[(&str, Getter)] = &[
        ("tip_preamp_clipper", |t| t.tip_preamp_clipper),
        ("tip_preamp_gain", |t| t.tip_preamp_gain),
        ("tip_preamp_bias", |t| t.tip_preamp_bias),
        ("tip_compressor_threshold", |t| t.tip_compressor_threshold),
        ("tip_compressor_ratio", |t| t.tip_compressor_ratio),
        ("tip_compressor_attack", |t| t.tip_compressor_attack),
        ("tip_compressor_release", |t| t.tip_compressor_release),
        ("tip_compressor_makeup", |t| t.tip_compressor_makeup),
        ("tip_tonestack_model", |t| t.tip_tonestack_model),
        ("tip_tonestack_bass", |t| t.tip_tonestack_bass),
        ("tip_tonestack_mid", |t| t.tip_tonestack_mid),
        ("tip_tonestack_treble", |t| t.tip_tonestack_treble),
        ("tip_tonestack_presence", |t| t.tip_tonestack_presence),
        ("tip_poweramp_type", |t| t.tip_poweramp_type),
        ("tip_poweramp_drive", |t| t.tip_poweramp_drive),
        ("tip_poweramp_sag", |t| t.tip_poweramp_sag),
        ("tip_poweramp_sag_release", |t| t.tip_poweramp_sag_release),
        ("tip_level_gain", |t| t.tip_level_gain),
        ("tip_noise_gate_threshold", |t| t.tip_noise_gate_threshold),
        ("tip_noise_gate_range", |t| t.tip_noise_gate_range),
        ("tip_noise_gate_attack", |t| t.tip_noise_gate_attack),
        ("tip_noise_gate_hold", |t| t.tip_noise_gate_hold),
        ("tip_noise_gate_release", |t| t.tip_noise_gate_release),
        ("tip_noise_gate_key_from_input", |t| {
            t.tip_noise_gate_key_from_input
        }),
        ("tip_multiband_saturator_low_freq", |t| {
            t.tip_multiband_saturator_low_freq
        }),
        ("tip_multiband_saturator_high_freq", |t| {
            t.tip_multiband_saturator_high_freq
        }),
        ("tip_multiband_saturator_drive", |t| {
            t.tip_multiband_saturator_drive
        }),
        ("tip_multiband_saturator_level", |t| {
            t.tip_multiband_saturator_level
        }),
        ("tip_delay_time", |t| t.tip_delay_time),
        ("tip_delay_feedback", |t| t.tip_delay_feedback),
        ("tip_delay_mix", |t| t.tip_delay_mix),
        ("tip_reverb_room_size", |t| t.tip_reverb_room_size),
        ("tip_reverb_damping", |t| t.tip_reverb_damping),
        ("tip_reverb_mix", |t| t.tip_reverb_mix),
        ("tip_eq_band", |t| t.tip_eq_band),
        ("tip_tremolo_rate", |t| t.tip_tremolo_rate),
        ("tip_tremolo_depth", |t| t.tip_tremolo_depth),
        ("tip_tremolo_shape", |t| t.tip_tremolo_shape),
    ];

    #[test]
    fn stage_tips_are_filled_translated_and_short() {
        assert_eq!(STAGE_TIP_KEYS.len(), 38);
        for (key, get) in STAGE_TIP_KEYS {
            for lang in LANGUAGES {
                let value = get(Translations::for_language(*lang));
                assert!(!value.trim().is_empty(), "{key} is empty in {lang}");
                assert_eq!(value, value.trim(), "{key} has stray whitespace in {lang}");
            }
            assert_ne!(get(&EN), get(&ZH_CN), "{key} is untranslated");
            // The key row's explanation is long on purpose (TT-2a).
            if *key != "tip_noise_gate_key_from_input" {
                let len = get(&EN).chars().count();
                assert!(len <= 90, "{key} is {len} characters in EN");
            }
        }
    }

    /// TT-2a rev1: wording grounded in the DSP (tone stack corners, gate hysteresis).
    #[test]
    fn dsp_grounded_tips_match_review_text() {
        assert_eq!(
            (EN.tip_tonestack_model, ZH_CN.tip_tonestack_model),
            (
                "Moves where Bass, Treble and Presence act: lowest on American, highest on Modern.",
                "低音、高音和临场感的作用频点：American 最低，Modern 最高。",
            )
        );
        assert_eq!(
            EN.tip_noise_gate_threshold,
            "Opens above this level, shuts a little below it; Key from input reads your guitar instead."
        );
        assert_eq!(
            EN.tip_preamp_clipper,
            "How the preamp clips: Soft is round and smooth, Hard is edgy; the tube types add warmth."
        );
    }

    /// Pick-list tips name options as the pick list draws them, and the gate tip names the checkbox.
    #[test]
    fn tips_name_options_by_their_shown_labels() {
        use rustortion_core::amp::stages::clipper::ClipperType;
        use rustortion_core::amp::stages::tonestack::ToneStackModel;
        for t in [&EN, &ZH_CN] {
            for m in [ToneStackModel::American, ToneStackModel::Modern] {
                assert!(t.tip_tonestack_model.contains(&m.to_string()), "{m}");
            }
            for c in [ClipperType::Soft, ClipperType::Hard] {
                assert!(t.tip_preamp_clipper.contains(&c.to_string()), "{c}");
            }
            assert!(t.tip_noise_gate_threshold.contains(t.gate_key_from_input));
        }
    }
}
