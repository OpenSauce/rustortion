//! Plugin logger: nice-plug's default subscriber plus a `log` -> `tracing` bridge.

use nice_plug::tracing::Subscriber;
use nice_plug::tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Library chatter nih-plug's logger filtered out; the bridge would forward it otherwise.
const QUIET_TARGETS: &[&str] = &[
    "cosmic_text::buffer",
    "cosmic_text::shape",
    "selectors::matching",
    #[cfg(not(debug_assertions))]
    "cosmic_text::font::system::std",
];

/// Install the logger; true only on success, which is when nice-plug installs its panic hook.
pub fn install() -> bool {
    // `try_init` also installs `LogTracer`, so `log::` records from core and ui reach it.
    subscriber(nice_plug::log::writer_from_env())
        .try_init()
        .is_ok()
}

/// nice-plug's default `FmtSubscriber` (`wrapper/util.rs`), behind the noise filter.
fn subscriber<W>(writer: W) -> impl Subscriber + Send + Sync + 'static
where
    W: for<'w> MakeWriter<'w> + Send + Sync + 'static,
{
    #[cfg(debug_assertions)]
    let fmt = tracing_subscriber::FmtSubscriber::builder()
        .with_max_level(LevelFilter::DEBUG)
        .with_target(true)
        .with_ansi(false)
        .with_writer(writer)
        .finish();

    #[cfg(not(debug_assertions))]
    let fmt = tracing_subscriber::FmtSubscriber::builder()
        .with_max_level(LevelFilter::INFO)
        .with_target(false)
        .without_time()
        .with_ansi(false)
        .with_writer(writer)
        .finish();

    let filter = QUIET_TARGETS
        .iter()
        .fold(Targets::new().with_default(LevelFilter::TRACE), |f, t| {
            f.with_target(*t, LevelFilter::OFF)
        });
    fmt.with(filter)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::{Arc, Mutex, PoisonError};

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl Write for Buffer {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Buffer {
        fn contents(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap_or_else(PoisonError::into_inner))
                .into_owned()
        }
    }

    /// Run `f` with the plugin subscriber as this thread's default and the bridge installed.
    fn captured(f: impl FnOnce()) -> String {
        let buffer = Buffer::default();
        let writer = buffer.clone();
        // `set_default` runs `LogTracer::init()` (error ignored) before scoping the subscriber.
        let guard = subscriber(move || writer.clone()).set_default();
        f();
        drop(guard);
        buffer.contents()
    }

    #[test]
    fn log_records_reach_the_subscriber() {
        let out = captured(|| log::info!("log bridge probe 7f3a"));
        assert!(out.contains("log bridge probe 7f3a"), "captured: {out:?}");
    }

    #[test]
    fn tracing_records_reach_the_subscriber() {
        let out = captured(|| nice_plug::nice_log!("nice_log probe 91c2"));
        assert!(out.contains("nice_log probe 91c2"), "captured: {out:?}");
    }

    #[test]
    fn quiet_targets_are_dropped() {
        let out = captured(|| {
            log::info!(target: "cosmic_text::shape", "shape noise 5d10");
            log::info!(target: "cosmic_text::buffer::sub", "buffer noise 5d10");
            log::info!(target: "selectors::matching", "selector noise 5d10");
            log::info!(target: "cosmic_text::font", "kept 5d10");
        });
        assert!(!out.contains("noise 5d10"), "captured: {out:?}");
        assert!(out.contains("kept 5d10"), "captured: {out:?}");
    }
}
