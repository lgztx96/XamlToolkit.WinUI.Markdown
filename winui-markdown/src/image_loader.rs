use crate::local::UiWeak;
use crate::state::{RenderEpoch, State};
use crate::winrt::*;
use resvg::{tiny_skia, usvg};
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};
use windows_core::*;

/// How an image is laid out: the size its Markdown syntax suggests, the theme's caps, and
/// the stretch. Captured when the element is created, so a load never reads XAML later.
#[derive(Clone, Copy)]
struct ImageSizing {
    precedent_width: f64,
    precedent_height: f64,
    theme_max_width: f64,
    theme_max_height: f64,
    stretch: Stretch,
}

/// One markdown image's load request: what to load, how to size it, and the render epoch
/// it belongs to. The `Loaded` handler owns it; it never refers to the image itself, which
/// the handler recovers from the sender, and `begin` keeps the load one-shot.
pub(crate) struct ImageRequest {
    uri: Uri,
    provider: Option<IImageProvider>,
    epoch: RenderEpoch,
    sizing: ImageSizing,
    started: Cell<bool>,
}

impl ImageRequest {
    pub(crate) fn new(uri: &Uri, size: (f64, f64), state: &State) -> Self {
        let (precedent_width, precedent_height) = size;
        Self {
            uri: uri.clone(),
            provider: state.image_provider(),
            epoch: RenderEpoch::now(state),
            sizing: ImageSizing {
                precedent_width,
                precedent_height,
                theme_max_width: state
                    .double(&crate::properties::ImageMaxWidth)
                    .unwrap_or(0.0),
                theme_max_height: state
                    .double(&crate::properties::ImageMaxHeight)
                    .unwrap_or(0.0),
                stretch: state
                    .stretch(&crate::properties::ImageStretch)
                    .unwrap_or(Stretch::Uniform),
            },
            started: Cell::new(false),
        }
    }

    /// Starts the load, unless this is a repeated `Loaded` (XAML raises it again when the
    /// element re-enters the tree).
    pub(crate) fn begin(&self) -> bool {
        !self.started.replace(true)
    }
}

/// The data a worker thread ships back to the UI thread.
enum ImagePayload {
    /// The decoded bitmap bytes; `natural_size` is set for a rasterized SVG.
    Bitmap {
        stream: AgileReference<IRandomAccessStream>,
        natural_size: Option<(f64, f64)>,
    },
    /// The fetch failed.
    Failed,
}

impl ImagePayload {
    fn bitmap(stream: IRandomAccessStream, natural_size: Option<(f64, f64)>) -> Self {
        match AgileReference::new(&stream) {
            Ok(stream) => Self::Bitmap {
                stream,
                natural_size,
            },
            Err(_) => Self::Failed,
        }
    }
}

/// Starts the image load from the `Loaded` handler, on the UI thread.
pub(crate) fn load(image: &Image, request: &ImageRequest) {
    if !crate::extension::is_file_uri(&request.uri)
        && let Some(provider) = &request.provider
        && let Some(container) = image_container(image)
        && let Ok(operation) = provider.GetImageAsync(&request.uri)
        && let Ok(operation) =
            operation.cast::<windows_future::IAsyncOperation<IRandomAccessStream>>()
    {
        spawn_provider(operation, &container, request);
        return;
    }
    spawn_fetch(image, request);
}

fn image_container(image: &Image) -> Option<InlineUIContainer> {
    image
        .cast::<IFrameworkElement>()
        .ok()?
        .Parent()
        .ok()?
        .cast::<InlineUIContainer>()
        .ok()
}

/// Fetches the image off the UI thread and applies it on the UI thread, where the weak
/// image and the render epoch decide whether the element still belongs to the document.
fn spawn_fetch(image: &Image, request: &ImageRequest) {
    let Ok(dispatcher) = DispatcherQueue::GetForCurrentThread() else {
        return;
    };
    let Ok(weak_image) = image.downgrade() else {
        return;
    };
    let weak_image = UiWeak::new(weak_image);
    let epoch = request.epoch.clone();
    let sizing = request.sizing;
    let uri = request.uri.clone();
    let max_width = effective_image_max(sizing.precedent_width, sizing.theme_max_width);
    let max_height = effective_image_max(sizing.precedent_height, sizing.theme_max_height);
    let _ = windows_future::IAsyncAction::spawn(move || {
        let payload = futures::executor::block_on(fetch(&uri, max_width, max_height));
        let Ok(queue) = dispatcher.cast::<IDispatcherQueue>() else {
            return Ok(());
        };
        let payload = Mutex::new(Some(payload));
        let handler = DispatcherQueueHandler::new(move || {
            let Some(payload) = payload.lock().ok().and_then(|mut payload| payload.take()) else {
                return;
            };
            // A completion from a replaced render is dropped: the image is detached and
            // the bitmap would be decoded for nothing.
            if !epoch.is_current() {
                return;
            }
            let Some(image) = weak_image.upgrade() else {
                return;
            };
            apply_image_payload(&image, payload, &sizing);
        });
        let _ = queue.TryEnqueue(&handler);
        Ok(())
    });
}

/// Consumes the provider operation through WinRT's completion mechanism; no worker is
/// needed. The callback runs on the completion thread and queues the XAML work on the UI
/// thread, where the weak container and the render epoch decide whether the result still
/// belongs to the document.
fn spawn_provider(
    operation: windows_future::IAsyncOperation<IRandomAccessStream>,
    container: &InlineUIContainer,
    request: &ImageRequest,
) {
    let Ok(dispatcher) = DispatcherQueue::GetForCurrentThread() else {
        return;
    };
    let Ok(weak_container) = container.downgrade() else {
        return;
    };
    let weak_container = UiWeak::new(weak_container);
    let epoch = request.epoch.clone();
    let sizing = request.sizing;
    let max_width = effective_image_max(sizing.precedent_width, sizing.theme_max_width);
    let max_height = effective_image_max(sizing.precedent_height, sizing.theme_max_height);
    let _ = operation.when(move |result| {
        let payload = match result {
            Ok(stream) => Mutex::new(Some(futures::executor::block_on(provider_payload(
                &stream, max_width, max_height,
            )))),
            Err(_) => Mutex::new(Some(ImagePayload::Failed)),
        };
        let Ok(queue) = dispatcher.cast::<IDispatcherQueue>() else {
            return;
        };
        let handler = DispatcherQueueHandler::new(move || {
            let Some(payload) = payload.lock().ok().and_then(|mut payload| payload.take()) else {
                return;
            };
            if !epoch.is_current() {
                return;
            }
            let Some(container) = weak_container.upgrade() else {
                return;
            };
            if let Ok(child) = container.Child()
                && let Ok(image) = child.cast::<Image>()
            {
                apply_image_payload(&image, payload, &sizing);
            }
        });
        let _ = queue.TryEnqueue(&handler);
    });
}

async fn provider_payload(
    stream: &IRandomAccessStream,
    max_width: f64,
    max_height: f64,
) -> ImagePayload {
    match provider_payload_inner(stream, max_width, max_height).await {
        Ok(payload) => payload,
        // Sniffing must never make an image that used to load fail: hand the untouched
        // stream to `BitmapImage` when it could not be read here.
        Err(_) => match stream.Seek(0) {
            Ok(()) => ImagePayload::bitmap(stream.clone(), None),
            Err(_) => ImagePayload::Failed,
        },
    }
}

async fn provider_payload_inner(
    stream: &IRandomAccessStream,
    max_width: f64,
    max_height: f64,
) -> Result<ImagePayload> {
    // Providers hand back bytes, not a media type. Rasterize SVG here so `BitmapImage`
    // never sees a format it cannot decode; anything else is passed through untouched.
    let prefix = read_stream(stream, SVG_PREFIX_BYTES).await?;
    if is_svg(&prefix) {
        let bytes = read_stream(stream, MAX_PROVIDER_SVG_BYTES).await?;
        if let Ok(raster) = rasterize_svg_smooth(&bytes, max_width, max_height) {
            return Ok(ImagePayload::bitmap(
                stream_of(raster.png.as_slice())
                    .await?
                    .cast::<IRandomAccessStream>()?,
                Some((raster.intrinsic_width, raster.intrinsic_height)),
            ));
        }
    }
    // `read_stream` peeked through an independent input stream, but rewinding is cheap
    // insurance for providers whose streams share their position.
    stream.Seek(0)?;
    Ok(ImagePayload::bitmap(stream.clone(), None))
}

async fn fetch(uri: &Uri, max_width: f64, max_height: f64) -> ImagePayload {
    fetch_payload(uri, max_width, max_height)
        .await
        .unwrap_or(ImagePayload::Failed)
}

fn apply_image_payload(image: &Image, payload: ImagePayload, sizing: &ImageSizing) {
    match payload {
        ImagePayload::Bitmap {
            stream,
            natural_size,
        } => {
            let _ = (|| -> Result<()> {
                let stream = stream.resolve()?;
                let bitmap = BitmapImage::new()?;
                bitmap.cast::<IBitmapSource>()?.SetSource(&stream)?;
                image.SetSource(&bitmap)?;
                let source = bitmap.cast::<IBitmapSource>()?;
                let (natural_width, natural_height) = match natural_size {
                    Some(size) => size,
                    None => {
                        let mut natural_width = source.PixelWidth()? as f64;
                        let mut natural_height = source.PixelHeight()? as f64;
                        if natural_width == 0.0 {
                            natural_width =
                                bitmap.cast::<IBitmapImage>()?.DecodePixelWidth()? as f64;
                        }
                        if natural_height == 0.0 {
                            natural_height =
                                bitmap.cast::<IBitmapImage>()?.DecodePixelHeight()? as f64;
                        }
                        (natural_width, natural_height)
                    }
                };
                let mut has_natural_width = natural_width > 0.0;
                let mut has_natural_height = natural_height > 0.0;
                let element = image.cast::<IFrameworkElement>()?;
                if has_natural_width {
                    element.SetMaxWidth(natural_width)?;
                }
                if has_natural_height {
                    element.SetMaxHeight(natural_height)?;
                }
                if natural_size.is_some() {
                    if has_natural_width {
                        element.SetWidth(natural_width)?;
                    }
                    if has_natural_height {
                        element.SetHeight(natural_height)?;
                    }
                }
                apply_image_sizes(
                    image,
                    sizing,
                    &mut has_natural_width,
                    &mut has_natural_height,
                )?;
                Ok(())
            })();
        }
        ImagePayload::Failed => {}
    }
}

fn apply_image_sizes(
    image: &Image,
    sizing: &ImageSizing,
    has_natural_width: &mut bool,
    has_natural_height: &mut bool,
) -> Result<()> {
    let element = image.cast::<IFrameworkElement>()?;
    if sizing.precedent_width != 0.0 {
        element.SetMaxWidth(sizing.precedent_width)?;
        *has_natural_width = true;
    }
    if sizing.precedent_height != 0.0 {
        element.SetMaxHeight(sizing.precedent_height)?;
        *has_natural_height = true;
    }
    if sizing.theme_max_width > 0.0 && *has_natural_width {
        let current = element.MaxWidth()?;
        if sizing.theme_max_width < current {
            element.SetMaxWidth(sizing.theme_max_width)?;
        }
    }
    if sizing.theme_max_height > 0.0 && *has_natural_height {
        let current = element.MaxHeight()?;
        if sizing.theme_max_height < current {
            element.SetMaxHeight(sizing.theme_max_height)?;
        }
    }
    image.SetStretch(sizing.stretch)?;
    Ok(())
}

fn effective_image_max(precedent: f64, theme: f64) -> f64 {
    match (precedent > 0.0, theme > 0.0) {
        (true, true) => precedent.min(theme),
        (true, false) => precedent,
        (false, true) => theme,
        (false, false) => 0.0,
    }
}

/// One client for every download: its connection pool is reused across images.
static HTTP_CLIENT: OnceLock<HttpClient> = OnceLock::new();

fn http_client() -> Result<&'static HttpClient> {
    if let Some(client) = HTTP_CLIENT.get() {
        return Ok(client);
    }
    let client = HttpClient::new()?;
    Ok(HTTP_CLIENT.get_or_init(|| client))
}

async fn fetch_payload(uri: &Uri, max_width: f64, max_height: f64) -> Result<ImagePayload> {
    if let Some(path) = crate::extension::uri_file_path(uri) {
        let bytes = std::fs::read(path).map_err(|_| Error::empty())?;
        if is_svg(&bytes) {
            return Ok(svg_payload(&bytes, max_width, max_height).await);
        }
        return Ok(ImagePayload::bitmap(
            stream_of(bytes.as_slice())
                .await?
                .cast::<IRandomAccessStream>()?,
            None,
        ));
    }
    let client = http_client()?;
    let response = client.GetAsync(uri)?.await?;
    if !response.IsSuccessStatusCode()? {
        return Ok(ImagePayload::Failed);
    }
    let content = response.Content()?;
    let headers_raw = content.Headers()?;
    let media_type: IHttpMediaTypeHeaderValue = headers_raw.ContentType()?.cast()?;
    let content_type = media_type.MediaType()?;

    if content_type.eq_ignore_ascii_case("image/svg+xml") {
        let svg = content.ReadAsStringAsync()?.await?.to_string_lossy();
        return Ok(svg_payload(svg.as_bytes(), max_width, max_height).await);
    }
    let buffer = content.ReadAsBufferAsync()?.await?;
    // A failed peek must not fail the image; the buffer still goes to BitmapImage below.
    let prefix = read_buffer_prefix(&buffer, SVG_PREFIX_BYTES as usize).unwrap_or_default();
    if is_svg(&prefix) {
        let bytes = read_buffer(&buffer)?;
        return Ok(svg_payload(&bytes, max_width, max_height).await);
    }
    Ok(ImagePayload::bitmap(
        stream_of(&buffer).await?.cast::<IRandomAccessStream>()?,
        None,
    ))
}

async fn svg_payload(svg: &[u8], max_width: f64, max_height: f64) -> ImagePayload {
    match rasterize_svg_smooth(svg, max_width, max_height) {
        Ok(rasterized) => match stream_of(rasterized.png.as_slice()).await {
            Ok(stream) => match stream.cast::<IRandomAccessStream>() {
                Ok(stream) => ImagePayload::bitmap(
                    stream,
                    Some((rasterized.intrinsic_width, rasterized.intrinsic_height)),
                ),
                Err(_) => ImagePayload::Failed,
            },
            Err(_) => ImagePayload::Failed,
        },
        Err(_) => ImagePayload::Failed,
    }
}

pub(crate) trait StreamSource {
    fn write_to(self, writer: &IDataWriter) -> Result<()>;
}

impl StreamSource for &[u8] {
    fn write_to(self, writer: &IDataWriter) -> Result<()> {
        writer.WriteBytes(self)
    }
}

impl StreamSource for &IBuffer {
    fn write_to(self, writer: &IDataWriter) -> Result<()> {
        writer.WriteBuffer(self)
    }
}

pub(crate) async fn stream_of(source: impl StreamSource) -> Result<InMemoryRandomAccessStream> {
    let stream = InMemoryRandomAccessStream::new()?;
    let output = stream.GetOutputStreamAt(0)?;
    let factory: IDataWriterFactory =
        windows_core::imp::load_factory::<DataWriter, IDataWriterFactory>()?;
    let mut result = core::ptr::null_mut();
    // SAFETY: `output` is a live output stream and the factory writes one owned
    // `IDataWriter` into `result`.
    let writer: DataWriter = unsafe {
        (windows_core::Interface::vtable(&factory).CreateDataWriter)(
            windows_core::Interface::as_raw(&factory),
            windows_core::Interface::as_raw(&output),
            &mut result,
        )
        .ok()?;
        windows_core::imp::from_abi(result)?
    };
    let writer: IDataWriter = writer.cast()?;
    source.write_to(&writer)?;
    let store: windows_future::IAsyncOperation<u32> = writer.StoreAsync()?.cast()?;
    store.await?;
    let flush: windows_future::IAsyncOperation<bool> = writer.FlushAsync()?.cast()?;
    flush.await?;
    writer.DetachStream()?;
    stream.Seek(0)?;
    Ok(stream)
}

const MAX_PROVIDER_SVG_BYTES: u64 = 64 * 1024 * 1024;
const SVG_PREFIX_BYTES: u64 = 8 * 1024;

async fn read_stream(stream: &IRandomAccessStream, limit: u64) -> Result<Vec<u8>> {
    let size = stream.Size()?.min(limit);
    if size == 0 {
        return Err(Error::empty());
    }
    let input = stream.GetInputStreamAt(0)?;
    let reader = DataReader::CreateDataReader(&input)?;
    let mut bytes = Vec::with_capacity(size as usize);
    while bytes.len() < size as usize {
        let request = (size as usize - bytes.len()).min(8 * 1024 * 1024) as u32;
        let operation: windows_future::IAsyncOperation<u32> = reader.LoadAsync(request)?.cast()?;
        let loaded = operation.await? as usize;
        if loaded == 0 {
            break;
        }
        let buffer = reader.DetachBuffer()?;
        let chunk = read_buffer(&buffer)?;
        let take = loaded.min(chunk.len());
        bytes.extend_from_slice(&chunk[..take]);
        if take < loaded {
            break;
        }
    }
    Ok(bytes)
}

// IBuffer's bytes are reachable only through this native interop interface. Defining it
// here keeps the WinRT projection from having to expose a Win32-only interface.
#[repr(C)]
pub struct IBufferByteAccess_Vtbl {
    base__: IUnknown_Vtbl,
    GetBuffer: unsafe extern "system" fn(*mut c_void, *mut *mut u8) -> HRESULT,
}

windows_core::imp::define_interface!(
    IBufferByteAccess,
    IBufferByteAccess_Vtbl,
    0x905a0fef_bc53_11df_8c49_001e4fc686da
);
windows_core::imp::interface_hierarchy!(IBufferByteAccess, IUnknown);

pub(crate) fn read_buffer(buffer: &IBuffer) -> Result<Vec<u8>> {
    read_buffer_prefix(buffer, usize::MAX)
}

/// Copies at most `limit` bytes from the start of a buffer. Content sniffing only needs
/// the head, and skipping the rest avoids doubling the memory of every fetched image.
fn read_buffer_prefix(buffer: &IBuffer, limit: usize) -> Result<Vec<u8>> {
    let access: IBufferByteAccess = buffer.cast()?;
    let length = (buffer.Length()? as usize).min(limit);
    if length == 0 {
        return Ok(Vec::new());
    }
    let mut data = core::ptr::null_mut();
    unsafe { (Interface::vtable(&access).GetBuffer)(Interface::as_raw(&access), &mut data) }
        .ok()?;
    if data.is_null() {
        return Err(Error::empty());
    }
    let bytes = unsafe { core::slice::from_raw_parts(data, length) };
    Ok(bytes.to_vec())
}

/// Recognizes an SVG document from its bytes rather than a content type: image providers
/// return bytes with no type, and some servers send SVG as text/plain. A BOM, an XML
/// declaration or comments may precede the root element, so scan the head for `<svg`.
pub(crate) fn is_svg(bytes: &[u8]) -> bool {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(bytes);
    let head = &bytes[..bytes.len().min(8 * 1024)];
    head.to_ascii_lowercase()
        .windows(4)
        .any(|window| window == b"<svg")
}

/// The rasterized form of an SVG: its layout size (one pixel per DIP) and an encoded
/// PNG with straight (un-premultiplied) alpha.
pub(crate) struct RasterizedSvg {
    /// Intrinsic size in layout units (one DIP per intrinsic unit).
    pub intrinsic_width: f64,
    pub intrinsic_height: f64,
    pub png: Vec<u8>,
}

/// The font database for SVG `<text>`; loading system fonts is slow, so it is shared.
static SVG_FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();

/// Rasterizes `svg` to PNG at its intrinsic size, scaled down to fit `max_width` and
/// `max_height` (0 = no limit). Pure - no WinRT and no XAML - so it is unit-testable
/// without a UI thread, and so the whole parse/render/encode cost stays on the worker.
#[cfg(test)]
pub(crate) fn rasterize_svg(
    svg: &[u8],
    max_width: f64,
    max_height: f64,
) -> std::result::Result<RasterizedSvg, String> {
    rasterize_svg_impl(svg, max_width, max_height, None, 0.0)
}

/// Rasterizes an SVG at twice its display size and lets the caller scale it down. The
/// extra samples keep small text and thin strokes crisp; the hard 2048-pixel side bound
/// keeps a large diagram from allocating an oversized pixmap.
pub(crate) fn rasterize_svg_smooth(
    svg: &[u8],
    max_width: f64,
    max_height: f64,
) -> std::result::Result<RasterizedSvg, String> {
    const SUPERSAMPLE: f64 = 2.0;
    rasterize_svg_impl(
        svg,
        if max_width > 0.0 {
            max_width * SUPERSAMPLE
        } else {
            0.0
        },
        if max_height > 0.0 {
            max_height * SUPERSAMPLE
        } else {
            0.0
        },
        Some((SUPERSAMPLE, 0.0, 0.0)),
        2048.0,
    )
}

/// Rasterizes an SVG for the display's actual pixel density.
///
/// `rasterization_scale` is DIPs-to-pixels (`XamlRoot.RasterizationScale`), and
/// `display_width`/`display_height` are the requested layout size (0 = unknown, use the
/// intrinsic size). The result is one bitmap pixel per display pixel, so Direct2D does
/// not have to enlarge a small intrinsic raster.
pub(crate) fn rasterize_svg_for_display(
    svg: &[u8],
    max_width: f64,
    max_height: f64,
    rasterization_scale: f64,
    display_width: f64,
    display_height: f64,
) -> std::result::Result<RasterizedSvg, String> {
    rasterize_svg_impl(
        svg,
        max_width,
        max_height,
        Some((rasterization_scale, display_width, display_height)),
        0.0,
    )
}

fn rasterize_svg_impl(
    svg: &[u8],
    max_width: f64,
    max_height: f64,
    display: Option<(f64, f64, f64)>,
    hard_max_side: f64,
) -> std::result::Result<RasterizedSvg, String> {
    let options = usvg::Options {
        fontdb: SVG_FONTS
            .get_or_init(|| {
                let mut fonts = usvg::fontdb::Database::new();
                fonts.load_system_fonts();
                Arc::new(fonts)
            })
            .clone(),
        ..usvg::Options::default()
    };
    let tree =
        usvg::Tree::from_data(svg, &options).map_err(|error| format!("cannot parse: {error}"))?;
    let size = tree.size();
    let intrinsic_width = size.width() as f64;
    let intrinsic_height = size.height() as f64;
    if !intrinsic_width.is_finite()
        || !intrinsic_height.is_finite()
        || intrinsic_width <= 0.0
        || intrinsic_height <= 0.0
    {
        return Err(format!(
            "no intrinsic size ({intrinsic_width}x{intrinsic_height})"
        ));
    }

    // A maximum clamps, it never enlarges. Without a display size, the DPR is the
    // minimum; an explicit layout size asks for exactly that many device pixels.
    let mut scale = 1.0f64;
    if let Some((rasterization_scale, display_width, display_height)) = display {
        let dpr = if rasterization_scale.is_finite() && rasterization_scale > 0.0 {
            rasterization_scale
        } else {
            1.0
        };
        let mut target = None;
        if display_width.is_finite() && display_width > 0.0 {
            target = Some(display_width * dpr / intrinsic_width);
        }
        if display_height.is_finite() && display_height > 0.0 {
            let height_scale = display_height * dpr / intrinsic_height;
            target = Some(target.unwrap_or(0.0).max(height_scale));
        }
        scale = target.unwrap_or(dpr).max(0.01);
    }
    if max_width.is_finite() && max_width > 0.0 {
        scale = scale.min(max_width / intrinsic_width);
    }
    if max_height.is_finite() && max_height > 0.0 {
        scale = scale.min(max_height / intrinsic_height);
    }
    if hard_max_side > 0.0 {
        let largest = intrinsic_width.max(intrinsic_height);
        if largest * scale > hard_max_side {
            scale = hard_max_side / largest;
        }
    }
    let width = ((intrinsic_width * scale).round().max(1.0)) as u32;
    let height = ((intrinsic_height * scale).round().max(1.0)) as u32;

    let mut pixmap = tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| format!("cannot allocate a {width}x{height} pixmap"))?;
    // The tree renders in its intrinsic coordinate space; the transform maps that space
    // onto the (possibly clamped) pixmap.
    let transform = tiny_skia::Transform::from_scale(
        width as f32 / intrinsic_width as f32,
        height as f32 / intrinsic_height as f32,
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    // tiny-skia stores premultiplied RGBA; PNG wants straight alpha, so demultiply
    // before encoding (the existing `png` crate does the file format itself).
    let data = pixmap.take_demultiplied();
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|error| format!("cannot write the PNG header: {error}"))?;
        writer
            .write_image_data(&data)
            .map_err(|error| format!("cannot write the PNG data: {error}"))?;
    }
    Ok(RasterizedSvg {
        intrinsic_width,
        intrinsic_height,
        png,
    })
}

#[cfg(test)]
mod tests {
    use super::{is_svg, rasterize_svg, rasterize_svg_for_display, rasterize_svg_smooth};

    /// 120x40 blue rectangle: a document whose intrinsic size is unambiguous.
    const LOGO: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="40" viewBox="0 0 120 40"><rect width="120" height="40" fill="#1f6feb"/></svg>"##;
    const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

    fn ihdr_dimensions(png: &[u8]) -> (u32, u32) {
        // Signature (8), chunk length (4), "IHDR" (4), then width and height, big-endian.
        assert_eq!(&png[12..16], b"IHDR");
        let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
        (width, height)
    }

    #[test]
    fn rasterizes_at_the_intrinsic_size() {
        let raster = rasterize_svg(LOGO.as_bytes(), 0.0, 0.0).unwrap();
        assert_eq!(&raster.png[..8], &PNG_SIGNATURE);
        assert_eq!(ihdr_dimensions(&raster.png), (120, 40));
        assert!(raster.png.len() > 8, "the PNG carries pixel data");

        // The pixels are really there: the first one is the rectangle's fill.
        let decoder = png::Decoder::new(std::io::Cursor::new(&raster.png[..]));
        let mut reader = decoder.read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgba);
        assert_eq!(&pixels[..4], &[0x1f, 0x6f, 0xeb, 0xff]);
    }

    #[test]
    fn scales_down_to_fit_the_maximums() {
        // Width is the binding cap: the aspect ratio decides the height.
        let raster = rasterize_svg(LOGO.as_bytes(), 60.0, 0.0).unwrap();
        assert_eq!(ihdr_dimensions(&raster.png), (60, 20));

        // A height cap alone shrinks the same way.
        let raster = rasterize_svg(LOGO.as_bytes(), 0.0, 20.0).unwrap();
        assert_eq!(ihdr_dimensions(&raster.png), (60, 20));
    }

    #[test]
    fn does_not_enlarge_beyond_the_intrinsic_size() {
        let raster = rasterize_svg(LOGO.as_bytes(), 480.0, 160.0).unwrap();
        assert_eq!(ihdr_dimensions(&raster.png), (120, 40));
    }

    #[test]
    fn rasterizes_svgs_at_the_display_pixel_size() {
        // 150% DPR without an explicit size: one bitmap pixel per device pixel.
        let raster = rasterize_svg_for_display(LOGO.as_bytes(), 0.0, 0.0, 1.5, 0.0, 0.0).unwrap();
        assert_eq!(ihdr_dimensions(&raster.png), (180, 60));
        assert_eq!(
            (raster.intrinsic_width, raster.intrinsic_height),
            (120.0, 40.0)
        );

        // width=125 DIP at 150% DPR is 187.5 device pixels.
        let raster = rasterize_svg_for_display(LOGO.as_bytes(), 0.0, 0.0, 1.5, 125.0, 0.0).unwrap();
        assert_eq!(ihdr_dimensions(&raster.png), (188, 63));
    }

    #[test]
    fn smooth_svg_uses_two_times_the_display_size() {
        let raster = rasterize_svg_smooth(LOGO.as_bytes(), 0.0, 0.0).unwrap();
        assert_eq!(ihdr_dimensions(&raster.png), (240, 80));
        assert_eq!(
            (raster.intrinsic_width, raster.intrinsic_height),
            (120.0, 40.0)
        );
        // A DIP cap is also supersampled, so a 60 DIP badge still gets 120 pixels.
        let raster = rasterize_svg_smooth(LOGO.as_bytes(), 60.0, 0.0).unwrap();
        assert_eq!(ihdr_dimensions(&raster.png), (120, 40));
    }

    #[test]
    fn displacement_filters_do_not_abort_the_render() {
        // The star-history README chart uses this xkcd-style filter. resvg 0.47 asserted
        // on the filter region at non-unit scales; resvg 0.50 renders it.
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
            <defs>
              <filter id="xkcdify" width="100%" height="100%" x="-5" y="-5" filterUnits="userSpaceOnUse">
                <feTurbulence baseFrequency=".05" result="noise" type="fractalNoise"/>
                <feDisplacementMap in="SourceGraphic" in2="noise" scale="5" xChannelSelector="R" yChannelSelector="G"/>
              </filter>
            </defs>
            <rect x="10" y="10" width="80" height="80" fill="#1f6feb" filter="url(#xkcdify)"/>
        </svg>"##;
        let raster = rasterize_svg_for_display(svg, 0.0, 0.0, 2.0, 100.0, 0.0)
            .expect("the filtered SVG should rasterize");
        assert_eq!(ihdr_dimensions(&raster.png), (200, 200));
    }

    #[test]
    fn rejects_invalid_svg() {
        assert!(rasterize_svg(b"not an svg", 0.0, 0.0).is_err());
    }

    #[test]
    fn recognizes_svg_documents_from_their_bytes() {
        assert!(is_svg(LOGO.as_bytes()));
        assert!(is_svg(
            br#"<?xml version="1.0" encoding="utf-8"?>
<!-- a badge -->
<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>"#
        ));
        assert!(is_svg(&[
            0xEF, 0xBB, 0xBF, b'<', b's', b'v', b'g', b' ', b'x', b'm', b'l'
        ]));
        assert!(is_svg(br#"<SVG width="1" height="1"></SVG>"#));
        assert!(!is_svg(b"\x89PNG\r\n\x1a\n"));
        assert!(!is_svg(b"<html><body>not a vector image</body></html>"));
        assert!(!is_svg(b""));
    }

    #[test]
    fn provider_svg_bytes_are_rasterized_before_xaml_sees_them() {
        use crate::winrt::IRandomAccessStream;
        use windows_core::Interface;
        let stream = futures::executor::block_on(super::stream_of(LOGO.as_bytes()))
            .expect("in-memory stream")
            .cast::<IRandomAccessStream>()
            .expect("stream interface");
        let payload = futures::executor::block_on(super::provider_payload_inner(&stream, 0.0, 0.0))
            .expect("provider payload");
        match payload {
            super::ImagePayload::Bitmap { natural_size, .. } => {
                assert_eq!(natural_size, Some((120.0, 40.0)));
            }
            super::ImagePayload::Failed => panic!("the SVG was not rasterized"),
        }
    }

    #[test]
    fn rasterizes_svg_text() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="60" viewBox="0 0 200 60"><text x="4" y="40" font-size="32" font-family="Arial">Hello</text></svg>"##;
        let raster = rasterize_svg(svg, 0.0, 0.0).unwrap();
        let decoder = png::Decoder::new(std::io::Cursor::new(&raster.png[..]));
        let mut reader = decoder.read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut pixels).unwrap();
        let opaque = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[3] > 0)
            .count();
        assert!(opaque > 0, "SVG text rendered no pixels");
    }
}
