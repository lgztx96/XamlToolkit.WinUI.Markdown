//! Mermaid diagrams through the `merman` engine: fenced source text -> bounded PNG.
//!
//! The source is untrusted content: [`rasterize`] runs parse, layout, SVG and raster on the
//! thread pool (the first diagram also loads the system fonts) and returns a failure value
//! instead of panicking. A fence of a family this build does not enable stays a code block;
//! a pool failure leaves the placeholder empty. Diagrams render at 2x with a
//! transparent background and the theme matching the control.

use merman::svg::export::{RasterFitBox, RasterOptions, RasterSizeLimit};
use merman::{
    MermaidConfig, MermaidEngine, OperationControl, ParseOptions, PngRequest, RenderOutput,
    RenderRequest, Renderer, SourcePresentationConfig, SvgRequest,
};
use std::cell::OnceCell;
use std::time::Duration;

/// The pixels-per-DIP the PNG is rendered at (the element lays the image out at
/// `pixel size / SUPERSAMPLE`), matching [`crate::math::SUPERSAMPLE`].
pub(crate) const SUPERSAMPLE: f64 = 2.0;

/// The largest layout size (in DIPs) a diagram is fitted into when `ImageMaxWidth`/
/// `ImageMaxHeight` do not impose a tighter bound. A Mermaid source is document content:
/// without a bound a pathological diagram could ask for a pixmap larger than the UI thread
/// can allocate. 4096 DIPs is far beyond a readable diagram in a document.
const MAX_LAYOUT_DIP: f64 = 4096.0;

/// The hard pixmap dimensions merman-export may allocate (in pixels). This is a backstop
/// for the fit box above: the largest accepted diagram is 8192x8192 at 2x, bounded further
/// by [`MAX_RASTER_PIXELS`].
const MAX_RASTER_SIDE_PX: u32 = (MAX_LAYOUT_DIP as u32) * 2;

/// The hard pixel budget for one diagram (16 megapixels, 64 MiB as RGBA). A 4096x4096 DIP
/// diagram at 2x would need 128 MiB; the budget scales it down instead of failing.
const MAX_RASTER_PIXELS: u64 = 16_000_000;

/// How long one diagram may take before merman cancels it. A rendering that exceeds this
/// is treated like any other failure (placeholder left empty), so a broken or huge
/// diagram cannot hold a render-pool thread indefinitely.
const RENDER_DEADLINE: Duration = Duration::from_secs(5);

/// The fence info words that select the Mermaid renderer. Mermaid's own tooling accepts
/// `mmd` and `mermaidjs` as aliases; supporting them costs nothing and keeps existing
/// documents unchanged.
const FENCE_LANGUAGES: &[&str] = &["mermaid", "mmd", "mermaidjs"];

/// Whether a fence's first info word selects a Mermaid diagram.
pub(crate) fn is_fence_language(language: &str) -> bool {
    FENCE_LANGUAGES
        .iter()
        .any(|alias| language.eq_ignore_ascii_case(alias))
}

/// The diagram families this build renders: the `diagram-*` features enabled in
/// `Cargo.toml`. A fence of any other family is rendered as a code block instead of being
/// handed to merman and failing asynchronously (which would leave an empty placeholder).
pub(crate) fn is_supported_diagram(source: &str) -> bool {
    let mut lines = source.lines().map(str::trim);
    let mut keyword = "";
    while let Some(line) = lines.next() {
        if line.is_empty() || line.starts_with("%%") {
            continue;
        }
        if line == "---" {
            // YAML frontmatter: skip to its closing marker.
            for line in lines.by_ref() {
                if line == "---" {
                    break;
                }
            }
            continue;
        }
        keyword = line.split_whitespace().next().unwrap_or_default();
        break;
    }
    matches!(
        keyword,
        "flowchart"
            | "graph"
            | "sequenceDiagram"
            | "classDiagram"
            | "classDiagram-v2"
            | "stateDiagram"
            | "stateDiagram-v2"
            | "erDiagram"
            | "gantt"
            | "pie"
            | "journey"
            | "gitGraph"
            | "mindmap"
            | "timeline"
            | "quadrantChart"
            | "xychart-beta"
            | "block-beta"
            | "sankey-beta"
            | "packet-beta"
            | "architecture-beta"
            | "requirementDiagram"
            | "C4Context"
            | "C4Container"
            | "C4Component"
            | "C4Dynamic"
            | "C4Deployment"
    )
}

/// A diagram rendered to PNG, with the size the element lays it out at.
pub(crate) struct MermaidRaster {
    /// The PNG bytes (RGBA, straight alpha, transparent background).
    pub(crate) png: Vec<u8>,
    /// Layout width in DIPs (the PNG's requested pixel width divided by [`SUPERSAMPLE`]).
    pub(crate) width: f64,
    /// Layout height in DIPs (the PNG's requested pixel height divided by
    /// [`SUPERSAMPLE`]).
    pub(crate) height: f64,
}

/// Renders `source` to a PNG at [`SUPERSAMPLE`] the intrinsic size, in the Mermaid theme
/// matching `dark`, and returns the PNG plus the layout size. `max_width`/`max_height` are
/// the control's `ImageMaxWidth`/`ImageMaxHeight` caps in DIPs (0 = unset; maxima only
/// shrink, they never enlarge). Pure - no WinRT and no XAML - so the render path is
/// unit-testable without a UI thread and runs in the element's pool closure; a failure is
/// a value the element records (the placeholder stays empty).
pub(crate) fn rasterize(
    source: &str,
    dark: bool,
    max_width: f64,
    max_height: f64,
) -> Result<MermaidRaster, String> {
    if source.trim().is_empty() {
        return Err("empty diagram source".to_string());
    }

    // The fit box is in DIPs and applies to the intrinsic size; `scale` is applied after
    // it, so a diagram under a cap is rendered at 2x that cap, not 2x its own size.
    let options = RasterOptions::default()
        .with_fit_to(RasterFitBox::contain(
            fit_dimension(max_width),
            fit_dimension(max_height),
        ))
        .with_scale(SUPERSAMPLE as f32)
        .with_size_limit(RasterSizeLimit::new(
            Some(MAX_RASTER_SIDE_PX),
            Some(MAX_RASTER_SIDE_PX),
            Some(MAX_RASTER_PIXELS),
        ));

    let output = with_renderer(dark, |renderer| {
        renderer.render(RenderRequest::png(
            source,
            OperationControl::new().with_deadline(RENDER_DEADLINE),
            PngRequest {
                // The PNG target applies merman's resvg-compatible SVG pipeline itself.
                svg: SvgRequest::default(),
                options,
            },
        ))
    })
    .map_err(|error| format!("render: {error}"))?;

    let RenderOutput::Png(Some(png)) = output else {
        // `None` means the source did not contain a recognized diagram (merman detects the
        // family from the header); there is no image to host.
        return Err("no Mermaid diagram detected in the fence".to_string());
    };
    if !png.bytes().starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("merman returned a payload without a PNG header".to_string());
    }
    // A `plan.limited` result is not a failure: the hard pixel budget shrunk the bitmap.
    // `requested_*` is the size before that budget; dividing it by
    // the supersampling factor is the diagram's DIP size after `ImageMaxWidth`/
    // `ImageMaxHeight` were applied. Using the *requested* (not the possibly shrunk
    // effective) size keeps the diagram's layout size independent of the allocation
    // backstop.
    let plan = png.plan();
    let width = plan.requested_width_px / SUPERSAMPLE;
    let height = plan.requested_height_px / SUPERSAMPLE;
    if !(width.is_finite() && width > 0.0 && height.is_finite() && height > 0.0) {
        return Err(format!("invalid diagram size ({width}x{height})"));
    }
    Ok(MermaidRaster {
        png: png.into_bytes(),
        width,
        height,
    })
}

/// One dimension of the fit box: the tighter of the control's cap and the hard safety
/// bound, rounded up to a whole DIP (merman's fit box is integer).
fn fit_dimension(cap: f64) -> u32 {
    let dip = if cap.is_finite() && cap > 0.0 {
        cap.min(MAX_LAYOUT_DIP)
    } else {
        MAX_LAYOUT_DIP
    };
    (dip.ceil() as u32).max(1)
}

/// The long-lived renderers, built lazily per theme. A [`Renderer`] owns an engine and
/// its parsed site configuration, so it is built once per thread instead of per fence;
/// the actual render still creates a fresh operation per diagram. Rendering happens on
/// the Windows thread pool (one thread at a time per diagram), and keeping the renderer
/// in a `thread_local` avoids requiring it to be `Send`/`Sync`; pool threads are reused,
/// so the cost is paid once per worker, not once per diagram. A document that only ever
/// renders one theme never builds the other.
fn with_renderer<T>(dark: bool, render: impl FnOnce(&Renderer) -> T) -> T {
    thread_local! {
        static RENDERERS: OnceCell<Renderers> = const { OnceCell::new() };
    }
    RENDERERS.with(|renderers| {
        let renderers = renderers.get_or_init(Renderers::new);
        if dark {
            render(renderers.dark.get_or_init(|| renderer("dark")))
        } else {
            render(renderers.light.get_or_init(|| renderer("default")))
        }
    })
}

struct Renderers {
    light: OnceCell<Renderer>,
    dark: OnceCell<Renderer>,
}

impl Renderers {
    fn new() -> Self {
        Self {
            light: OnceCell::new(),
            dark: OnceCell::new(),
        }
    }
}

/// A renderer whose site configuration selects the Mermaid theme. Strict parsing turns an
/// unrecognized diagram (instead of an "error diagram") into a `RenderError`, which is what
/// the fallback needs to detect.
fn renderer(theme: &str) -> Renderer {
    let config = MermaidConfig::from_value(serde_json::json!({ "theme": theme }));
    Renderer::new()
        .with_presentation_engine(
            MermaidEngine::new().with_site_config(SourcePresentationConfig::from_config(config)),
        )
        .with_parse_options(ParseOptions::strict())
}

#[cfg(test)]
mod tests {
    use super::{MermaidRaster, SUPERSAMPLE, is_fence_language, is_supported_diagram, rasterize};

    const FLOWCHART: &str = "flowchart LR\n    A[Start] --> B{Ready?}\n    B -- yes --> C[Render]\n    B -- no --> D[Wait]\n    C --> E[Done]\n    D --> B\n";

    fn png_dimensions(png: &[u8]) -> (u32, u32) {
        assert_eq!(&png[12..16], b"IHDR", "the PNG starts with an IHDR chunk");
        let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
        (width, height)
    }

    /// The aliases are matched case-insensitively; unrelated languages (and the empty
    /// indented-code language) stay code blocks.
    #[test]
    fn fence_aliases() {
        assert!(is_fence_language("mermaid"));
        assert!(is_fence_language("MMD"));
        assert!(is_fence_language("MermaidJs"));
        assert!(!is_fence_language("mermaid2"));
        assert!(!is_fence_language("rust"));
        assert!(!is_fence_language(""));
    }

    /// The enabled families are recognised; a family this build does not include (or an
    /// unknown keyword) is not handed to merman, so it can be drawn as a code block.
    #[test]
    fn enabled_diagram_families() {
        assert!(is_supported_diagram(FLOWCHART));
        assert!(is_supported_diagram(
            "%%{init: {'theme': 'dark'}}%%\nsequenceDiagram\n    A->>B: hi"
        ));
        assert!(is_supported_diagram(
            "---\ntitle: x\n---\nclassDiagram\n    A <|-- B"
        ));
        assert!(!is_supported_diagram("kanban\n    todo[Todo]"));
        assert!(!is_supported_diagram("unknownDiagram\n    A"));
    }

    /// A known flowchart renders to a non-empty PNG at 2x the layout size, transparent
    /// background and real ink (the boxes and labels are drawn, not a blank pixmap).
    #[test]
    fn renders_a_known_flowchart() {
        let raster = rasterize(FLOWCHART, false, 0.0, 0.0).unwrap();
        let (pixel_width, pixel_height) = png_dimensions(&raster.png);
        assert!(raster.png.len() > 1000, "the PNG carries the diagram");
        assert_eq!(
            pixel_width,
            (raster.width * SUPERSAMPLE).round() as u32,
            "layout width is the bitmap width divided by the supersampling factor"
        );
        assert_eq!(
            pixel_height,
            (raster.height * SUPERSAMPLE).round() as u32,
            "layout height is the bitmap height divided by the supersampling factor"
        );
        // merman lays this source out at 829x190 DIP (the viewBox plus its padding) in both
        // the 0.9 and 0.10 releases, so the 2x bitmap is 1658x380 px. The exact numbers are
        // pinned to catch a sizing regression.
        assert_eq!((raster.width, raster.height), (829.0, 190.0));
        assert_eq!((pixel_width, pixel_height), (1658, 380));

        // Decode the PNG: there must be opaque non-background ink and transparent pixels
        // (the diagram composites over the control's background).
        let decoder = png::Decoder::new(std::io::Cursor::new(raster.png.as_slice()));
        let mut reader = decoder.read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgba);
        let has_ink = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[3] > 200 && pixel[..3].iter().any(|channel| *channel < 128));
        assert!(has_ink, "expected opaque diagram ink in the PNG");
        let has_transparency = pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] == 0);
        assert!(has_transparency, "the background should be transparent");
    }

    /// The caps clamp the layout: a tiny `ImageMaxWidth`/`ImageMaxHeight` produces a
    /// smaller image (and still a valid PNG), not an error.
    #[test]
    fn caps_shrink_the_diagram() {
        let full = rasterize(FLOWCHART, false, 0.0, 0.0).unwrap();
        let capped = rasterize(FLOWCHART, false, 300.0, 0.0).unwrap();
        assert!(capped.width <= 300.0, "{} > 300", capped.width);
        assert!(
            capped.width < full.width,
            "{} vs {}",
            capped.width,
            full.width
        );
        // The aspect ratio is preserved; the width cap is the binding one.
        assert!((capped.height / capped.width - full.height / full.width).abs() < 0.02);
    }

    /// A source without a diagram header, and a malformed diagram of a known family, both
    /// take the error path instead of panicking; the parser turns the value into the
    /// code-block fallback.
    #[test]
    fn rejects_unknown_and_malformed_sources() {
        let error = match rasterize("not-a-diagram\n    x --> y", false, 0.0, 0.0) {
            Ok(_) => panic!("an unknown diagram type must not render"),
            Err(error) => error,
        };
        assert!(error.contains("render"), "{error}");

        let error = match rasterize("flowchart LR\n    A[unclosed --> B\n", false, 0.0, 0.0) {
            Ok(_) => panic!("malformed Mermaid must not render"),
            Err(error) => error,
        };
        assert!(error.contains("render"), "{error}");

        let error = match rasterize("   \n", false, 0.0, 0.0) {
            Ok(_) => panic!("an empty fence must not render"),
            Err(error) => error,
        };
        assert!(error.contains("empty"), "{error}");
    }

    /// The dark renderer produces a different bitmap (the dark theme's text/edges) while
    /// keeping the same layout.
    #[test]
    fn renders_both_themes() {
        let light: MermaidRaster = rasterize(FLOWCHART, false, 0.0, 0.0).unwrap();
        let dark = rasterize(FLOWCHART, true, 0.0, 0.0).unwrap();
        assert_eq!(light.width, dark.width);
        assert_eq!(light.height, dark.height);
        assert_ne!(light.png, dark.png, "the themes paint differently");
    }
}
