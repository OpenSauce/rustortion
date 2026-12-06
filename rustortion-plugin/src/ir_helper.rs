use rustortion_core::audio::engine::{EngineHandle, PreparedIr};
use rustortion_core::ir::convolver::Convolver;
use rustortion_core::ir::loader::IrLoader;

/// Load an IR by name from the filesystem and swap it into the engine.
pub fn load_and_set_ir(handle: &EngineHandle, loader: &IrLoader, name: &str) {
    match loader.load_by_name(name) {
        Ok(ir_samples) => set_ir_samples(handle, name, &ir_samples),
        Err(e) => log::error!("Failed to load IR '{name}': {e}"),
    }
}

/// Load an IR from raw WAV bytes and swap it into the engine.
pub fn load_and_set_ir_from_bytes(
    handle: &EngineHandle,
    loader: &IrLoader,
    name: &str,
    bytes: &[u8],
) {
    match loader.load_ir_from_bytes(bytes) {
        Ok(ir_samples) => set_ir_samples(handle, name, &ir_samples),
        Err(e) => log::error!("Failed to load embedded IR '{name}': {e}"),
    }
}

/// Build a convolver from loader output (already trimmed, truncated and level-matched)
/// and swap it into the engine.
fn set_ir_samples(handle: &EngineHandle, name: &str, ir_samples: &[f32]) {
    let mut convolver = Convolver::new_fir(ir_samples.len());
    if let Err(e) = convolver.set_ir(ir_samples) {
        log::error!("Failed to set IR: {e}");
    } else {
        handle.swap_ir_convolver(PreparedIr {
            name: name.to_string(),
            convolver: Box::new(convolver),
        });
    }
}
