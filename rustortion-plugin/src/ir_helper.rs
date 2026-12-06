use rustortion_core::audio::engine::PreparedIr;
use rustortion_core::ir::convolver::Convolver;
use rustortion_core::ir::loader::IrLoader;

/// Decode `name` (the embedded factory copy, else the user folder) into a convolver ready
/// to swap in. Reads, resamples and builds: never call it on the GUI or audio thread.
pub fn decode_ir(loader: &IrLoader, name: &str) -> Option<PreparedIr> {
    let samples = crate::factory::get_factory_ir(name)
        .map_or_else(
            || loader.load_by_name(name),
            |bytes| loader.load_ir_from_bytes(&bytes),
        )
        .inspect_err(|e| log::error!("Failed to load IR '{name}': {e}"))
        .ok()?;
    let mut convolver = Convolver::new_fir(samples.len());
    if let Err(e) = convolver.set_ir(&samples) {
        log::error!("Failed to set IR '{name}': {e}");
        return None;
    }
    Some(PreparedIr {
        name: name.to_owned(),
        convolver: Box::new(convolver),
    })
}
