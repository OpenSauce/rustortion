pub mod app;
pub mod components;
pub mod handlers;

pub use app::AmplifierApp;
pub use rustortion_ui::messages::Message;

use std::cell::Cell;

use anyhow::{Result, anyhow, bail};

use crate::settings::Settings;
use rustortion_ui::font::{EMBEDDED_FONT, EMBEDDED_FONT_BYTES, ICON_FONT_BYTES};

/// Freedesktop app id: the Wayland `app_id`, X11 `WM_CLASS`, and the `.desktop` and icon basename.
pub const APP_ID: &str = "io.github.opensauce.rustortion";

/// The 256 px tile; embedded so the window icon needs nothing installed.
const ICON_PNG: &[u8] = include_bytes!("../../assets/icon/rustortion-256.png");

/// Decodes a PNG into 8-bit RGBA pixels, returning `(pixels, width, height)`.
fn decode_rgba(png_bytes: &[u8]) -> Result<(Vec<u8>, u32, u32)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| anyhow!("PNG too large to decode"))?;
    let mut pixels = vec![0; size];
    let frame = reader.next_frame(&mut pixels)?;
    if frame.color_type != png::ColorType::Rgba {
        bail!("expected an RGBA PNG, got {:?}", frame.color_type);
    }
    pixels.truncate(frame.buffer_size());
    Ok((pixels, frame.width, frame.height))
}

/// The window icon, or `None` (logged) if the PNG does not decode; never fatal.
fn window_icon(png_bytes: &[u8]) -> Option<iced::window::Icon> {
    let icon = decode_rgba(png_bytes)
        .and_then(|(rgba, width, height)| Ok(iced::window::icon::from_rgba(rgba, width, height)?));
    icon.map_err(|e| log::warn!("Running without a window icon: {e:#}"))
        .ok()
}

pub fn start(settings: Settings) -> Result<()> {
    // Build the state up front so expected failures (no JACK server, unreadable
    // preset directory) surface through the caller's error path instead of
    // panicking inside iced's boot closure.
    let app = Cell::new(Some(AmplifierApp::new(settings)?));

    iced::application(
        // iced takes the boot closure by `Fn`, so the pre-built state is handed
        // over once. A program is only ever booted once, so the fallback is
        // unreachable.
        move || app.take().expect("iced booted the application twice"),
        AmplifierApp::update,
        AmplifierApp::view,
    )
    .subscription(AmplifierApp::subscription)
    // The zoom shown (ZM-2); iced reads it on every rebuild and keeps the physical size.
    .scale_factor(AmplifierApp::scale_factor)
    // First: `settings` replaces the whole struct, fonts included.
    .settings(iced::Settings {
        default_text_size: rustortion_ui::theme::TYPE_BODY.into(),
        ..iced::Settings::default()
    })
    .window(iced::window::Settings {
        maximized: true,
        // In OS px, unlike every later minimum: the zoom fit resends it at the zoom shown
        // once the window opens (ZM-3).
        min_size: Some(rustortion_ui::zoom::STANDALONE_MIN),
        // Ignored on Wayland (winit has no xdg-toplevel-icon); used on X11.
        icon: window_icon(ICON_PNG),
        // Wayland compositors find the taskbar icon via the `.desktop` file matching this id.
        #[cfg(target_os = "linux")]
        platform_specific: iced::window::settings::PlatformSpecific {
            application_id: APP_ID.into(),
            ..Default::default()
        },
        ..iced::window::Settings::default()
    })
    .font(EMBEDDED_FONT_BYTES)
    .font(ICON_FONT_BYTES)
    .default_font(EMBEDDED_FONT)
    .theme(AmplifierApp::theme)
    .title("Rustortion")
    .run()
    .map_err(|e| anyhow!("GUI error: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEMPLATE: &str =
        include_str!("../../assets/icon/io.github.opensauce.rustortion.desktop.in");

    fn template_value(key: &str) -> &'static str {
        TEMPLATE
            .lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
            .unwrap_or_else(|| panic!("template has no {key}= line"))
    }

    #[test]
    fn embedded_icon_decodes_to_256_rgba() {
        let (rgba, width, height) = decode_rgba(ICON_PNG).expect("embedded icon decodes");
        assert_eq!((width, height), (256, 256));
        assert_eq!(rgba.len(), 256 * 256 * 4);
        // The R's stem at (80, 100) is the Rail rust #e8743b (NOTES.md palette).
        let i = (100 * 256 + 80) * 4;
        assert_eq!(&rgba[i..i + 4], &[0xe8, 0x74, 0x3b, 0xff]);
    }

    #[test]
    fn window_icon_is_built_from_the_embedded_png() {
        assert!(window_icon(ICON_PNG).is_some());
    }

    #[test]
    fn undecodable_icon_is_skipped_not_fatal() {
        assert!(decode_rgba(b"not a png").is_err());
        assert!(window_icon(b"not a png").is_none());
    }

    #[test]
    fn every_hicolor_png_has_its_named_size() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icon");
        for n in [16_u32, 24, 32, 48, 64, 128, 256, 512] {
            let bytes = std::fs::read(dir.join(format!("rustortion-{n}.png"))).unwrap();
            let (rgba, width, height) = decode_rgba(&bytes).unwrap();
            assert_eq!((width, height), (n, n), "rustortion-{n}.png");
            assert_eq!(rgba.len(), (n * n * 4) as usize);
        }
    }

    #[test]
    fn app_id_matches_the_desktop_template() {
        assert_eq!(APP_ID, "io.github.opensauce.rustortion");

        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icon");
        let templates: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.unwrap().file_name().into_string().ok())
            .filter_map(|name| name.strip_suffix(".desktop.in").map(str::to_owned))
            .collect();
        assert_eq!(templates, [APP_ID]);

        assert_eq!(template_value("Icon"), APP_ID);
        assert_eq!(template_value("StartupWMClass"), APP_ID);
        assert_eq!(template_value("Exec"), "@EXEC@");
        assert_eq!(template_value("Path"), "@PATH@");
    }
}
