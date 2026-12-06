#![allow(clippy::missing_errors_doc)]

use anyhow::Result;
use log::{error, info};
use rustortion::gui::start;
use rustortion::settings::Settings;

pub fn main() -> Result<()> {
    dotenv::dotenv().ok();

    // The logger starts after `apply_to_environment`, so hold a load error until it can be logged.
    let (settings, load_error) = match Settings::load() {
        Ok(settings) => (settings, None),
        Err(e) => (Settings::default(), Some(e)),
    };

    settings.apply_to_environment();

    env_logger::init();

    if let Some(e) = load_error {
        // error!, not warn!: env_logger shows only errors when RUST_LOG is unset.
        error!("Could not load settings, using defaults: {e:#}");
    }

    info!(
        r"
__________                __                 __  .__
\______   \__ __  _______/  |_  ____________/  |_|__| ____   ____
 |       _/  |  \/  ___/\   __\/  _ \_  __ \   __\  |/  _ \ /    \
 |    |   \  |  /\___ \  |  | (  <_> )  | \/|  | |  (  <_> )   |  \
 |____|_  /____//____  > |__|  \____/|__|   |__| |__|\____/|___|  /
        \/           \/                                         \/
    "
    );
    info!("v{}", env!("CARGO_PKG_VERSION"));
    info!("{settings}");

    start(settings)
}
