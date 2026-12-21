//! Direct2D rendering into a composition drawing surface.
//!
//! The control owns a normal XAML `Grid` (`PART_SurfaceHost`) and attaches a composition
//! `SpriteVisual` to it through `ElementCompositionPreview`. The visual's brush is a
//! `CompositionDrawingSurface`; each frame calls its native interop `BeginDraw` for an
//! `ID2D1DeviceContext`, paints the flat draw list, and calls `EndDraw`. The surface is
//! attached directly to the visual tree, not through a SwapChainPanel.

use super::image_source::ImageAsset;
use super::layout::{DocumentLayout, DrawOp, Rect, TextLayout};
use super::selection::{SelectionPaint, SelectionRange};
use super::theme::{Palette, Rgba};
use crate::bindings::Windows::Win32::{
    D2D_COLOR_F, D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1,
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
    D2D1_PIXEL_FORMAT, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateDevice,
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_DEBUG, D3D11_SDK_VERSION,
    D3D11CreateDevice,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FACE_TYPE, DWRITE_FONT_FACE_TYPE_CFF,
    DWRITE_FONT_FACE_TYPE_OPENTYPE_COLLECTION, DWRITE_FONT_FACE_TYPE_TRUETYPE,
    DWRITE_FONT_FACE_TYPE_TRUETYPE_COLLECTION, DWRITE_FONT_SIMULATIONS_NONE, DWRITE_GLYPH_RUN,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_TEXT_RANGE, DWriteCreateFactory,
    DXGI_FORMAT_B8G8R8A8_UNORM, ID2D1Bitmap1, ID2D1Brush, ID2D1Device, ID2D1DeviceContext,
    ID2D1Factory, ID2D1Geometry, ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
    ID3D11Device, ID3D11DeviceContext, IDWriteFactory, IDWriteFactory5, IDWriteFontFace,
    IDWriteInMemoryFontFileLoader, IDXGIDevice, IDXGIDevice3, POINT, RECT,
};
use crate::math::{MathDisplay, PADDING};
use crate::winrt::*;
use ab_glyph::{Font, FontRef, OutlineCurve};
use ratex_font::FontId;
use ratex_font_loader::outline_cache::{
    get_or_compute_outline_fontvec, get_or_compute_outline_with_source_id,
};
use ratex_types::display_item::DisplayItem;
use ratex_types::path_command::PathCommand;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use windows_core::*;
use windows_numerics::{Matrix3x2, Vector2};

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point2F {
    x: f32,
    y: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct BezierSegment {
    point1: Point2F,
    point2: Point2F,
    point3: Point2F,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct QuadraticBezierSegment {
    point1: Point2F,
    point2: Point2F,
}

const FILL_MODE_ALTERNATE: i32 = 0;
const FILL_MODE_WINDING: i32 = 1;
const FIGURE_BEGIN_FILLED: i32 = 0;
const FIGURE_END_CLOSED: i32 = 1;

/// The slots in front of `CreatePathGeometry` in `ID2D1Factory`'s vtable. The minimal
/// bindings omit the geometry interfaces, so the few calls needed for math outlines go
/// through the native vtable directly.
#[repr(C)]
struct FactoryVtblLayout {
    query_interface: usize,
    add_ref: usize,
    release: usize,
    reload_system_metrics: usize,
    get_desktop_dpi: usize,
    create_rectangle_geometry: usize,
    create_rounded_rectangle_geometry: usize,
    create_ellipse_geometry: usize,
    create_geometry_group: usize,
    create_transformed_geometry: usize,
    create_path_geometry: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
struct PathGeometryVtblLayout {
    query_interface: usize,
    add_ref: usize,
    release: usize,
    get_factory: usize,
    geometry: [usize; 13],
    open: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
struct GeometrySinkVtbl {
    query_interface: usize,
    add_ref: usize,
    release: usize,
    set_fill_mode: unsafe extern "system" fn(*mut c_void, i32),
    set_segment_flags: usize,
    begin_figure: unsafe extern "system" fn(*mut c_void, Point2F, i32),
    add_lines: usize,
    add_beziers: usize,
    end_figure: unsafe extern "system" fn(*mut c_void, i32),
    close: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    add_line: unsafe extern "system" fn(*mut c_void, Point2F),
    add_bezier: unsafe extern "system" fn(*mut c_void, *const BezierSegment),
    add_quadratic_bezier: unsafe extern "system" fn(*mut c_void, *const QuadraticBezierSegment),
    add_quadratic_beziers: usize,
    add_arc: usize,
}

struct GeometrySink {
    raw: *mut c_void,
}

impl GeometrySink {
    unsafe fn vtable(&self) -> &GeometrySinkVtbl {
        unsafe { &**(self.raw as *mut *const GeometrySinkVtbl) }
    }

    unsafe fn set_fill_mode(&self, mode: i32) {
        unsafe { (self.vtable().set_fill_mode)(self.raw, mode) };
    }

    unsafe fn begin_figure(&self, point: Point2F) {
        unsafe { (self.vtable().begin_figure)(self.raw, point, FIGURE_BEGIN_FILLED) };
    }

    unsafe fn add_line(&self, point: Point2F) {
        unsafe { (self.vtable().add_line)(self.raw, point) };
    }

    unsafe fn add_bezier(&self, bezier: &BezierSegment) {
        unsafe { (self.vtable().add_bezier)(self.raw, bezier) };
    }

    unsafe fn add_quadratic_bezier(&self, bezier: &QuadraticBezierSegment) {
        unsafe { (self.vtable().add_quadratic_bezier)(self.raw, bezier) };
    }

    unsafe fn end_figure(&self, closed: bool) {
        unsafe { (self.vtable().end_figure)(self.raw, if closed { FIGURE_END_CLOSED } else { 0 }) };
    }

    unsafe fn close(&self) -> bool {
        unsafe { (self.vtable().close)(self.raw).is_ok() }
    }
}

impl Drop for GeometrySink {
    fn drop(&mut self) {
        let unknown: IUnknown = unsafe { Interface::from_raw(self.raw) };
        drop(unknown);
    }
}

unsafe fn create_path_geometry(factory: &ID2D1Factory) -> Option<ID2D1Geometry> {
    unsafe {
        let raw = Interface::as_raw(factory);
        let vtable = *(raw as *const *const FactoryVtblLayout);
        let mut geometry = core::ptr::null_mut();
        let hr = ((*vtable).create_path_geometry)(raw, &mut geometry);
        if geometry.is_null() {
            return None;
        }
        if hr.is_err() {
            let unknown: IUnknown = Interface::from_raw(geometry);
            drop(unknown);
            return None;
        }
        Some(<ID2D1Geometry as Interface>::from_raw(geometry))
    }
}

unsafe fn open_geometry_sink(geometry: &ID2D1Geometry) -> Option<GeometrySink> {
    unsafe {
        let raw = Interface::as_raw(geometry);
        let vtable = *(raw as *const *const PathGeometryVtblLayout);
        let mut sink = core::ptr::null_mut();
        let hr = ((*vtable).open)(raw, &mut sink);
        if sink.is_null() {
            return None;
        }
        if hr.is_err() {
            let unknown: IUnknown = Interface::from_raw(sink);
            drop(unknown);
            return None;
        }
        Some(GeometrySink { raw: sink })
    }
}

fn normalize_point(x: f32, y: f32, units_per_em: f32) -> Point2F {
    Point2F {
        x: x / units_per_em,
        y: -y / units_per_em,
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SurfaceSize {
    pub cx: i32,
    pub cy: i32,
}

#[repr(C)]
pub struct ICompositorInterop_Vtbl {
    pub base__: IUnknown_Vtbl,
    pub CreateGraphicsDevice:
        unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT,
}

windows_core::imp::define_interface!(
    ICompositorInterop,
    ICompositorInterop_Vtbl,
    0xfab19398_6d19_4d8a_b752_8f096c396069
);
windows_core::imp::interface_hierarchy!(ICompositorInterop, IUnknown);

impl ICompositorInterop {
    unsafe fn create_graphics_device(
        &self,
        rendering_device: *mut c_void,
    ) -> Result<CompositionGraphicsDevice> {
        let mut result = core::ptr::null_mut();
        unsafe {
            (Interface::vtable(self).CreateGraphicsDevice)(
                Interface::as_raw(self),
                rendering_device,
                &mut result,
            )
        }
        .ok()?;
        unsafe { windows_core::imp::from_abi(result) }
    }
}

#[repr(C)]
pub struct ICompositionDrawingSurfaceInterop_Vtbl {
    pub base__: IUnknown_Vtbl,
    pub BeginDraw: unsafe extern "system" fn(
        *mut c_void,
        *const RECT,
        *const GUID,
        *mut *mut c_void,
        *mut POINT,
    ) -> HRESULT,
    pub EndDraw: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    pub Resize: unsafe extern "system" fn(*mut c_void, SurfaceSize) -> HRESULT,
    pub Scroll:
        unsafe extern "system" fn(*mut c_void, *const RECT, *const RECT, i32, i32) -> HRESULT,
    pub ResumeDraw: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    pub SuspendDraw: unsafe extern "system" fn(*mut c_void) -> HRESULT,
}

windows_core::imp::define_interface!(
    ICompositionDrawingSurfaceInterop,
    ICompositionDrawingSurfaceInterop_Vtbl,
    0x2d6355c2_ad57_4eae_92e4_4c3eff65d578
);
windows_core::imp::interface_hierarchy!(ICompositionDrawingSurfaceInterop, IUnknown);

impl ICompositionDrawingSurfaceInterop {
    unsafe fn begin_draw(&self, update: Option<&RECT>, iid: &GUID) -> Result<(*mut c_void, POINT)> {
        let mut object = core::ptr::null_mut();
        let mut offset = POINT::default();
        let update = update.map_or(core::ptr::null(), |rect| rect as *const RECT);
        unsafe {
            (Interface::vtable(self).BeginDraw)(
                Interface::as_raw(self),
                update,
                iid,
                &mut object,
                &mut offset,
            )
        }
        .ok()?;
        Ok((object, offset))
    }

    unsafe fn end_draw(&self) -> Result<()> {
        unsafe { (Interface::vtable(self).EndDraw)(Interface::as_raw(self)) }.ok()
    }

    unsafe fn resize(&self, width: i32, height: i32) -> Result<()> {
        unsafe {
            (Interface::vtable(self).Resize)(
                Interface::as_raw(self),
                SurfaceSize {
                    cx: width,
                    cy: height,
                },
            )
        }
        .ok()
    }
}

pub struct SurfaceRenderer {
    host: Option<UIElement>,
    compositor: Option<Compositor>,
    _graphics_device: Option<CompositionGraphicsDevice>,
    _surface: Option<CompositionDrawingSurface>,
    surface_interop: Option<ICompositionDrawingSurfaceInterop>,
    _surface_brush: Option<CompositionSurfaceBrush>,
    visual: Option<Visual>,
    shared: Rc<SharedDevices>,
    device_lost: bool,
    pixel_width: i32,
    pixel_height: i32,
    scale: f32,
    /// Set until the composition surface has been fully painted. A non-virtual surface's
    /// first update must cover the whole surface, and a resize starts a new surface.
    full_redraw_required: bool,
    brushes: HashMap<u32, ID2D1SolidColorBrush>,
    bitmaps: HashMap<u64, ID2D1Bitmap1>,
    /// The frame currently uploaded to each bitmap, so animation frames can be copied into
    /// the existing GPU resource instead of recreating it.
    bitmap_frames: HashMap<u64, usize>,
    /// The `ImageAsset` generation a bitmap belongs to. A reload can reuse an asset id
    /// with new pixels, so the serial distinguishes the two without touching the decode
    /// format.
    bitmap_owners: HashMap<u64, u64>,
    /// Prepared vector commands for LaTeX assets, keyed by asset and display-list
    /// identity. Geometry is device independent and cached across frames.
    math_assets: HashMap<(u64, usize), Rc<PreparedMath>>,
    math_glyphs: HashMap<(FontId, u32), Option<Rc<ID2D1Geometry>>>,
    /// In-memory KaTeX faces used to draw math with DirectWrite text antialiasing.
    math_faces: HashMap<FontId, Option<Rc<MathFace>>>,
    /// Changes when the text style inputs change, never on a plain scroll. A text layout
    /// only reapplies its per-range drawing effects when this differs from its own epoch.
    style_epoch: u64,
    selection_epoch: u64,
    last_selection: Vec<SelectionRange>,
    last_palette: Option<Palette>,
}

/// Every renderer gets a fresh epoch. A layout that outlives a renderer (device loss,
/// for example) therefore restyles against the new renderer's brushes.
static STYLE_EPOCH: AtomicU64 = AtomicU64::new(1);

/// The per-frame inputs shared by the paint pass and its text helpers.
#[derive(Clone, Copy)]
struct PaintContext<'a> {
    palette: &'a Palette,
    selection: &'a SelectionPaint,
    hover_link: Option<&'a Arc<str>>,
    selection_text: Rgba,
    scroll_y: f32,
}

enum PreparedMathItem {
    Glyph {
        geometry: Option<Rc<ID2D1Geometry>>,
        run: Option<PreparedGlyph>,
        x: f32,
        y: f32,
        scale: f32,
        color: Rgba,
    },
    Line {
        x: f32,
        y: f32,
        width: f32,
        thickness: f32,
        color: Rgba,
        dashed: bool,
    },
    Rect {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: Rgba,
    },
    PathFill {
        geometries: Vec<Rc<ID2D1Geometry>>,
        x: f32,
        y: f32,
        color: Rgba,
    },
    PathStroke {
        geometry: Option<Rc<ID2D1Geometry>>,
        x: f32,
        y: f32,
        color: Rgba,
    },
}

struct PreparedMath {
    items: Vec<PreparedMathItem>,
}

struct PreparedGlyph {
    face: Rc<MathFace>,
    glyph_index: u16,
    /// Horizontal advance in em, scaled to DIPs by the draw pass.
    advance: f32,
}

/// A DirectWrite face backed by a font file that points into `_bytes`.
struct MathFace {
    face: IDWriteFontFace,
    _bytes: Vec<u8>,
}

/// The in-memory DirectWrite font loader, shared by the renderers on this thread.
struct MathFontLoader {
    factory: IDWriteFactory,
    loader: IDWriteInMemoryFontFileLoader,
}

/// Built on first use: a document without math never pays for it. The bindings are not
/// `Send`/`Sync`, so the loader is shared per thread (rendering is UI-thread anyway).
fn with_math_font_loader<R>(use_loader: impl FnOnce(&MathFontLoader) -> R) -> Option<R> {
    thread_local! {
        static LOADER: RefCell<Option<MathFontLoader>> = const { RefCell::new(None) };
    }
    LOADER.with(|slot| {
        if slot.borrow().is_none() {
            *slot.borrow_mut() = MathFontLoader::new();
        }
        slot.borrow().as_ref().map(use_loader)
    })
}

impl MathFontLoader {
    fn new() -> Option<Self> {
        let mut raw = core::ptr::null_mut();
        unsafe {
            DWriteCreateFactory(
                DWRITE_FACTORY_TYPE_SHARED,
                &<IDWriteFactory as Interface>::IID,
                &mut raw,
            )
        }
        .ok()
        .ok()?;
        let factory = unsafe { <IDWriteFactory as Interface>::from_raw(raw) };
        let factory5: IDWriteFactory5 = factory.cast().ok()?;
        let loader = unsafe { factory5.CreateInMemoryFontFileLoader() }.ok()?;
        unsafe {
            factory.RegisterFontFileLoader(&loader).ok().ok()?;
        }
        Some(Self { factory, loader })
    }

    fn face(&self, bytes: &[u8], face_index: u32) -> Option<MathFace> {
        // DirectWrite borrows this buffer for the font file's lifetime, so the face owns
        // its copy rather than pointing into a potentially evicted math asset.
        let owned = bytes.to_vec();
        let size = u32::try_from(owned.len()).ok()?;
        let file = unsafe {
            self.loader.CreateInMemoryFontFileReference(
                &self.factory,
                owned.as_ptr().cast(),
                size,
                None::<&IUnknown>,
            )
        }
        .ok()?;
        let face_type: DWRITE_FONT_FACE_TYPE = if owned.starts_with(b"ttcf") {
            DWRITE_FONT_FACE_TYPE_TRUETYPE_COLLECTION
        } else if owned.starts_with(b"OTTO") {
            if face_index == 0 {
                DWRITE_FONT_FACE_TYPE_CFF
            } else {
                DWRITE_FONT_FACE_TYPE_OPENTYPE_COLLECTION
            }
        } else {
            DWRITE_FONT_FACE_TYPE_TRUETYPE
        };
        let files = [Some(file)];
        let face = unsafe {
            self.factory.CreateFontFace(
                face_type,
                1,
                files.as_ptr(),
                face_index,
                DWRITE_FONT_SIMULATIONS_NONE,
            )
        }
        .ok()?;
        Some(MathFace {
            face,
            _bytes: owned,
        })
    }
}

impl Drop for MathFontLoader {
    fn drop(&mut self) {
        unsafe {
            let _ = self.factory.UnregisterFontFileLoader(&self.loader);
        }
    }
}

impl SurfaceRenderer {
    pub fn new() -> Result<Self> {
        let shared = SharedDevices::get()?;
        Ok(Self {
            host: None,
            compositor: None,
            _graphics_device: None,
            _surface: None,
            surface_interop: None,
            _surface_brush: None,
            visual: None,
            shared,
            device_lost: false,
            pixel_width: 0,
            pixel_height: 0,
            scale: 1.0,
            full_redraw_required: true,
            brushes: HashMap::new(),
            bitmaps: HashMap::new(),
            bitmap_frames: HashMap::new(),
            bitmap_owners: HashMap::new(),
            math_assets: HashMap::new(),
            math_glyphs: HashMap::new(),
            math_faces: HashMap::new(),
            style_epoch: STYLE_EPOCH.fetch_add(1, Ordering::Relaxed),
            selection_epoch: 0,
            last_selection: Vec::new(),
            last_palette: None,
        })
    }

    pub fn attach(&mut self, host: &Grid) -> Result<()> {
        let host_ui: UIElement = host.cast()?;
        if self.host.as_ref() == Some(&host_ui) && self.surface_interop.is_some() {
            return Ok(());
        }
        self.detach();

        let compositor = CompositionTarget::GetCompositorForCurrentThread()?;
        let graphics = self.shared.graphics_device()?;
        let surface = graphics.CreateDrawingSurface(
            Size {
                width: 1.0,
                height: 1.0,
            },
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            DirectXAlphaMode::Premultiplied,
        )?;
        let surface_interop: ICompositionDrawingSurfaceInterop = surface.cast()?;
        let surface_brush = compositor.CreateSurfaceBrushWithSurface(&surface)?;
        let sprite = compositor.CreateSpriteVisual()?;
        sprite.SetBrush(&surface_brush)?;
        let visual: Visual = sprite.cast()?;
        visual.SetSize(Vector2 { x: 1.0, y: 1.0 })?;
        ElementCompositionPreview::SetElementChildVisual(&host_ui, &visual)?;

        self.host = Some(host_ui);
        self.compositor = Some(compositor);
        self._graphics_device = Some(graphics);
        self._surface = Some(surface);
        self.surface_interop = Some(surface_interop);
        self._surface_brush = Some(surface_brush);
        self.visual = Some(visual);
        self.pixel_width = 1;
        self.pixel_height = 1;
        self.full_redraw_required = true;
        Ok(())
    }

    pub fn resize(&mut self, width: f32, height: f32, scale: f32) -> Result<()> {
        let Some(interop) = self.surface_interop.as_ref() else {
            return Err(Error::new(
                E_FAIL,
                "the composition surface is not attached",
            ));
        };
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let pixel_width = (width * scale).round().max(1.0) as i32;
        let pixel_height = (height * scale).round().max(1.0) as i32;
        if pixel_width != self.pixel_width || pixel_height != self.pixel_height {
            unsafe { interop.resize(pixel_width, pixel_height) }?;
            self.pixel_width = pixel_width;
            self.pixel_height = pixel_height;
            self.full_redraw_required = true;
        }
        if let Some(visual) = self.visual.as_ref() {
            visual.SetSize(Vector2 {
                x: width.max(1.0),
                y: height.max(1.0),
            })?;
        }
        self.scale = scale;
        Ok(())
    }

    pub fn draw(
        &mut self,
        layout: &DocumentLayout,
        scroll_y: f32,
        palette: &Palette,
        selection: &SelectionPaint,
        hover_link: Option<&Arc<str>>,
    ) -> Result<()> {
        self.draw_impl(layout, scroll_y, palette, selection, hover_link, None)
    }

    /// Paints only `dirty` (document coordinates). The first draw after attach/resize,
    /// and any draw that falls back to a full repaint, goes through `draw` instead.
    pub fn draw_region(
        &mut self,
        layout: &DocumentLayout,
        scroll_y: f32,
        palette: &Palette,
        selection: &SelectionPaint,
        hover_link: Option<&Arc<str>>,
        dirty: Rect,
    ) -> Result<()> {
        if self.full_redraw_required {
            return self.draw(layout, scroll_y, palette, selection, hover_link);
        }
        let Some(update) = self.update_rect(dirty, scroll_y) else {
            return Ok(());
        };
        self.draw_impl(
            layout,
            scroll_y,
            palette,
            selection,
            hover_link,
            Some((update, dirty)),
        )
    }

    fn draw_impl(
        &mut self,
        layout: &DocumentLayout,
        scroll_y: f32,
        palette: &Palette,
        selection: &SelectionPaint,
        hover_link: Option<&Arc<str>>,
        update: Option<(RECT, Rect)>,
    ) -> Result<()> {
        if self.surface_interop.is_none() {
            return Ok(());
        }
        let iid = <ID2D1DeviceContext as Interface>::IID;
        let update_rect = update.as_ref().map(|(rect, _)| rect);
        let (raw_context, offset) = unsafe {
            self.surface_interop
                .as_ref()
                .expect("checked above")
                .begin_draw(update_rect, &iid)?
        };
        if raw_context.is_null() {
            let _ = unsafe {
                self.surface_interop
                    .as_ref()
                    .expect("checked above")
                    .end_draw()
            };
            return Ok(());
        }
        // SAFETY: BeginDraw returned one reference to the requested interface.
        let context = unsafe { <ID2D1DeviceContext as Interface>::from_raw(raw_context) };
        let dirty = update.as_ref().map(|(_, dirty)| *dirty);
        let paint = PaintContext {
            palette,
            selection,
            hover_link,
            selection_text: palette.selection_text,
            scroll_y,
        };
        let result = unsafe { self.paint(&context, layout, paint, offset, dirty, update_rect) };
        drop(context);
        let end = unsafe {
            self.surface_interop
                .as_ref()
                .expect("checked above")
                .end_draw()
        };
        if result.is_err() || end.is_err() {
            let recreate_target = result.as_ref().err().is_some_and(recreate_target)
                || end.as_ref().err().is_some_and(recreate_target);
            if recreate_target || self.device_removed() {
                self.device_lost = true;
            }
        }
        result?;
        end?;
        if update.is_none() {
            self.full_redraw_required = false;
        }
        Ok(())
    }

    fn update_rect(&self, dirty: Rect, scroll_y: f32) -> Option<RECT> {
        if self.pixel_width <= 0 || self.pixel_height <= 0 {
            return None;
        }
        let scale = self.scale;
        // A pixel of slack hides antialiasing at the edge of the dirty rectangle.
        let pad = 2.0;
        let left = (dirty.x * scale - pad).floor() as i32;
        let top = ((dirty.y - scroll_y) * scale - pad).floor() as i32;
        let right = (dirty.right() * scale + pad).ceil() as i32;
        let bottom = ((dirty.bottom() - scroll_y) * scale + pad).ceil() as i32;
        let left = left.max(0);
        let top = top.max(0);
        let right = right.min(self.pixel_width);
        let bottom = bottom.min(self.pixel_height);
        (right > left && bottom > top).then_some(RECT {
            left,
            top,
            right,
            bottom,
        })
    }

    unsafe fn paint(
        &mut self,
        context: &ID2D1DeviceContext,
        layout: &DocumentLayout,
        paint: PaintContext<'_>,
        offset: POINT,
        dirty: Option<Rect>,
        update: Option<&RECT>,
    ) -> Result<()> {
        let scroll_y = paint.scroll_y;
        let scale = self.scale;
        let origin = update.map_or((0.0, 0.0), |rect| (rect.left as f32, rect.top as f32));
        let transform = Matrix3x2 {
            m11: scale,
            m12: 0.0,
            m21: 0.0,
            m22: scale,
            m31: offset.x as f32 - origin.0,
            m32: offset.y as f32 - origin.1 - scroll_y * scale,
        };
        let viewport = Rect {
            x: 0.0,
            y: scroll_y - CULL_MARGIN,
            width: self.pixel_width as f32 / scale,
            height: self.pixel_height as f32 / scale + CULL_MARGIN * 2.0,
        };
        unsafe {
            context.SetDpi(96.0, 96.0);
            context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            if let Some(update) = update {
                // Clear respects an axis-aligned clip. Without this, Clear would wipe the
                // entire surface instead of just the requested update rectangle.
                let identity = Matrix3x2 {
                    m11: 1.0,
                    m12: 0.0,
                    m21: 0.0,
                    m22: 1.0,
                    m31: 0.0,
                    m32: 0.0,
                };
                context.SetTransform(&identity);
                let clip = D2D_RECT_F {
                    left: offset.x as f32,
                    top: offset.y as f32,
                    right: offset.x as f32 + (update.right - update.left) as f32,
                    bottom: offset.y as f32 + (update.bottom - update.top) as f32,
                };
                context.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
            }
            context.SetTransform(&transform);
            let transparent = D2D_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            };
            context.Clear(Some(&transparent));
        }
        let result = self.paint_ops(
            context,
            layout,
            paint,
            dirty,
            viewport,
            (transform.m31, transform.m32),
        );
        if update.is_some() {
            unsafe { context.PopAxisAlignedClip() };
        }
        result
    }

    fn paint_ops(
        &mut self,
        context: &ID2D1DeviceContext,
        layout: &DocumentLayout,
        paint: PaintContext<'_>,
        dirty: Option<Rect>,
        viewport: Rect,
        device_offset: (f32, f32),
    ) -> Result<()> {
        let palette_changed = self.last_palette.as_ref() != Some(paint.palette);
        let selection_changed = self.last_selection != paint.selection.ranges;
        if palette_changed {
            self.style_epoch = STYLE_EPOCH.fetch_add(1, Ordering::Relaxed);
            // Text layouts keep their own references to the old effects until they
            // restyle below; dropping the map releases every brush nothing uses.
            self.brushes.clear();
        }
        if selection_changed {
            // Selection only changes the foreground of ranges that are (or were)
            // selected. Do not invalidate every layout's palette style for it.
            self.selection_epoch = self.selection_epoch.wrapping_add(1);
        }
        if palette_changed || selection_changed {
            self.last_palette = Some(paint.palette.clone());
            self.last_selection = paint.selection.ranges.clone();
        }
        let visible = |op: &DrawOp| {
            let rect = op_rect(op);
            intersects(rect, viewport) && dirty.is_none_or(|dirty| intersects(rect, dirty))
        };
        // Keep one viewport of bitmap overscan on each side. Everything farther away is
        // re-uploaded from its decoded CPU image (or its reloaded asset) when scrolled in.
        let prefetch = Rect {
            x: viewport.x,
            y: viewport.y - viewport.height,
            width: viewport.width,
            height: viewport.height * 3.0,
        };
        let mut asset_keep = HashSet::new();
        for op in &layout.ops {
            if let DrawOp::Asset { id, rect, .. } = op
                && intersects(*rect, prefetch)
            {
                asset_keep.insert(*id);
            }
            if !visible(op) {
                continue;
            }
            if matches!(op, DrawOp::Text { .. } | DrawOp::Asset { .. }) {
                continue;
            }
            match op {
                DrawOp::Fill {
                    rect,
                    color,
                    radius,
                } => {
                    let brush = self.brush(context, *color)?;
                    unsafe {
                        if *radius > 0.0 {
                            let rounded = rounded_rect(*rect, *radius);
                            context.FillRoundedRectangle(&rounded, &brush);
                        } else {
                            context.FillRectangle(&d2d_rect(*rect), &brush);
                        }
                    }
                }
                DrawOp::Stroke {
                    rect,
                    color,
                    width,
                    radius,
                    crisp,
                } => {
                    let brush = self.brush(context, *color)?;
                    // Snap crisp stroke edges like the inner grid.
                    let (stroke_rect, stroke_width) = if *crisp {
                        snap_stroke_rect(*rect, *width, self.scale, device_offset)
                    } else {
                        (*rect, *width)
                    };
                    unsafe {
                        if *crisp {
                            context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
                        }
                        if *radius > 0.0 {
                            context.DrawRoundedRectangle(
                                &rounded_rect(stroke_rect, *radius),
                                &brush,
                                stroke_width,
                                None::<&ID2D1StrokeStyle>,
                            );
                        } else {
                            context.DrawRectangle(
                                &d2d_rect(stroke_rect),
                                &brush,
                                stroke_width,
                                None::<&ID2D1StrokeStyle>,
                            );
                        }
                        if *crisp {
                            context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                        }
                    }
                }
                DrawOp::Line {
                    from,
                    to,
                    color,
                    width,
                } => {
                    let brush = self.brush(context, *color)?;
                    let axis_aligned = from.0 == to.0 || from.1 == to.1;
                    // Rows have fractional heights; snap so a 1 DIP rule stays one pixel.
                    let (from, to, width) = if axis_aligned {
                        snap_line(*from, *to, *width, self.scale, device_offset)
                    } else {
                        (*from, *to, *width)
                    };
                    unsafe {
                        // Axis-aligned lines render crisply with aliased rasterization;
                        // diagonal lines (the task check mark) keep normal antialiasing.
                        if axis_aligned {
                            context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
                        }
                        context.DrawLine(
                            Vector2 {
                                x: from.0,
                                y: from.1,
                            },
                            Vector2 { x: to.0, y: to.1 },
                            &brush,
                            width,
                            None::<&ID2D1StrokeStyle>,
                        );
                        if axis_aligned {
                            context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                        }
                    }
                }
                DrawOp::Text { .. } | DrawOp::Asset { .. } => {}
            }
        }
        // Selection sits above backgrounds but below images and glyphs, so an opaque
        // system brush remains readable without artificially reducing its alpha.
        if !paint.selection.rects.is_empty() {
            let brush = self.brush(context, paint.palette.selection)?;
            for rect in &paint.selection.rects {
                if intersects(*rect, viewport) && dirty.is_none_or(|dirty| intersects(*rect, dirty))
                {
                    unsafe {
                        context.FillRectangle(&d2d_rect(*rect), &brush);
                    }
                }
            }
        }
        for op in &layout.ops {
            if !visible(op) {
                continue;
            }
            match op {
                DrawOp::Asset {
                    id,
                    rect,
                    image,
                    math,
                } => {
                    self.draw_asset(context, *id, *rect, image.as_deref(), math.as_deref())?;
                }
                DrawOp::Text {
                    layout,
                    x,
                    y,
                    slot,
                    local_text,
                    selectable,
                    ..
                } => {
                    let text_key = selectable.then_some((*slot, *local_text));
                    self.draw_text(context, layout, *x, *y, paint, text_key)?;
                }
                _ => {}
            }
        }
        self.retain_assets(&asset_keep);
        Ok(())
    }

    fn draw_asset(
        &mut self,
        context: &ID2D1DeviceContext,
        id: u64,
        rect: Rect,
        image: Option<&ImageAsset>,
        math: Option<&MathDisplay>,
    ) -> Result<()> {
        if let Some(math) = math {
            return self.draw_math(context, id, rect, math);
        }
        let Some(image) = image else {
            return Ok(());
        };
        let Some(pixels) = image.current_pixels() else {
            return Ok(());
        };
        // A supersampled SVG positioned at a fractional device offset is resampled as a
        // whole, which softens small text. Snap those static images to the pixel grid;
        // ordinary photos and animated frames keep their fractional rect.
        let supersampled = pixels.width as f32 >= rect.width * self.scale * 1.5;
        let rect = if !image.is_animated() && supersampled {
            snap_dip_rect(context, rect)
        } else {
            rect
        };
        let frame = image.current_frame();
        let owner = image.serial();
        let recreate = self
            .bitmaps
            .get(&id)
            .is_none_or(|_| self.bitmap_owners.get(&id) != Some(&owner));

        if recreate {
            self.bitmaps.remove(&id);
            self.bitmap_frames.remove(&id);
            self.bitmap_owners.remove(&id);
            let properties = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                colorContext: ManuallyDrop::new(None),
            };
            let bitmap = match unsafe {
                context.CreateBitmap(
                    D2D_SIZE_U {
                        width: pixels.width,
                        height: pixels.height,
                    },
                    Some(pixels.bgra.as_ptr().cast()),
                    pixels.width * 4,
                    &properties,
                )
            } {
                Ok(bitmap) => bitmap,
                Err(_) => return Ok(()),
            };
            self.bitmaps.insert(id, bitmap);
            self.bitmap_frames.insert(id, frame);
            self.bitmap_owners.insert(id, owner);
        } else if self.bitmap_frames.get(&id) != Some(&frame) {
            let Some(bitmap) = self.bitmaps.get(&id) else {
                return Ok(());
            };
            let copied = unsafe {
                bitmap.CopyFromMemory(None, pixels.bgra.as_ptr().cast(), pixels.width * 4)
            }
            .is_ok();
            if copied {
                self.bitmap_frames.insert(id, frame);
            } else {
                self.bitmaps.remove(&id);
                self.bitmap_frames.remove(&id);
                self.bitmap_owners.remove(&id);
                return Ok(());
            }
        }
        let Some(bitmap) = self.bitmaps.get(&id) else {
            return Ok(());
        };
        // Cubic's wider kernel softens 2:1 downscales of small text; linear averages the
        // four samples and stays crisp for the supersampled badge case. Larger photos
        // keep cubic.
        let interpolation = if supersampled {
            1 // D2D1_INTERPOLATION_MODE_LINEAR
        } else {
            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC
        };
        unsafe {
            context.DrawBitmap(
                bitmap,
                Some(&d2d_rect(rect)),
                1.0,
                interpolation,
                None,
                None,
            );
        }
        Ok(())
    }

    fn draw_math(
        &mut self,
        context: &ID2D1DeviceContext,
        id: u64,
        rect: Rect,
        math: &MathDisplay,
    ) -> Result<()> {
        let scale = rect.width / math.width as f32;
        if !scale.is_finite() || scale <= 0.0 {
            return Ok(());
        }

        let key = (id, math as *const MathDisplay as usize);
        let prepared = if let Some(prepared) = self.math_assets.get(&key) {
            Rc::clone(prepared)
        } else {
            let mut factory = None;
            unsafe { context.GetFactory(&mut factory) };
            let factory = factory.ok_or_else(|| d2d_error(Error::from(E_FAIL)))?;
            let prepared = Rc::new(self.prepare_math(&factory, math));
            if self.math_assets.len() >= 512 {
                self.math_assets.clear();
            }
            self.math_assets.insert(key, Rc::clone(&prepared));
            prepared
        };

        let font_size = math.font_size as f32;
        let padding = PADDING as f32 * scale;
        let origin_x = rect.x + padding;
        let origin_y = rect.y + padding;
        let mut current = Matrix3x2::default();
        unsafe {
            context.GetTransform(&mut current);
        }

        for item in &prepared.items {
            unsafe {
                context.SetTransform(&current);
            }
            match item {
                PreparedMathItem::Glyph {
                    geometry,
                    run,
                    x,
                    y,
                    scale: glyph_scale,
                    color,
                } => {
                    let brush = self.brush(context, *color)?;
                    let em = font_size * glyph_scale * scale;
                    let baseline_x = origin_x + x * font_size * scale;
                    let baseline_y =
                        snap_math_baseline_y(&current, origin_y + y * font_size * scale);
                    if let Some(run) = run {
                        let glyph_indices = [run.glyph_index];
                        let glyph_advances = [run.advance * em];
                        let mut glyph_run = DWRITE_GLYPH_RUN {
                            fontFace: ManuallyDrop::new(Some(run.face.face.clone())),
                            fontEmSize: em,
                            glyphCount: 1,
                            glyphIndices: glyph_indices.as_ptr(),
                            glyphAdvances: glyph_advances.as_ptr(),
                            glyphOffsets: core::ptr::null(),
                            isSideways: false.into(),
                            bidiLevel: 0,
                        };
                        unsafe {
                            ID2D1RenderTarget::DrawGlyphRun(
                                context,
                                Vector2 {
                                    x: baseline_x,
                                    y: baseline_y,
                                },
                                &glyph_run,
                                &brush,
                                DWRITE_MEASURING_MODE_NATURAL,
                            );
                            ManuallyDrop::drop(&mut glyph_run.fontFace);
                        }
                        continue;
                    }
                    let Some(geometry) = geometry else {
                        continue;
                    };
                    let local = math_transform(&current, em, baseline_x, baseline_y);
                    unsafe {
                        context.SetTransform(&local);
                        context.FillGeometry(geometry.as_ref(), &brush, None::<&ID2D1Brush>);
                    }
                }
                PreparedMathItem::Line {
                    x,
                    y,
                    width,
                    thickness,
                    color,
                    dashed,
                } => {
                    let brush = self.brush(context, *color)?;
                    let (line_x, line_y, line_width, line_thickness) = snap_math_line(
                        &current,
                        origin_x + x * font_size * scale,
                        origin_y + y * font_size * scale,
                        width * font_size * scale,
                        (thickness * font_size).max(0.5) * scale,
                    );
                    draw_math_line(
                        context,
                        &brush,
                        line_x,
                        line_y,
                        line_width,
                        line_thickness,
                        *dashed,
                    );
                }
                PreparedMathItem::Rect {
                    x,
                    y,
                    width,
                    height,
                    color,
                } => {
                    let brush = self.brush(context, *color)?;
                    let (rect_x, rect_y, rect_width, rect_height) = snap_math_rect(
                        &current,
                        origin_x + x * font_size * scale,
                        origin_y + y * font_size * scale,
                        width * font_size * scale,
                        height * font_size * scale,
                    );
                    fill_rect(context, &brush, rect_x, rect_y, rect_width, rect_height);
                }
                PreparedMathItem::PathFill {
                    geometries,
                    x,
                    y,
                    color,
                } => {
                    let brush = self.brush(context, *color)?;
                    let local = math_transform(
                        &current,
                        font_size * scale,
                        origin_x + x * font_size * scale,
                        origin_y + y * font_size * scale,
                    );
                    unsafe {
                        context.SetTransform(&local);
                        for geometry in geometries {
                            context.FillGeometry(geometry.as_ref(), &brush, None::<&ID2D1Brush>);
                        }
                    }
                }
                PreparedMathItem::PathStroke {
                    geometry,
                    x,
                    y,
                    color,
                } => {
                    let Some(geometry) = geometry else {
                        continue;
                    };
                    let brush = self.brush(context, *color)?;
                    let local = math_transform(
                        &current,
                        font_size * scale,
                        origin_x + x * font_size * scale,
                        origin_y + y * font_size * scale,
                    );
                    unsafe {
                        context.SetTransform(&local);
                        context.DrawGeometry(
                            geometry.as_ref(),
                            &brush,
                            1.5 / font_size,
                            None::<&ID2D1StrokeStyle>,
                        );
                    }
                }
            }
        }

        unsafe {
            context.SetTransform(&current);
        }
        Ok(())
    }

    fn prepare_math(&mut self, factory: &ID2D1Factory, math: &MathDisplay) -> PreparedMath {
        let mut items = Vec::with_capacity(math.display_list.items.len());
        for item in &math.display_list.items {
            match item {
                DisplayItem::GlyphPath {
                    x,
                    y,
                    scale,
                    font,
                    char_code,
                    color,
                } => {
                    let font_id = FontId::parse(font).unwrap_or(FontId::MainRegular);
                    let resolved = math_glyph_metrics(math, font_id, *char_code);
                    let (geometry, run) = match resolved {
                        Some((resolved_id, glyph_index, advance)) => {
                            match self.math_face(math, resolved_id) {
                                Some(face) => (
                                    None,
                                    Some(PreparedGlyph {
                                        face,
                                        glyph_index,
                                        advance,
                                    }),
                                ),
                                None => (self.math_glyph(factory, math, font_id, *char_code), None),
                            }
                        }
                        None => (None, None),
                    };
                    items.push(PreparedMathItem::Glyph {
                        geometry,
                        run,
                        x: *x as f32,
                        y: *y as f32,
                        scale: *scale as f32,
                        color: math_color(*color),
                    });
                }
                DisplayItem::Line {
                    x,
                    y,
                    width,
                    thickness,
                    color,
                    dashed,
                } => items.push(PreparedMathItem::Line {
                    x: *x as f32,
                    y: *y as f32,
                    width: *width as f32,
                    thickness: *thickness as f32,
                    color: math_color(*color),
                    dashed: *dashed,
                }),
                DisplayItem::Rect {
                    x,
                    y,
                    width,
                    height,
                    color,
                } => items.push(PreparedMathItem::Rect {
                    x: *x as f32,
                    y: *y as f32,
                    width: *width as f32,
                    height: *height as f32,
                    color: math_color(*color),
                }),
                DisplayItem::Path {
                    x,
                    y,
                    commands,
                    fill,
                    color,
                } => {
                    if *fill {
                        let geometries = split_path_subpaths(commands)
                            .into_iter()
                            .filter_map(|commands| build_math_path(factory, commands, true))
                            .map(Rc::new)
                            .collect();
                        items.push(PreparedMathItem::PathFill {
                            geometries,
                            x: *x as f32,
                            y: *y as f32,
                            color: math_color(*color),
                        });
                    } else {
                        items.push(PreparedMathItem::PathStroke {
                            geometry: build_math_path(factory, commands, false).map(Rc::new),
                            x: *x as f32,
                            y: *y as f32,
                            color: math_color(*color),
                        });
                    }
                }
            }
        }
        PreparedMath { items }
    }

    fn math_glyph(
        &mut self,
        factory: &ID2D1Factory,
        math: &MathDisplay,
        font_id: FontId,
        char_code: u32,
    ) -> Option<Rc<ID2D1Geometry>> {
        let key = (font_id, char_code);
        if let Some(cached) = self.math_glyphs.get(&key) {
            return cached.clone();
        }

        let geometry = build_math_glyph(factory, math, font_id, char_code).map(Rc::new);
        if self.math_glyphs.len() >= 4096 {
            self.math_glyphs.clear();
        }
        self.math_glyphs.insert(key, geometry.clone());
        geometry
    }

    fn math_face(&mut self, math: &MathDisplay, font_id: FontId) -> Option<Rc<MathFace>> {
        if let Some(cached) = self.math_faces.get(&font_id) {
            return cached.clone();
        }
        let face = with_math_font_loader(|loader| {
            let (bytes, face_index) = math_font_bytes(math, font_id)?;
            loader.face(bytes, face_index).map(Rc::new)
        })
        .flatten();
        if self.math_faces.len() >= 64 {
            self.math_faces.clear();
        }
        self.math_faces.insert(font_id, face.clone());
        face
    }

    fn brush(&mut self, context: &ID2D1DeviceContext, color: Rgba) -> Result<ID2D1SolidColorBrush> {
        let key = ((color.r * 255.0).round() as u32) << 24
            | ((color.g * 255.0).round() as u32) << 16
            | ((color.b * 255.0).round() as u32) << 8
            | (color.a * 255.0).round() as u32;
        if let Some(brush) = self.brushes.get(&key) {
            return Ok(brush.clone());
        }
        let d2d_color = color.to_d2d();
        let brush = unsafe {
            context
                .CreateSolidColorBrush(&d2d_color, None)
                .map_err(d2d_error)?
        };
        self.brushes.insert(key, brush.clone());
        Ok(brush)
    }

    fn draw_text(
        &mut self,
        context: &ID2D1DeviceContext,
        layout: &TextLayout,
        x: f32,
        y: f32,
        paint: PaintContext<'_>,
        text_key: Option<(usize, usize)>,
    ) -> Result<()> {
        match layout {
            TextLayout::DWrite(layout) => {
                self.draw_dwrite_text(context, layout, x, y, paint, text_key)
            }
            TextLayout::Empty => Ok(()),
        }
    }

    fn draw_dwrite_text(
        &mut self,
        context: &ID2D1DeviceContext,
        layout: &super::dwrite_text::Text,
        x: f32,
        y: f32,
        paint: PaintContext<'_>,
        text_key: Option<(usize, usize)>,
    ) -> Result<()> {
        let selected = text_key.is_some_and(|(slot, text)| {
            paint
                .selection
                .ranges
                .iter()
                .any(|range| range.slot == slot && range.text == text)
        });
        let palette_stale = layout.style_epoch.get() != self.style_epoch;
        let selection_stale = layout.selection_epoch.get() != self.selection_epoch
            && (layout.has_selection.get() || selected);
        let restyle = palette_stale || selection_stale;
        if restyle {
            // The palette changed, or this layout is/was selected: reset every range's
            // color first, then apply the current selection foreground below.
            for range in &layout.ranges {
                if let Some(link) = &range.link {
                    let hovered = paint
                        .hover_link
                        .is_some_and(|hover| Arc::ptr_eq(hover, link));
                    unsafe {
                        let _ = layout.layout.SetUnderline(
                            range.underline && !hovered,
                            DWRITE_TEXT_RANGE {
                                startPosition: range.start_utf16,
                                length: range.len_utf16,
                            },
                        );
                    }
                }
                let brush = self.brush(context, range.color)?;
                let effect: IUnknown = rt(brush.cast())?;
                unsafe {
                    let _ = layout.layout.SetDrawingEffect(
                        &effect,
                        DWRITE_TEXT_RANGE {
                            startPosition: range.start_utf16,
                            length: range.len_utf16,
                        },
                    );
                }
            }
            layout.style_epoch.set(self.style_epoch);
            if selected && let Some((slot, text)) = text_key {
                let brush = self.brush(context, paint.selection_text)?;
                let effect: IUnknown = rt(brush.cast())?;
                for range in paint
                    .selection
                    .ranges
                    .iter()
                    .filter(|range| range.slot == slot && range.text == text)
                {
                    unsafe {
                        let _ = layout.layout.SetDrawingEffect(
                            &effect,
                            DWRITE_TEXT_RANGE {
                                startPosition: range.start_utf16,
                                length: range.end_utf16.saturating_sub(range.start_utf16),
                            },
                        );
                    }
                }
            }
            layout.has_selection.set(selected);
            layout.selection_epoch.set(self.selection_epoch);
        } else {
            if layout.has_links {
                // Hover changes only the underline, so a layout without links can skip
                // the walk entirely on scroll frames.
                for range in layout.ranges.iter().filter(|range| range.link.is_some()) {
                    let link = range.link.as_ref().expect("filtered to links");
                    let hovered = paint
                        .hover_link
                        .is_some_and(|hover| Arc::ptr_eq(hover, link));
                    unsafe {
                        let _ = layout.layout.SetUnderline(
                            range.underline && !hovered,
                            DWRITE_TEXT_RANGE {
                                startPosition: range.start_utf16,
                                length: range.len_utf16,
                            },
                        );
                    }
                }
            }
            // This layout never carried the selection foreground and is not selected;
            // record the revision without walking its ranges.
            if layout.selection_epoch.get() != self.selection_epoch {
                layout.selection_epoch.set(self.selection_epoch);
            }
        }
        let base = layout
            .ranges
            .first()
            .map(|range| range.color)
            .unwrap_or_else(|| Rgba::rgb(0, 0, 0));
        let brush = self.brush(context, base)?;
        unsafe {
            context.DrawTextLayout(
                Vector2 { x, y },
                &layout.layout,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            );
        }
        Ok(())
    }

    /// Drops GPU bitmaps for assets the current document no longer references.
    pub fn retain_assets(&mut self, referenced: &HashSet<u64>) {
        self.bitmaps.retain(|id, _| referenced.contains(id));
        self.bitmap_frames.retain(|id, _| referenced.contains(id));
        self.bitmap_owners.retain(|id, _| referenced.contains(id));
        self.math_assets
            .retain(|(id, _), _| referenced.contains(id));
    }

    /// Drops cached GPU bitmaps (for example after a DPI change).
    pub fn clear_bitmaps(&mut self) {
        self.bitmaps.clear();
        self.bitmap_frames.clear();
        self.bitmap_owners.clear();
    }

    /// Drops only the composition surface/visual. The D3D/D2D devices and their caches stay
    /// valid, so a transient attach/resize/draw failure can retry without rebuilding devices.
    pub fn reset_surface(&mut self) {
        if let Some(host) = self.host.take() {
            let _ = ElementCompositionPreview::SetElementChildVisual(&host, None::<&Visual>);
        }
        self.compositor = None;
        self._graphics_device = None;
        self.surface_interop = None;
        self._surface_brush = None;
        self.visual = None;
        if let Some(surface) = self._surface.take()
            && let Ok(closable) = surface.cast::<IClosable>()
        {
            // Release the surface's GPU resource now instead of waiting for the compositor.
            let _ = closable.Close();
        }
        self.pixel_width = 0;
        self.pixel_height = 0;
        self.full_redraw_required = true;
    }

    /// True after a draw reported device removal or `D2DERR_RECREATE_TARGET`; only then
    /// is rebuilding the whole renderer justified. The shared devices are dropped too,
    /// so the rebuilt renderer (and every other control) gets a fresh set.
    pub fn device_lost(&self) -> bool {
        let lost = self.device_lost || self.device_removed();
        if lost {
            SharedDevices::invalidate();
        }
        lost
    }

    fn device_removed(&self) -> bool {
        unsafe { self.shared.device.GetDeviceRemovedReason() }.is_err()
    }

    pub fn detach(&mut self) {
        self.reset_surface();
        self.brushes.clear();
        self.bitmaps.clear();
        self.bitmap_frames.clear();
        self.bitmap_owners.clear();
    }
}

impl Drop for SurfaceRenderer {
    fn drop(&mut self) {
        self.detach();
    }
}

fn create_device(driver: D3D_DRIVER_TYPE) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT as u32;
    // WINUI_MARKDOWN_D3D_DEBUG=1 enables the D3D11 debug layer when available.
    let debug = std::env::var_os("WINUI_MARKDOWN_D3D_DEBUG")
        .is_some_and(|value| !value.is_empty() && value != "0");
    if debug {
        match create_device_with_flags(driver, flags | D3D11_CREATE_DEVICE_DEBUG as u32) {
            Ok(device) => return Ok(device),
            Err(error) => eprintln!(
                "markdown: D3D11 debug layer unavailable ({error}); using a normal device"
            ),
        }
    }
    create_device_with_flags(driver, flags)
}

fn create_device_with_flags(
    driver: D3D_DRIVER_TYPE,
    flags: u32,
) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut device = core::ptr::null_mut();
    let mut context = core::ptr::null_mut();
    let created = unsafe {
        D3D11CreateDevice(
            core::ptr::null_mut(),
            driver,
            core::ptr::null_mut(),
            flags,
            core::ptr::null(),
            0,
            D3D11_SDK_VERSION as u32,
            &mut device,
            core::ptr::null_mut(),
            &mut context,
        )
    };
    if created.is_err() || device.is_null() || context.is_null() {
        unsafe {
            // Release anything the runtime returned before failing the call as a whole.
            if !device.is_null() {
                drop(<ID3D11Device as Interface>::from_raw(device));
            }
            if !context.is_null() {
                drop(<ID3D11DeviceContext as Interface>::from_raw(context));
            }
        }
        return Err(if created.is_err() {
            Error::from_hresult(created)
        } else {
            Error::empty()
        });
    }
    unsafe {
        Ok((
            <ID3D11Device as Interface>::from_raw(device),
            <ID3D11DeviceContext as Interface>::from_raw(context),
        ))
    }
}

// Win2D interop: reuse the app's shared CanvasDevice D3D11 device when available.
windows_core::imp::define_winrt_interface!(
    ICanvasDeviceStatics,
    ICanvasDeviceStatics_Vtbl,
    0x9b6e2b27_cd07_421a_8f69_0ae8a787fe8c
);
windows_core::imp::interface_hierarchy!(ICanvasDeviceStatics, IUnknown, IInspectable);

#[repr(C)]
pub struct ICanvasDeviceStatics_Vtbl {
    pub base__: IInspectable_Vtbl,
    pub CreateFromDirect3D11Device:
        unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT,
    pub GetSharedDevice: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
}

// IDirect3DDevice and the interop interface that unwraps its DXGI device.
windows_core::imp::define_winrt_interface!(
    IDirect3DDevice,
    IDirect3DDevice_Vtbl,
    0xa37624ab_8d5f_4650_9d3e_9eae3d9bc670
);
windows_core::imp::interface_hierarchy!(IDirect3DDevice, IUnknown, IInspectable);

#[repr(C)]
pub struct IDirect3DDevice_Vtbl {
    pub base__: IInspectable_Vtbl,
}

windows_core::imp::define_interface!(
    IDirect3DDxgiInterfaceAccess,
    IDirect3DDxgiInterfaceAccess_Vtbl,
    0xa9b3d012_3df2_4ee3_b8d1_8695f457d3c1
);
windows_core::imp::interface_hierarchy!(IDirect3DDxgiInterfaceAccess, IUnknown);

#[repr(C)]
pub struct IDirect3DDxgiInterfaceAccess_Vtbl {
    pub base__: IUnknown_Vtbl,
    pub GetInterface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
}

struct CanvasDeviceClass;

impl RuntimeName for CanvasDeviceClass {
    const NAME: &'static str = "Microsoft.Graphics.Canvas.CanvasDevice";
}

/// Win2D's shared D3D11 device, if Win2D is loaded and the device is usable.
fn win2d_shared_device() -> Result<ID3D11Device> {
    let factory: ICanvasDeviceStatics =
        windows_core::imp::load_factory::<CanvasDeviceClass, ICanvasDeviceStatics>()?;
    let canvas_device: IInspectable = unsafe {
        let mut raw = core::ptr::null_mut();
        (Interface::vtable(&factory).GetSharedDevice)(Interface::as_raw(&factory), &mut raw).ok()?;
        IInspectable::from_raw(raw)
    };
    let direct3d: IDirect3DDevice = canvas_device.cast()?;
    let access: IDirect3DDxgiInterfaceAccess = direct3d.cast()?;
    let dxgi: IDXGIDevice = unsafe {
        let mut raw = core::ptr::null_mut();
        (Interface::vtable(&access).GetInterface)(
            Interface::as_raw(&access),
            &IDXGIDevice::IID,
            &mut raw,
        )
        .ok()?;
        IDXGIDevice::from_raw(raw)
    };
    let device: ID3D11Device = dxgi.cast()?;
    if unsafe { device.GetDeviceRemovedReason() }.is_err() {
        return Err(Error::empty());
    }
    Ok(device)
}

/// The D3D/D2D/composition devices shared by every renderer on this thread, released
/// with the last renderer and rebuilt after a device loss. Uses Win2D's shared D3D11
/// device when available.
struct SharedDevices {
    device: ID3D11Device,
    d2d_device: ID2D1Device,
    graphics: RefCell<Option<CompositionGraphicsDevice>>,
    owns_device: bool,
}

thread_local! {
    static SHARED_DEVICES: RefCell<Option<Weak<SharedDevices>>> = const { RefCell::new(None) };
}

impl SharedDevices {
    fn get() -> Result<Rc<SharedDevices>> {
        SHARED_DEVICES.with(|slot| {
            if let Some(shared) = slot.borrow().as_ref().and_then(Weak::upgrade) {
                return Ok(shared);
            }
            let win2d = win2d_shared_device().ok().and_then(|device| {
                let dxgi: IDXGIDevice = device.cast().ok()?;
                let d2d_device = create_d2d_device(&dxgi).ok()?;
                Some((device, d2d_device))
            });
            let (device, d2d_device, owns_device) = match win2d {
                Some((device, d2d_device)) => (device, d2d_device, false),
                None => {
                    let (device, _context) = rt(create_device(D3D_DRIVER_TYPE_HARDWARE))
                        .or_else(|_| rt(create_device(D3D_DRIVER_TYPE_WARP)))?;
                    let dxgi: IDXGIDevice = rt(device.cast())?;
                    let d2d_device = create_d2d_device(&dxgi)?;
                    (device, d2d_device, true)
                }
            };
            let shared = Rc::new(Self {
                device,
                d2d_device,
                graphics: RefCell::new(None),
                owns_device,
            });
            *slot.borrow_mut() = Some(Rc::downgrade(&shared));
            Ok(shared)
        })
    }

    /// Drops the shared slot so the next renderer rebuilds fresh devices; renderers
    /// still alive keep the lost set until they are dropped themselves.
    fn invalidate() {
        SHARED_DEVICES.with(|slot| *slot.borrow_mut() = None);
    }

    fn graphics_device(&self) -> Result<CompositionGraphicsDevice> {
        if let Some(graphics) = self.graphics.borrow().clone() {
            return Ok(graphics);
        }
        let compositor = CompositionTarget::GetCompositorForCurrentThread()?;
        let interop: ICompositorInterop = compositor.cast()?;
        // A composition drawing surface handed to Direct2D has to come from a graphics
        // device whose rendering device is a D2D device (not just the DXGI device used by
        // the D3D path); otherwise requesting ID2D1DeviceContext returns E_INVALIDARG.
        let graphics =
            unsafe { interop.create_graphics_device(Interface::as_raw(&self.d2d_device)) }?;
        *self.graphics.borrow_mut() = Some(graphics.clone());
        Ok(graphics)
    }
}

impl Drop for SharedDevices {
    fn drop(&mut self) {
        if let Some(graphics) = self.graphics.borrow_mut().take()
            && let Ok(closable) = graphics.cast::<IClosable>()
        {
            let _ = closable.Close();
        }
        // Return the driver-internal pools before our device goes away.
        if self.owns_device
            && let Ok(device) = self.device.cast::<IDXGIDevice3>()
        {
            unsafe { device.Trim() };
        }
    }
}

fn create_d2d_device(dxgi: &IDXGIDevice) -> Result<ID2D1Device> {
    unsafe {
        let mut raw = core::ptr::null_mut();
        if let Err(error) =
            D2D1CreateDevice(Interface::as_raw(dxgi), core::ptr::null(), &mut raw).ok()
        {
            // A failed create should not leave a returned interface behind.
            if !raw.is_null() {
                drop(<ID2D1Device as Interface>::from_raw(raw));
            }
            return Err(d2d_error(error));
        }
        Ok(<ID2D1Device as Interface>::from_raw(raw))
    }
}

const CULL_MARGIN: f32 = 64.0;
const D2D1_ANTIALIAS_MODE_ALIASED: i32 = 1;

#[cfg(test)]
fn op_bounds(op: &DrawOp) -> (f32, f32) {
    let rect = op_rect(op);
    (rect.y, rect.bottom())
}

fn op_rect(op: &DrawOp) -> Rect {
    match op {
        DrawOp::Text { layout, x, y, .. } => Rect {
            x: *x,
            y: *y,
            width: layout.width(),
            height: layout.height(),
        },
        DrawOp::Fill { rect, .. } | DrawOp::Stroke { rect, .. } | DrawOp::Asset { rect, .. } => {
            *rect
        }
        DrawOp::Line {
            from, to, width, ..
        } => {
            let half = *width * 0.5;
            let left = from.0.min(to.0) - half;
            let top = from.1.min(to.1) - half;
            Rect {
                x: left,
                y: top,
                width: from.0.max(to.0) - left + half,
                height: from.1.max(to.1) - top + half,
            }
        }
    }
}

fn intersects(a: Rect, b: Rect) -> bool {
    a.x < b.right() && a.right() > b.x && a.y < b.bottom() && a.bottom() > b.y
}

fn math_color(color: ratex_types::Color) -> Rgba {
    Rgba {
        r: color.r,
        g: color.g,
        b: color.b,
        a: color.a,
    }
}

/// Aligns a math baseline to the device pixel grid so small glyphs keep full contrast.
fn snap_math_baseline_y(current: &Matrix3x2, y: f32) -> f32 {
    if !y.is_finite() || !current.m22.is_finite() || current.m22.abs() < f32::EPSILON {
        return y;
    }
    let device = y * current.m22 + current.m32;
    (device.round() - current.m32) / current.m22
}

/// Snaps a math rule to a whole device pixel; a subpixel rule straddles two rows and
/// reads as grey.
fn snap_math_line(
    current: &Matrix3x2,
    x: f32,
    y: f32,
    width: f32,
    thickness: f32,
) -> (f32, f32, f32, f32) {
    let scale = current.m11;
    if !scale.is_finite() || scale <= 0.0 || (current.m12 != 0.0 || current.m21 != 0.0) {
        return (x, y, width, thickness);
    }
    let ((_, center), _, snapped) = snap_line(
        (x, y),
        (x + width, y),
        thickness,
        scale,
        (current.m31, current.m32),
    );
    (x, center, width, snapped)
}

fn snap_math_rect(
    current: &Matrix3x2,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> (f32, f32, f32, f32) {
    let scale = current.m11;
    if !scale.is_finite()
        || scale <= 0.0
        || current.m12 != 0.0
        || current.m21 != 0.0
        || width <= 0.0
        || height <= 0.0
    {
        return (x, y, width, height);
    }
    let snap = |value: f32, offset: f32| (value * scale + offset).round();
    let left = snap(x, current.m31);
    let right = snap(x + width, current.m31).max(left + 1.0);
    let top = snap(y, current.m32);
    let bottom = snap(y + height, current.m32).max(top + 1.0);
    (
        (left - current.m31) / scale,
        (top - current.m32) / scale,
        (right - left) / scale,
        (bottom - top) / scale,
    )
}

fn math_transform(current: &Matrix3x2, scale: f32, x: f32, y: f32) -> Matrix3x2 {
    Matrix3x2 {
        m11: scale * current.m11,
        m12: scale * current.m12,
        m21: scale * current.m21,
        m22: scale * current.m22,
        m31: x * current.m11 + y * current.m21 + current.m31,
        m32: x * current.m12 + y * current.m22 + current.m32,
    }
}

fn fill_rect(
    context: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) {
    if !x.is_finite()
        || !y.is_finite()
        || !width.is_finite()
        || !height.is_finite()
        || width <= 0.0
        || height <= 0.0
    {
        return;
    }
    let rect = D2D_RECT_F {
        left: x,
        top: y,
        right: x + width,
        bottom: y + height,
    };
    unsafe {
        context.FillRectangle(&rect, brush);
    }
}

fn draw_math_line(
    context: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    x: f32,
    y: f32,
    width: f32,
    thickness: f32,
    dashed: bool,
) {
    if !dashed {
        fill_rect(context, brush, x, y - thickness * 0.5, width, thickness);
        return;
    }

    let dash = 4.0 * thickness;
    let period = 2.0 * dash;
    let count = ((width / period).ceil() as usize).min(100_000);
    for index in 0..count {
        let start = x + index as f32 * period;
        let segment = dash.min(x + width - start);
        if segment <= 0.0 {
            break;
        }
        fill_rect(
            context,
            brush,
            start,
            y - thickness * 0.5,
            segment,
            thickness,
        );
    }
}

fn split_path_subpaths(commands: &[PathCommand]) -> Vec<&[PathCommand]> {
    let starts: Vec<usize> = commands
        .iter()
        .enumerate()
        .filter_map(|(index, command)| {
            matches!(command, PathCommand::MoveTo { .. }).then_some(index)
        })
        .collect();
    let mut subpaths = Vec::with_capacity(starts.len());
    for (index, &start) in starts.iter().enumerate() {
        let end = starts.get(index + 1).copied().unwrap_or(commands.len());
        if end > start + 1 {
            subpaths.push(&commands[start..end]);
        }
    }
    subpaths
}

fn build_math_path(
    factory: &ID2D1Factory,
    commands: &[PathCommand],
    fill: bool,
) -> Option<ID2D1Geometry> {
    let geometry = unsafe { create_path_geometry(factory)? };
    let sink = unsafe { open_geometry_sink(&geometry)? };
    unsafe {
        sink.set_fill_mode(if fill {
            FILL_MODE_ALTERNATE
        } else {
            FILL_MODE_WINDING
        });

        let mut open = false;
        for command in commands {
            match command {
                PathCommand::MoveTo { x, y } => {
                    if open {
                        sink.end_figure(fill);
                    }
                    sink.begin_figure(Point2F {
                        x: *x as f32,
                        y: *y as f32,
                    });
                    open = true;
                }
                PathCommand::LineTo { x, y } => {
                    if open {
                        sink.add_line(Point2F {
                            x: *x as f32,
                            y: *y as f32,
                        });
                    }
                }
                PathCommand::CubicTo {
                    x1,
                    y1,
                    x2,
                    y2,
                    x,
                    y,
                } => {
                    if open {
                        sink.add_bezier(&BezierSegment {
                            point1: Point2F {
                                x: *x1 as f32,
                                y: *y1 as f32,
                            },
                            point2: Point2F {
                                x: *x2 as f32,
                                y: *y2 as f32,
                            },
                            point3: Point2F {
                                x: *x as f32,
                                y: *y as f32,
                            },
                        });
                    }
                }
                PathCommand::QuadTo { x1, y1, x, y } => {
                    if open {
                        sink.add_quadratic_bezier(&QuadraticBezierSegment {
                            point1: Point2F {
                                x: *x1 as f32,
                                y: *y1 as f32,
                            },
                            point2: Point2F {
                                x: *x as f32,
                                y: *y as f32,
                            },
                        });
                    }
                }
                PathCommand::Close => {
                    if open {
                        sink.end_figure(true);
                        open = false;
                    }
                }
            }
        }

        if open {
            sink.end_figure(fill);
        }
        if !sink.close() {
            return None;
        }
    }
    Some(geometry)
}

fn math_font_bytes(math: &MathDisplay, font_id: FontId) -> Option<(&[u8], u32)> {
    for (id, font, _) in math.fonts.iter_with_source() {
        if *id == font_id {
            return Some((font.as_slice(), 0));
        }
    }
    for (id, bytes, _) in math.fonts.iter_raw_with_source() {
        if *id == font_id {
            return Some((bytes, ratex_font_loader::font_face_index(font_id)));
        }
    }
    None
}

/// Resolves the face that supplies `char_code`, mirroring the outline fallback in
/// [`build_math_glyph`]. The advance is in em units.
fn math_glyph_metrics(
    math: &MathDisplay,
    font_id: FontId,
    char_code: u32,
) -> Option<(FontId, u16, f32)> {
    let character = char::from_u32(char_code)?;

    for (id, font, _) in math.fonts.iter_with_source() {
        if *id != font_id {
            continue;
        }
        let glyph = font.glyph_id(character);
        if glyph.0 == 0 {
            break;
        }
        let units_per_em = font.units_per_em()?;
        let advance = font.h_advance_unscaled(glyph) / units_per_em;
        return Some((*id, glyph.0, advance));
    }

    for (id, bytes, _) in math.fonts.iter_raw_with_source() {
        if *id != font_id {
            continue;
        }
        let face_index = ratex_font_loader::font_face_index(*id);
        let font = FontRef::try_from_slice_and_index(bytes, face_index).ok()?;
        let glyph = font.glyph_id(character);
        if glyph.0 == 0 {
            break;
        }
        let units_per_em = font.units_per_em()?;
        let advance = font.h_advance_unscaled(glyph) / units_per_em;
        return Some((*id, glyph.0, advance));
    }

    (font_id != FontId::MainRegular)
        .then(|| math_glyph_metrics(math, FontId::MainRegular, char_code))
        .flatten()
}

fn build_math_glyph(
    factory: &ID2D1Factory,
    math: &MathDisplay,
    font_id: FontId,
    char_code: u32,
) -> Option<ID2D1Geometry> {
    let character = char::from_u32(char_code)?;

    for (id, font, source) in math.fonts.iter_with_source() {
        if *id != font_id {
            continue;
        }
        let glyph = font.glyph_id(character);
        if glyph.0 == 0 {
            break;
        }
        let units_per_em = font.units_per_em()?;
        let curves = get_or_compute_outline_fontvec(*id, font, source, glyph)?;
        return build_normalized_glyph(factory, &curves, units_per_em);
    }

    for (id, bytes, source) in math.fonts.iter_raw_with_source() {
        if *id != font_id {
            continue;
        }
        let face_index = ratex_font_loader::font_face_index(*id);
        let font = FontRef::try_from_slice_and_index(bytes, face_index).ok()?;
        let glyph = font.glyph_id(character);
        if glyph.0 == 0 {
            break;
        }
        let units_per_em = font.units_per_em()?;
        let curves = get_or_compute_outline_with_source_id(*id, &font, source, glyph)?;
        return build_normalized_glyph(factory, &curves, units_per_em);
    }

    (font_id != FontId::MainRegular)
        .then(|| build_math_glyph(factory, math, FontId::MainRegular, char_code))
        .flatten()
}

fn build_normalized_glyph(
    factory: &ID2D1Factory,
    curves: &[OutlineCurve],
    units_per_em: f32,
) -> Option<ID2D1Geometry> {
    if curves.is_empty() || !units_per_em.is_finite() || units_per_em <= 0.0 {
        return None;
    }

    let geometry = unsafe { create_path_geometry(factory)? };
    let sink = unsafe { open_geometry_sink(&geometry)? };
    unsafe {
        sink.set_fill_mode(FILL_MODE_WINDING);

        let mut last_end: Option<(f32, f32)> = None;
        for curve in curves {
            let (start, end) = match curve {
                OutlineCurve::Line(start, end) => (*start, *end),
                OutlineCurve::Quad(start, _, end) => (*start, *end),
                OutlineCurve::Cubic(start, _, _, end) => (*start, *end),
            };
            let need_move = last_end.is_none_or(|(last_x, last_y)| {
                (last_x - start.x).abs() > 0.01 || (last_y - start.y).abs() > 0.01
            });
            if need_move {
                if last_end.is_some() {
                    sink.end_figure(true);
                }
                sink.begin_figure(normalize_point(start.x, start.y, units_per_em));
            }

            match curve {
                OutlineCurve::Line(_, end) => {
                    sink.add_line(normalize_point(end.x, end.y, units_per_em));
                }
                OutlineCurve::Quad(_, control, end) => {
                    sink.add_quadratic_bezier(&QuadraticBezierSegment {
                        point1: normalize_point(control.x, control.y, units_per_em),
                        point2: normalize_point(end.x, end.y, units_per_em),
                    });
                }
                OutlineCurve::Cubic(_, control1, control2, end) => {
                    sink.add_bezier(&BezierSegment {
                        point1: normalize_point(control1.x, control1.y, units_per_em),
                        point2: normalize_point(control2.x, control2.y, units_per_em),
                        point3: normalize_point(end.x, end.y, units_per_em),
                    });
                }
            }
            last_end = Some((end.x, end.y));
        }

        if last_end.is_some() {
            sink.end_figure(true);
        }
        if !sink.close() {
            return None;
        }
    }
    Some(geometry)
}

fn d2d_rect(rect: Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: rect.x,
        top: rect.y,
        right: rect.right(),
        bottom: rect.bottom(),
    }
}

/// Snaps a DIP rectangle to whole device pixels under the context's current
/// scale-and-translation transform. Only the caller's static images use this.
fn snap_dip_rect(context: &ID2D1DeviceContext, rect: Rect) -> Rect {
    let mut transform = Matrix3x2::default();
    unsafe { context.GetTransform(&mut transform) };
    if transform.m11.abs() < f32::EPSILON || transform.m22.abs() < f32::EPSILON {
        return rect;
    }
    let left = (rect.x * transform.m11 + transform.m31).round();
    let top = (rect.y * transform.m22 + transform.m32).round();
    let right = ((rect.x + rect.width) * transform.m11 + transform.m31).round();
    let bottom = ((rect.y + rect.height) * transform.m22 + transform.m32).round();
    Rect {
        x: (left - transform.m31) / transform.m11,
        y: (top - transform.m32) / transform.m22,
        width: (right - left).max(1.0) / transform.m11,
        height: (bottom - top).max(1.0) / transform.m22,
    }
}

/// Snaps an axis-aligned line and its width to whole device pixels.
fn snap_line(
    from: (f32, f32),
    to: (f32, f32),
    width: f32,
    scale: f32,
    device_offset: (f32, f32),
) -> ((f32, f32), (f32, f32), f32) {
    if !width.is_finite() || width <= 0.0 || !scale.is_finite() || scale <= 0.0 {
        return (from, to, width);
    }
    let device_width = (width * scale).round().max(1.0);
    let world_width = device_width / scale;
    if from.0 == to.0 {
        let device = from.0 * scale + device_offset.0;
        let start = (device - device_width * 0.5).round();
        let center = (start + device_width * 0.5 - device_offset.0) / scale;
        ((center, from.1), (center, to.1), world_width)
    } else if from.1 == to.1 {
        let device = from.1 * scale + device_offset.1;
        let start = (device - device_width * 0.5).round();
        let center = (start + device_width * 0.5 - device_offset.1) / scale;
        ((from.0, center), (to.0, center), world_width)
    } else {
        (from, to, width)
    }
}

/// Snaps a stroked rectangle's edges and width to whole device pixels.
fn snap_stroke_rect(rect: Rect, width: f32, scale: f32, device_offset: (f32, f32)) -> (Rect, f32) {
    if !width.is_finite() || width <= 0.0 || !scale.is_finite() || scale <= 0.0 {
        return (rect, width);
    }
    let device_width = (width * scale).round().max(1.0);
    let world_width = device_width / scale;
    let snap = |world: f32, offset: f32| {
        let device = world * scale + offset;
        ((device - device_width * 0.5).round() + device_width * 0.5 - offset) / scale
    };
    let left = snap(rect.x, device_offset.0);
    let right = snap(rect.x + rect.width, device_offset.0);
    let top = snap(rect.y, device_offset.1);
    let bottom = snap(rect.y + rect.height, device_offset.1);
    (
        Rect {
            x: left,
            y: top,
            width: (right - left).max(0.0),
            height: (bottom - top).max(0.0),
        },
        world_width,
    )
}

fn rounded_rect(rect: Rect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: d2d_rect(rect),
        radiusX: radius,
        radiusY: radius,
    }
}

fn d2d_error(error: Error) -> Error {
    Error::new(E_FAIL, format!("Direct2D: {error}"))
}

fn recreate_target(error: &Error) -> bool {
    // D2DERR_RECREATE_TARGET: the device context must be recreated, but the adapter and
    // D3D device may still be alive. Treat it like device removal for resource policy.
    error.code().0 as u32 == 0x8899_000C
}

fn rt<T>(result: Result<T>) -> Result<T> {
    result.map_err(d2d_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::Windows::Win32::{
        D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_BITMAP_OPTIONS_TARGET,
        D2D1_MAP_OPTIONS_READ, ID2D1Image,
    };

    #[test]
    fn axis_aligned_lines_snap_to_whole_pixels() {
        // Two fractional positions in the same pixel row collapse to the same line.
        let (_, first, width) = snap_line((0.0, 10.2), (100.0, 10.2), 1.0, 1.0, (0.0, 0.0));
        let (_, second, _) = snap_line((0.0, 10.7), (100.0, 10.7), 1.0, 1.0, (0.0, 0.0));
        assert!((first.1 - 10.5).abs() < 0.001);
        assert!((second.1 - 10.5).abs() < 0.001);
        assert!((width - 1.0).abs() < 0.001);

        // At 125% a 1 DIP rule becomes one whole device pixel, and the transform's
        // translation is part of the snap so a scrolled surface stays aligned.
        let (_, snapped, width) = snap_line((0.0, 1.0), (10.0, 1.0), 1.0, 1.25, (0.0, 0.0));
        assert!((snapped.1 - 1.2).abs() < 0.001, "{snapped:?}");
        assert!((width - 0.8).abs() < 0.001, "{width}");
        let (_, shifted, _) = snap_line((0.0, 1.0), (10.0, 1.0), 1.0, 1.25, (0.0, 0.3));
        assert!((shifted.1 - 0.96).abs() < 0.001, "{shifted:?}");
    }

    #[test]
    fn crisp_stroke_edges_snap_to_whole_pixels() {
        // Without snapping, a 1 DIP border on an integer edge spans two half pixels and
        // renders two columns wide; 100.5 covers exactly one column.
        let (rect, width) = snap_stroke_rect(
            Rect {
                x: 100.0,
                y: 10.0,
                width: 200.0,
                height: 50.0,
            },
            1.0,
            1.0,
            (0.0, 0.0),
        );
        assert!((rect.x - 100.5).abs() < 0.001, "{rect:?}");
        assert!((rect.right() - 300.5).abs() < 0.001, "{rect:?}");
        assert!((width - 1.0).abs() < 0.001, "{width}");
    }

    #[test]
    fn math_rules_and_baselines_snap_to_device_pixels() {
        let identity = Matrix3x2 {
            m11: 1.0,
            m12: 0.0,
            m21: 0.0,
            m22: 1.0,
            m31: 0.0,
            m32: 0.0,
        };
        assert_eq!(snap_math_baseline_y(&identity, 16.78), 17.0);

        // A 0.64 DIP fraction bar at a fractional row becomes one full pixel row.
        let (x, y, width, thickness) = snap_math_line(&identity, 8.0, 20.32, 40.0, 0.64);
        assert_eq!((x, y, width, thickness), (8.0, 20.5, 40.0, 1.0));

        let (x, y, width, height) = snap_math_rect(&identity, 10.3, 20.7, 0.4, 0.4);
        assert_eq!((x, y, width, height), (10.0, 21.0, 1.0, 1.0));
    }

    #[test]
    fn culling_bounds_cover_rects_and_lines() {
        let fill = DrawOp::Fill {
            rect: Rect {
                x: 0.0,
                y: 10.0,
                width: 10.0,
                height: 20.0,
            },
            color: Rgba::rgb(0, 0, 0),
            radius: 0.0,
        };
        assert_eq!(op_bounds(&fill), (10.0, 30.0));

        let line = DrawOp::Line {
            from: (0.0, 40.0),
            to: (10.0, 5.0),
            color: Rgba::rgb(0, 0, 0),
            width: 1.0,
        };
        assert_eq!(op_bounds(&line), (4.5, 40.5));
    }

    #[test]
    fn creates_the_hardware_and_direct2d_devices() {
        SurfaceRenderer::new().expect("D3D11 and Direct2D devices");
    }

    #[test]
    fn in_memory_math_fonts_create_directwrite_faces() {
        let layout = crate::math::layout(
            r"E=mc^2",
            16.0,
            ratex_types::Color::BLACK,
            ratex_types::math_style::MathStyle::Text,
        )
        .unwrap();
        let fonts =
            ratex_font_loader::load_fonts_for_items_parsed("", &layout.display_list().items)
                .unwrap();
        let display = layout.into_display(fonts);
        let loader = MathFontLoader::new().expect("DirectWrite 5 in-memory loader");

        let mut faces = 0;
        for (_, font, _) in display.fonts.iter_with_source() {
            loader
                .face(font.as_slice(), 0)
                .unwrap_or_else(|| panic!("in-memory font face"));
            faces += 1;
        }
        assert!(faces > 0);

        let glyphs = display
            .display_list
            .items
            .iter()
            .filter(|item| matches!(item, DisplayItem::GlyphPath { .. }))
            .count();
        assert!(glyphs > 0);
    }

    #[test]
    fn glyph_runs_follow_the_device_transform() {
        let layout = crate::math::layout(
            r"E",
            32.0,
            ratex_types::Color::BLACK,
            ratex_types::math_style::MathStyle::Text,
        )
        .unwrap();
        let fonts =
            ratex_font_loader::load_fonts_for_items_parsed("", &layout.display_list().items)
                .unwrap();
        let display = layout.into_display(fonts);
        let (font, char_code) = display
            .display_list
            .items
            .iter()
            .find_map(|item| match item {
                DisplayItem::GlyphPath {
                    font, char_code, ..
                } => Some((font, *char_code)),
                _ => None,
            })
            .unwrap();
        let font_id = FontId::parse(font).unwrap_or(FontId::MainRegular);
        let (font_id, glyph_index, advance) =
            math_glyph_metrics(&display, font_id, char_code).unwrap();
        let loader = MathFontLoader::new().unwrap();
        let (bytes, face_index) = math_font_bytes(&display, font_id).unwrap();
        let face = Rc::new(loader.face(bytes, face_index).unwrap());

        let renderer = SurfaceRenderer::new().unwrap();
        let context = unsafe { renderer.shared.d2d_device.CreateDeviceContext(0) }.unwrap();
        let properties = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: ManuallyDrop::new(None),
        };
        let size = D2D_SIZE_U {
            width: 256,
            height: 128,
        };
        let target = unsafe { context.CreateBitmap(size, None, 0, &properties) }.unwrap();
        let brush = unsafe {
            context
                .CreateSolidColorBrush(
                    &D2D_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 1.0,
                    },
                    None,
                )
                .unwrap()
        };
        let glyph_indices = [glyph_index];
        let glyph_advances = [advance * 32.0];
        let mut glyph_run = DWRITE_GLYPH_RUN {
            fontFace: ManuallyDrop::new(Some(face.face.clone())),
            fontEmSize: 32.0,
            glyphCount: 1,
            glyphIndices: glyph_indices.as_ptr(),
            glyphAdvances: glyph_advances.as_ptr(),
            glyphOffsets: core::ptr::null(),
            isSideways: false.into(),
            bidiLevel: 0,
        };
        unsafe {
            context.SetTarget(&target);
            context.SetDpi(96.0, 96.0);
            context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            context.BeginDraw();
            let transparent = D2D_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            };
            context.Clear(Some(&transparent));

            let identity = Matrix3x2 {
                m11: 1.0,
                m12: 0.0,
                m21: 0.0,
                m22: 1.0,
                m31: 0.0,
                m32: 0.0,
            };
            context.SetTransform(&identity);
            ID2D1RenderTarget::DrawGlyphRun(
                &context,
                Vector2 { x: 10.0, y: 60.0 },
                &glyph_run,
                &brush,
                DWRITE_MEASURING_MODE_NATURAL,
            );

            context.SetTransform(&Matrix3x2 {
                m11: 2.0,
                m12: 0.0,
                m21: 0.0,
                m22: 2.0,
                m31: 0.0,
                m32: 0.0,
            });
            ID2D1RenderTarget::DrawGlyphRun(
                &context,
                Vector2 { x: 60.0, y: 30.0 },
                &glyph_run,
                &brush,
                DWRITE_MEASURING_MODE_NATURAL,
            );
            context.EndDraw(None, None).ok().unwrap();
            context.SetTarget(None::<&ID2D1Image>);
        }
        unsafe {
            ManuallyDrop::drop(&mut glyph_run.fontFace);
        }

        let staging_properties = D2D1_BITMAP_PROPERTIES1 {
            bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..properties
        };
        let staging = unsafe { context.CreateBitmap(size, None, 0, &staging_properties) }.unwrap();
        unsafe {
            staging.CopyFromBitmap(None, &target, None).ok().unwrap();
        }
        let mut mapped = D2D1_MAPPED_RECT::default();
        unsafe { staging.Map(D2D1_MAP_OPTIONS_READ, &mut mapped) }
            .ok()
            .unwrap();

        let alpha_box = |left: u32, right: u32| {
            let mut bounds: Option<(u32, u32, u32, u32)> = None;
            for y in 0..size.height {
                for x in left..right {
                    let alpha =
                        unsafe { *mapped.bits.add((y * mapped.pitch + x * 4) as usize).add(3) };
                    if alpha > 8 {
                        bounds = Some(match bounds {
                            Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
                            None => (x, y, x, y),
                        });
                    }
                }
            }
            bounds.expect("glyph pixels")
        };
        let single = alpha_box(0, 60);
        let doubled = alpha_box(60, 256);
        unsafe {
            let _ = staging.Unmap();
        }

        // The second run's baseline is scaled to y = 60, like the first, rather than
        // staying at its local y = 30, and its outline is twice as large.
        assert!((single.3 as i32 - 60).abs() <= 4, "{single:?}");
        assert!((doubled.3 as i32 - 60).abs() <= 4, "{doubled:?}");
        assert!(
            (doubled.2 - doubled.0) as f32 > (single.2 - single.0) as f32 * 1.7,
            "{single:?} {doubled:?}"
        );
    }

    #[test]
    fn dirty_rects_are_translated_to_surface_pixels() {
        let mut renderer = SurfaceRenderer::new().expect("devices");
        renderer.pixel_width = 1000;
        renderer.pixel_height = 800;
        renderer.scale = 2.0;
        let update = renderer
            .update_rect(
                Rect {
                    x: 10.0,
                    y: 20.0,
                    width: 30.0,
                    height: 40.0,
                },
                5.0,
            )
            .expect("visible rect");
        assert_eq!((update.left, update.top), (18, 28));
        assert_eq!((update.right, update.bottom), (82, 112));

        let clamped = renderer
            .update_rect(
                Rect {
                    x: -5.0,
                    y: -5.0,
                    width: 10.0,
                    height: 10.0,
                },
                0.0,
            )
            .expect("clamped rect");
        assert_eq!((clamped.left, clamped.top), (0, 0));
    }
}
