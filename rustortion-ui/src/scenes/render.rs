//! Headless rasteriser for [`Scene`]s, ported from SauceEQ's `scenes/render.rs`.
//!
//! Mechanism: build an `iced_runtime::UserInterface` from the scene's root element, draw it
//! with the headless `iced::Renderer` and read the pixels back through `Headless::screenshot`.
//! `iced_test::Simulator` is not used: its `snapshot()` hard-codes a scale factor of 2.0.
//!
//! Determinism choices:
//! - backend forced to `tiny-skia` (CPU; `wgpu` output would depend on the GPU driver);
//! - fonts ([`FontSet::Embedded`], the default): Inter and the Rustortion Icons subset are
//!   loaded, every face that came from the system is removed and the generic sans-serif is
//!   Inter, so `Font::DEFAULT` (the plugin's) and `Font::with_name("Inter")` (the
//!   standalone's) both draw Inter and a glyph Inter lacks falls back only to embedded faces;
//! - `UserInterface` built fresh per render, with one `RedrawRequested` pass before drawing;
//! - the screenshot is taken while that `UserInterface` is alive: text reaches the renderer
//!   as weak references to paragraphs owned by the widget tree, and tiny-skia skips any it
//!   can no longer upgrade;
//! - PNG written as 8-bit RGBA, no interlace, fixed filter and compression.
//!
//! The `RedrawRequested` event carries the wall clock: a widget that animates from it would
//! make renders differ, which the double render in `render-scenes` reports.

use std::borrow::Cow;
use std::fmt;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::{OnceLock, PoisonError};
use std::time::Instant;

use iced::advanced::clipboard;
use iced::advanced::graphics::text::cosmic_text::fontdb;
use iced::advanced::graphics::text::font_system;
use iced::advanced::renderer::{Headless, Style};
use iced::advanced::widget::{self, operation::scrollable};
use iced::theme::Base;
use iced::widget::scrollable::RelativeOffset;
use iced::{Element, Event, Font, Pixels, Renderer, Size, Theme, mouse, window};
use iced_test::runtime::UserInterface;
use iced_test::runtime::user_interface::Cache;

use super::Scene;
use crate::font::{EMBEDDED_FONT_BYTES, ICON_FONT_BYTES};
use crate::messages::Message;

/// The shells' default text size (the body size); widgets that set their own are unaffected.
const DEFAULT_TEXT_SIZE: Pixels = Pixels(crate::theme::TYPE_BODY);
/// The family name inside `assets/Inter-Regular.ttf`.
const EMBEDDED_FAMILY: &str = "Inter";
const BACKEND: &str = "tiny-skia";

/// Which faces text may be drawn with. The font system is process-global, so the first
/// render fixes the set for the whole process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontSet {
    /// Inter plus iced's embedded faces only: the same pixels on every machine.
    Embedded,
    /// Inter plus every installed face, as the real app sees them on this machine.
    System,
}

/// A rendered scene: tightly packed 8-bit RGBA, row-major, `width × height` physical px.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Why a render or a PNG write failed.
#[derive(Debug)]
pub enum Error {
    /// The scene's NAM fixtures could not be loaded.
    Fixtures(String),
    /// This process already installed the other [`FontSet`].
    FontSetMismatch {
        installed: FontSet,
    },
    /// iced could not create the headless tiny-skia renderer.
    NoRenderer,
    /// The renderer returned a buffer of the wrong length.
    BadBufferLength {
        expected: usize,
        got: usize,
    },
    Png(png::EncodingError),
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fixtures(msg) => write!(f, "scene fixtures: {msg}"),
            Self::FontSetMismatch { installed } => {
                write!(f, "this process already installed font set {installed:?}")
            }
            Self::NoRenderer => write!(f, "could not create the headless `{BACKEND}` renderer"),
            Self::BadBufferLength { expected, got } => {
                write!(f, "renderer returned {got} bytes, expected {expected}")
            }
            Self::Png(e) => write!(f, "PNG encoding failed: {e}"),
            Self::Io(e) => write!(f, "I/O error: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<png::EncodingError> for Error {
    fn from(e: png::EncodingError) -> Self {
        Self::Png(e)
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Rasterises `scene` at `size × scale` physical px with [`FontSet::Embedded`].
pub fn render(scene: &Scene) -> Result<Rendered, Error> {
    render_with(scene, FontSet::Embedded)
}

/// [`render`] with the given font set.
pub fn render_with(scene: &Scene, fonts: FontSet) -> Result<Rendered, Error> {
    install_fonts(fonts)?;
    let models = super::install_nam_models().map_err(Error::Fixtures)?;
    if models != super::SCENE_NAM_MODEL_COUNT {
        return Err(Error::Fixtures(format!(
            "{models} NAM models loaded, expected {}",
            super::SCENE_NAM_MODEL_COUNT
        )));
    }
    let app = scene.app();
    rasterise_with(
        scene.root(&app),
        scene.size,
        scene.scale,
        scene.default_font(),
        &app.iced_theme(),
        scene.scrolled_to_end,
        scene.hover.map(Pointer::Rest),
    )
}

/// Loads Inter and the icon font into iced's global font system once; with
/// [`FontSet::Embedded`] also drops every system face and points the generic sans-serif at
/// Inter.
pub fn install_fonts(fonts: FontSet) -> Result<(), Error> {
    static INSTALLED: OnceLock<FontSet> = OnceLock::new();
    let installed = *INSTALLED.get_or_init(|| {
        let mut system = font_system()
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        // Bumps the font system version, so text laid out earlier is reshaped.
        system.load_font(Cow::Borrowed(EMBEDDED_FONT_BYTES));
        system.load_font(Cow::Borrowed(ICON_FONT_BYTES));
        if fonts == FontSet::Embedded {
            let db = system.raw().db_mut();
            let from_system: Vec<fontdb::ID> = db
                .faces()
                .filter(|face| !matches!(face.source, fontdb::Source::Binary(_)))
                .map(|face| face.id)
                .collect();
            for id in from_system {
                db.remove_face(id);
            }
            db.set_sans_serif_family(EMBEDDED_FAMILY);
        }
        fonts
    });
    if installed == fonts {
        Ok(())
    } else {
        Err(Error::FontSetMismatch { installed })
    }
}

fn headless(default_font: Font) -> Result<Renderer, Error> {
    iced::futures::executor::block_on(<Renderer as Headless>::new(
        default_font,
        DEFAULT_TEXT_SIZE,
        Some(BACKEND),
    ))
    .filter(|renderer| renderer.name() == BACKEND)
    .ok_or(Error::NoRenderer)
}

/// Rasterises `root` alone at `size` (scale 1, Inter as the default font) in `theme`.
pub fn render_element(
    root: Element<'_, Message>,
    size: Size,
    theme: &Theme,
) -> Result<Rendered, Error> {
    install_fonts(FontSet::Embedded)?;
    rasterise(root, size, 1.0, crate::font::EMBEDDED_FONT, theme, None)
}

/// The messages `root`, laid out at `size`, publishes for a left press at `at`.
pub fn press_at(
    root: Element<'_, Message>,
    size: Size,
    at: iced::Point,
) -> Result<Vec<Message>, Error> {
    pointer_at(root, size, at, false, &[])
}

/// The messages `root` publishes for a left click (press and release) at `at`: what a
/// button needs.
pub fn click_at(
    root: Element<'_, Message>,
    size: Size,
    at: iced::Point,
) -> Result<Vec<Message>, Error> {
    pointer_at(root, size, at, true, &[])
}

/// The messages `root` publishes for a click at `at` followed by `then` (key presses into
/// the widget the click focused), all in one pass.
pub fn click_then(
    root: Element<'_, Message>,
    size: Size,
    at: iced::Point,
    then: &[Event],
) -> Result<Vec<Message>, Error> {
    pointer_at(root, size, at, true, then)
}

fn pointer_at(
    root: Element<'_, Message>,
    size: Size,
    at: iced::Point,
    release: bool,
    then: &[Event],
) -> Result<Vec<Message>, Error> {
    install_fonts(FontSet::Embedded)?;
    let mut renderer = headless(crate::font::EMBEDDED_FONT)?;
    let mut ui = UserInterface::build(root, size, Cache::default(), &mut renderer);
    let mut messages = Vec::new();
    let mut events = vec![
        Event::Mouse(mouse::Event::CursorMoved { position: at }),
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
    ];
    if release {
        events.push(Event::Mouse(mouse::Event::ButtonReleased(
            mouse::Button::Left,
        )));
    }
    events.extend_from_slice(then);
    let _ = ui.update(
        &events,
        mouse::Cursor::Available(at),
        &mut renderer,
        &mut clipboard::Null,
        &mut messages,
    );
    Ok(messages)
}

/// [`render_element`] with the pointer resting at `at` past the tooltip delay, so an open
/// tooltip is drawn. iced's tooltip reads the wall clock, so this sleeps that long.
pub fn render_element_hovered(
    root: Element<'_, Message>,
    size: Size,
    theme: &Theme,
    at: iced::Point,
) -> Result<Rendered, Error> {
    install_fonts(FontSet::Embedded)?;
    rasterise_with(
        root,
        size,
        1.0,
        crate::font::EMBEDDED_FONT,
        theme,
        None,
        Some(Pointer::Rest(at)),
    )
}

/// [`render_element`] after a left press at `at`, the pointer still there: a pick list
/// pressed this way is drawn open, its menu included.
pub fn render_element_pressed(
    root: Element<'_, Message>,
    size: Size,
    theme: &Theme,
    at: iced::Point,
) -> Result<Rendered, Error> {
    install_fonts(FontSet::Embedded)?;
    rasterise_with(
        root,
        size,
        1.0,
        crate::font::EMBEDDED_FONT,
        theme,
        None,
        Some(Pointer::Pressed(at)),
    )
}

/// Where the pointer is while a render is drawn.
#[derive(Clone, Copy)]
enum Pointer {
    /// Resting past the tooltip delay.
    Rest(iced::Point),
    /// Pressed there, not released.
    Pressed(iced::Point),
}

fn rasterise(
    root: Element<'_, Message>,
    size: Size,
    scale: f32,
    default_font: Font,
    theme: &Theme,
    scrolled_to_end: Option<&'static str>,
) -> Result<Rendered, Error> {
    rasterise_with(
        root,
        size,
        scale,
        default_font,
        theme,
        scrolled_to_end,
        None,
    )
}

fn rasterise_with(
    root: Element<'_, Message>,
    size: Size,
    scale: f32,
    default_font: Font,
    theme: &Theme,
    scrolled_to_end: Option<&'static str>,
    pointer: Option<Pointer>,
) -> Result<Rendered, Error> {
    let mut renderer = headless(default_font)?;

    let base = theme.base();
    let width = (size.width * scale).round() as u32;
    let height = (size.height * scale).round() as u32;

    let mut ui = UserInterface::build(root, size, Cache::default(), &mut renderer);
    if let Some(id) = scrolled_to_end {
        ui.operate(
            &renderer,
            &mut scrollable::snap_to(widget::Id::new(id), RelativeOffset::END.into()),
        );
    }
    // One redraw pass before drawing, as `Simulator::snapshot` does, so widgets that lay out
    // on redraw are current. Messages it produces are dropped.
    let mut messages = Vec::new();
    let position = pointer.map(|(Pointer::Rest(at) | Pointer::Pressed(at))| at);
    let cursor = position.map_or(mouse::Cursor::Unavailable, mouse::Cursor::Available);
    if let Some(position) = position {
        let mut events = vec![Event::Mouse(mouse::Event::CursorMoved { position })];
        if matches!(pointer, Some(Pointer::Pressed(_))) {
            events.push(Event::Mouse(mouse::Event::ButtonPressed(
                mouse::Button::Left,
            )));
        }
        let _ = ui.update(
            &events,
            cursor,
            &mut renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        if matches!(pointer, Some(Pointer::Rest(_))) {
            std::thread::sleep(crate::theme::TOOLTIP_DELAY + std::time::Duration::from_millis(100));
        }
    }
    let _ = ui.update(
        &[Event::Window(
            window::Event::RedrawRequested(Instant::now()),
        )],
        cursor,
        &mut renderer,
        &mut clipboard::Null,
        &mut messages,
    );
    ui.draw(
        &mut renderer,
        theme,
        &Style {
            text_color: base.text_color,
        },
        cursor,
    );
    // Screenshot while `ui` is alive (see the module docs).
    let rgba = renderer.screenshot(Size::new(width, height), scale, base.background_color);
    drop(ui);

    let expected = width as usize * height as usize * 4;
    if rgba.len() != expected {
        return Err(Error::BadBufferLength {
            expected,
            got: rgba.len(),
        });
    }
    Ok(Rendered {
        width,
        height,
        rgba,
    })
}

/// Encodes a [`Rendered`] image as PNG bytes (8-bit RGBA, no interlace).
pub fn encode_png(image: &Rendered) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, image.width, image.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Balanced);
        encoder.set_filter(png::Filter::Adaptive);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&image.rgba)?;
        writer.finish()?;
    }
    Ok(out)
}

/// Writes `png` to `path`, creating parent directories.
pub fn write_png(path: &Path, png: &[u8]) -> Result<(), Error> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, png)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font::ICON_FONT;
    use crate::scenes::by_id;

    #[test]
    fn scenes_render_at_their_logical_size() {
        // Sizes from the GR-1 spec: plugin editor 900×700, standalone minimum 800×600.
        for (id, w, h) in [
            ("plugin-amp-900x700", 900, 700),
            ("standalone-amp-800x600", 800, 600),
        ] {
            let r = render(&by_id(id).expect("scene")).expect("render");
            assert_eq!((r.width, r.height), (w, h), "{id}");
            assert_eq!(r.rgba.len(), w as usize * h as usize * 4, "{id}");
        }
    }

    #[test]
    fn two_in_process_renders_are_byte_identical() {
        let scene = by_id("plugin-nam-900x700").expect("scene");
        let a = render(&scene).expect("render a");
        let b = render(&scene).expect("render b");
        assert_eq!(a, b);
        assert_eq!(encode_png(&a).expect("png"), encode_png(&b).expect("png"));
    }

    #[test]
    fn render_is_not_blank_and_paints_the_theme_background() {
        let r = render(&by_id("plugin-amp-900x700").expect("scene")).expect("render");
        let pixels = r.rgba.as_chunks::<4>().0;
        let distinct: std::collections::HashSet<&[u8; 4]> = pixels.iter().collect();
        assert!(distinct.len() > 16, "only {} colours", distinct.len());
        // The default theme's window colour: Sauce Dark, #0b0b0b (`theme::SAUCE_DARK.window`).
        assert!(
            pixels.contains(&[0x0b, 0x0b, 0x0b, 0xff]),
            "no Sauce Dark background"
        );
    }

    /// Summed distance from the background over every pixel of `label` drawn in `font`.
    fn ink(label: &str, font: Font) -> u64 {
        use iced::widget::{container, text};
        install_fonts(FontSet::Embedded).expect("fonts");
        let theme = crate::theme::ColorTheme::Rail.theme();
        let root: Element<'_, Message> = container(
            text(label.to_owned())
                .font(font)
                .size(crate::theme::TYPE_HEAD),
        )
        .padding(6)
        .into();
        let r = rasterise(
            root,
            Size::new(260.0, 32.0),
            1.0,
            crate::font::EMBEDDED_FONT,
            &theme,
            None,
        )
        .expect("render");
        let bg = r.rgba[..4].to_vec();
        r.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| {
                (0..3)
                    .map(|i| u64::from(px[i].abs_diff(bg[i])))
                    .sum::<u64>()
            })
            .sum()
    }

    #[test]
    fn head_font_is_semibold_with_more_ink_than_regular() {
        // RL-1b step 1: Inter 600 carries ~15-20 % more ink than 400; an ignored `wght`
        // axis would give identical renders.
        let label = "Multiband Saturator 3";
        let regular = ink(label, crate::font::EMBEDDED_FONT);
        let semibold = ink(label, crate::font::HEAD_FONT);
        assert!(regular > 0, "nothing drawn");
        let ratio = semibold as f64 / regular as f64;
        println!("ink: regular {regular}, semibold {semibold}, ratio {ratio:.4}");
        assert!(ratio >= 1.08, "SemiBold ink ratio {ratio:.4} < 1.08");
        // A continuous axis, not a synthetic bold: Medium sits between, Bold above.
        let weight = |w| Font {
            weight: w,
            ..crate::font::EMBEDDED_FONT
        };
        let medium = ink(label, weight(iced::font::Weight::Medium));
        let bold = ink(label, weight(iced::font::Weight::Bold));
        println!("ink: medium {medium}, bold {bold}");
        assert!(regular < medium && medium < semibold && semibold < bold);
    }

    #[test]
    fn embedded_font_set_is_the_one_installed_in_tests() {
        install_fonts(FontSet::Embedded).expect("embedded");
        assert!(matches!(
            install_fonts(FontSet::System),
            Err(Error::FontSetMismatch {
                installed: FontSet::Embedded
            })
        ));
        // Inter and the icon font, and no system face.
        let mut system = font_system()
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let db = system.raw().db();
        let families: std::collections::HashSet<&str> = db
            .faces()
            .flat_map(|face| face.families.iter().map(|(name, _)| name.as_str()))
            .collect();
        assert!(families.contains(EMBEDDED_FAMILY), "{families:?}");
        let iced::font::Family::Name(icons) = ICON_FONT.family else {
            panic!("ICON_FONT names no family");
        };
        assert!(families.contains(icons), "{families:?}");
        assert!(
            db.faces()
                .all(|face| matches!(face.source, fontdb::Source::Binary(_))),
            "a system face survived"
        );
    }
}
