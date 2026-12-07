//! The standalone's dialogs as sheets over the AMP tab (RL-2 §D), with the mockups' data.
//!
//! Settings, MIDI and the Tuner keep their state in the standalone, so these scenes hand
//! their views a fixed state; the Hotkeys dialog is the app's own.

use iced::Element;
use iced::keyboard::{Key, Modifiers};
use rustortion_core::tuner::TunerInfo;

use super::backend::{SCENE_SAMPLE_RATE, SceneBackend};
use crate::app::SharedApp;
use crate::components::dialogs::midi::{Capture, MidiView};
use crate::components::dialogs::settings::{SettingsView, nam_note};
use crate::components::dialogs::tuner;
use crate::handlers::hotkey::HotkeyHandler;
use crate::hotkey::{HotkeyMapping, HotkeySettings};
use crate::messages::{HotkeyMessage, Message, MidiMessage, SettingsMessage, TunerMessage};
use crate::tabs::Tab;

/// Draws a sheet over the scene's window, or nothing.
pub type Overlay = for<'a> fn(&'a SharedApp<SceneBackend>) -> Option<Sheet<'a>>;

/// A sheet and what a click on its scrim sends: what Esc does there (SE-9a).
pub struct Sheet<'a> {
    pub view: Element<'a, Message>,
    pub scrim: Message,
}

const fn sheet(view: Element<'_, Message>, scrim: Message) -> Option<Sheet<'_>> {
    Some(Sheet { view, scrim })
}

const INPUT: &str = "alsa_input.usb-Focusrite_Scarlett_2i2_USB-00.analog-stereo:capture_FL";
const OUTPUT_L: &str = "alsa_output.usb-Focusrite_Scarlett_2i2_USB-00.analog-stereo:playback_FL";
const OUTPUT_R: &str = "alsa_output.usb-Focusrite_Scarlett_2i2_USB-00.analog-stereo:playback_FR";
const PRESETS: [&str; 4] = ["Dual Rectifier", "Clean Overdrive", "Djent Eb", "Jazz"];
/// The buffer size JACK runs at and the request applied.
const BUFFER: u32 = 256;

fn owned(items: &[&str]) -> Vec<String> {
    items.iter().map(|&s| s.to_owned()).collect()
}

/// The sheet's state in the mockups: JACK at 48000 / 256, `requested_rate` applied and
/// shown, `buffer_size` in its row, the app's factor and chain.
fn settings_view(
    app: &SharedApp<SceneBackend>,
    requested_rate: u32,
    buffer_size: u32,
) -> SettingsView {
    let factor = app.oversampling_factor;
    let model_rate = |key: &str| {
        rustortion_core::nam::registry::get(key).map(|m| m.expected_sample_rate() as u32)
    };
    SettingsView {
        jack_sample_rate: SCENE_SAMPLE_RATE as usize,
        jack_buffer_size: BUFFER as usize,
        requested_sample_rate: requested_rate,
        requested_buffer_size: BUFFER,
        sample_rate: requested_rate,
        buffer_size,
        inputs: owned(&[INPUT]),
        outputs: owned(&[OUTPUT_L, OUTPUT_R]),
        input_port: INPUT.to_owned(),
        output_left_port: OUTPUT_L.to_owned(),
        output_right_port: OUTPUT_R.to_owned(),
        audio_dirty: buffer_size != BUFFER,
        oversampling_factor: factor,
        nam_note: nam_note(&app.stages, SCENE_SAMPLE_RATE * factor, &model_rate),
        nam_dir: "~/.config/rustortion/nam".to_owned(),
        nam_dir_dirty: false,
        recording_dir: "~/Music/rustortion".to_owned(),
        theme: app.theme,
    }
}

const SETTINGS_SCRIM: Message = Message::Settings(SettingsMessage::Close);

/// D-5, SE-1: JACK runs at the requested rate and buffer size.
pub fn settings(app: &SharedApp<SceneBackend>) -> Option<Sheet<'_>> {
    sheet(
        settings_view(app, SCENE_SAMPLE_RATE, BUFFER).view(),
        SETTINGS_SCRIM,
    )
}

/// D-11, SE-3: 44100 requested, JACK at 48000.
pub fn settings_mismatch(app: &SharedApp<SceneBackend>) -> Option<Sheet<'_>> {
    sheet(settings_view(app, 44_100, BUFFER).view(), SETTINGS_SCRIM)
}

/// SE-4: the buffer size changed to 128 and not applied.
pub fn settings_unapplied(app: &SharedApp<SceneBackend>) -> Option<Sheet<'_>> {
    sheet(
        settings_view(app, SCENE_SAMPLE_RATE, 128).view(),
        SETTINGS_SCRIM,
    )
}

fn midi_view(capture: Capture, chosen: Option<&str>) -> MidiView {
    let mut log = owned(&[
        "Ch1 CC #21 val=127",
        "Ch1 CC #21 val=0",
        "Ch1 CC #20 val=127",
        "Ch1 Note On #36 val=92",
        "Ch1 Note Off #36 val=0",
    ]);
    if let Capture::Captured(event) = &capture {
        log.insert(0, event.clone());
        log.pop();
    }
    MidiView {
        controllers: owned(&["Launchkey Mini MK3 MIDI 1"]),
        controller: Some("Launchkey Mini MK3 MIDI 1".to_owned()),
        capture,
        presets: owned(&PRESETS),
        preset_for_mapping: chosen.map(str::to_owned),
        mappings: (20..24)
            .zip(PRESETS)
            .map(|(cc, preset)| (format!("Ch1 CC/Note {cc}"), preset.to_owned()))
            .collect(),
        log,
    }
}

/// D-6: connected, four mappings, five log lines.
pub fn midi(_: &SharedApp<SceneBackend>) -> Option<Sheet<'_>> {
    let view = midi_view(Capture::Idle, None).view().map(Message::Midi);
    sheet(view, Message::Midi(MidiMessage::Close))
}

/// D-12: waiting for a control; the scrim cancels the learning, as Esc does.
pub fn midi_learning(_: &SharedApp<SceneBackend>) -> Option<Sheet<'_>> {
    let view = midi_view(Capture::Waiting, None).view().map(Message::Midi);
    sheet(view, Message::Midi(MidiMessage::CancelLearning))
}

/// D-12: a control captured and a preset chosen.
pub fn midi_captured(_: &SharedApp<SceneBackend>) -> Option<Sheet<'_>> {
    let captured = Capture::Captured("Ch1 CC #24 val=127".to_owned());
    let view = midi_view(captured, Some("Jazz")).view().map(Message::Midi);
    sheet(view, Message::Midi(MidiMessage::Close))
}

/// The app's Hotkeys dialog, whatever state the scene's messages left it in.
pub fn hotkeys(app: &SharedApp<SceneBackend>) -> Option<Sheet<'_>> {
    let scrim = if app.hotkey_handler.is_learning() {
        HotkeyMessage::CancelLearning
    } else {
        HotkeyMessage::Close
    };
    sheet(app.hotkey_handler.view()?, Message::Hotkey(scrim))
}

/// D-8: A, 3 cents sharp, in tune.
pub fn tuner(_: &SharedApp<SceneBackend>) -> Option<Sheet<'_>> {
    let info = TunerInfo {
        frequency: Some(110.3),
        note: Some("A".to_owned()),
        cents_off: Some(3.0),
        in_tune: true,
    };
    sheet(
        tuner::view(&info).map(Message::Tuner),
        Message::Tuner(TunerMessage::Toggle),
    )
}

/// Three hotkeys, as in `dialog-hotkeys-800x600.png`.
pub fn hotkey_mappings(app: &mut SharedApp<SceneBackend>) {
    let mapping = |key: &str, mods: &[&str], preset: &str| {
        HotkeyMapping::new(key.to_owned(), owned(mods), preset.to_owned())
    };
    app.hotkey_handler = HotkeyHandler::new(HotkeySettings {
        mappings: vec![
            mapping("1", &["Ctrl"], PRESETS[0]),
            mapping("2", &["Ctrl"], PRESETS[1]),
            mapping("F5", &[], PRESETS[2]),
        ],
    });
}

/// The window under every dialog scene: AMP, Noise Gate collapsed, as the mockups draw it.
pub fn under_sheet() -> Vec<Message> {
    vec![
        Message::TabSelected(Tab::Amp),
        Message::ToggleStageCollapse(0),
    ]
}

/// Hotkeys open, Ctrl+3 captured, and `preset` chosen if any (D-7).
pub fn hotkey_capture(preset: Option<&str>) -> Vec<Message> {
    let mut messages = under_sheet();
    messages.extend([
        Message::Hotkey(HotkeyMessage::Open),
        Message::Hotkey(HotkeyMessage::StartLearning),
        Message::KeyPressed(Key::Character("3".into()), Modifiers::CTRL),
    ]);
    if let Some(preset) = preset {
        messages.push(Message::Hotkey(HotkeyMessage::PresetSelected(
            preset.to_owned(),
        )));
    }
    messages
}
