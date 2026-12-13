use std::collections::HashMap;
use std::thread;

use crossbeam::channel::{Sender, unbounded};
use log::{debug, error};

use crate::audio::engine::{EngineHandle, PreparedIr};
use crate::ir::cabinet::ConvolverType;
use crate::ir::convolver::Convolver;
use crate::ir::loader::IrLoader;

enum IrRequest {
    /// Load an IR and send the built convolver to the engine.
    Load(String),
    /// Load an IR into the cache only (no convolver sent).
    Preload(String),
    /// Take a freshly scanned loader and forget every cached IR.
    Replace(IrLoader),
    /// Shut down the background thread.
    Shutdown,
}

/// Handle held by the `Manager` to send IR load requests.
pub struct IrLoadHandle {
    request_tx: Sender<IrRequest>,
    thread: Option<thread::JoinHandle<()>>,
}

impl IrLoadHandle {
    /// Request loading an IR by name and sending the built convolver to the engine.
    pub fn request_load(&self, name: &str) {
        if let Err(e) = self.request_tx.send(IrRequest::Load(name.to_owned())) {
            error!("Failed to send IR load request: {e}");
        }
    }

    /// Preload IR coefficients into the cache without sending to the engine.
    pub fn preload(&self, name: &str) {
        if let Err(e) = self.request_tx.send(IrRequest::Preload(name.to_owned())) {
            error!("Failed to send IR preload request: {e}");
        }
    }

    /// Hand the service a freshly scanned loader (a folder rescan). Requests sent before
    /// this finish on the old loader; the cache is cleared so an edited file is read again.
    pub fn replace_loader(&self, loader: IrLoader) {
        if let Err(e) = self.request_tx.send(IrRequest::Replace(loader)) {
            error!("Failed to send IR loader replacement: {e}");
        }
    }
}

impl Drop for IrLoadHandle {
    fn drop(&mut self) {
        let _ = self.request_tx.send(IrRequest::Shutdown);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

/// Build a `Convolver` from IR coefficients; `None` if they are rejected (e.g. non-finite).
fn build_convolver(coefficients: &[f32], convolver_type: ConvolverType) -> Option<Convolver> {
    let mut convolver = match convolver_type {
        ConvolverType::Fir => Convolver::new_fir(coefficients.len()),
        ConvolverType::TwoStage => Convolver::new_two_stage(),
    };

    convolver
        .set_ir(coefficients)
        .inspect_err(|e| error!("Failed to set IR on convolver: {e}"))
        .ok()?;
    Some(convolver)
}

/// Spawn the IR load service on a background thread.
///
/// The service receives IR load requests, loads WAV files via `IrLoader` (which resamples,
/// trims, truncates and level-matches them), caches the coefficients, builds a `Convolver`,
/// and sends it to the engine as an `EngineMessage::SwapIrConvolver`.
///
pub fn spawn(
    mut ir_loader: IrLoader,
    engine_handle: EngineHandle,
    sample_rate: usize,
    convolver_type: ConvolverType,
) -> IrLoadHandle {
    let (request_tx, request_rx) = unbounded::<IrRequest>();

    let thread = thread::Builder::new()
        .name("ir-load-service".into())
        .spawn(move || {
            let mut cache: HashMap<String, Vec<f32>> = HashMap::new();

            while let Ok(request) = request_rx.recv() {
                match request {
                    IrRequest::Load(name) => {
                        if !cache.contains_key(&name)
                            && !load_and_cache(&ir_loader, &name, sample_rate, &mut cache)
                        {
                            continue;
                        }

                        let coefficients = cache.get(&name).unwrap();
                        // A rejected IR is not sent, so the engine keeps the one it has.
                        let Some(convolver) = build_convolver(coefficients, convolver_type) else {
                            cache.remove(&name);
                            continue;
                        };
                        let prepared = PreparedIr {
                            name: name.clone(),
                            convolver: Box::new(convolver),
                        };

                        engine_handle.swap_ir_convolver(prepared);

                        debug!("IR '{name}' loaded and sent to engine");
                    }
                    IrRequest::Preload(name) => {
                        if cache.contains_key(&name) {
                            debug!("IR '{name}' already cached, skipping preload");
                            continue;
                        }
                        load_and_cache(&ir_loader, &name, sample_rate, &mut cache);
                        debug!("IR '{name}' preloaded into cache");
                    }
                    IrRequest::Replace(loader) => {
                        ir_loader = loader;
                        cache.clear();
                        debug!("IR loader replaced; cache cleared");
                    }
                    IrRequest::Shutdown => {
                        debug!("IR load service shutting down");
                        break;
                    }
                }
            }
        })
        .expect("Failed to spawn IR load service thread");

    IrLoadHandle {
        request_tx,
        thread: Some(thread),
    }
}

/// Load an IR by name and insert its coefficients into the cache.
/// Returns `true` on success.
fn load_and_cache(
    loader: &IrLoader,
    name: &str,
    sample_rate: usize,
    cache: &mut HashMap<String, Vec<f32>>,
) -> bool {
    match loader.load_by_name(name) {
        Ok(samples) => {
            debug!(
                "Loading IR '{}': {} samples ({:.1}ms)",
                name,
                samples.len(),
                samples.len() as f32 / sample_rate as f32 * 1000.0
            );

            cache.insert(name.to_owned(), samples);
            true
        }
        Err(e) => {
            error!("Failed to load IR '{name}': {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_convolver_fir() {
        let coefficients = vec![1.0, 0.5, 0.25];
        let mut convolver = build_convolver(&coefficients, ConvolverType::Fir).unwrap();
        // Verify it processes correctly (impulse response)
        let y0 = convolver.process_sample(1.0);
        let y1 = convolver.process_sample(0.0);
        assert!((y0 - 1.0).abs() < 1e-6);
        assert!((y1 - 0.5).abs() < 1e-6);
    }

    #[test]
    fn build_convolver_rejects_nonfinite_coefficients() {
        for kind in [ConvolverType::Fir, ConvolverType::TwoStage] {
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert!(
                    build_convolver(&[1.0, bad, 0.25], kind).is_none(),
                    "{kind:?} {bad}"
                );
            }
        }
    }
}
