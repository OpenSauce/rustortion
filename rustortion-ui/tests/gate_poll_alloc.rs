//! NG-4: the stage-meter poll reuses its buffer; no tick allocates or frees.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::PathBuf;

use iced::time::{Duration, Instant};
use rustortion_core::amp::stages::StageMeter;
use rustortion_core::audio::peak_meter::PeakMeterInfo;
use rustortion_core::preset::InputFilterConfig;
use rustortion_core::preset::stage_config::StageConfig;
use rustortion_ui::app::gate_meters::GateMeters;
use rustortion_ui::backend::{Capabilities, ExternalEvent, ParamBackend};
use rustortion_ui::components::status_slot::{BarState, HintKey, StatusSlot};
use rustortion_ui::messages::StatusMessage;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static HEAP_OPS: Cell<u32> = const { Cell::new(0) };
}

fn note_heap_op() {
    // `try_with`: the allocator also runs while thread locals are torn down.
    if COUNTING.try_with(Cell::get).unwrap_or(false) {
        let _ = HEAP_OPS.try_with(|n| n.set(n.get() + 1));
    }
}

struct CountingAlloc;

// SAFETY: forwards every call to `System` unchanged; only counts on this thread.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note_heap_op();
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note_heap_op();
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note_heap_op();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAlloc = CountingAlloc;

fn heap_ops(f: impl FnOnce()) -> u32 {
    HEAP_OPS.with(|n| n.set(0));
    COUNTING.with(|on| on.set(true));
    f();
    COUNTING.with(|on| on.set(false));
    HEAP_OPS.with(Cell::get)
}

/// A gate open at position 0 and closing at 63, as an engine would publish them.
struct Engine(Capabilities);

impl ParamBackend for Engine {
    fn set_parameter(&self, _: usize, _: &'static str, _: f32) {}
    fn rebuild_stage(&self, _: usize, _: &StageConfig) {}
    fn set_amp_chain(&self, _: &[StageConfig]) {}
    fn set_bypass(&self, _: usize, _: bool) {}
    fn add_stage(&self, _: usize, _: &StageConfig) {}
    fn remove_stage(&self, _: usize) {}
    fn swap_stages(&self, _: usize, _: usize) {}
    fn set_ir(&self, _: &str) {}
    fn set_ir_bypass(&self, _: bool) {}
    fn set_ir_gain(&self, _: f32) {}
    fn set_input_filter(&self, _: &InputFilterConfig) {}
    fn set_pitch_shift(&self, _: i32) {}
    fn set_oversampling(&self, _: u32) {}
    fn sample_rate(&self) -> u32 {
        48_000
    }
    fn oversampling_factor(&self) -> u32 {
        1
    }
    fn capabilities(&self) -> &Capabilities {
        &self.0
    }
    fn get_available_irs(&self) -> Vec<String> {
        Vec::new()
    }
    fn get_peak_meter_info(&self) -> Option<ExternalEvent> {
        None
    }
    fn get_input_peak_info(&self) -> Option<PeakMeterInfo> {
        None
    }
    fn nam_models_dir(&self) -> Option<PathBuf> {
        None
    }
    fn rescan_nam_models(&self) -> Result<usize, String> {
        Ok(0)
    }
    fn ir_dir(&self) -> Option<PathBuf> {
        None
    }
    fn rescan_irs(&self) -> Result<usize, String> {
        Ok(0)
    }
    fn take_stage_meters(&self, out: &mut [Option<StageMeter>]) -> Option<u32> {
        out.fill(None);
        out[0] = Some(StageMeter {
            gain: 1.0,
            level: 0.3,
            open: true,
        });
        out[63] = Some(StageMeter {
            gain: 0.5,
            level: 0.01,
            open: false,
        });
        Some(3)
    }
}

#[test]
fn polling_and_following_the_hint_never_touch_the_heap() {
    let engine = Engine(Capabilities::plugin());
    let mut meters = GateMeters::default();
    let mut status = StatusSlot::default();
    let key = HintKey::GateDot { stage: 0 };
    status.update(
        StatusMessage::Hint {
            key,
            text: "Gate open".into(),
        },
        BarState::default(),
    );
    let t0 = Instant::now();
    // The first poll is discarded (C3d); every later one is shown.
    meters.poll(&engine, t0);
    let ops = heap_ops(|| {
        for n in 1..=100u64 {
            meters.poll(&engine, t0 + Duration::from_millis(33 * n));
            status.retext_hint(
                key,
                if n % 2 == 0 {
                    "Gate open"
                } else {
                    "Gate closing"
                },
            );
        }
    });
    assert_eq!(ops, 0, "heap operations in 100 polls");
    assert!(meters.reading(0).is_some_and(|m| m.open));
    assert!(meters.reading(63).is_some_and(|m| !m.open));
}
