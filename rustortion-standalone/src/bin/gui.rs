#![allow(clippy::missing_errors_doc)]

use anyhow::Result;
use clap::Parser;
use log::{error, info};
use rustortion::gui::start;
use rustortion::i18n;
use rustortion::settings::{Settings, resolve_language};
use rustortion_ui::user_settings;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Install the desktop entry and icons for this user, then exit
    #[arg(long, conflicts_with = "uninstall_desktop")]
    install_desktop: bool,
    /// Remove the desktop entry and icons installed by --install-desktop, then exit
    #[arg(long)]
    uninstall_desktop: bool,
}

pub fn main() -> Result<()> {
    let cli = Cli::parse();
    // Handled before settings, JACK or the GUI: these flags only touch the user's data home.
    if cli.install_desktop || cli.uninstall_desktop {
        return desktop_entry(cli.install_desktop);
    }

    dotenv::dotenv().ok();

    // The logger starts after `apply_to_environment`, so hold a load error until it can be logged.
    let (mut settings, load_error) = match Settings::load() {
        Ok(settings) => (settings, None),
        Err(e) => (Settings::default(), Some(e)),
    };

    settings.apply_to_environment();

    env_logger::init();

    if let Some(e) = load_error {
        // error!, not warn!: env_logger shows only errors when RUST_LOG is unset.
        error!("Could not load settings, using defaults: {e:#}");
    }

    // Before JACK, so a launch that then fails may still have moved the language to
    // `user.json`; that write is non-destructive and idempotent.
    let legacy = settings.language;
    let language = match user_settings::user_file() {
        Some(path) => {
            let (language, kept) = resolve_language(legacy, &path);
            settings.language = kept;
            language
        }
        // No config folder: no file, so the legacy key stays the source.
        None => legacy.unwrap_or_default(),
    };
    i18n::set_language(language);
    if settings.language != legacy
        && let Err(e) = settings.save()
    {
        error!("Failed to save settings: {e:#}");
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
    info!("Language: {language:?}");
    info!("{settings}");

    start(settings)
}

#[cfg(target_os = "linux")]
fn desktop_entry(install: bool) -> Result<()> {
    use rustortion::desktop_entry;

    let data_home = desktop_entry::data_home()?;
    let (report, changed, unchanged) = if install {
        let exe = std::env::current_exe()?;
        let cwd = std::env::current_dir()?;
        let report = desktop_entry::install(&data_home, &exe, &cwd)?;
        (report, "wrote", "up to date")
    } else {
        (
            desktop_entry::uninstall(&data_home)?,
            "removed",
            "not present",
        )
    };
    for path in &report.changed {
        println!("{changed}: {}", path.display());
    }
    for path in &report.unchanged {
        println!("{unchanged}: {}", path.display());
    }
    if !report.changed.is_empty() {
        for tool in desktop_entry::refresh_caches(&data_home) {
            println!("ran: {tool}");
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn desktop_entry(_install: bool) -> Result<()> {
    println!("A desktop entry is not needed on this platform.");
    Ok(())
}
