//! XAML elements and the interface-cast and raster-image helpers.

use crate::local::{UiWeak, handler as local_handler};
use crate::state::{RenderEpoch, State};
use crate::winrt::*;
use std::rc::Rc;
use std::sync::Mutex;
use windows_core::*;

mod code_block;
mod emphasis;
mod flow_document;
mod heading;
mod hyperlink;
mod image;
mod inline_code;
mod inline_text;
mod line_break;
mod list_item;
mod math;
#[cfg(feature = "mermaid")]
mod mermaid;
mod paragraph;
mod quote;
mod table;
mod table_cell;
pub(crate) mod table_ui_element;
mod task_check_box;
mod thematic_break;

/// The `TextElement` an element contributes to the XAML tree.
pub(crate) enum TextElementKind {
    None,
    Inline(Inline),
    Block(Block),
}

impl TextElementKind {
    pub fn as_inline(&self) -> Option<Inline> {
        match self {
            TextElementKind::Inline(inline) => Some(inline.clone()),
            _ => None,
        }
    }

    pub fn as_block(&self) -> Option<Block> {
        match self {
            TextElementKind::Block(block) => Some(block.clone()),
            _ => None,
        }
    }
}

/// Block kinds whose adjacent margins collapse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlockKind {
    Paragraph,
    Heading(u32),
    ListItem,
    Code,
    Quote,
    Table,
    Rule,
    Math,
    #[cfg_attr(not(feature = "mermaid"), allow(dead_code))]
    Mermaid,
}

pub(crate) trait Element {
    fn enter(&mut self, _state: &Rc<State>) {}
    fn leave(&mut self, _state: &Rc<State>) {}
    fn text_element(&self) -> TextElementKind;
    fn add_child(&mut self, _child: Node, _state: &Rc<State>) {}

    fn block_kind(&self) -> Option<BlockKind> {
        None
    }

    fn block_margin(&self) -> Option<Thickness> {
        None
    }

    fn set_block_margin(&mut self, _margin: Thickness) {}
}

pub(crate) enum Node {
    FlowDocument(FlowDocument),
    Paragraph(Paragraph),
    Heading(Heading),
    Quote(Quote),
    ListItem(ListItem),
    Table(Table),
    TableCell(TableCell),
    CodeBlock(CodeBlock),
    InlineText(InlineText),
    LineBreak(LineBreak),
    Emphasis(Emphasis),
    InlineCode(InlineCode),
    InlineCodeBox(InlineCodeBox),
    InlineMath(InlineMath),
    DisplayMath(DisplayMath),
    #[cfg(feature = "mermaid")]
    MermaidDiagram(MermaidDiagram),
    Hyperlink(HyperlinkNode),
    Autolink(Autolink),
    Image(Image),
    ThematicBreak(ThematicBreak),
}

macro_rules! dispatch {
    ($node:expr, $node_binding:ident => $body:expr) => {
        match $node {
            Node::FlowDocument($node_binding) => $body,
            Node::Paragraph($node_binding) => $body,
            Node::Heading($node_binding) => $body,
            Node::Quote($node_binding) => $body,
            Node::ListItem($node_binding) => $body,
            Node::Table($node_binding) => $body,
            Node::TableCell($node_binding) => $body,
            Node::CodeBlock($node_binding) => $body,
            Node::InlineText($node_binding) => $body,
            Node::LineBreak($node_binding) => $body,
            Node::Emphasis($node_binding) => $body,
            Node::InlineCode($node_binding) => $body,
            Node::InlineCodeBox($node_binding) => $body,
            Node::InlineMath($node_binding) => $body,
            Node::DisplayMath($node_binding) => $body,
            #[cfg(feature = "mermaid")]
            Node::MermaidDiagram($node_binding) => $body,
            Node::Hyperlink($node_binding) => $body,
            Node::Autolink($node_binding) => $body,
            Node::Image($node_binding) => $body,
            Node::ThematicBreak($node_binding) => $body,
        }
    };
}

impl Node {
    pub fn enter(&mut self, state: &Rc<State>) {
        dispatch!(self, node => Element::enter(node, state));
    }

    pub fn leave(&mut self, state: &Rc<State>) {
        dispatch!(self, node => Element::leave(node, state));
    }

    pub fn text_element(&self) -> TextElementKind {
        dispatch!(self, node => Element::text_element(node))
    }

    pub fn add_child(&mut self, child: Node, state: &Rc<State>) {
        dispatch!(self, node => Element::add_child(node, child, state));
    }

    pub fn block_kind(&self) -> Option<BlockKind> {
        dispatch!(self, node => Element::block_kind(node))
    }

    pub fn block_margin(&self) -> Option<Thickness> {
        dispatch!(self, node => Element::block_margin(node))
    }

    pub fn set_block_margin(&mut self, margin: Thickness) {
        dispatch!(self, node => Element::set_block_margin(node, margin));
    }

    pub fn add_inline_text(&mut self, text: &str) {
        if let Node::CodeBlock(node) = self {
            node.add_inline_text(text);
        }
    }

    pub fn add_inline_text_wide(&mut self, text: &[u16]) {
        if let Node::CodeBlock(node) = self {
            node.add_inline_text_wide(text);
        }
    }

    pub fn is_hyperlink(&self) -> bool {
        matches!(self, Node::Hyperlink(_))
    }
}

pub(crate) fn on_loaded(
    element: &impl Interface,
    handler: impl Fn(IInspectable) + 'static,
) -> Result<EventRevoker> {
    let element = element.cast::<IFrameworkElement>()?;
    element.Loaded(local_handler(
        move |sender: Ref<IInspectable>, _: Ref<RoutedEventArgs>| {
            if let Some(sender) = sender.as_ref() {
                handler(sender.clone());
            }
        },
    ))
}

pub(crate) fn set_foreground(element: &impl Interface, brush: Option<&Brush>) -> Result<()> {
    let Some(brush) = brush else { return Ok(()) };
    element.cast::<ITextElement>()?.SetForeground(brush)
}

fn set_typography_variant(element: &impl Interface, variant: FontVariants) -> Result<()> {
    let dependency_object: DependencyObject = element.cast()?;
    let property = Typography::VariantsProperty()?;
    let value: IInspectable = crate::xaml::DefaultValue::Enum(variant.0).boxed()?;
    dependency_object.SetValue(&property, &value)
}

pub(crate) fn run(text: &str) -> Result<Run> {
    let run = Run::new()?;
    run.SetText(text)?;
    Ok(run)
}

pub(crate) fn run_wide(text: &[u16]) -> Result<Run> {
    let run = Run::new()?;
    let value = HSTRING::from_wide(text);
    // SAFETY: `IRun::SetText` takes a borrowed HSTRING; `value` outlives the call.
    unsafe {
        (Interface::vtable(&run).SetText)(
            Interface::as_raw(&run),
            core::mem::transmute_copy(&value),
        )
        .ok()?;
    }
    Ok(run)
}

fn append_inline(inlines: &InlineCollection, inline: &Inline) -> Result<()> {
    inlines.Append(inline)
}

/// An empty image placeholder for a rendered PNG; `size` reserves the layout box.
fn empty_png_image(size: Option<(f64, f64)>) -> Result<crate::winrt::Image> {
    let image = crate::winrt::Image::new()?;
    image.SetStretch(Stretch::Uniform)?;
    if let Some((width, height)) = size {
        let element = image.cast::<IFrameworkElement>()?;
        element.SetWidth(width)?;
        element.SetHeight(height)?;
    }
    Ok(image)
}

fn apply_png(
    image: &crate::winrt::Image,
    stream: &InMemoryRandomAccessStream,
    width: f64,
    height: f64,
) -> Result<()> {
    let bitmap = BitmapImage::new()?;
    bitmap.cast::<IBitmapSource>()?.SetSource(stream)?;
    image.SetSource(&bitmap)?;
    let element = image.cast::<IFrameworkElement>()?;
    element.SetWidth(width)?;
    element.SetHeight(height)?;
    Ok(())
}

fn translate_y(element: &impl Interface, y: f64) -> Result<()> {
    let transform = TranslateTransform::new()?;
    transform.SetY(y)?;
    let transform: Transform = transform.cast()?;
    element.cast::<IUIElement>()?.SetRenderTransform(&transform)
}

struct RasterOutput {
    png: Vec<u8>,
    width: f64,
    height: f64,
}

/// Renders off-thread and fills `image` on the UI thread, checking the epoch first.
fn spawn_image_render<F>(
    image: &crate::winrt::Image,
    state: &Rc<State>,
    baseline: Option<f64>,
    render: F,
) where
    F: FnOnce() -> std::result::Result<RasterOutput, String> + Send + 'static,
{
    // Both are read on the UI thread: the dispatcher for the hand-back, the epoch and the
    // weak image to decide on the UI thread whether the fill may still touch XAML.
    let dispatcher = DispatcherQueue::GetForCurrentThread().ok();
    let weak_image = image.downgrade().ok().map(UiWeak::new);
    let epoch = RenderEpoch::now(state);
    let (Some(dispatcher), Some(weak_image)) = (dispatcher, weak_image) else {
        return;
    };

    let _ = windows_future::IAsyncAction::spawn(move || {
        let output = match render() {
            Ok(output) => output,
            Err(_) => return Ok(()),
        };
        // The in-memory store completes before this can park, and this is a render-pool
        // thread, never the UI thread; `stream_of` is awaited only inside its `block_on`.
        let stream = match futures::executor::block_on(crate::image_loader::stream_of(
            output.png.as_slice(),
        )) {
            Ok(stream) => stream,
            Err(_) => return Ok(()),
        };
        let Ok(queue) = dispatcher.cast::<IDispatcherQueue>() else {
            return Ok(());
        };

        // The handler is an `Fn` (WinRT delegates are), so the payload is taken out of
        // the slot on the one call it gets - the same shape as the image loader's.
        let Ok(stream) = AgileReference::new(&stream) else {
            return Ok(());
        };
        let payload = Mutex::new(Some((output, stream)));
        let handler = DispatcherQueueHandler::new(move || {
            let Some((output, stream)) = payload.lock().ok().and_then(|mut payload| payload.take())
            else {
                return;
            };
            // A late completion must not touch XAML: a detached element dropped its image,
            // and a document rebuild moved on to a new epoch. Both are checked before the
            // first XAML call - the refcount alone is not authoritative, because XAML
            // itself can keep a removed element alive.
            let Some(state) = epoch.current_state() else {
                return;
            };
            let Some(image) = weak_image.upgrade() else {
                return;
            };
            let Ok(stream) = stream.resolve() else {
                return;
            };
            if apply_png(&image, &stream, output.width, output.height).is_ok() {
                // Formulas and diagrams are the only images that arrive here; remember
                // their natural size so the document's width can shrink them.
                state.register_scalable_image(&image, output.width, output.height, baseline);
            }
        });
        let _ = queue.TryEnqueue(&handler);
        Ok(())
    });
}

pub(crate) use code_block::CodeBlock;
pub(crate) use emphasis::Emphasis;
pub(crate) use flow_document::FlowDocument;
pub(crate) use heading::Heading;
pub(crate) use hyperlink::{Autolink, HyperlinkNode};
pub(crate) use image::Image;
pub(crate) use inline_code::{InlineCode, InlineCodeBox};
pub(crate) use inline_text::InlineText;
pub(crate) use line_break::LineBreak;
pub(crate) use list_item::ListItem;
pub(crate) use math::{DisplayMath, InlineMath};
#[cfg(feature = "mermaid")]
pub(crate) use mermaid::MermaidDiagram;
pub(crate) use paragraph::Paragraph;
pub(crate) use quote::Quote;
pub(crate) use table::Table;
pub(crate) use table_cell::TableCell;
pub(crate) use task_check_box::TaskCheckBox;
pub(crate) use thematic_break::ThematicBreak;
