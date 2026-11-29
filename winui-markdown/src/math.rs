//! TeX math through RaTeX: parse -> layout -> DisplayList.
//!
//! `MarkdownView` draws the display list as Direct2D geometry using the embedded KaTeX
//! faces parsed from memory. `MarkdownTextBlock` still rasterizes the same list to PNG
//! off the UI thread; layout itself runs on the UI thread so an inline formula reserves
//! its exact line box and baseline before either backend receives it. A layout failure
//! falls back to inline code / a code block. [`PADDING`] keeps overhanging ink inside the
//! box, and inline assets shift down by [`MathLayout::depth`] to sit on the text baseline.

use ratex_font_loader::ParsedFontSet;
use ratex_layout::{LayoutOptions, to_display_list, validate_layout};
use ratex_render::{RenderOptions, render_to_png};
use ratex_types::color::Color;
use ratex_types::display_item::DisplayList;
use ratex_types::math_style::MathStyle;

/// The pixels-per-DIP the bitmap is rendered at (the image is laid out at
/// `pixel size / SUPERSAMPLE`, so this is also the supersampling factor).
pub(crate) const SUPERSAMPLE: f64 = 2.0;

/// Transparent margin around the formula, in DIPs, included in the bitmap.
pub(crate) const PADDING: f64 = 1.0;

/// How much larger than the body text display math is laid out. KaTeX keeps one em for
/// both styles; a slight enlargement makes display blocks stand apart from the paragraph
/// text that surrounds them (and is still small enough for a matrix to fit).
pub(crate) const DISPLAY_SCALE: f64 = 1.15;

/// The one font size used both to rasterize a formula and to key its asset.
pub(crate) fn font_size(base: f32, display: bool) -> f32 {
    base * if display { DISPLAY_SCALE as f32 } else { 1.0 }
}

/// A formula parsed and laid out, ready to rasterize. Produced on the UI thread (parse
/// and layout are cheap) and moved to the render pool; it owns only Rust data, so it is
/// `Send` and carries no WinRT or XAML.
pub(crate) struct MathLayout {
    display_list: DisplayList,
    font_size: f64,
    /// Layout width in DIPs: exactly what the PNG will be at [`SUPERSAMPLE`], so an
    /// inline placeholder can reserve its space before the bitmap exists.
    pub(crate) width: f64,
    /// Layout height in DIPs (same convention as [`Self::width`]).
    pub(crate) height: f64,
    /// The distance from the formula's baseline to the bitmap's bottom edge in DIPs
    /// (depth plus the bottom padding): how far an inline image has to move down for its
    /// baseline to land on the text baseline.
    pub(crate) depth: f64,
}

/// A laid-out formula prepared for Direct2D's vector path, with the KaTeX faces
/// loaded from the crate's embedded bytes. Used only by `MarkdownView`; the XAML
/// renderer keeps the PNG path.
pub(crate) struct MathDisplay {
    pub(crate) display_list: DisplayList,
    pub(crate) font_size: f64,
    pub(crate) fonts: ParsedFontSet,
    pub(crate) width: f64,
}

/// A formula rasterized to PNG, with the sizes the element lays it out at.
pub(crate) struct MathRaster {
    /// The PNG bytes (RGBA, straight alpha, transparent background).
    pub(crate) png: Vec<u8>,
    /// Layout width in DIPs (the PNG's pixel width divided by [`SUPERSAMPLE`]).
    pub(crate) width: f64,
    /// Layout height in DIPs (the PNG's pixel height divided by [`SUPERSAMPLE`]).
    pub(crate) height: f64,
}

impl MathLayout {
    pub(crate) fn display_list(&self) -> &DisplayList {
        &self.display_list
    }

    /// Converts the laid-out formula to the vector form used by Direct2D. The embedded
    /// KaTeX faces are parsed from memory; no system font file or PNG is involved.
    pub(crate) fn into_display(self, fonts: ParsedFontSet) -> MathDisplay {
        MathDisplay {
            display_list: self.display_list,
            font_size: self.font_size,
            fonts,
            width: self.width,
        }
    }

    /// Rasterizes the laid-out formula to a PNG plus its layout size. Pure - no WinRT and
    /// no XAML - so it can run on any thread (the element starts it with
    /// `windows_future::spawn`) and is unit-testable without a UI thread.
    pub(crate) fn render(self) -> std::result::Result<MathRaster, String> {
        let render_options = RenderOptions {
            font_size: self.font_size as f32,
            padding: PADDING as f32,
            // Fully transparent: the PNG is composited over the paragraph's own background.
            background_color: Color::new(0.0, 0.0, 0.0, 0.0),
            font_dir: String::new(),
            device_pixel_ratio: SUPERSAMPLE as f32,
        };
        let png = render_to_png(&self.display_list, &render_options)?;
        let (pixel_width, pixel_height) = png_size(&png)?;
        Ok(MathRaster {
            png,
            width: pixel_width as f64 / SUPERSAMPLE,
            height: pixel_height as f64 / SUPERSAMPLE,
        })
    }
}

/// Parses `tex` and lays it out at `font_size` in `color` and `style`, without
/// rasterizing. The error is a parse/layout failure, which the parser turns into its
/// inline-code / code-block placeholder; an invalid font size is rejected the same way.
pub(crate) fn layout(
    tex: &str,
    font_size: f64,
    color: Color,
    style: MathStyle,
) -> std::result::Result<MathLayout, String> {
    if !font_size.is_finite() || font_size <= 0.0 {
        return Err(format!("invalid font size {font_size}"));
    }
    let nodes = ratex_parser::parse(tex).map_err(|error| format!("parse: {error}"))?;
    let options = LayoutOptions::default().with_style(style).with_color(color);
    let tree = ratex_layout::layout(&nodes, &options);
    // The parser bounds its own nesting; this bounds the flattened output (a formula is
    // untrusted document content).
    validate_layout(&tree).map_err(|error| format!("layout: {error}"))?;
    let display_list = to_display_list(&tree);
    let (width, height) = layout_size(&display_list, font_size)?;
    Ok(MathLayout {
        depth: display_list.depth * font_size + PADDING,
        display_list,
        font_size,
        width,
        height,
    })
}

/// Layout plus rasterization in one call, for the tests: the element pipeline keeps the
/// two apart so the bitmap's cost is off the UI thread while its size is known before it
/// arrives.
#[cfg(test)]
pub(crate) fn rasterize(
    tex: &str,
    font_size: f64,
    color: Color,
    style: MathStyle,
) -> std::result::Result<MathRaster, String> {
    layout(tex, font_size, color, style)?.render()
}

/// The size the renderer will give the PNG, in DIPs, computed without rasterizing. This
/// mirrors ratex-render's own `ceil` (and its 16-megapixel budget) in `f32`, so the
/// placeholder reserved by [`layout`] has exactly the size the PNG's IHDR will report.
/// The PNG stays authoritative; a test pins the two together.
fn layout_size(
    display_list: &DisplayList,
    font_size: f64,
) -> std::result::Result<(f64, f64), String> {
    /// ratex-render's hard RGBA canvas limit (16,777,216 pixels, 64 MiB).
    const MAX_PNG_PIXELS: u64 = 16 * 1024 * 1024;

    let total_h = display_list.height + display_list.depth;
    if !display_list.width.is_finite()
        || display_list.width < 0.0
        || !display_list.height.is_finite()
        || !display_list.depth.is_finite()
        || !total_h.is_finite()
        || total_h < 0.0
    {
        return Err("invalid layout dimensions".into());
    }
    let dpr = SUPERSAMPLE as f32;
    let em_px = font_size as f32 * dpr;
    let pad_px = PADDING as f32 * dpr;
    let width = (display_list.width as f32 * em_px + 2.0 * pad_px).ceil();
    let height = (total_h as f32 * em_px + 2.0 * pad_px).ceil();
    if !width.is_finite()
        || !height.is_finite()
        || width as f64 > u32::MAX as f64
        || height as f64 > u32::MAX as f64
    {
        return Err("PNG pixel limit exceeded".into());
    }
    let width_px = (width as u32).max(1);
    let height_px = (height as u32).max(1);
    if u64::from(width_px) * u64::from(height_px) > MAX_PNG_PIXELS {
        return Err(format!(
            "PNG pixel limit exceeded: {width_px}x{height_px} exceeds {MAX_PNG_PIXELS} pixels"
        ));
    }
    Ok((
        width_px as f64 / SUPERSAMPLE,
        height_px as f64 / SUPERSAMPLE,
    ))
}

/// The size recorded in a PNG's IHDR chunk (the encoder is ratex-render's, so this only
/// has to read the header; the alternative - recomputing the renderer's `ceil` - would
/// duplicate its rounding).
fn png_size(png: &[u8]) -> Result<(u32, u32), String> {
    const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if png.len() < 24 || &png[..8] != SIGNATURE || &png[12..16] != b"IHDR" {
        return Err("ratex returned a payload without a PNG header".into());
    }
    let width = u32::from_be_bytes(png[16..20].try_into().expect("four bytes"));
    let height = u32::from_be_bytes(png[20..24].try_into().expect("four bytes"));
    if width == 0 || height == 0 {
        return Err(format!("ratex returned an empty {width}x{height} PNG"));
    }
    Ok((width, height))
}

#[cfg(test)]
mod tests {
    use super::{MathRaster, PADDING, SUPERSAMPLE, layout, rasterize};
    use ratex_types::color::Color;
    use ratex_types::display_item::DisplayItem;
    use ratex_types::math_style::MathStyle;

    /// Decodes a rendered PNG into `(width, height, straight RGBA pixels)`.
    fn decode(raster: &MathRaster) -> (u32, u32, Vec<u8>) {
        let decoder = png::Decoder::new(std::io::Cursor::new(raster.png.as_slice()));
        let mut reader = decoder.read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        pixels.truncate(info.buffer_size());
        (info.width, info.height, pixels)
    }

    #[test]
    fn vector_display_loads_embedded_fonts_from_memory() {
        let layout = layout(
            r"x=\frac{-b\pm\sqrt{b^2-4ac}}{2a}",
            16.0,
            Color::BLACK,
            MathStyle::Text,
        )
        .unwrap();
        let fonts =
            ratex_font_loader::load_fonts_for_items_parsed("", &layout.display_list().items)
                .unwrap();
        let display = layout.into_display(fonts);
        assert!(
            display
                .display_list
                .items
                .iter()
                .any(|item| matches!(item, DisplayItem::GlyphPath { .. }))
        );
        assert!(
            display.fonts.iter().next().is_some()
                || display.fonts.iter_raw_with_source().next().is_some()
        );
    }

    #[test]
    fn renders_a_known_formula_at_the_expected_size() {
        let raster = rasterize("E=mc^2", 16.0, Color::BLACK, MathStyle::Text).unwrap();
        assert!(raster.width > 0.0 && raster.height > 0.0);

        let (width, height, pixels) = decode(&raster);
        // The layout size is exactly the bitmap divided by the supersampling factor.
        assert_eq!(width, (raster.width * SUPERSAMPLE).round() as u32);
        assert_eq!(height, (raster.height * SUPERSAMPLE).round() as u32);
        // A 2x bitmap is at least twice the logical size (plus padding), not a 1x fallback.
        assert!(raster.width >= (PADDING * 2.0));
        assert!(width >= 2);

        // There are opaque, black glyph pixels: the formula is really drawn, in the
        // requested colour, on a transparent background.
        let has_black_ink = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[3] > 200 && pixel[0] < 40 && pixel[1] < 40 && pixel[2] < 40);
        assert!(has_black_ink, "expected black glyph pixels in the PNG");
        let has_transparency = pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] == 0);
        assert!(has_transparency, "the background should be transparent");
    }

    /// The size the element reserves from [`layout`] is the size the bitmap really has,
    /// so an inline placeholder does not move when the PNG arrives.
    #[test]
    fn layout_pre_sizes_the_bitmap() {
        let layout = layout("E=mc^2", 16.0, Color::BLACK, MathStyle::Text).unwrap();
        let (width, height) = (layout.width, layout.height);
        let raster = layout.render().unwrap();
        assert_eq!((raster.width, raster.height), (width, height));
    }

    /// The laid-out formula owns only Rust data: it can be moved to the render pool (the
    /// element's `windows_future::spawn` closure does exactly this) and rendered there.
    #[test]
    fn layout_renders_on_another_thread() {
        let layout = layout(r"\int_0^1 x\,dx", 16.0, Color::BLACK, MathStyle::Display).unwrap();
        let (width, height) = (layout.width, layout.height);
        let raster = std::thread::spawn(move || layout.render().unwrap())
            .join()
            .unwrap();
        assert_eq!((raster.width, raster.height), (width, height));
        assert!(!raster.png.is_empty());
    }

    #[test]
    fn paints_with_the_requested_colour() {
        let red = Color::rgb(1.0, 0.0, 0.0);
        let raster = rasterize("x", 32.0, red, MathStyle::Text).unwrap();
        let (_, _, pixels) = decode(&raster);
        let has_red_ink = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[3] > 200 && pixel[0] > 180 && pixel[1] < 60 && pixel[2] < 60);
        assert!(has_red_ink, "expected red glyph pixels in the PNG");
    }

    #[test]
    fn display_style_is_larger_than_text_style() {
        let display = rasterize(
            r"\int_0^\infty e^{-x}\,dx = 1",
            16.0,
            Color::BLACK,
            MathStyle::Display,
        )
        .unwrap();
        let text = rasterize(
            r"\int_0^\infty e^{-x}\,dx = 1",
            16.0,
            Color::BLACK,
            MathStyle::Text,
        )
        .unwrap();
        assert!(
            display.height > text.height,
            "display style puts limits over/under the integral: {} vs {}",
            display.height,
            text.height
        );
    }

    #[test]
    fn invalid_tex_returns_an_error() {
        // The unbalanced argument is a parse error, not a panic.
        let error = match rasterize(r"\frac{1}{", 16.0, Color::BLACK, MathStyle::Text) {
            Ok(_) => panic!("an unbalanced formula must not render"),
            Err(error) => error,
        };
        assert!(!error.is_empty(), "the error carries a reason");
        assert!(error.contains("parse"), "unexpected error: {error}");
    }

    #[test]
    fn rejects_an_invalid_font_size() {
        assert!(rasterize("x", 0.0, Color::BLACK, MathStyle::Text).is_err());
        assert!(rasterize("x", f64::NAN, Color::BLACK, MathStyle::Text).is_err());
    }

    /// The engine features the Markdown side inherits: mhchem, equation auto-numbering with
    /// `\tag`/`\nonumber`, and the bussproofs subset all come from ratex-parser - this pins
    /// that they still rasterize through the pipeline.
    #[test]
    fn supports_mhchem_numbering_and_prooftrees() {
        for (tex, style) in [
            (r"\ce{H2O}", MathStyle::Text),
            (r"\pu{75.3 J // mol K}", MathStyle::Text),
            (
                r"\begin{equation}E=mc^2\tag{7}\end{equation}",
                MathStyle::Display,
            ),
            (
                r"\begin{align}a&=b\\ c&=d\nonumber\end{align}",
                MathStyle::Display,
            ),
            (
                r"\begin{prooftree}\AxiomC{A}\UnaryInfC{A}\end{prooftree}",
                MathStyle::Display,
            ),
            (
                r"\begin{bmatrix}a&b\\c&d\end{bmatrix}\begin{bmatrix}x\\y\end{bmatrix}=\begin{bmatrix}ax+by\\cx+dy\end{bmatrix}",
                MathStyle::Display,
            ),
        ] {
            rasterize(tex, 16.0, Color::BLACK, style)
                .unwrap_or_else(|error| panic!("{tex:?} must render: {error}"));
        }
    }
}
