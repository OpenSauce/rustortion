//! RL-3i: the level blocks through `SharedApp`: trims and their host gestures, the clip latch
//! and its warning, the meter poll's pace.

use rustortion_core::audio::peak_meter::PeakMeterInfo;

use super::*;
use crate::backend::Trim;
use crate::components::peak_meter::{IDLE_POLL_INTERVAL, POLL_INTERVAL, QUIET_POLLS};
use crate::components::status_slot::Shown;
use crate::i18n::{Language, Translations};
use crate::messages::LevelsMessage;

/// What the GUI asked of the backend's trims, in order.
#[derive(Debug, Clone, Copy, PartialEq)]
enum TrimCall {
    Begin(Trim),
    Set(Trim, f32),
    End(Trim),
}

/// What the host saw: a begin is ignored while a gesture is open, as the plugin backend does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HostEvent {
    Begin(Trim),
    End(Trim),
}

/// A backend with trims, both peaks and the plugin's one-gesture-per-drag rule.
struct LevelsBackend {
    capabilities: Capabilities,
    calls: Mutex<Vec<TrimCall>>,
    host: Mutex<Vec<HostEvent>>,
    open: Mutex<[bool; 2]>,
    trims: Mutex<(f32, f32)>,
    /// IN and OUT peaks, xruns and CPU every poll reads.
    feed: Mutex<(f32, f32, u64, f32)>,
}

const fn slot(trim: Trim) -> usize {
    match trim {
        Trim::Input => 0,
        Trim::Output => 1,
    }
}

fn reading(db: f32) -> PeakMeterInfo {
    PeakMeterInfo {
        peak_db: db,
        peak_linear: 10f32.powf(db / 20.0),
        is_clipping: db >= -0.45,
    }
}

impl LevelsBackend {
    fn new() -> Self {
        Self {
            capabilities: Capabilities::plugin(),
            calls: Mutex::new(Vec::new()),
            host: Mutex::new(Vec::new()),
            open: Mutex::new([false; 2]),
            trims: Mutex::new((0.0, 0.0)),
            feed: Mutex::new((-18.4, -12.5, 0, 0.0)),
        }
    }

    /// The backend's idle timer ends every open gesture (`TRIM_GESTURE_IDLE` in the plugin).
    fn idle_end(&self) {
        let mut open = self.open.lock().unwrap();
        for trim in [Trim::Input, Trim::Output] {
            if std::mem::take(&mut open[slot(trim)]) {
                self.host.lock().unwrap().push(HostEvent::End(trim));
            }
        }
    }

    fn set_peaks(&self, input: f32, output: f32) {
        let mut feed = self.feed.lock().unwrap();
        feed.0 = input;
        feed.1 = output;
    }

    fn set(&self, trim: Trim, db: f32) {
        self.calls.lock().unwrap().push(TrimCall::Set(trim, db));
        let mut trims = self.trims.lock().unwrap();
        match trim {
            Trim::Input => trims.0 = db,
            Trim::Output => trims.1 = db,
        }
    }
}

impl ParamBackend for LevelsBackend {
    fn set_parameter(&self, _stage_idx: usize, _name: &'static str, _value: f32) {}
    fn rebuild_stage(&self, _stage_idx: usize, _config: &StageConfig) {}
    fn set_amp_chain(&self, _stages: &[StageConfig]) {}
    fn set_bypass(&self, _stage_idx: usize, _bypassed: bool) {}
    fn add_stage(&self, _idx: usize, _config: &StageConfig) {}
    fn remove_stage(&self, _idx: usize) {}
    fn swap_stages(&self, _a: usize, _b: usize) {}
    fn set_ir(&self, _path: &str) {}
    fn set_ir_bypass(&self, _bypassed: bool) {}
    fn set_ir_gain(&self, _gain: f32) {}
    fn set_input_filter(&self, _filter: &InputFilterConfig) {}
    fn set_pitch_shift(&self, _semitones: i32) {}
    fn set_oversampling(&self, _factor: u32) {}
    fn sample_rate(&self) -> u32 {
        48_000
    }
    fn oversampling_factor(&self) -> u32 {
        1
    }
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }
    fn get_available_irs(&self) -> Vec<String> {
        Vec::new()
    }
    fn get_peak_meter_info(&self) -> Option<ExternalEvent> {
        let (_, out, xrun_count, cpu_load) = *self.feed.lock().unwrap();
        Some(ExternalEvent::PeakMeterUpdate {
            info: reading(out),
            xrun_count,
            cpu_load,
        })
    }
    fn get_input_peak_info(&self) -> Option<PeakMeterInfo> {
        Some(reading(self.feed.lock().unwrap().0))
    }
    fn nam_models_dir(&self) -> Option<std::path::PathBuf> {
        None
    }
    fn rescan_nam_models(&self) -> Result<usize, String> {
        Ok(0)
    }
    fn ir_dir(&self) -> Option<std::path::PathBuf> {
        None
    }
    fn rescan_irs(&self) -> Result<usize, String> {
        Ok(0)
    }
    fn set_input_trim_db(&self, db: f32) {
        self.set(Trim::Input, db);
    }
    fn set_output_trim_db(&self, db: f32) {
        self.set(Trim::Output, db);
    }
    fn input_trim_db(&self) -> f32 {
        self.trims.lock().unwrap().0
    }
    fn output_trim_db(&self) -> f32 {
        self.trims.lock().unwrap().1
    }
    fn begin_trim_edit(&self, trim: Trim) {
        self.calls.lock().unwrap().push(TrimCall::Begin(trim));
        let mut open = self.open.lock().unwrap();
        if !std::mem::replace(&mut open[slot(trim)], true) {
            self.host.lock().unwrap().push(HostEvent::Begin(trim));
        }
    }
    fn end_trim_edit(&self, trim: Trim) {
        self.calls.lock().unwrap().push(TrimCall::End(trim));
        if std::mem::take(&mut self.open.lock().unwrap()[slot(trim)]) {
            self.host.lock().unwrap().push(HostEvent::End(trim));
        }
    }
}

fn levels_app() -> SharedApp<LevelsBackend> {
    app_with(LevelsBackend::new(), Vec::new())
}

fn send(app: &mut SharedApp<LevelsBackend>, msg: LevelsMessage) {
    let _ = app.update(Message::Levels(msg));
}

fn trim_calls(app: &SharedApp<LevelsBackend>) -> Vec<TrimCall> {
    app.backend.calls.lock().unwrap().clone()
}

fn host_events(app: &SharedApp<LevelsBackend>) -> Vec<HostEvent> {
    app.backend.host.lock().unwrap().clone()
}

/// The status line now: its kind and text (no hint).
fn line(app: &SharedApp<LevelsBackend>) -> Option<(StatusKind, String)> {
    match app.status.shown(app.bar_state())? {
        Shown::Line { kind, text, .. } => Some((kind, text.to_owned())),
        Shown::Hint(_) => None,
    }
}

/// `get` in either language: the language is process-wide and other tests switch it.
fn either(get: fn(&Translations) -> &'static str) -> [&'static str; 2] {
    [Language::English, Language::ZhCn].map(|l| get(Translations::for_language(l)))
}

fn assert_warns(app: &SharedApp<LevelsBackend>, get: fn(&Translations) -> &'static str) {
    let (kind, text) = line(app).expect("a status line");
    assert_eq!(kind, StatusKind::Warning);
    assert!(either(get).contains(&text.as_str()), "{text}");
}

fn poll(app: &mut SharedApp<LevelsBackend>) {
    let _ = app.update(Message::PeakMeterUpdate);
}

#[test]
fn a_trim_drag_sets_each_value_after_a_begin_and_ends_once_on_release() {
    // SG-7 + M1: begin before every set, the value as the slider sent it, one end on release;
    // the pointer leaving afterwards ends nothing more.
    let mut app = levels_app();
    send(&mut app, LevelsMessage::TrimDragged(Trim::Input, -3.0));
    send(&mut app, LevelsMessage::TrimDragged(Trim::Input, -3.5));
    send(&mut app, LevelsMessage::TrimReleased(Trim::Input));
    send(&mut app, LevelsMessage::TrimLeft(Trim::Input));
    use TrimCall::{Begin, End, Set};
    assert_eq!(
        trim_calls(&app),
        [
            Begin(Trim::Input),
            Set(Trim::Input, -3.0),
            Begin(Trim::Input),
            Set(Trim::Input, -3.5),
            End(Trim::Input),
        ]
    );
    assert_eq!(
        host_events(&app),
        [HostEvent::Begin(Trim::Input), HostEvent::End(Trim::Input)]
    );
    assert_eq!(app.backend.input_trim_db(), -3.5);
    assert_eq!(app.backend.output_trim_db(), 0.0, "OUT untouched");
}

#[test]
fn ctrl_click_resets_the_trim_to_0_db_with_no_gesture() {
    // SG-6: the plain setter, no begin and no end.
    let mut app = levels_app();
    *app.backend.trims.lock().unwrap() = (-6.0, 4.5);
    send(&mut app, LevelsMessage::TrimReset(Trim::Output));
    assert_eq!(trim_calls(&app), [TrimCall::Set(Trim::Output, 0.0)]);
    assert_eq!(app.backend.output_trim_db(), 0.0);
    assert_eq!(app.backend.input_trim_db(), -6.0);
}

#[test]
fn a_drag_held_past_the_idle_end_reopens_one_gesture_not_one_per_move() {
    // The backend ends a gesture idle for 2 s; the next move opens one more, and the moves
    // after it join that one.
    let mut app = levels_app();
    send(&mut app, LevelsMessage::TrimDragged(Trim::Output, 1.0));
    send(&mut app, LevelsMessage::TrimDragged(Trim::Output, 1.5));
    app.backend.idle_end();
    for db in [2.0, 2.5, 3.0] {
        send(&mut app, LevelsMessage::TrimDragged(Trim::Output, db));
    }
    send(&mut app, LevelsMessage::TrimReleased(Trim::Output));
    use HostEvent::{Begin, End};
    assert_eq!(
        host_events(&app),
        [
            Begin(Trim::Output),
            End(Trim::Output),
            Begin(Trim::Output),
            End(Trim::Output),
        ]
    );
}

#[test]
fn leaving_the_slider_ends_a_drag_whose_release_never_came() {
    let mut app = levels_app();
    send(&mut app, LevelsMessage::TrimLeft(Trim::Input));
    assert_eq!(trim_calls(&app), [], "no drag, nothing to end");
    send(&mut app, LevelsMessage::TrimDragged(Trim::Input, -1.0));
    send(&mut app, LevelsMessage::TrimLeft(Trim::Input));
    assert_eq!(
        host_events(&app),
        [HostEvent::Begin(Trim::Input), HostEvent::End(Trim::Input)]
    );
    assert_eq!(trim_calls(&app).last(), Some(&TrimCall::End(Trim::Input)));
}

#[test]
fn leaving_the_slider_takes_its_hint_down() {
    let mut app = levels_app();
    let _ = app.update(Message::Status(StatusMessage::Hint {
        key: crate::components::level_block::trim_hint(Trim::Output),
        text: "Output level, after everything".into(),
    }));
    assert!(app.status.shown(app.bar_state()).is_some());
    send(&mut app, LevelsMessage::TrimLeft(Trim::Output));
    assert!(app.status.shown(app.bar_state()).is_none());
}

#[test]
fn a_trim_makes_no_undo_step_and_undo_leaves_it_alone() {
    // SG-7: a trim is not rig state: no step of its own, and undoing a rig edit sets no trim.
    let mut app = levels_app();
    send(&mut app, LevelsMessage::TrimDragged(Trim::Input, -6.0));
    send(&mut app, LevelsMessage::TrimReleased(Trim::Input));
    assert_eq!(app.history.len(), (0, 0), "a trim drag made an undo step");
    let _ = app.update(Message::AddStage(StageType::Level));
    let before = trim_calls(&app);
    let _ = app.update(Message::Undo);
    assert!(app.stages.is_empty(), "the undo ran");
    assert_eq!(trim_calls(&app), before);
    assert_eq!(app.backend.input_trim_db(), -6.0);
}

#[test]
fn a_peak_at_0_db_latches_the_mark_and_posts_the_sticky_warning_once() {
    // SG-5: latch at ≥ 0 dB, keep it after the level drops, clear on click with the warning.
    let mut app = levels_app();
    app.backend.set_peaks(-0.2, -12.5);
    poll(&mut app);
    assert!(
        !app.peak_meter_display.is_clipped(Trim::Input),
        "below 0 dB"
    );
    assert_eq!(line(&app), None);

    app.backend.set_peaks(0.0, -12.5);
    poll(&mut app);
    assert!(app.peak_meter_display.is_clipped(Trim::Input));
    assert_warns(&app, |t| t.status_in_clipped);

    // Posted once: dismissed, it does not come back while the level stays over or drops.
    let _ = app.update(Message::Status(StatusMessage::Dismiss));
    for db in [0.4, -20.0, 0.1] {
        app.backend.set_peaks(db, -12.5);
        poll(&mut app);
        assert!(app.peak_meter_display.is_clipped(Trim::Input), "{db}");
        assert_eq!(line(&app), None, "reposted at {db}");
    }

    // Clearing while the level is low: the next poll does not latch again.
    app.backend.set_peaks(-20.0, -12.5);
    send(&mut app, LevelsMessage::ClearClip(Trim::Input));
    poll(&mut app);
    assert!(!app.peak_meter_display.is_clipped(Trim::Input));
}

#[test]
fn clearing_the_latch_withdraws_its_warning_and_only_its_own() {
    let mut app = levels_app();
    app.backend.set_peaks(0.0, -12.5);
    poll(&mut app);
    assert_warns(&app, |t| t.status_in_clipped);
    send(&mut app, LevelsMessage::ClearClip(Trim::Input));
    assert_eq!(line(&app), None, "the warning went with the latch");

    // OUT's warning stays when IN is cleared.
    app.backend.set_peaks(0.0, 0.5);
    poll(&mut app);
    assert!(app.peak_meter_display.is_clipped(Trim::Output));
    assert_warns(&app, |t| t.status_out_clipped);
    app.backend.set_peaks(-20.0, -20.0);
    send(&mut app, LevelsMessage::ClearClip(Trim::Input));
    assert_warns(&app, |t| t.status_out_clipped);
    send(&mut app, LevelsMessage::ClearClip(Trim::Output));
    assert_eq!(line(&app), None);
}

#[test]
fn identical_polls_change_nothing_and_slow_the_poll() {
    // m2: the second identical poll changes no state; after 0.5 s of them the subscription
    // polls at 200 ms, and a moving reading brings 20 ms back.
    let mut app = levels_app();
    poll(&mut app);
    assert_eq!(app.peak_meter_display.poll_interval(), POLL_INTERVAL);
    for _ in 0..QUIET_POLLS {
        poll(&mut app);
    }
    assert_eq!(app.peak_meter_display.poll_interval(), IDLE_POLL_INTERVAL);
    assert_eq!(IDLE_POLL_INTERVAL, Duration::from_millis(200));
    app.backend.set_peaks(-10.0, -12.5);
    poll(&mut app);
    assert_eq!(
        app.peak_meter_display.poll_interval(),
        Duration::from_millis(20)
    );
}

/// Row 2 laid out (`render` only: layout needs the headless renderer).
#[cfg(feature = "render")]
mod view {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::Operation;
    use iced::advanced::widget::operation::{Outcome, black_box};
    use iced::{Event, Point, Rectangle, Renderer, Size, keyboard, mouse};
    use iced_test::runtime::UserInterface;
    use iced_test::runtime::user_interface::Cache;
    use iced_test::selector::{Candidate, Selector};

    use super::*;
    use crate::scenes::render::{FontSet, install_fonts};

    const WINDOW: Size = Size::new(800.0, 600.0);

    fn ui<'a>(
        root: Element<'a, Message>,
        renderer: &mut Renderer,
    ) -> UserInterface<'a, Message, iced::Theme, Renderer> {
        UserInterface::build(root, WINDOW, Cache::default(), renderer)
    }

    fn renderer() -> Renderer {
        install_fonts(FontSet::Embedded).unwrap();
        iced::futures::executor::block_on(<Renderer as Headless>::new(
            crate::font::EMBEDDED_FONT,
            iced::Pixels(crate::theme::TYPE_BODY),
            Some("tiny-skia"),
        ))
        .expect("headless tiny-skia renderer")
    }

    fn operate<T>(root: Element<'_, Message>, op: &mut impl Operation<T>) {
        let mut renderer = renderer();
        let mut ui = ui(root, &mut renderer);
        ui.operate(&renderer, &mut black_box(op));
    }

    fn texts(root: Element<'_, Message>) -> Vec<String> {
        let mut all = Selector::find_all(|c: Candidate<'_>| match c {
            Candidate::Text { content, .. } => Some(content.to_owned()),
            _ => None,
        });
        operate(root, &mut all);
        match all.finish() {
            Outcome::Some(found) => found,
            _ => Vec::new(),
        }
    }

    /// Bounds of every text saying `content`, in reading order.
    fn bounds_of_all(root: Element<'_, Message>, content: &str) -> Vec<Rectangle> {
        let want = content.to_owned();
        let mut all = Selector::find_all(move |c: Candidate<'_>| match c {
            Candidate::Text {
                content, bounds, ..
            } if content == want => Some(bounds),
            _ => None,
        });
        operate(root, &mut all);
        match all.finish() {
            Outcome::Some(found) => found,
            _ => Vec::new(),
        }
    }

    /// The messages a left click at `at` sends, Ctrl held if `ctrl`.
    fn click(root: Element<'_, Message>, at: Point, ctrl: bool) -> Vec<Message> {
        let mut renderer = renderer();
        let mut ui = ui(root, &mut renderer);
        let mut events = Vec::new();
        if ctrl {
            events.push(Event::Keyboard(keyboard::Event::ModifiersChanged(
                keyboard::Modifiers::CTRL,
            )));
        }
        events.extend([
            Event::Mouse(mouse::Event::CursorMoved { position: at }),
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        ]);
        let mut messages = Vec::new();
        let _ = ui.update(
            &events,
            mouse::Cursor::Available(at),
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut messages,
        );
        messages
    }

    fn levels(messages: Vec<Message>) -> Vec<LevelsMessage> {
        messages
            .into_iter()
            .filter_map(|m| match m {
                Message::Levels(l) => Some(l),
                _ => None,
            })
            .collect()
    }

    fn polled() -> SharedApp<LevelsBackend> {
        crate::i18n::set_language(Language::English);
        let mut app = levels_app();
        poll(&mut app);
        app
    }

    #[test]
    fn the_view_reads_the_trims_from_the_backend_with_no_message() {
        // SG-7: host automation moves the trim; the next view shows it.
        let app = polled();
        let all = texts(app.view());
        assert_eq!(all.iter().filter(|t| *t == "+0.0 dB").count(), 2, "{all:?}");
        assert!(all.iter().any(|t| t == "-18.4 dB"), "IN peak: {all:?}");
        assert!(all.iter().any(|t| t == "-12.5 dB"), "OUT peak: {all:?}");
        *app.backend.trims.lock().unwrap() = (-12.5, 6.0);
        let all = texts(app.view());
        assert!(all.iter().any(|t| t == "+6.0 dB"), "{all:?}");
        assert_eq!(
            all.iter().filter(|t| *t == "-12.5 dB").count(),
            2,
            "IN trim and OUT peak"
        );
        assert!(!all.iter().any(|t| t == "+0.0 dB"), "{all:?}");
    }

    #[test]
    fn silence_reads_minus_infinity() {
        let mut app = polled();
        app.backend.set_peaks(-120.0, f32::NEG_INFINITY);
        poll(&mut app);
        let all = texts(app.view());
        assert_eq!(all.iter().filter(|t| *t == "-∞ dB").count(), 2, "{all:?}");
    }

    #[test]
    fn no_block_without_a_peak_meter() {
        // Row 2, trims included, hangs on `has_peak_meter` alone.
        let mut app = polled();
        app.backend.capabilities.has_peak_meter = false;
        let all = texts(app.view());
        assert!(!all.iter().any(|t| t.ends_with(" dB")), "{all:?}");
    }

    #[test]
    fn a_click_on_the_trim_drags_and_ctrl_click_resets() {
        // The IN trim value's cell is right of the slider: 6 px gap, 64 px slider.
        let app = polled();
        let value = bounds_of_all(app.view(), "+0.0 dB")[0];
        let at = Point::new(value.x - 6.0 - 48.0, value.center_y());
        match levels(click(app.view(), at, false)).as_slice() {
            [
                LevelsMessage::TrimDragged(Trim::Input, db),
                LevelsMessage::TrimReleased(Trim::Input),
            ] => {
                assert!(*db < 0.0 && *db % 0.5 == 0.0, "{db}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            levels(click(app.view(), at, true)),
            [LevelsMessage::TrimReset(Trim::Input)]
        );
    }

    #[test]
    fn a_click_on_the_meter_clears_only_a_latched_mark() {
        let mut app = polled();
        let value = bounds_of_all(app.view(), "-12.5 dB")[0];
        // The OUT clip mark: the 6 px cell ends 6 px before its value.
        let at = Point::new(value.x - 6.0 - 3.0, value.center_y());
        assert_eq!(levels(click(app.view(), at, false)), []);
        app.backend.set_peaks(-18.4, 0.0);
        poll(&mut app);
        app.backend.set_peaks(-18.4, -12.5);
        poll(&mut app);
        let value = bounds_of_all(app.view(), "-12.5 dB")[0];
        let bar = Point::new(value.x - 40.0, value.center_y());
        assert_eq!(
            levels(click(app.view(), bar, false)),
            [LevelsMessage::ClearClip(Trim::Output)]
        );
    }
}
