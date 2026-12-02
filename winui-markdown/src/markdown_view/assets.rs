//! Images and formulas: images fetch/decode off the UI thread; formulas keep their
//! vector display list for Direct2D (PNG only as a font-loading fallback). An asset is
//! keyed by its content (image source + base URL, or TeX + style), so a streaming reparse
//! reuses it instead of reloading or relaying it out. Layout reserves an inline box as
//! soon as the size is known; image placement waits for the decode, while math is ready
//! with its geometry.

use super::document::{Block, Document, Inline};
use super::image_source::{AnimatedImage, AnimationLoop, ImageAsset, ImageSource, StaticImage};
use super::properties;
use super::state::ViewState;
use super::theme::{Palette, Rgba};
use crate::extension;
use crate::image_loader::read_buffer;
use crate::local::UiWeak;
use crate::math;
use crate::winrt::*;
use ratex_types::color::Color;
use ratex_types::math_style::MathStyle;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::io::Cursor;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;
use windows_core::*;

pub type AssetId = u64;

/// A decoded image plus its intrinsic size when the decode changed its dimensions.
type DecodedImage = (Arc<dyn ImageSource>, Option<(f32, f32)>);
type DecodeResult = Result<DecodedImage>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetStatus {
    Loading,
    Ready,
    Failed,
    /// Known to the document but outside the viewport's prefetch range. The last known
    /// size is kept so lazy layout does not collapse, while decoded pixels and animation
    /// workers are released.
    Deferred,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetKind {
    Image,
    Math,
    #[cfg_attr(not(feature = "mermaid"), allow(dead_code))]
    Mermaid,
}

/// Decoded pixels in the byte order D2D's BGRA target expects, with premultiplied alpha.
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

pub struct Asset {
    pub kind: AssetKind,
    pub size: (f32, f32),
    /// Baseline measured from the top of the box; `size.1` for images.
    pub baseline: f32,
    /// Decoded image (static or animated). Shared with the layout so frame playback does
    /// not require rebuilding the document.
    pub image: Option<Rc<ImageAsset>>,
    /// Vector display list for a formula. `MarkdownView` draws this directly; the XAML
    /// renderer uses the raster path in `markdown_text_block::elements::math`.
    pub math: Option<Rc<math::MathDisplay>>,
    pub status: AssetStatus,
}

#[derive(Default)]
pub struct AssetStore {
    entries: HashMap<AssetId, Asset>,
    /// Invalidates in-flight image loads when the display scale changes.
    image_generation: u64,
    /// Distinguishes successive loads of the same image asset.
    next_image_load_id: u64,
    image_loads: HashMap<AssetId, u64>,
    /// Assets whose status or size changed since the last render. The lazy layout uses
    /// this to remeasure only the slots that actually reference them.
    changed: HashSet<AssetId>,
    /// The inputs of the last full document scan. Re-renders caused only by an image or
    /// formula completing can reuse its referenced set instead of walking every block.
    prepared: Option<PreparedAssets>,
}

struct PreparedAssets {
    document_revision: u64,
    image_generation: u64,
    palette: Rc<Palette>,
    base_url: Arc<str>,
    /// Whether missing assets were left deferred for viewport activation. A lazy/eager
    /// transition must rescan so eager layout starts the requests lazy layout deferred.
    deferred: bool,
    referenced: Rc<HashSet<AssetId>>,
    /// Asset ids referenced by each top-level block that references any. A streaming
    /// append reuses only the stable blocks; keeping their ids separately is what lets
    /// the changed tail be replaced instead of accumulated in `referenced` and `entries`.
    block_assets: BTreeMap<usize, Vec<AssetId>>,
}

impl AssetStore {
    pub fn get(&self, id: AssetId) -> Option<&Asset> {
        self.entries.get(&id)
    }

    /// Releases every decoded asset and cancels the current image generation. In-flight
    /// completions carry the old generation and are ignored.
    pub fn clear(&mut self) {
        self.image_generation = self.image_generation.wrapping_add(1);
        self.entries.clear();
        self.image_loads.clear();
        self.changed.clear();
        self.prepared = None;
    }

    /// Whether any of `ids` still needs a fetch. Missing entries count as deferred.
    pub fn has_deferred(&self, ids: &HashSet<AssetId>) -> bool {
        ids.iter().any(|id| {
            self.entries
                .get(id)
                .is_none_or(|asset| asset.status == AssetStatus::Deferred)
        })
    }

    /// Drops decoded pixels and pending image loads for assets outside `keep`. The entry
    /// and its last measured size stay, so lazy layout keeps stable geometry while the
    /// asset is reloaded when it scrolls back into the prefetch range.
    pub fn evict_outside(&mut self, keep: &HashSet<AssetId>) {
        for (id, asset) in &mut self.entries {
            if keep.contains(id) {
                continue;
            }
            if asset.image.take().is_some()
                || asset.math.take().is_some()
                || asset.status == AssetStatus::Loading
            {
                asset.status = AssetStatus::Deferred;
            }
        }
        self.image_loads.retain(|id, _| keep.contains(id));
    }

    /// Drops image rasters so the next prepare re-fetches them at the new DPR.
    pub fn clear_images(&mut self) {
        self.image_generation = self.image_generation.wrapping_add(1);
        self.entries
            .retain(|_, asset| asset.kind != AssetKind::Image);
        self.image_loads.clear();
        self.prepared = None;
    }

    fn begin_image_load(&mut self, id: AssetId) -> u64 {
        self.next_image_load_id = self.next_image_load_id.wrapping_add(1);
        let load_id = self.next_image_load_id;
        self.image_loads.insert(id, load_id);
        load_id
    }

    fn image_generation(&self) -> u64 {
        self.image_generation
    }

    /// Removes and returns the ids that changed since the previous render.
    pub(crate) fn take_changed(&mut self) -> HashSet<AssetId> {
        std::mem::take(&mut self.changed)
    }

    #[cfg(test)]
    pub(crate) fn insert_test_loading_image(&mut self, id: AssetId) -> u64 {
        let load_id = self.begin_image_load(id);
        self.entries.insert(
            id,
            Asset {
                kind: AssetKind::Image,
                size: (0.0, 0.0),
                baseline: 0.0,
                image: None,
                math: None,
                status: AssetStatus::Loading,
            },
        );
        load_id
    }

    #[cfg(test)]
    pub(crate) fn insert_test_image(&mut self, id: AssetId, size: (f32, f32)) {
        self.entries.insert(
            id,
            Asset {
                kind: AssetKind::Image,
                size,
                baseline: size.1,
                image: None,
                math: None,
                status: AssetStatus::Ready,
            },
        );
    }

    #[cfg(test)]
    pub(crate) fn insert_test_math(
        &mut self,
        tex: &str,
        font_size: f32,
        color: Rgba,
        display: bool,
    ) -> AssetId {
        let id = Self::math_id(tex, font_size, color, display);
        if self.entries.contains_key(&id) {
            return id;
        }
        let style = if display {
            MathStyle::Display
        } else {
            MathStyle::Text
        };
        let layout = math::layout(
            tex,
            font_size as f64,
            Color::new(color.r, color.g, color.b, color.a),
            style,
        )
        .expect("test math layout");
        let size = (layout.width as f32, layout.height as f32);
        let baseline = (layout.height - layout.depth) as f32;
        let fonts =
            ratex_font_loader::load_fonts_for_items_parsed("", &layout.display_list().items)
                .expect("embedded math fonts");
        self.entries.insert(
            id,
            Asset {
                kind: AssetKind::Math,
                size,
                baseline,
                image: None,
                math: Some(Rc::new(layout.into_display(fonts))),
                status: AssetStatus::Ready,
            },
        );
        id
    }

    #[cfg(test)]
    pub(crate) fn insert_test_failed_image(&mut self, id: AssetId) {
        self.entries.insert(
            id,
            Asset {
                kind: AssetKind::Image,
                size: (0.0, 0.0),
                baseline: 0.0,
                image: None,
                math: None,
                status: AssetStatus::Failed,
            },
        );
    }

    /// The requested display size in DIPs; 0 means the SVG's intrinsic size.
    pub(crate) fn image_target(src: &str, width: Option<f32>, height: Option<f32>) -> (f32, f32) {
        match (width, height) {
            (None, None) => Self::image_size_hint(src),
            (width, height) => (width.unwrap_or(0.0), height.unwrap_or(0.0)),
        }
    }

    /// Images are keyed by their requested target too: a later larger use of the same
    /// URL must get a new SVG raster instead of reusing the old low-resolution bitmap.
    pub fn image_id(src: &str, base: &str, target: (f32, f32)) -> AssetId {
        let mut hasher = DefaultHasher::new();
        "image".hash(&mut hasher);
        src.hash(&mut hasher);
        base.hash(&mut hasher);
        target.0.to_bits().hash(&mut hasher);
        target.1.to_bits().hash(&mut hasher);
        hasher.finish()
    }

    #[cfg_attr(not(feature = "mermaid"), allow(dead_code))]
    pub fn mermaid_id(source: &str, dark: bool) -> AssetId {
        hash_parts(&["mermaid", source, if dark { "dark" } else { "light" }])
    }

    pub fn math_id(tex: &str, font_size: f32, color: Rgba, display: bool) -> AssetId {
        let mut hasher = DefaultHasher::new();
        "math".hash(&mut hasher);
        tex.hash(&mut hasher);
        font_size.to_bits().hash(&mut hasher);
        color.r.to_bits().hash(&mut hasher);
        color.g.to_bits().hash(&mut hasher);
        color.b.to_bits().hash(&mut hasher);
        color.a.to_bits().hash(&mut hasher);
        display.hash(&mut hasher);
        hasher.finish()
    }

    fn image_size_hint(src: &str) -> (f32, f32) {
        let (width, height) = extension::get_markdown_image_size(src);
        if width > 0.0 && height > 0.0 {
            (width as f32, height as f32)
        } else {
            (0.0, 0.0)
        }
    }

    fn apply_image(
        &mut self,
        generation: u64,
        load_id: u64,
        id: AssetId,
        hint: (f32, f32),
        result: ImageResult,
    ) -> bool {
        if generation != self.image_generation
            || self.image_loads.get(&id) != Some(&load_id)
            || !self.entries.contains_key(&id)
        {
            return false;
        }
        self.image_loads.remove(&id);
        self.changed.insert(id);
        let Some(asset) = self.entries.get_mut(&id) else {
            return false;
        };
        match result {
            ImageResult::Image {
                source,
                logical_size,
            } => {
                let image = Rc::new(ImageAsset::new(source));
                let (width, height) = image.pixel_size();
                let size = if hint.0 > 0.0 {
                    hint
                } else {
                    logical_size.unwrap_or((width as f32, height as f32))
                };
                asset.size = size;
                asset.baseline = size.1;
                asset.image = Some(image);
                asset.status = AssetStatus::Ready;
            }
            ImageResult::Failed => asset.status = AssetStatus::Failed,
        }
        true
    }

    #[cfg_attr(not(feature = "mermaid"), allow(dead_code))]
    fn apply_mermaid(&mut self, id: AssetId, result: MermaidResult) {
        let Some(asset) = self.entries.get(&id) else {
            return;
        };
        if asset.status != AssetStatus::Loading {
            // The diagram left the prefetch range while it was rasterizing.
            return;
        }
        self.changed.insert(id);
        let Some(asset) = self.entries.get_mut(&id) else {
            return;
        };
        match result {
            MermaidResult::Raster { pixels, size } => {
                asset.size = size;
                asset.baseline = size.1;
                asset.image = Some(Rc::new(ImageAsset::new(Arc::new(StaticImage::new(pixels)))));
                asset.status = AssetStatus::Ready;
            }
            MermaidResult::Failed => asset.status = AssetStatus::Failed,
        }
    }

    fn apply_math(&mut self, id: AssetId, pixels: Option<Pixels>) {
        let Some(asset) = self.entries.get(&id) else {
            return;
        };
        if asset.status != AssetStatus::Loading {
            // The formula left the prefetch range while it was rendering.
            return;
        }
        self.changed.insert(id);
        let Some(asset) = self.entries.get_mut(&id) else {
            return;
        };
        match pixels {
            Some(pixels) => {
                asset.image = Some(Rc::new(ImageAsset::new(Arc::new(StaticImage::new(pixels)))));
                asset.status = AssetStatus::Ready;
            }
            None => asset.status = AssetStatus::Failed,
        }
    }
}

enum Request {
    Image {
        id: AssetId,
        load_id: u64,
        hint: (f32, f32),
        /// Requested display size in DIPs; 0 means the SVG's intrinsic size.
        target: (f32, f32),
        uri: Result<Uri>,
    },
    Math {
        id: AssetId,
        layout: math::MathLayout,
    },
    #[cfg_attr(not(feature = "mermaid"), allow(dead_code))]
    Mermaid {
        id: AssetId,
        source: String,
        dark: bool,
    },
}

/// Mutable state shared by the recursive document walk. Per-block values such as the
/// heading size or quote colour stay separate arguments.
struct CollectContext<'a> {
    store: &'a mut AssetStore,
    referenced: &'a mut HashSet<AssetId>,
    requests: &'a mut Vec<Request>,
    palette: &'a Palette,
    base_url: &'a str,
    /// False for a document-wide scan that only records the asset set. Assets outside
    /// the viewport become `Deferred` placeholders and are loaded when they scroll in.
    load: bool,
}

/// Collects assets for the document and starts the missing loads. `reuse_prefix` is the
/// number of leading blocks whose assets are already in the previous plan; a streaming
/// append passes that boundary so a multi-megabyte document is not rescanned per chunk.
/// `defer_assets` records the full set but leaves pixels and loads to the viewport
/// activation pass used by lazy layout.
pub fn prepare(
    state: &Rc<ViewState>,
    document: &Document,
    palette: &Rc<Palette>,
    reuse_prefix: Option<usize>,
    defer_assets: bool,
) -> Rc<HashSet<AssetId>> {
    let base_url = state.base_url();
    let document_revision = state.document_revision();
    let image_generation = state.assets.borrow().image_generation();
    // Images and formulas completing re-render the view without changing the document,
    // palette, base URL or DPR. Reuse the referenced set from the last full scan then;
    // the per-asset `changed` set still drives the lazy slot invalidation.
    let cached = {
        let store = state.assets.borrow();
        store
            .prepared
            .as_ref()
            .filter(|plan| {
                plan.document_revision == document_revision
                    && plan.image_generation == image_generation
                    && plan.palette.as_ref() == palette.as_ref()
                    && plan.base_url.as_ref() == base_url.as_ref()
                    && plan.deferred == defer_assets
            })
            .map(|plan| Rc::clone(&plan.referenced))
    };
    if let Some(referenced) = cached {
        return referenced;
    }

    let mut requests = Vec::new();
    let referenced: Rc<HashSet<AssetId>>;
    {
        let mut store = state.assets.borrow_mut();
        let prefix = reuse_prefix
            .filter(|prefix| *prefix > 0)
            .map(|prefix| prefix.min(document.blocks.len()));
        let mut current = HashSet::new();
        let mut block_assets = BTreeMap::new();
        let mut start = 0;
        if let Some(prefix) = prefix
            && let Some(plan) = store.prepared.as_ref().filter(|plan| {
                plan.image_generation == image_generation
                    && plan.palette.as_ref() == palette.as_ref()
                    && plan.base_url.as_ref() == base_url.as_ref()
                    && plan.deferred == defer_assets
            })
        {
            // The unchanged prefix still references the same ids. Take those ids from the
            // per-block plan instead of cloning the previous document's full set: the old
            // tail may reference assets that this revision no longer uses.
            for (index, ids) in plan.block_assets.range(..prefix) {
                current.extend(ids.iter().copied());
                block_assets.insert(*index, ids.clone());
            }
            start = prefix;
        }
        for (offset, block) in document.blocks[start..].iter().enumerate() {
            let index = start + offset;
            let mut ids = HashSet::new();
            {
                let mut context = CollectContext {
                    store: &mut store,
                    referenced: &mut ids,
                    requests: &mut requests,
                    palette: palette.as_ref(),
                    base_url: base_url.as_ref(),
                    load: !defer_assets,
                };
                collect_blocks(
                    std::slice::from_ref(block),
                    &mut context,
                    palette.base_size,
                    palette.text,
                );
            }
            if !ids.is_empty() {
                current.extend(ids.iter().copied());
                block_assets.insert(index, ids.into_iter().collect());
            }
        }
        // `current` covers every top-level block, whether scanned now or reused from the
        // stable prefix, so stale tail assets can be pruned on incremental updates too.
        store.entries.retain(|id, _| current.contains(id));
        store.image_loads.retain(|id, _| current.contains(id));
        referenced = Rc::new(current);
        store.prepared = Some(PreparedAssets {
            document_revision,
            image_generation,
            palette: Rc::clone(palette),
            base_url,
            deferred: defer_assets,
            referenced: Rc::clone(&referenced),
            block_assets,
        });
    }
    start_requests(state, image_generation, requests);
    referenced
}

/// Starts the loads collected for visible blocks. Called after lazy layout, so images in
/// newly visible blocks are not fetched for every block in a megabyte-scale document.
pub fn activate_blocks(
    state: &Rc<ViewState>,
    document: &Document,
    palette: &Palette,
    blocks: &[usize],
) -> HashSet<AssetId> {
    let base_url = state.base_url();
    let image_generation = state.assets.borrow().image_generation();
    let mut requests = Vec::new();
    let mut referenced = HashSet::new();
    {
        let mut store = state.assets.borrow_mut();
        for &index in blocks {
            let Some(block) = document.blocks.get(index) else {
                continue;
            };
            let mut context = CollectContext {
                store: &mut store,
                referenced: &mut referenced,
                requests: &mut requests,
                palette,
                base_url: base_url.as_ref(),
                load: true,
            };
            collect_blocks(
                std::slice::from_ref(block),
                &mut context,
                palette.base_size,
                palette.text,
            );
        }
    }
    start_requests(state, image_generation, requests);
    referenced
}

fn start_requests(state: &Rc<ViewState>, image_generation: u64, requests: Vec<Request>) {
    for request in requests {
        match request {
            Request::Image {
                id,
                load_id,
                hint,
                target,
                uri,
            } => spawn_image(state, image_generation, load_id, id, hint, target, uri),
            Request::Math { id, layout } => spawn_math(state, id, layout),
            Request::Mermaid { id, source, dark } => {
                #[cfg(feature = "mermaid")]
                spawn_mermaid(state, id, source, dark);
                #[cfg(not(feature = "mermaid"))]
                {
                    let _ = (id, source, dark);
                }
            }
        }
    }
}

fn collect_blocks(
    blocks: &[Block],
    ctx: &mut CollectContext<'_>,
    math_size: f32,
    math_color: Rgba,
) {
    for block in blocks {
        match block {
            Block::Paragraph { content, .. } => {
                collect_inlines(content, ctx, math_size, math_color);
            }
            Block::Heading { level, content, .. } => {
                let index = (*level as usize).clamp(1, 6) - 1;
                let size = ctx.palette.heading_sizes[index];
                let color = ctx.palette.heading_colors[index];
                collect_inlines(content, ctx, size, color);
            }
            Block::Quote { blocks, .. } => {
                let color = ctx.palette.quote_text;
                collect_blocks(blocks, ctx, math_size, color);
            }
            Block::List { items, .. } => {
                for item in items {
                    collect_blocks(&item.blocks, ctx, math_size, math_color);
                }
            }
            Block::Table { rows, .. } => {
                for row in rows {
                    for cell in row {
                        collect_inlines(cell, ctx, math_size, math_color);
                    }
                }
            }
            Block::Code { language, text } => {
                let _ = (language, text);
                #[cfg(feature = "mermaid")]
                if crate::mermaid::is_fence_language(language)
                    && crate::mermaid::is_supported_diagram(text)
                {
                    let dark = ctx.palette.dark;
                    let id = AssetStore::mermaid_id(text, dark);
                    ctx.referenced.insert(id);
                    if !ctx.load {
                        ctx.store.entries.entry(id).or_insert_with(|| Asset {
                            kind: AssetKind::Mermaid,
                            size: (600.0, 300.0),
                            baseline: 300.0,
                            image: None,
                            math: None,
                            status: AssetStatus::Deferred,
                        });
                        continue;
                    }
                    match ctx.store.entries.get(&id).map(|asset| asset.status) {
                        Some(AssetStatus::Ready | AssetStatus::Loading | AssetStatus::Failed) => {
                            continue;
                        }
                        Some(AssetStatus::Deferred) | None => {}
                    }
                    match ctx.store.entries.entry(id) {
                        std::collections::hash_map::Entry::Occupied(mut entry) => {
                            entry.get_mut().status = AssetStatus::Loading;
                        }
                        std::collections::hash_map::Entry::Vacant(entry) => {
                            entry.insert(Asset {
                                kind: AssetKind::Mermaid,
                                size: (600.0, 300.0),
                                baseline: 300.0,
                                image: None,
                                math: None,
                                status: AssetStatus::Loading,
                            });
                        }
                    }
                    ctx.requests.push(Request::Mermaid {
                        id,
                        source: text.clone(),
                        dark,
                    });
                }
            }
            Block::Rule | Block::Anchor { .. } => {}
        }
    }
}

fn collect_inlines(
    inlines: &[Inline],
    ctx: &mut CollectContext<'_>,
    math_size: f32,
    math_color: Rgba,
) {
    for inline in inlines {
        match inline {
            Inline::Strong(content)
            | Inline::Emphasis(content)
            | Inline::Strike(content)
            | Inline::Superscript(content)
            | Inline::Subscript(content)
            | Inline::Mark(content) => {
                collect_inlines(content, ctx, math_size, math_color);
            }
            Inline::Link { content, .. } => {
                let color = ctx.palette.link;
                collect_inlines(content, ctx, math_size, color);
            }
            Inline::Image {
                url, width, height, ..
            } => {
                // remend's incomplete-image marker is a streaming sentinel, not a
                // fetchable URL. The layout renders its alt text until the real source
                // arrives.
                if remend_utf16::is_incomplete_image_placeholder(url) {
                    continue;
                }
                let hint = AssetStore::image_size_hint(url);
                let target = AssetStore::image_target(url, *width, *height);
                let id = AssetStore::image_id(url, ctx.base_url, target);
                ctx.referenced.insert(id);
                if !ctx.load {
                    ctx.store.entries.entry(id).or_insert_with(|| Asset {
                        kind: AssetKind::Image,
                        size: (0.0, 0.0),
                        baseline: 0.0,
                        image: None,
                        math: None,
                        status: AssetStatus::Deferred,
                    });
                    continue;
                }
                match ctx.store.entries.get(&id).map(|asset| asset.status) {
                    Some(AssetStatus::Ready | AssetStatus::Loading | AssetStatus::Failed) => {
                        continue;
                    }
                    Some(AssetStatus::Deferred) | None => {}
                }
                let load_id = ctx.store.begin_image_load(id);
                match ctx.store.entries.entry(id) {
                    std::collections::hash_map::Entry::Occupied(mut entry) => {
                        let asset = entry.get_mut();
                        asset.status = AssetStatus::Loading;
                    }
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert(Asset {
                            kind: AssetKind::Image,
                            // Loading images reserve no space; they appear at their real
                            // size when the decode completes.
                            size: (0.0, 0.0),
                            baseline: 0.0,
                            image: None,
                            math: None,
                            status: AssetStatus::Loading,
                        });
                    }
                }
                ctx.requests.push(Request::Image {
                    id,
                    load_id,
                    hint,
                    target,
                    uri: extension::get_image_uri(url, ctx.base_url),
                });
            }
            Inline::Math { tex, display } => {
                let font_size = math::font_size(math_size, *display);
                let id = AssetStore::math_id(tex, font_size, math_color, *display);
                ctx.referenced.insert(id);
                if !ctx.load {
                    ctx.store.entries.entry(id).or_insert_with(|| Asset {
                        kind: AssetKind::Math,
                        size: (0.0, 0.0),
                        baseline: 0.0,
                        image: None,
                        math: None,
                        status: AssetStatus::Deferred,
                    });
                    continue;
                }
                if ctx
                    .store
                    .entries
                    .get(&id)
                    .is_some_and(|asset| asset.status != AssetStatus::Deferred)
                {
                    continue;
                }
                let color = Color::new(math_color.r, math_color.g, math_color.b, math_color.a);
                let style = if *display {
                    MathStyle::Display
                } else {
                    MathStyle::Text
                };
                match math::layout(tex, font_size as f64, color, style) {
                    Ok(layout) => {
                        let size = (layout.width as f32, layout.height as f32);
                        let baseline = (layout.height - layout.depth) as f32;
                        match ratex_font_loader::load_fonts_for_items_parsed(
                            "",
                            &layout.display_list().items,
                        ) {
                            Ok(fonts) => {
                                let display = Rc::new(layout.into_display(fonts));
                                match ctx.store.entries.entry(id) {
                                    std::collections::hash_map::Entry::Occupied(mut entry) => {
                                        let asset = entry.get_mut();
                                        asset.size = size;
                                        asset.baseline = baseline;
                                        asset.math = Some(display);
                                        asset.status = AssetStatus::Ready;
                                    }
                                    std::collections::hash_map::Entry::Vacant(entry) => {
                                        entry.insert(Asset {
                                            kind: AssetKind::Math,
                                            size,
                                            baseline,
                                            image: None,
                                            math: Some(display),
                                            status: AssetStatus::Ready,
                                        });
                                    }
                                }
                            }
                            Err(_) => {
                                match ctx.store.entries.entry(id) {
                                    std::collections::hash_map::Entry::Occupied(mut entry) => {
                                        let asset = entry.get_mut();
                                        asset.size = size;
                                        asset.baseline = baseline;
                                        asset.math = None;
                                        asset.status = AssetStatus::Loading;
                                    }
                                    std::collections::hash_map::Entry::Vacant(entry) => {
                                        entry.insert(Asset {
                                            kind: AssetKind::Math,
                                            size,
                                            baseline,
                                            image: None,
                                            math: None,
                                            status: AssetStatus::Loading,
                                        });
                                    }
                                }
                                ctx.requests.push(Request::Math { id, layout });
                            }
                        }
                    }
                    Err(_) => {
                        ctx.store
                            .entries
                            .entry(id)
                            .and_modify(|asset| {
                                asset.size = (0.0, 0.0);
                                asset.baseline = 0.0;
                                asset.status = AssetStatus::Failed;
                            })
                            .or_insert(Asset {
                                kind: AssetKind::Math,
                                size: (0.0, 0.0),
                                baseline: 0.0,
                                image: None,
                                math: None,
                                status: AssetStatus::Failed,
                            });
                    }
                }
            }
            Inline::Text(_) | Inline::SoftBreak | Inline::HardBreak | Inline::Code(_) => {}
        }
    }
}

#[cfg_attr(not(feature = "mermaid"), allow(dead_code))]
fn hash_parts(parts: &[&str]) -> u64 {
    let mut hasher = DefaultHasher::new();
    for part in parts {
        part.hash(&mut hasher);
    }
    hasher.finish()
}

fn weak_state(state: &Rc<ViewState>) -> Option<UiWeak<properties::MARKDOWN_VIEW_MARKER>> {
    Some(UiWeak::new(state.marker().ok()?.downgrade().ok()?))
}

/// Image fetches and decodes run on this many dedicated workers. They must not run on the
/// Windows thread pool: each job adapts an asynchronous provider/download with
/// `block_on`, and blocking pool threads starves the async parser and other controls in
/// the same process.
const IMAGE_WORKERS: usize = 4;

struct ImageJob {
    weak: UiWeak<properties::MARKDOWN_VIEW_MARKER>,
    dispatcher: DispatcherQueue,
    generation: u64,
    load_id: u64,
    id: AssetId,
    hint: (f32, f32),
    target: (f32, f32),
    rasterization_scale: f64,
    use_provider: bool,
    uri: Result<Uri>,
}

#[derive(Default)]
struct ImageQueue {
    jobs: Mutex<VecDeque<ImageJob>>,
    ready: Condvar,
}

static IMAGE_QUEUE: OnceLock<ImageQueue> = OnceLock::new();
static IMAGE_WORKERS_STARTED: OnceLock<()> = OnceLock::new();

fn enqueue_image(job: ImageJob) {
    let queue = IMAGE_QUEUE.get_or_init(ImageQueue::default);
    if let Ok(mut jobs) = queue.jobs.lock() {
        jobs.push_back(job);
        queue.ready.notify_one();
    }
    IMAGE_WORKERS_STARTED.get_or_init(|| {
        for index in 0..IMAGE_WORKERS {
            let _ = std::thread::Builder::new()
                .name(format!("markdown-image-{index}"))
                .spawn(image_worker);
        }
    });
}

fn image_worker() {
    let queue = IMAGE_QUEUE.get_or_init(ImageQueue::default);
    loop {
        let job = {
            let Ok(mut jobs) = queue.jobs.lock() else {
                return;
            };
            while jobs.is_empty() {
                let Ok(next) = queue.ready.wait(jobs) else {
                    return;
                };
                jobs = next;
            }
            let Some(job) = jobs.pop_front() else {
                continue;
            };
            job
        };
        run_image_job(job);
    }
}

/// Asks the UI thread for the app provider's operation for one image. The call itself must
/// stay on the UI thread, but starting it from a worker slot means at most `IMAGE_WORKERS`
/// downloads are in flight instead of one per referenced image.
fn request_provider_operation(
    queue: &IDispatcherQueue,
    weak: &UiWeak<properties::MARKDOWN_VIEW_MARKER>,
    uri: &Uri,
) -> Option<windows_future::IAsyncOperation<IRandomAccessStream>> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let sender = Mutex::new(sender);
    let weak = weak.clone();
    let uri = uri.clone();
    let handler = DispatcherQueueHandler::new(move || {
        let operation = weak.upgrade().and_then(|marker| {
            let state = properties::state_of(&marker);
            let provider = state.image_provider()?;
            provider
                .GetImageAsync(&uri)
                .ok()?
                .cast::<windows_future::IAsyncOperation<IRandomAccessStream>>()
                .ok()
        });
        if let Ok(sender) = sender.lock() {
            let _ = sender.send(operation);
        }
    });
    if queue.TryEnqueue(&handler).is_err() {
        return None;
    }
    receiver.recv_timeout(Duration::from_secs(5)).ok().flatten()
}

fn run_image_job(job: ImageJob) {
    let Ok(queue) = job.dispatcher.cast::<IDispatcherQueue>() else {
        return;
    };
    let provider_operation = if job.use_provider {
        job.uri
            .as_ref()
            .ok()
            .and_then(|uri| request_provider_operation(&queue, &job.weak, uri))
    } else {
        None
    };
    let result = match provider_operation {
        Some(operation) => match futures::executor::block_on(fetch_provider_image(
            operation,
            job.rasterization_scale,
            job.target,
        )) {
            Ok(result) => result,
            Err(_) => match job.uri {
                Ok(uri) => futures::executor::block_on(fetch_image(
                    &uri,
                    job.rasterization_scale,
                    job.target,
                )),
                Err(_) => ImageResult::Failed,
            },
        },
        None => match job.uri {
            Ok(uri) => {
                futures::executor::block_on(fetch_image(&uri, job.rasterization_scale, job.target))
            }
            Err(_) => ImageResult::Failed,
        },
    };
    let result = Mutex::new(Some(result));
    let handler = DispatcherQueueHandler::new(move || {
        let Some(marker) = job.weak.upgrade() else {
            return;
        };
        let state = properties::state_of(&marker);
        if let Some(result) = result.lock().ok().and_then(|mut guard| guard.take())
            && state.assets.borrow_mut().apply_image(
                job.generation,
                job.load_id,
                job.id,
                job.hint,
                result,
            )
        {
            state.invalidate();
        }
    });
    // The queue can only reject this while shutting down. Retry briefly so a transient
    // failure does not leave the asset permanently Loading.
    for attempt in 0..3 {
        if queue.TryEnqueue(&handler).is_ok_and(|queued| queued) {
            return;
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn spawn_image(
    state: &Rc<ViewState>,
    generation: u64,
    load_id: u64,
    id: AssetId,
    hint: (f32, f32),
    target: (f32, f32),
    uri: Result<Uri>,
) {
    let Some(weak) = weak_state(state) else {
        return;
    };
    let Ok(dispatcher) = DispatcherQueue::GetForCurrentThread() else {
        return;
    };
    let rasterization_scale = state.rasterization_scale() as f64;
    // The provider operation is created later, on the UI thread and only when a worker
    // slot is free. Starting every referenced image here would defeat the worker bound.
    let use_provider = uri
        .as_ref()
        .is_ok_and(|uri| !crate::extension::is_file_uri(uri));
    if dispatcher.cast::<IDispatcherQueue>().is_err() {
        return;
    }
    enqueue_image(ImageJob {
        weak,
        dispatcher,
        generation,
        load_id,
        id,
        hint,
        target,
        rasterization_scale,
        use_provider,
        uri,
    });
}

fn spawn_math(state: &Rc<ViewState>, id: AssetId, layout: math::MathLayout) {
    let Some(weak) = weak_state(state) else {
        return;
    };
    let Ok(dispatcher) = DispatcherQueue::GetForCurrentThread() else {
        return;
    };
    let _ = windows_future::IAsyncAction::spawn(move || {
        let pixels = layout
            .render()
            .ok()
            .and_then(|raster| decode_png(&raster.png).ok());
        let Ok(queue) = dispatcher.cast::<IDispatcherQueue>() else {
            return Ok(());
        };
        let pixels = Mutex::new(Some(pixels));
        let handler = DispatcherQueueHandler::new(move || {
            let Some(marker) = weak.upgrade() else {
                return;
            };
            let state = properties::state_of(&marker);
            if let Some(pixels) = pixels.lock().ok().and_then(|mut guard| guard.take()) {
                state.assets.borrow_mut().apply_math(id, pixels);
                state.invalidate();
            }
        });
        let _ = queue.TryEnqueue(&handler);
        Ok(())
    });
}

enum ImageResult {
    Image {
        source: Arc<dyn ImageSource>,
        /// Layout size for a rasterized SVG or a downscaled animation; the pixels may be
        /// supersampled for the DPR.
        logical_size: Option<(f32, f32)>,
    },
    Failed,
}

#[cfg_attr(not(feature = "mermaid"), allow(dead_code))]
enum MermaidResult {
    Raster { pixels: Pixels, size: (f32, f32) },
    Failed,
}

#[cfg(feature = "mermaid")]
fn spawn_mermaid(state: &Rc<ViewState>, id: AssetId, source: String, dark: bool) {
    let Some(weak) = weak_state(state) else {
        return;
    };
    let Ok(dispatcher) = DispatcherQueue::GetForCurrentThread() else {
        return;
    };
    let _ = windows_future::IAsyncAction::spawn(move || {
        let result = crate::mermaid::rasterize(&source, dark, 0.0, 0.0)
            .ok()
            .and_then(|raster| {
                decode_png(&raster.png)
                    .ok()
                    .map(|pixels| MermaidResult::Raster {
                        pixels,
                        size: (raster.width as f32, raster.height as f32),
                    })
            })
            .unwrap_or(MermaidResult::Failed);
        let Ok(queue) = dispatcher.cast::<IDispatcherQueue>() else {
            return Ok(());
        };
        let result = Mutex::new(Some(result));
        let handler = DispatcherQueueHandler::new(move || {
            let Some(marker) = weak.upgrade() else {
                return;
            };
            let state = properties::state_of(&marker);
            if let Some(result) = result.lock().ok().and_then(|mut guard| guard.take()) {
                state.assets.borrow_mut().apply_mermaid(id, result);
                state.invalidate();
            }
        });
        let _ = queue.TryEnqueue(&handler);
        Ok(())
    });
}

static HTTP_CLIENT: OnceLock<HttpClient> = OnceLock::new();

fn http_client() -> Result<&'static HttpClient> {
    if let Some(client) = HTTP_CLIENT.get() {
        return Ok(client);
    }
    let client = HttpClient::new()?;
    Ok(HTTP_CLIENT.get_or_init(|| client))
}

const MAX_PROVIDER_BYTES: u64 = 256 * 1024 * 1024;

async fn read_provider_bytes(stream: &IRandomAccessStream) -> Result<Vec<u8>> {
    let size = stream.Size()?;
    if size == 0 || size > MAX_PROVIDER_BYTES {
        return Err(Error::empty());
    }
    let input = stream.GetInputStreamAt(0)?;
    let reader = DataReader::CreateDataReader(&input)?;
    let mut bytes = Vec::with_capacity(size as usize);
    while bytes.len() < size as usize {
        let remaining = size as usize - bytes.len();
        let request = remaining.min(16 * 1024 * 1024) as u32;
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
    if bytes.is_empty() {
        Err(Error::empty())
    } else {
        Ok(bytes)
    }
}

async fn fetch_provider_image(
    operation: windows_future::IAsyncOperation<IRandomAccessStream>,
    rasterization_scale: f64,
    target: (f32, f32),
) -> Result<ImageResult> {
    let stream = operation.await?;
    let bytes = read_provider_bytes(&stream).await?;
    let (source, logical_size) = if crate::image_loader::is_svg(&bytes) {
        decode_svg_display(&bytes, rasterization_scale, target)?
    } else {
        decode_raster(&bytes, raster_target(target, rasterization_scale))?
    };
    Ok(ImageResult::Image {
        source,
        logical_size,
    })
}

/// Rasterizes an SVG at the display's pixel density. Providers and HTTP responses can both
/// deliver SVG bytes with no usable content type, so the callers sniff the bytes first.
fn decode_svg_display(bytes: &[u8], rasterization_scale: f64, target: (f32, f32)) -> DecodeResult {
    // SVGs are rasterized at twice the display size and downsampled. The extra samples
    // keep small badge text and thin strokes crisp.
    const SVG_SUPERSAMPLE: f64 = 2.0;
    let scale = if rasterization_scale.is_finite() && rasterization_scale > 0.0 {
        rasterization_scale * SVG_SUPERSAMPLE
    } else {
        SVG_SUPERSAMPLE
    };
    let raster = crate::image_loader::rasterize_svg_for_display(
        bytes,
        2048.0,
        2048.0,
        scale,
        target.0 as f64,
        target.1 as f64,
    )
    .map_err(|_| Error::empty())?;
    let pixels = decode_png(&raster.png)?;
    Ok((
        Arc::new(StaticImage::new(pixels)),
        Some((
            raster.intrinsic_width as f32,
            raster.intrinsic_height as f32,
        )),
    ))
}

async fn fetch_image(uri: &Uri, rasterization_scale: f64, target: (f32, f32)) -> ImageResult {
    fetch_image_inner(uri, rasterization_scale, target)
        .await
        .map(|(source, logical_size)| ImageResult::Image {
            source,
            logical_size,
        })
        .unwrap_or(ImageResult::Failed)
}

async fn fetch_image_inner(
    uri: &Uri,
    rasterization_scale: f64,
    target: (f32, f32),
) -> DecodeResult {
    if let Some(path) = crate::extension::uri_file_path(uri) {
        let bytes = std::fs::read(path).map_err(|_| Error::empty())?;
        return if crate::image_loader::is_svg(&bytes) {
            decode_svg_display(&bytes, rasterization_scale, target)
        } else {
            decode_raster(&bytes, raster_target(target, rasterization_scale))
        };
    }
    let client = http_client()?;
    let response = client.GetAsync(uri)?.await?;
    if !response.IsSuccessStatusCode()? {
        return Err(Error::empty());
    }
    let content = response.Content()?;
    let headers = content.Headers()?;
    let media_type: IHttpMediaTypeHeaderValue = headers.ContentType()?.cast()?;
    let content_type = media_type.MediaType()?;
    if content_type.eq_ignore_ascii_case("image/svg+xml") {
        let svg = content.ReadAsStringAsync()?.await?;
        return decode_svg_display(
            svg.to_string_lossy().as_bytes(),
            rasterization_scale,
            target,
        );
    }
    let buffer = content.ReadAsBufferAsync()?.await?;
    let bytes = read_buffer(&buffer)?;
    if crate::image_loader::is_svg(&bytes) {
        return decode_svg_display(&bytes, rasterization_scale, target);
    }
    decode_raster(&bytes, raster_target(target, rasterization_scale))
}

fn decode_raster(bytes: &[u8], target: (f32, f32)) -> DecodeResult {
    match image::guess_format(bytes) {
        Ok(image::ImageFormat::Png) => decode_png_raster(bytes, target),
        Ok(image::ImageFormat::Gif) => decode_gif(bytes, target),
        Ok(image::ImageFormat::WebP) => decode_webp(bytes, target),
        _ => decode_static_raster(bytes),
    }
}

/// A raster bitmap is uploaded in device pixels, so an explicit `=WxH` display target
/// (a DIP size) must be multiplied by the display density before an animated image is
/// decoded. Static images keep their natural resolution, and SVG already applies the
/// density itself. The longest side is capped like a decoded bitmap so a large target
/// cannot multiply animation memory by the DPR.
fn raster_target(target: (f32, f32), rasterization_scale: f64) -> (f32, f32) {
    if target.0 <= 0.0 && target.1 <= 0.0 {
        return target;
    }
    let scale = if rasterization_scale.is_finite() && rasterization_scale > 0.0 {
        rasterization_scale
    } else {
        1.0
    };
    let width = f64::from(target.0.max(0.0)) * scale;
    let height = f64::from(target.1.max(0.0)) * scale;
    let longest = width.max(height);
    let cap = f64::from(MAX_RASTER_SIDE);
    let factor = if longest > cap { cap / longest } else { 1.0 };
    ((width * factor) as f32, (height * factor) as f32)
}

struct ApngInfo {
    width: u32,
    height: u32,
    frames: usize,
    loop_count: AnimationLoop,
}

fn apng_info(bytes: &[u8]) -> Option<ApngInfo> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let reader = decoder.read_info().ok()?;
    let info = reader.info();
    let animation = info.animation_control.as_ref()?;
    let loop_count = if animation.num_plays == 0 {
        AnimationLoop::Infinite
    } else {
        AnimationLoop::Finite(animation.num_plays)
    };
    (animation.num_frames > 1).then_some(ApngInfo {
        width: info.width,
        height: info.height,
        frames: animation.num_frames as usize,
        loop_count,
    })
}

struct LazyApngState {
    reader: Option<png::Reader<Cursor<Arc<[u8]>>>>,
    canvas: Vec<u8>,
    next: usize,
    delays: Vec<Duration>,
    cached: Option<(usize, Arc<Pixels>)>,
    pending_dispose: Option<(png::DisposeOp, u32, u32, u32, u32)>,
    previous_canvas: Option<Vec<u8>>,
}

struct LazyApngSource {
    bytes: Arc<[u8]>,
    source_width: u32,
    source_height: u32,
    width: u32,
    height: u32,
    loop_count: AnimationLoop,
    target: (f32, f32),
    state: Mutex<LazyApngState>,
}

impl LazyApngSource {
    fn new(bytes: &[u8], info: ApngInfo, target: (f32, f32)) -> Self {
        let (width, height) = scaled_size(info.width, info.height, target);
        Self {
            bytes: Arc::from(bytes),
            source_width: info.width,
            source_height: info.height,
            width,
            height,
            loop_count: info.loop_count,
            target,
            state: Mutex::new(LazyApngState {
                reader: None,
                canvas: vec![0; info.width as usize * info.height as usize * 4],
                next: 0,
                delays: vec![Duration::from_millis(100); info.frames],
                cached: None,
                pending_dispose: None,
                previous_canvas: None,
            }),
        }
    }

    fn reset(&self, state: &mut LazyApngState) -> Option<()> {
        let mut decoder = png::Decoder::new(Cursor::new(Arc::clone(&self.bytes)));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        state.reader = Some(decoder.read_info().ok()?);
        state.canvas.clear();
        state.canvas.resize(
            self.source_width as usize * self.source_height as usize * 4,
            0,
        );
        state.next = 0;
        state.cached = None;
        state.pending_dispose = None;
        state.previous_canvas = None;
        Some(())
    }

    fn apply_dispose(
        &self,
        state: &mut LazyApngState,
        dispose: (png::DisposeOp, u32, u32, u32, u32),
    ) {
        let (method, x_offset, y_offset, width, height) = dispose;
        match method {
            png::DisposeOp::Background => {
                let stride = self.source_width as usize * 4;
                for y in y_offset as usize
                    ..(y_offset as usize + height as usize).min(self.source_height as usize)
                {
                    for x in x_offset as usize
                        ..(x_offset as usize + width as usize).min(self.source_width as usize)
                    {
                        let at = y * stride + x * 4;
                        state.canvas[at..at + 4].fill(0);
                    }
                }
            }
            png::DisposeOp::Previous => {
                if let Some(previous) = state.previous_canvas.take() {
                    state.canvas = previous;
                }
            }
            png::DisposeOp::None => {}
        }
    }

    fn blend_frame(
        &self,
        canvas: &mut [u8],
        frame: &png::FrameControl,
        output: &png::OutputInfo,
        buffer: &[u8],
    ) {
        let source_width = self.source_width as usize;
        let samples = match output.color_type {
            png::ColorType::Grayscale => 1,
            png::ColorType::GrayscaleAlpha => 2,
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
            png::ColorType::Indexed => return,
        };
        for y in 0..output.height as usize {
            let row = &buffer[y * output.line_size..];
            let canvas_y = frame.y_offset as usize + y;
            if canvas_y >= self.source_height as usize {
                break;
            }
            for x in 0..output.width as usize {
                let source = &row[x * samples..x * samples + samples];
                let (r, g, b, a) = match output.color_type {
                    png::ColorType::Grayscale => (source[0], source[0], source[0], 255),
                    png::ColorType::GrayscaleAlpha => (source[0], source[0], source[0], source[1]),
                    png::ColorType::Rgb => (source[0], source[1], source[2], 255),
                    png::ColorType::Rgba => (source[0], source[1], source[2], source[3]),
                    png::ColorType::Indexed => unreachable!(),
                };
                let canvas_x = frame.x_offset as usize + x;
                if canvas_x >= source_width {
                    break;
                }
                let at = (canvas_y * source_width + canvas_x) * 4;
                if a == 0 {
                    continue;
                }
                if frame.blend_op == png::BlendOp::Source || a == 255 {
                    canvas[at..at + 4].copy_from_slice(&[r, g, b, a]);
                } else {
                    let da = u32::from(canvas[at + 3]);
                    let sa = u32::from(a);
                    let Some(out_a) = std::num::NonZeroU32::new(sa + (da * (255 - sa)) / 255)
                    else {
                        canvas[at..at + 4].fill(0);
                        continue;
                    };
                    for channel in 0..3 {
                        let src = u32::from([r, g, b][channel]);
                        let dst = u32::from(canvas[at + channel]);
                        canvas[at + channel] =
                            ((src * sa + dst * da * (255 - sa) / 255) / out_a) as u8;
                    }
                    canvas[at + 3] = out_a.get() as u8;
                }
            }
        }
    }
}

impl ImageSource for LazyApngSource {
    fn pixel_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn frame_count(&self) -> usize {
        self.state
            .lock()
            .map(|state| state.delays.len())
            .unwrap_or(0)
    }

    fn frame(&self, index: usize) -> Option<Arc<Pixels>> {
        let mut state = self.state.lock().ok()?;
        if index >= state.delays.len() {
            return None;
        }
        if let Some((cached_index, pixels)) = &state.cached
            && *cached_index == index
        {
            return Some(Arc::clone(pixels));
        }
        if state.reader.is_none()
            || state.next > index
            || state
                .cached
                .as_ref()
                .is_some_and(|(cached, _)| *cached > index)
        {
            self.reset(&mut state)?;
        }
        while state.next <= index {
            let first_frame = state.next == 0;
            let (frame, output, buffer) = {
                let reader = state.reader.as_mut()?;
                // The first fCTL is already current after read_info; subsequent frames
                // need next_frame_info to advance to their fCTL.
                let frame = if first_frame {
                    *reader.info().frame_control.as_ref()?
                } else {
                    *reader.next_frame_info().ok()?
                };
                let mut buffer = vec![0; reader.output_buffer_size()?];
                let output = reader.next_frame(&mut buffer).ok()?;
                (frame, output, buffer)
            };
            if let Some(dispose) = state.pending_dispose.take() {
                self.apply_dispose(&mut state, dispose);
            }
            if frame.dispose_op == png::DisposeOp::Previous {
                state.previous_canvas = Some(state.canvas.clone());
            } else {
                state.previous_canvas = None;
            }
            self.blend_frame(&mut state.canvas, &frame, &output, &buffer);
            let delay = if frame.delay_den == 0 {
                Duration::from_millis(100)
            } else {
                Duration::from_secs_f64(f64::from(frame.delay_num) / f64::from(frame.delay_den))
            };
            let at = state.next;
            if at < state.delays.len() {
                state.delays[at] = delay;
            }
            state.pending_dispose = Some((
                frame.dispose_op,
                frame.x_offset,
                frame.y_offset,
                frame.width,
                frame.height,
            ));
            state.next += 1;
            if at == index {
                let image = image::RgbaImage::from_raw(
                    self.source_width,
                    self.source_height,
                    state.canvas.clone(),
                )?;
                let pixels = Arc::new(scale_pixels_to_target(pixels_from_rgba(image), self.target));
                state.cached = Some((index, Arc::clone(&pixels)));
                return Some(pixels);
            }
        }
        None
    }

    fn delay(&self, index: usize) -> Duration {
        // APNG only reports a frame delay once the frame has been decoded.
        // Decoding here keeps the first play-through in step; the pixels stay
        // cached for the paint that follows.
        let _ = self.frame(index);
        self.state
            .lock()
            .ok()
            .and_then(|state| state.delays.get(index).copied())
            .unwrap_or(Duration::ZERO)
    }

    fn loop_count(&self) -> AnimationLoop {
        self.loop_count
    }
}

fn decode_png_raster(bytes: &[u8], target: (f32, f32)) -> DecodeResult {
    use image::AnimationDecoder;

    let Ok(decoder) = image::codecs::png::PngDecoder::new(Cursor::new(bytes)) else {
        return decode_static_raster(bytes);
    };
    let Ok(is_apng) = decoder.is_apng() else {
        return decode_static_raster(bytes);
    };
    if !is_apng {
        return decode_static_raster(bytes);
    }
    if let Some(info) = apng_info(bytes) {
        let (width, height) = scaled_size(info.width, info.height, target);
        let estimated = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4)
            .saturating_mul(info.frames);
        if estimated > MAX_ANIMATION_BYTES {
            let (logical_width, logical_height) = (info.width as f32, info.height as f32);
            return Ok((
                Arc::new(PrefetchedSource::new(
                    Arc::new(LazyApngSource::new(
                        bytes,
                        ApngInfo {
                            width: info.width,
                            height: info.height,
                            frames: info.frames,
                            loop_count: info.loop_count,
                        },
                        target,
                    )),
                    None,
                )),
                ((width, height) != (info.width, info.height))
                    .then_some((logical_width, logical_height)),
            ));
        }
    }
    let animated = (move || {
        let decoder = decoder.apng().map_err(|_| Error::empty())?;
        let loop_count = apng_loop_count(decoder.loop_count());
        decode_frames(decoder.into_frames(), loop_count, target)
    })();
    // A 16-bit APNG is not supported by image's animation adapter; keep its first frame
    // rather than failing the whole image.
    animated.or_else(|_| decode_static_raster(bytes))
}

fn apng_loop_count(loop_count: image::metadata::LoopCount) -> AnimationLoop {
    match loop_count {
        image::metadata::LoopCount::Infinite => AnimationLoop::Infinite,
        // APNG num_plays is an absolute play count, unlike GIF/WebP's extra-loop count.
        image::metadata::LoopCount::Finite(count) => AnimationLoop::Finite(count.get()),
    }
}

fn decode_static_raster(bytes: &[u8]) -> DecodeResult {
    let image = image::load_from_memory(bytes).map_err(|_| Error::empty())?;
    let original = (image.width() as f32, image.height() as f32);
    let pixels = pixels_from_image(image);
    let logical = (pixels.width as f32 != original.0 || pixels.height as f32 != original.1)
        .then_some(original);
    Ok((Arc::new(StaticImage::new(pixels)), logical))
}

/// Total decoded frame memory allowed for one image. A 4096x4096 frame is already 64 MiB,
/// so an unbounded frame list from an untrusted GIF can exhaust memory quickly. When the
/// budget is exceeded the first frame is kept as a static image.
const MAX_ANIMATION_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone)]
struct GifInfo {
    width: u32,
    height: u32,
    delays: Vec<Duration>,
    loop_count: AnimationLoop,
}

fn gif_info(bytes: &[u8]) -> Option<GifInfo> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::Indexed);
    let mut decoder = options.read_info(Cursor::new(bytes)).ok()?;
    let width = u32::from(decoder.width());
    let height = u32::from(decoder.height());
    let loop_count = match decoder.repeat() {
        gif::Repeat::Infinite => AnimationLoop::Infinite,
        gif::Repeat::Finite(0) => AnimationLoop::Finite(1),
        gif::Repeat::Finite(loops) => AnimationLoop::Finite(u32::from(loops).saturating_add(1)),
    };
    let mut delays = Vec::new();
    while let Ok(Some(frame)) = decoder.read_next_frame() {
        delays.push(Duration::from_millis(u64::from(frame.delay) * 10));
    }
    (!delays.is_empty()).then_some(GifInfo {
        width,
        height,
        delays,
        loop_count,
    })
}

fn scaled_size(width: u32, height: u32, target: (f32, f32)) -> (u32, u32) {
    if (target.0 <= 0.0 && target.1 <= 0.0) || width == 0 || height == 0 {
        return (width, height);
    }
    let scale = [
        if target.0 > 0.0 {
            target.0 / width as f32
        } else {
            f32::INFINITY
        },
        if target.1 > 0.0 {
            target.1 / height as f32
        } else {
            f32::INFINITY
        },
        1.0,
    ]
    .into_iter()
    .fold(f32::INFINITY, f32::min);
    if !scale.is_finite() || scale >= 0.999 {
        return (width, height);
    }
    (
        ((width as f32 * scale).round().max(1.0)) as u32,
        ((height as f32 * scale).round().max(1.0)) as u32,
    )
}

struct LazyGifState {
    decoder: Option<gif::Decoder<Cursor<Arc<[u8]>>>>,
    canvas: Vec<u8>,
    next: usize,
    cached: Option<(usize, Arc<Pixels>)>,
    pending_dispose: Option<(gif::DisposalMethod, u16, u16, u16, u16)>,
    previous_canvas: Option<Vec<u8>>,
}

/// A GIF that keeps its encoded bytes and decodes one frame at a time. A long screen
/// recording can be 1-2 MB on disk but hundreds of full-canvas RGBA frames in memory.
struct LazyGifSource {
    bytes: Arc<[u8]>,
    source_width: u32,
    source_height: u32,
    width: u32,
    height: u32,
    delays: Vec<Duration>,
    loop_count: AnimationLoop,
    target: (f32, f32),
    state: Mutex<LazyGifState>,
}

impl LazyGifSource {
    fn new(bytes: &[u8], info: GifInfo, target: (f32, f32)) -> Self {
        let (width, height) = scaled_size(info.width, info.height, target);
        let canvas = vec![0; info.width as usize * info.height as usize * 4];
        Self {
            bytes: Arc::from(bytes),
            source_width: info.width,
            source_height: info.height,
            width,
            height,
            delays: info.delays,
            loop_count: info.loop_count,
            target,
            state: Mutex::new(LazyGifState {
                decoder: None,
                canvas,
                next: 0,
                cached: None,
                pending_dispose: None,
                previous_canvas: None,
            }),
        }
    }

    fn reset(&self, state: &mut LazyGifState) -> Option<()> {
        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        state.decoder = Some(
            options
                .read_info(Cursor::new(Arc::clone(&self.bytes)))
                .ok()?,
        );
        state.canvas.clear();
        state.canvas.resize(
            self.source_width as usize * self.source_height as usize * 4,
            0,
        );
        state.next = 0;
        state.cached = None;
        state.pending_dispose = None;
        state.previous_canvas = None;
        Some(())
    }

    fn apply_dispose(
        &self,
        state: &mut LazyGifState,
        dispose: (gif::DisposalMethod, u16, u16, u16, u16),
    ) {
        let (method, left, top, width, height) = dispose;
        match method {
            gif::DisposalMethod::Background => {
                let stride = self.source_width as usize * 4;
                for y in
                    top as usize..(top as usize + height as usize).min(self.source_height as usize)
                {
                    for x in left as usize
                        ..(left as usize + width as usize).min(self.source_width as usize)
                    {
                        let at = y * stride + x * 4;
                        state.canvas[at..at + 4].fill(0);
                    }
                }
            }
            gif::DisposalMethod::Previous => {
                if let Some(previous) = state.previous_canvas.take() {
                    state.canvas = previous;
                }
            }
            gif::DisposalMethod::Any | gif::DisposalMethod::Keep => {}
        }
    }

    fn composite(&self, canvas: &mut [u8], frame: &gif::Frame<'_>) {
        let width = self.source_width as usize;
        let stride = width * 4;
        let frame_width = frame.width as usize;
        let frame_height = frame.height as usize;
        if frame_width == 0 || frame_height == 0 {
            return;
        }
        for y in 0..frame_height {
            let canvas_y = frame.top as usize + y;
            if canvas_y >= self.source_height as usize {
                break;
            }
            let source = &frame.buffer[y * frame_width * 4..(y + 1) * frame_width * 4];
            for x in 0..frame_width {
                let canvas_x = frame.left as usize + x;
                if canvas_x >= width {
                    break;
                }
                let source_pixel = &source[x * 4..x * 4 + 4];
                if source_pixel[3] == 0 {
                    continue;
                }
                let at = canvas_y * stride + canvas_x * 4;
                canvas[at..at + 4].copy_from_slice(source_pixel);
            }
        }
    }
}

impl ImageSource for LazyGifSource {
    fn pixel_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn frame_count(&self) -> usize {
        self.delays.len()
    }

    fn frame(&self, index: usize) -> Option<Arc<Pixels>> {
        if index >= self.delays.len() {
            return None;
        }
        let mut state = self.state.lock().ok()?;
        if let Some((cached_index, pixels)) = &state.cached
            && *cached_index == index
        {
            return Some(Arc::clone(pixels));
        }
        if state.decoder.is_none()
            || state.next > index
            || state
                .cached
                .as_ref()
                .is_some_and(|(cached, _)| *cached > index)
        {
            self.reset(&mut state)?;
        }
        while state.next <= index {
            let frame = {
                let decoder = state.decoder.as_mut()?;
                decoder.read_next_frame().ok()??.clone()
            };
            if let Some(dispose) = state.pending_dispose.take() {
                self.apply_dispose(&mut state, dispose);
            }
            if frame.dispose == gif::DisposalMethod::Previous {
                state.previous_canvas = Some(state.canvas.clone());
            } else {
                state.previous_canvas = None;
            }
            self.composite(&mut state.canvas, &frame);
            state.pending_dispose = Some((
                frame.dispose,
                frame.left,
                frame.top,
                frame.width,
                frame.height,
            ));
            state.next += 1;
            if state.next - 1 == index {
                let image = image::RgbaImage::from_raw(
                    self.source_width,
                    self.source_height,
                    state.canvas.clone(),
                )?;
                let pixels = Arc::new(scale_pixels_to_target(pixels_from_rgba(image), self.target));
                state.cached = Some((index, Arc::clone(&pixels)));
                return Some(pixels);
            }
        }
        None
    }

    fn delay(&self, index: usize) -> Duration {
        self.delays.get(index).copied().unwrap_or(Duration::ZERO)
    }

    fn loop_count(&self) -> AnimationLoop {
        self.loop_count
    }
}

/// Decodes a synchronous lazy source on a dedicated worker thread. `frame()` never
/// decodes on the UI thread: it returns the requested frame when the worker has produced
/// it, otherwise the most recent frame. The compositor animation tick repaints soon
/// after a frame arrives, so a late frame simply appears on the next tick.
struct PrefetchedSource {
    width: u32,
    height: u32,
    frames: usize,
    loop_count: AnimationLoop,
    shared: Arc<PrefetchShared>,
}

struct PrefetchShared {
    state: Mutex<PrefetchState>,
    inner: Arc<dyn ImageSource>,
}

struct PrefetchState {
    requested: usize,
    stopped: bool,
    /// A prefetch job for this source is queued or running.
    in_flight: bool,
    /// The requested frame and one frame ahead, bounded so memory stays at a few frames.
    cache: VecDeque<(usize, Arc<Pixels>)>,
    delays: Vec<Duration>,
}

impl PrefetchedSource {
    fn new(inner: Arc<dyn ImageSource>, delays: Option<Vec<Duration>>) -> Self {
        let (width, height) = inner.pixel_size();
        let frames = inner.frame_count();
        let loop_count = inner.loop_count();
        let mut delays = delays.unwrap_or_else(|| vec![Duration::from_millis(100); frames]);
        delays.resize(frames, Duration::from_millis(100));
        let mut cache = VecDeque::new();
        // The source is constructed on the asset worker; decode frame 0 there so the
        // first paint already has an image.
        if frames > 0
            && let Some(pixels) = inner.frame(0)
        {
            delays[0] = inner.delay(0);
            cache.push_back((0, pixels));
        }
        let shared = Arc::new(PrefetchShared {
            state: Mutex::new(PrefetchState {
                requested: 0,
                stopped: false,
                in_flight: false,
                cache,
                delays,
            }),
            inner,
        });
        Self {
            width,
            height,
            frames,
            loop_count,
            shared,
        }
    }
}

impl Drop for PrefetchedSource {
    fn drop(&mut self) {
        if let Ok(mut state) = self.shared.state.lock() {
            state.stopped = true;
        }
    }
}

impl ImageSource for PrefetchedSource {
    fn pixel_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn frame_count(&self) -> usize {
        self.frames
    }

    fn frame(&self, index: usize) -> Option<Arc<Pixels>> {
        if self.frames == 0 {
            return None;
        }
        let index = index.min(self.frames - 1);
        let (last, schedule) = {
            let mut state = self.shared.state.lock().ok()?;
            if let Some((_, pixels)) = state.cache.iter().find(|(cached, _)| *cached == index) {
                return Some(Arc::clone(pixels));
            }
            if !state.stopped {
                state.requested = index;
            }
            let schedule = !state.stopped;
            (
                state.cache.back().map(|(_, pixels)| Arc::clone(pixels)),
                schedule,
            )
        };
        if schedule {
            schedule_animation_prefetch(&self.shared);
        }
        last
    }

    fn delay(&self, index: usize) -> Duration {
        self.shared
            .state
            .lock()
            .ok()
            .and_then(|state| state.delays.get(index).copied())
            .unwrap_or(Duration::from_millis(100))
    }

    fn loop_count(&self) -> AnimationLoop {
        self.loop_count
    }
}

/// Animation frame decoding runs on a small shared pool. A dedicated thread per animated
/// image multiplied the thread count with the number of GIF/WebP/APNG assets; each job
/// now decodes at most the requested frame and one ahead, then returns.
const ANIMATION_WORKERS: usize = 2;

struct AnimationJob {
    shared: Arc<PrefetchShared>,
}

#[derive(Default)]
struct AnimationQueue {
    jobs: Mutex<VecDeque<AnimationJob>>,
    ready: Condvar,
}

static ANIMATION_QUEUE: OnceLock<AnimationQueue> = OnceLock::new();
static ANIMATION_WORKERS_STARTED: OnceLock<()> = OnceLock::new();

fn schedule_animation_prefetch(shared: &Arc<PrefetchShared>) {
    let queued = {
        let Ok(mut state) = shared.state.lock() else {
            return;
        };
        if state.stopped || state.in_flight {
            return;
        }
        state.in_flight = true;
        true
    };
    if !queued {
        return;
    }
    let queue = ANIMATION_QUEUE.get_or_init(AnimationQueue::default);
    match queue.jobs.lock() {
        Ok(mut jobs) => {
            jobs.push_back(AnimationJob {
                shared: Arc::clone(shared),
            });
            queue.ready.notify_one();
        }
        Err(_) => {
            // A poisoned queue cannot make progress; release the marker so a later frame
            // request can try again.
            if let Ok(mut state) = shared.state.lock() {
                state.in_flight = false;
            }
            return;
        }
    }
    ANIMATION_WORKERS_STARTED.get_or_init(|| {
        for index in 0..ANIMATION_WORKERS {
            let _ = std::thread::Builder::new()
                .name(format!("markdown-animation-{index}"))
                .spawn(animation_worker);
        }
    });
}

fn animation_worker() {
    let queue = ANIMATION_QUEUE.get_or_init(AnimationQueue::default);
    loop {
        let job = {
            let Ok(mut jobs) = queue.jobs.lock() else {
                return;
            };
            while jobs.is_empty() {
                let Ok(next) = queue.ready.wait(jobs) else {
                    return;
                };
                jobs = next;
            }
            let Some(job) = jobs.pop_front() else {
                continue;
            };
            job
        };
        run_animation_job(job);
    }
}

fn run_animation_job(job: AnimationJob) {
    let shared = job.shared;
    let count = shared.inner.frame_count();
    if count == 0 {
        if let Ok(mut state) = shared.state.lock() {
            state.in_flight = false;
        }
        return;
    }
    let target = {
        let Ok(state) = shared.state.lock() else {
            return;
        };
        if state.stopped {
            return;
        }
        state.requested.min(count - 1)
    };
    for index in [target, target + 1] {
        if index >= count {
            break;
        }
        let already_cached = {
            let Ok(state) = shared.state.lock() else {
                return;
            };
            state.cache.iter().any(|(cached, _)| *cached == index)
        };
        if already_cached {
            continue;
        }
        let Some(pixels) = shared.inner.frame(index) else {
            // A failed frame should not spin the worker; the last frame stays visible.
            std::thread::sleep(Duration::from_millis(20));
            break;
        };
        let delay = shared.inner.delay(index);
        let Ok(mut state) = shared.state.lock() else {
            return;
        };
        if state.stopped {
            return;
        }
        if !state.cache.iter().any(|(cached, _)| *cached == index) {
            state.cache.push_back((index, pixels));
            while state.cache.len() > 3 {
                state.cache.pop_front();
            }
        }
        if index < state.delays.len() && !delay.is_zero() {
            state.delays[index] = delay;
        }
    }
    // If playback moved while this job ran, queue the new target. Otherwise release the
    // in-flight marker; a later `frame()` call will queue a fresh job.
    let next = {
        let Ok(mut state) = shared.state.lock() else {
            return;
        };
        state.in_flight = false;
        if state.stopped {
            return;
        }
        let target = state.requested.min(count - 1);
        let cached = |index: usize| state.cache.iter().any(|(cached, _)| *cached == index);
        let next = !cached(target) || (target + 1 < count && !cached(target + 1));
        if next {
            state.in_flight = true;
        }
        next
    };
    if next {
        let queue = ANIMATION_QUEUE.get_or_init(AnimationQueue::default);
        match queue.jobs.lock() {
            Ok(mut jobs) => {
                jobs.push_back(AnimationJob { shared });
                queue.ready.notify_one();
            }
            Err(_) => {
                if let Ok(mut state) = shared.state.lock() {
                    state.in_flight = false;
                }
            }
        }
    }
}

struct WebPInfo {
    width: u32,
    height: u32,
    frames: usize,
    loop_count: AnimationLoop,
}

fn webp_info(bytes: &[u8]) -> Option<WebPInfo> {
    let decoder = image_webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
    if !decoder.is_animated() {
        return None;
    }
    let (width, height) = decoder.dimensions();
    let frames = decoder.num_frames() as usize;
    let loop_count = match decoder.loop_count() {
        image_webp::LoopCount::Forever => AnimationLoop::Infinite,
        image_webp::LoopCount::Times(loops) => {
            AnimationLoop::Finite(u32::from(loops.get()).saturating_add(1))
        }
    };
    (frames > 1).then_some(WebPInfo {
        width,
        height,
        frames,
        loop_count,
    })
}

struct LazyWebPState {
    decoder: Option<image_webp::WebPDecoder<Cursor<Arc<[u8]>>>>,
    next: usize,
    delays: Vec<Duration>,
    cached: Option<(usize, Arc<Pixels>)>,
}

struct LazyWebPSource {
    bytes: Arc<[u8]>,
    width: u32,
    height: u32,
    loop_count: AnimationLoop,
    target: (f32, f32),
    state: Mutex<LazyWebPState>,
}

impl LazyWebPSource {
    fn new(bytes: &[u8], info: WebPInfo, target: (f32, f32)) -> Self {
        let (width, height) = scaled_size(info.width, info.height, target);
        Self {
            bytes: Arc::from(bytes),
            width,
            height,
            loop_count: info.loop_count,
            target,
            state: Mutex::new(LazyWebPState {
                decoder: None,
                next: 0,
                delays: vec![Duration::from_millis(100); info.frames],
                cached: None,
            }),
        }
    }

    fn reset(&self, state: &mut LazyWebPState) -> Option<()> {
        let decoder = image_webp::WebPDecoder::new(Cursor::new(Arc::clone(&self.bytes))).ok()?;
        state.decoder = Some(decoder);
        state.next = 0;
        state.cached = None;
        Some(())
    }
}

impl ImageSource for LazyWebPSource {
    fn pixel_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn frame_count(&self) -> usize {
        self.state
            .lock()
            .map(|state| state.delays.len())
            .unwrap_or(0)
    }

    fn frame(&self, index: usize) -> Option<Arc<Pixels>> {
        let mut state = self.state.lock().ok()?;
        if index >= state.delays.len() {
            return None;
        }
        if let Some((cached_index, pixels)) = &state.cached
            && *cached_index == index
        {
            return Some(Arc::clone(pixels));
        }
        if state.decoder.is_none()
            || state.next > index
            || state
                .cached
                .as_ref()
                .is_some_and(|(cached, _)| *cached > index)
        {
            self.reset(&mut state)?;
        }
        while state.next <= index {
            let (width, height, has_alpha, buffer_size) = {
                let decoder = state.decoder.as_ref()?;
                (
                    decoder.dimensions().0,
                    decoder.dimensions().1,
                    decoder.has_alpha(),
                    decoder.output_buffer_size()?,
                )
            };
            let mut buffer = vec![0; buffer_size];
            let delay = {
                let decoder = state.decoder.as_mut()?;
                decoder.read_frame(&mut buffer).ok()?
            };
            let rgba = if has_alpha {
                image::RgbaImage::from_raw(width, height, buffer)?
            } else {
                let rgb = image::RgbImage::from_raw(width, height, buffer)?;
                image::DynamicImage::ImageRgb8(rgb).into_rgba8()
            };
            let pixels = Arc::new(scale_pixels_to_target(pixels_from_rgba(rgba), self.target));
            let at = state.next;
            state.next += 1;
            if at < state.delays.len() {
                state.delays[at] = Duration::from_millis(u64::from(delay));
            }
            if at == index {
                state.cached = Some((index, Arc::clone(&pixels)));
                return Some(pixels);
            }
        }
        None
    }

    fn delay(&self, index: usize) -> Duration {
        // WebP reports the delay of a frame together with its pixels.
        let _ = self.frame(index);
        self.state
            .lock()
            .ok()
            .and_then(|state| state.delays.get(index).copied())
            .unwrap_or(Duration::ZERO)
    }

    fn loop_count(&self) -> AnimationLoop {
        self.loop_count
    }
}

fn decode_gif(bytes: &[u8], target: (f32, f32)) -> DecodeResult {
    use image::AnimationDecoder;

    let info = gif_info(bytes);
    if let Some(info) = &info {
        let (width, height) = scaled_size(info.width, info.height, target);
        let estimated = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4)
            .saturating_mul(info.delays.len());
        if info.delays.len() > 1 && estimated > MAX_ANIMATION_BYTES {
            let (logical_width, logical_height) = (info.width as f32, info.height as f32);
            return Ok((
                Arc::new(PrefetchedSource::new(
                    Arc::new(LazyGifSource::new(bytes, info.clone(), target)),
                    Some(info.delays.clone()),
                )),
                ((width, height) != (info.width, info.height))
                    .then_some((logical_width, logical_height)),
            ));
        }
    }
    let decoder =
        image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).map_err(|_| Error::empty())?;
    decode_frames(decoder.into_frames(), gif_loop_count(bytes), target)
}

/// GIF's Netscape loop count is the number of *extra* loops: a value of 1 plays the
/// animation twice. A missing extension means play once. `image` maps both a missing
/// extension and a raw zero to `Infinite`, so read the repeat flag from the GIF decoder.
fn gif_loop_count(bytes: &[u8]) -> AnimationLoop {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::Indexed);
    let Ok(decoder) = options.read_info(Cursor::new(bytes)) else {
        return AnimationLoop::Finite(1);
    };
    match decoder.repeat() {
        gif::Repeat::Infinite => AnimationLoop::Infinite,
        gif::Repeat::Finite(0) => AnimationLoop::Finite(1),
        gif::Repeat::Finite(loops) => AnimationLoop::Finite(u32::from(loops).saturating_add(1)),
    }
}

fn decode_webp(bytes: &[u8], target: (f32, f32)) -> DecodeResult {
    use image::AnimationDecoder;

    let info = webp_info(bytes);
    if let Some(info) = &info {
        let (width, height) = scaled_size(info.width, info.height, target);
        let estimated = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4)
            .saturating_mul(info.frames);
        if estimated > MAX_ANIMATION_BYTES {
            let (logical_width, logical_height) = (info.width as f32, info.height as f32);
            return Ok((
                Arc::new(PrefetchedSource::new(
                    Arc::new(LazyWebPSource::new(
                        bytes,
                        WebPInfo {
                            width: info.width,
                            height: info.height,
                            frames: info.frames,
                            loop_count: info.loop_count,
                        },
                        target,
                    )),
                    None,
                )),
                ((width, height) != (info.width, info.height))
                    .then_some((logical_width, logical_height)),
            ));
        }
    }
    let decoder =
        image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).map_err(|_| Error::empty())?;
    if !decoder.has_animation() {
        return decode_static_raster(bytes);
    }
    let loop_count = animation_loop(decoder.loop_count());
    decode_frames(decoder.into_frames(), loop_count, target)
}

fn animation_loop(loop_count: image::metadata::LoopCount) -> AnimationLoop {
    match loop_count {
        image::metadata::LoopCount::Infinite => AnimationLoop::Infinite,
        image::metadata::LoopCount::Finite(count) => {
            // WebP, like GIF, stores the number of extra loops.
            AnimationLoop::Finite(count.get().saturating_add(1))
        }
    }
}

/// Downscales decoded animation frames to the size the document will display. This
/// keeps a screen-recording GIF from multiplying its full-resolution frame count by
/// four bytes per pixel. Static images still keep their natural resolution.
///
/// The lazy sources bypass `pixels_from_rgba`, so this is also where their output is
/// held to [`MAX_RASTER_SIDE`] when the document specifies no target size.
fn scale_pixels_to_target(pixels: Pixels, target: (f32, f32)) -> Pixels {
    if pixels.width == 0 || pixels.height == 0 {
        return pixels;
    }
    let scale = [
        if target.0 > 0.0 {
            target.0 / pixels.width as f32
        } else {
            f32::INFINITY
        },
        if target.1 > 0.0 {
            target.1 / pixels.height as f32
        } else {
            f32::INFINITY
        },
        MAX_RASTER_SIDE as f32 / pixels.width.max(pixels.height) as f32,
        1.0,
    ]
    .into_iter()
    .fold(f32::INFINITY, f32::min);
    if !scale.is_finite() || scale >= 0.999 {
        return pixels;
    }
    let width = ((pixels.width as f32 * scale).round().max(1.0)) as u32;
    let height = ((pixels.height as f32 * scale).round().max(1.0)) as u32;
    let image =
        image::RgbaImage::from_raw(pixels.width, pixels.height, pixels.bgra).expect("valid pixels");
    let resized =
        image::imageops::resize(&image, width, height, image::imageops::FilterType::Triangle);
    Pixels {
        width,
        height,
        bgra: resized.into_raw(),
    }
}

fn decode_frames(
    frames: impl Iterator<Item = image::ImageResult<image::Frame>>,
    loop_count: AnimationLoop,
    target: (f32, f32),
) -> DecodeResult {
    let mut pixels = Vec::new();
    let mut delays = Vec::new();
    let mut logical_size = None;
    let mut total_bytes = 0usize;
    let mut stride = 1usize;
    let mut pending_delay = Duration::ZERO;

    for (index, frame) in frames.enumerate() {
        // Some real-world GIFs end with a truncated final frame. Keep the frames that
        // did decode and animate them instead of failing the whole image.
        let frame = match frame {
            Ok(frame) => frame,
            Err(_) => {
                break;
            }
        };
        let delay = Duration::from(frame.delay()) + pending_delay;
        pending_delay = Duration::ZERO;
        if !index.is_multiple_of(stride) {
            pending_delay = delay;
            continue;
        }
        let buffer = frame.into_buffer();
        let original = (buffer.width() as f32, buffer.height() as f32);
        let frame_pixels = scale_pixels_to_target(pixels_from_rgba(buffer), target);
        if logical_size.is_none()
            && (frame_pixels.width as f32 != original.0 || frame_pixels.height as f32 != original.1)
        {
            logical_size = Some(original);
        }
        total_bytes = total_bytes.saturating_add(frame_pixels.bgra.len());
        pixels.push(Arc::new(frame_pixels));
        delays.push(delay);

        // Long screen recordings can hold hundreds of frames. Halve the retained frame
        // rate and fold each dropped frame's delay into its neighbour instead of
        // degrading the whole animation to its first frame.
        if total_bytes > MAX_ANIMATION_BYTES && pixels.len() > 1 {
            let old_pixels = std::mem::take(&mut pixels);
            let old_delays = std::mem::take(&mut delays);
            let mut pairs = old_pixels.into_iter().zip(old_delays);
            let mut new_pixels = Vec::new();
            let mut new_delays = Vec::new();
            while let Some((pixels, delay)) = pairs.next() {
                let delay = match pairs.next() {
                    Some((_, next_delay)) => delay + next_delay,
                    None => delay,
                };
                new_pixels.push(pixels);
                new_delays.push(delay);
            }
            total_bytes = new_pixels
                .iter()
                .map(|pixels| pixels.bgra.len())
                .sum::<usize>();
            pixels = new_pixels;
            delays = new_delays;
            stride = stride.saturating_mul(2);
        }
    }

    if !pending_delay.is_zero()
        && let Some(last) = delays.last_mut()
    {
        *last += pending_delay;
    }

    if pixels.len() <= 1 {
        let first = pixels.pop().ok_or_else(Error::empty)?;
        return Ok((Arc::new(StaticImage::from_arc(first)), logical_size));
    }
    let animated = AnimatedImage::new(pixels, delays, loop_count).ok_or_else(Error::empty)?;
    Ok((Arc::new(animated), logical_size))
}

fn decode_png(bytes: &[u8]) -> Result<Pixels> {
    let image =
        image::load(Cursor::new(bytes), image::ImageFormat::Png).map_err(|_| Error::empty())?;
    Ok(pixels_from_image(image))
}

/// Raster images are capped on their longest side before upload. This also bounds the
/// work `pixels_from_rgba` does for a hostile or accidental poster-sized image.
const MAX_RASTER_SIDE: u32 = 4096;

fn pixels_from_image(image: image::DynamicImage) -> Pixels {
    pixels_from_rgba(image.into_rgba8())
}

fn pixels_from_rgba(mut rgba: image::RgbaImage) -> Pixels {
    let (width, height) = rgba.dimensions();
    if width > MAX_RASTER_SIDE || height > MAX_RASTER_SIDE {
        let scale = (MAX_RASTER_SIDE as f32 / width.max(height) as f32).min(1.0);
        let new_width = ((width as f32 * scale).round().max(1.0)) as u32;
        let new_height = ((height as f32 * scale).round().max(1.0)) as u32;
        rgba = image::imageops::resize(
            &rgba,
            new_width,
            new_height,
            image::imageops::FilterType::Triangle,
        );
    }
    let (width, height) = rgba.dimensions();
    let mut bgra = Vec::with_capacity(rgba.len());
    for pixel in rgba.pixels() {
        let a = pixel[3] as u32;
        bgra.push(((pixel[2] as u32 * a) / 255) as u8);
        bgra.push(((pixel[1] as u32 * a) / 255) as u8);
        bgra.push(((pixel[0] as u32 * a) / 255) as u8);
        bgra.push(a as u8);
    }
    Pixels {
        width,
        height,
        bgra,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Frame, Rgba, RgbaImage};

    #[test]
    fn math_assets_keep_the_vector_display_list() {
        let state = ViewState::new();
        let document = crate::markdown_view::document::parse("$E=mc^2$");
        let palette = Rc::new(Palette::light());
        prepare(&state, &document, &palette, None, false);

        let id = AssetStore::math_id(
            "E=mc^2",
            math::font_size(palette.base_size, false),
            palette.text,
            false,
        );
        let store = state.assets.borrow();
        let asset = store.entries.get(&id).expect("math asset");
        assert_eq!(asset.status, AssetStatus::Ready);
        assert!(asset.image.is_none());
        assert!(asset.math.is_some());
    }

    #[test]
    fn prepare_reuses_the_referenced_set_until_the_document_changes() {
        let state = ViewState::new();
        let document = crate::markdown_view::document::parse("![a](a.png)");
        let palette = Rc::new(Palette::light());

        let first = prepare(&state, &document, &palette, None, false);
        let second = prepare(&state, &document, &palette, None, false);
        assert!(Rc::ptr_eq(&first, &second));

        state.bump_document_revision();
        let third = prepare(&state, &document, &palette, None, false);
        assert!(!Rc::ptr_eq(&first, &third));
        assert_eq!(first.as_ref(), third.as_ref());
    }

    #[test]
    fn prepare_cache_distinguishes_deferred_and_eager_scans() {
        let state = ViewState::new();
        let document = crate::markdown_view::document::parse("plain text");
        let palette = Rc::new(Palette::light());

        let deferred = prepare(&state, &document, &palette, None, true);
        assert!(state.assets.borrow().prepared.as_ref().unwrap().deferred);
        let eager = prepare(&state, &document, &palette, None, false);
        assert!(!Rc::ptr_eq(&deferred, &eager));
        assert!(!state.assets.borrow().prepared.as_ref().unwrap().deferred);

        let eager_again = prepare(&state, &document, &palette, None, false);
        assert!(Rc::ptr_eq(&eager, &eager_again));
        let deferred_again = prepare(&state, &document, &palette, None, true);
        assert!(!Rc::ptr_eq(&eager, &deferred_again));
        assert!(state.assets.borrow().prepared.as_ref().unwrap().deferred);
    }

    #[test]
    fn prepare_reuses_the_prefix_and_drops_the_old_tail() {
        let state = ViewState::new();
        let first_document = crate::markdown_view::document::parse("![a](a.png)\n\n![b](b.png)");
        let next_document = crate::markdown_view::document::parse("![a](a.png)\n\n![c](c.png)");
        let palette = Rc::new(Palette::light());

        let first = prepare(&state, &first_document, &palette, None, false);
        state.bump_document_revision();
        let next = prepare(&state, &next_document, &palette, Some(1), false);

        let a = AssetStore::image_id("a.png", "", (0.0, 0.0));
        let b = AssetStore::image_id("b.png", "", (0.0, 0.0));
        let c = AssetStore::image_id("c.png", "", (0.0, 0.0));
        assert_eq!(first.len(), 2);
        assert_eq!(next.len(), 2);
        assert!(next.contains(&a));
        assert!(next.contains(&c));
        assert!(!next.contains(&b));
        let store = state.assets.borrow();
        assert!(store.entries.contains_key(&a));
        assert!(store.entries.contains_key(&c));
        assert!(!store.entries.contains_key(&b));
    }

    #[test]
    fn incomplete_image_placeholder_is_never_requested() {
        let state = ViewState::new();
        let document = crate::markdown_view::document::parse("![alt](streamdown:incomplete-image)");
        let palette = Rc::new(Palette::light());
        let id = AssetStore::image_id("streamdown:incomplete-image", "", (0.0, 0.0));

        let referenced = prepare(&state, &document, &palette, None, true);
        assert!(!referenced.contains(&id));
        let store = state.assets.borrow();
        assert!(store.get(id).is_none());
        assert!(!store.image_loads.contains_key(&id));
    }

    #[test]
    fn deferred_prepare_loads_only_when_the_block_is_activated() {
        let state = ViewState::new();
        let document = crate::markdown_view::document::parse("![a](a.png)");
        let palette = Rc::new(Palette::light());
        let id = AssetStore::image_id("a.png", "", (0.0, 0.0));

        let referenced = prepare(&state, &document, &palette, None, true);
        assert!(referenced.contains(&id));
        {
            let store = state.assets.borrow();
            assert_eq!(store.get(id).unwrap().status, AssetStatus::Deferred);
            assert!(store.get(id).unwrap().image.is_none());
            assert!(!store.image_loads.contains_key(&id));
        }

        let activated = activate_blocks(&state, &document, &palette, &[0]);
        assert!(activated.contains(&id));
        let store = state.assets.borrow();
        assert_eq!(store.get(id).unwrap().status, AssetStatus::Loading);
        assert!(store.image_loads.contains_key(&id));
    }

    #[test]
    fn viewport_eviction_drops_pixels_but_keeps_geometry() {
        let mut store = AssetStore::default();
        let id = AssetStore::image_id("image.png", "", (0.0, 0.0));
        let pixels = Pixels {
            width: 1,
            height: 1,
            bgra: vec![0, 0, 0, 255],
        };
        store.entries.insert(
            id,
            Asset {
                kind: AssetKind::Image,
                size: (20.0, 10.0),
                baseline: 10.0,
                image: Some(Rc::new(ImageAsset::new(Arc::new(StaticImage::new(pixels))))),
                math: None,
                status: AssetStatus::Ready,
            },
        );

        store.evict_outside(&HashSet::from([id]));
        assert_eq!(store.get(id).unwrap().status, AssetStatus::Ready);
        assert!(store.get(id).unwrap().image.is_some());

        store.evict_outside(&HashSet::new());
        let asset = store.get(id).unwrap();
        assert_eq!(asset.status, AssetStatus::Deferred);
        assert!(asset.image.is_none());
        assert_eq!(asset.size, (20.0, 10.0));
    }

    #[test]
    fn stale_image_completion_after_scale_change_is_ignored() {
        let mut store = AssetStore::default();
        let id = AssetStore::image_id("image.png", "", (0.0, 0.0));
        let old_load_id = store.insert_test_loading_image(id);
        let old_generation = store.image_generation();

        store.clear_images();
        let current_load_id = store.insert_test_loading_image(id);

        assert!(!store.apply_image(
            old_generation,
            old_load_id,
            id,
            (0.0, 0.0),
            ImageResult::Failed
        ));
        assert_eq!(store.get(id).unwrap().status, AssetStatus::Loading);

        let current_generation = store.image_generation();
        assert!(store.apply_image(
            current_generation,
            current_load_id,
            id,
            (0.0, 0.0),
            ImageResult::Failed
        ));
        assert_eq!(store.get(id).unwrap().status, AssetStatus::Failed);
    }

    #[test]
    fn stale_image_completion_after_asset_is_recreated_is_ignored() {
        let mut store = AssetStore::default();
        let id = AssetStore::image_id("image.png", "", (0.0, 0.0));
        let old_load_id = store.insert_test_loading_image(id);
        let generation = store.image_generation();

        store.entries.remove(&id);
        store.image_loads.remove(&id);
        let current_load_id = store.insert_test_loading_image(id);

        assert_eq!(store.image_generation(), generation);
        assert!(!store.apply_image(generation, old_load_id, id, (0.0, 0.0), ImageResult::Failed));
        assert_eq!(store.get(id).unwrap().status, AssetStatus::Loading);

        assert!(store.apply_image(
            generation,
            current_load_id,
            id,
            (0.0, 0.0),
            ImageResult::Failed
        ));
        assert_eq!(store.get(id).unwrap().status, AssetStatus::Failed);
    }

    fn gif_bytes(frames: usize, repeat: Option<Repeat>) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut bytes);
            if let Some(repeat) = repeat {
                encoder.set_repeat(repeat).unwrap();
            }
            let frames = (0..frames).map(|index| {
                let shade = (index * 80) as u8;
                Frame::from_parts(
                    RgbaImage::from_pixel(4, 3, Rgba([shade, 40, 200, 255])),
                    0,
                    0,
                    Delay::from_numer_denom_ms(30, 1),
                )
            });
            encoder.encode_frames(frames).unwrap();
        }
        bytes
    }

    #[test]
    fn animated_gif_decodes_all_frames_with_delays() {
        let bytes = gif_bytes(3, Some(Repeat::Infinite));
        let (source, logical_size) = decode_gif(&bytes, (0.0, 0.0)).expect("animated gif");
        assert!(source.is_animated());
        assert_eq!(source.frame_count(), 3);
        assert_eq!(source.pixel_size(), (4, 3));
        assert_eq!(source.delay(0), Duration::from_millis(30));
        assert_eq!(source.loop_count(), AnimationLoop::Infinite);
        assert_eq!(logical_size, None);
        assert!(source.frame(0).is_some());
        assert!(source.frame(3).is_none());
    }

    #[test]
    fn raster_target_applies_the_display_scale_and_caps_the_longest_side() {
        assert_eq!(raster_target((0.0, 0.0), 2.0), (0.0, 0.0));
        assert_eq!(raster_target((24.0, 16.0), 2.0), (48.0, 32.0));
        assert_eq!(raster_target((0.0, 16.0), 1.5), (0.0, 24.0));
        // An invalid scale falls back to 1.0 instead of dropping the image.
        assert_eq!(raster_target((10.0, 10.0), f64::NAN), (10.0, 10.0));

        let (width, height) = raster_target((4096.0, 2048.0), 2.0);
        assert_eq!(width, MAX_RASTER_SIDE as f32);
        assert!((height - 2048.0).abs() < 0.01, "{height}");
    }

    #[test]
    fn animation_frames_are_capped_without_a_target_size() {
        let source = Pixels {
            width: 5000,
            height: 2,
            bgra: vec![0; 5000 * 2 * 4],
        };
        let pixels = scale_pixels_to_target(source, (0.0, 0.0));
        assert_eq!(pixels.width, MAX_RASTER_SIDE);
        assert!(pixels.height <= 2);
    }

    #[test]
    fn animated_gif_scales_frames_to_the_display_target() {
        let bytes = gif_bytes(3, Some(Repeat::Infinite));
        let (source, logical_size) = decode_gif(&bytes, (2.0, 0.0)).expect("scaled animated gif");
        assert!(source.is_animated());
        assert_eq!(source.frame_count(), 3);
        assert_eq!(source.pixel_size(), (2, 2));
        assert_eq!(logical_size, Some((4.0, 3.0)));
    }

    #[test]
    fn gif_loop_count_adds_the_initial_play() {
        let bytes = gif_bytes(2, Some(Repeat::Finite(1)));
        let (source, _) = decode_gif(&bytes, (0.0, 0.0)).expect("animated gif");
        assert_eq!(source.loop_count(), AnimationLoop::Finite(2));

        let bytes = gif_bytes(2, None);
        let (source, _) = decode_gif(&bytes, (0.0, 0.0)).expect("animated gif");
        assert_eq!(source.loop_count(), AnimationLoop::Finite(1));
    }

    #[test]
    fn single_frame_gif_stays_static() {
        let bytes = gif_bytes(1, Some(Repeat::Finite(1)));
        let (source, _) = decode_gif(&bytes, (0.0, 0.0)).expect("static gif");
        assert!(!source.is_animated());
        assert_eq!(source.frame_count(), 1);
    }

    fn apng_bytes(frames: u32, num_plays: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 2, 2);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_animated(frames, num_plays).unwrap();
            let mut writer = encoder.write_header().unwrap();
            for index in 0..frames {
                writer.set_frame_delay(1, 10).unwrap();
                let value = (index * 80) as u8;
                let data = [
                    value, 0, 0, 255, 0, value, 0, 255, 0, 0, value, 255, value, value, 0, 255,
                ];
                writer.write_image_data(&data).unwrap();
            }
            writer.finish().unwrap();
        }
        bytes
    }

    #[test]
    fn animated_apng_decodes_frames_and_total_play_count() {
        let bytes = apng_bytes(3, 2);
        let (source, _) = decode_raster(&bytes, (0.0, 0.0)).expect("animated apng");
        assert!(source.is_animated());
        assert_eq!(source.frame_count(), 3);
        assert_eq!(source.pixel_size(), (2, 2));
        assert_eq!(source.delay(0), Duration::from_millis(100));
        // APNG num_plays is already the total number of plays, not extra loops.
        assert_eq!(source.loop_count(), AnimationLoop::Finite(2));
    }

    #[test]
    fn lazy_webp_decodes_frames_on_demand() {
        const BYTES: &[u8] = include_bytes!("../../testdata/animated.webp");
        let info = webp_info(BYTES).expect("webp info");
        assert_eq!(info.frames, 3);
        assert_eq!((info.width, info.height), (2, 2));
        assert_eq!(info.loop_count, AnimationLoop::Infinite);

        let source = LazyWebPSource::new(BYTES, info, (0.0, 0.0));
        assert!(source.is_animated());
        assert_eq!(source.frame_count(), 3);
        assert_eq!(source.pixel_size(), (2, 2));
        assert_eq!(source.delay(0), Duration::from_millis(30));
        let first = source.frame(0).expect("frame 0");
        let second = source.frame(1).expect("frame 1");
        assert_ne!(first.bgra, second.bgra);
        assert!(source.frame(2).is_some());
        assert!(source.frame(3).is_none());
        // Rewinding to an earlier frame restarts the decoder.
        assert!(source.frame(0).is_some());
    }

    #[test]
    fn lazy_apng_decodes_frames_on_demand() {
        let bytes = apng_bytes(3, 2);
        let info = apng_info(&bytes).expect("apng info");
        let source = LazyApngSource::new(&bytes, info, (0.0, 0.0));
        assert!(source.is_animated());
        assert_eq!(source.frame_count(), 3);
        assert!(source.frame(0).is_some());
        assert!(source.frame(1).is_some());
        assert!(source.frame(2).is_some());
        assert_eq!(source.pixel_size(), (2, 2));
    }

    #[test]
    fn prefetched_source_decodes_frames_off_the_calling_thread() {
        let bytes = apng_bytes(3, 2);
        let info = apng_info(&bytes).expect("apng info");
        let inner = Arc::new(LazyApngSource::new(&bytes, info, (0.0, 0.0)));
        let source = PrefetchedSource::new(inner, None);
        let first = source.frame(0).expect("seeded first frame");
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(second) = source.frame(1)
                && second.bgra != first.bgra
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "worker did not decode frame 1"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn static_bmp_decodes_without_wic() {
        use image::ExtendedColorType;
        use image::codecs::bmp::BmpEncoder;

        let mut bytes = Vec::new();
        BmpEncoder::new(&mut bytes)
            .encode(&[255, 0, 0, 255], 1, 1, ExtendedColorType::Rgba8)
            .unwrap();
        let (source, _) = decode_raster(&bytes, (0.0, 0.0)).expect("static bmp");
        assert!(!source.is_animated());
        assert_eq!(source.pixel_size(), (1, 1));
    }

    #[test]
    fn static_png_stays_static() {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[10, 20, 30, 255]).unwrap();
            writer.finish().unwrap();
        }
        let (source, _) = decode_raster(&bytes, (0.0, 0.0)).expect("static png");
        assert!(!source.is_animated());
        assert_eq!(source.frame_count(), 1);
    }

    #[test]
    fn raster_decoder_selects_animation_from_bytes() {
        let bytes = gif_bytes(2, Some(Repeat::Infinite));
        let (source, _) = decode_raster(&bytes, (0.0, 0.0)).expect("animated gif");
        assert!(source.is_animated());
    }

    #[test]
    fn svg_is_supersampled_for_the_display() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="40"><rect width="120" height="40" fill="#1f6feb"/></svg>"##;
        let (source, logical) = decode_svg_display(svg, 1.0, (120.0, 40.0)).expect("svg");
        // Two bitmap pixels per display pixel.
        assert_eq!(source.pixel_size(), (240, 80));
        assert_eq!(logical, Some((120.0, 40.0)));
    }

    #[test]
    fn static_webp_stays_static() {
        use image::ExtendedColorType;
        use image::codecs::webp::WebPEncoder;

        let mut bytes = Vec::new();
        WebPEncoder::new_lossless(&mut bytes)
            .encode(
                &[
                    255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
                ],
                2,
                2,
                ExtendedColorType::Rgba8,
            )
            .unwrap();
        let (source, _) = decode_raster(&bytes, (0.0, 0.0)).expect("static webp");
        assert!(!source.is_animated());
        assert_eq!(source.frame_count(), 1);
        assert_eq!(source.pixel_size(), (2, 2));
    }
}
