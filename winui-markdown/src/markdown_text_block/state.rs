//! The control's UI-thread context: the composed object handle (present only after
//! activation), the document/renderer, theme access, handlers, and image loading.
use crate::delegate_bindings::Windows::Foundation::EventHandler as CallableEventHandler;
use crate::elements::FlowDocument;
use crate::local::UiWeak;
use crate::renderer::WinUIRenderer;
use crate::winrt::LinkClickedEventArgs as WinRTLinkClickedEventArgs;
use crate::winrt::*;
use crate::xaml::IReference;
use crate::xaml::PropertyMember;
use crate::xaml::value;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use windows_core::*;

/// One value per `0xAARRGGBB` colour: a code block has many runs over few colours, so a
/// brush per colour replaces a brush per run. Generic so the cache is testable without XAML.
struct ColorCache<T> {
    values: HashMap<u32, T>,
}

impl<T: Clone> ColorCache<T> {
    fn new() -> Self {
        Self {
            values: HashMap::new(),
        }
    }

    /// The value for `key`, creating it on first use; a failed creation is not cached.
    fn get_or_try_create(&mut self, key: u32, create: impl FnOnce() -> Result<T>) -> Result<T> {
        if let Some(value) = self.values.get(&key) {
            return Ok(value.clone());
        }
        let value = create()?;
        self.values.insert(key, value.clone());
        Ok(value)
    }
}

/// A token colour (`0xAARRGGBB`, as [`crate::highlight`] stores it) as a XAML `Color`.
fn xaml_color(argb: u32) -> Color {
    Color {
        a: (argb >> 24) as u8,
        r: (argb >> 16) as u8,
        g: (argb >> 8) as u8,
        b: argb as u8,
    }
}

/// A rasterized formula/diagram image: the image and the logical size it was rendered at.
/// Bar the document width, these are scaled down when the host is too narrow. `baseline`
/// is an inline formula's depth in DIPs, scaled with the image so its render transform keeps
/// the formula on the text baseline.
pub(crate) struct ScalableImage {
    pub image: Weak<Image>,
    pub width: f64,
    pub height: f64,
    pub baseline: Option<f64>,
}

pub(crate) struct State {
    /// The controlling unknown XAML sees; set once, at activation. Weak: XAML owns the
    /// control object (a strong reference here would keep every control alive).
    pub object: OnceCell<Weak<IInspectable>>,
    /// The inner non-delegating object the overrides forward to.
    pub(crate) base: OnceCell<IInspectable>,
    pub document: OnceCell<Rc<FlowDocument>>,
    pub renderer: RefCell<Option<Box<WinUIRenderer>>>,
    pub winrt_handlers: RefCell<Vec<(i64, CallableEventHandler<WinRTLinkClickedEventArgs>)>>,
    next_event_token: Cell<i64>,
    pub theme_change_queued: Cell<bool>,
    /// Bumped every render pass; asynchronous elements capture a [`RenderEpoch`] and drop
    /// completions from an older one.
    pub(crate) render_generation: Cell<u64>,
    /// Formula/diagram images of the current render, re-fitted to the document width.
    pub(crate) scalable_images: RefCell<Vec<ScalableImage>>,
    /// The document's `SizeChanged` subscription (its width is the images' limit).
    pub(crate) document_size_revoker: OnceCell<EventRevoker>,
    /// Syntax-highlight brushes by `0xAARRGGBB` (UI thread only, like all XAML).
    highlight_brushes: RefCell<ColorCache<SolidColorBrush>>,
}

/// One render of the document: its generation and a weak handle to the control that
/// produced it. Asynchronous work captures one and drops its result once the epoch is no
/// longer current, because the element may be detached (and on its way out).
#[derive(Clone)]
pub(crate) struct RenderEpoch {
    generation: u64,
    control: UiWeak<crate::properties::MARKDOWN_TEXT_BLOCK_MARKER>,
}

impl RenderEpoch {
    /// The epoch of the render in progress.
    pub(crate) fn now(state: &State) -> Self {
        Self {
            generation: state.render_generation.get(),
            control: UiWeak::new(state.control_marker().unwrap_or_else(|_| Weak::new())),
        }
    }

    /// The control's state while this epoch is still the document's; `None` after a
    /// rebuild, or once the control is gone.
    pub(crate) fn current_state(&self) -> Option<Rc<State>> {
        let control = self.control.upgrade()?;
        let state = crate::properties::state_of(&control);
        (state.render_generation.get() == self.generation).then_some(state)
    }

    /// True while this epoch is still the document's.
    pub(crate) fn is_current(&self) -> bool {
        self.current_state().is_some()
    }
}

fn unbox<T: RuntimeType + Clone + 'static>(value: &IInspectable) -> Result<T> {
    let reference: IReference<T> = value.cast()?;
    reference.Value()
}

impl State {
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            object: OnceCell::new(),
            base: OnceCell::new(),
            document: OnceCell::new(),
            renderer: RefCell::new(None),
            winrt_handlers: RefCell::new(Vec::new()),
            next_event_token: Cell::new(1),
            theme_change_queued: Cell::new(false),
            render_generation: Cell::new(0),
            scalable_images: RefCell::new(Vec::new()),
            document_size_revoker: OnceCell::new(),
            highlight_brushes: RefCell::new(ColorCache::new()),
        })
    }

    /// Registers a formula/diagram image and fits it to the document width (which may not
    /// be laid out yet; the document's `SizeChanged` re-fits it then). `baseline` is the
    /// inline formula's depth in DIPs, or `None` for block images.
    pub(crate) fn register_scalable_image(
        &self,
        image: &Image,
        width: f64,
        height: f64,
        baseline: Option<f64>,
    ) {
        if let Ok(weak) = image.downgrade() {
            self.scalable_images.borrow_mut().push(ScalableImage {
                image: weak,
                width,
                height,
                baseline,
            });
        }
        self.fit_scalable_images();
    }

    /// Scales the registered formula/diagram images down to the document's current width.
    /// Images are never upscaled; a document that has not been laid out yet (width 0) is
    /// left alone and the next `SizeChanged` fits the images.
    pub(crate) fn fit_scalable_images(&self) {
        let Some(document) = self.document() else {
            return;
        };
        let Ok(element) = document.rich_text_block.cast::<IFrameworkElement>() else {
            return;
        };
        let available = element.ActualWidth().unwrap_or(0.0);
        if available <= 1.0 {
            return;
        }
        let mut images = std::mem::take(&mut *self.scalable_images.borrow_mut());
        images.retain(|entry| {
            let Some(image) = entry.image.upgrade() else {
                return false;
            };
            let scale = (available / entry.width).min(1.0);
            let width = entry.width * scale;
            let height = entry.height * scale;
            let _ = image.cast::<IFrameworkElement>().and_then(|element| {
                element.SetWidth(width)?;
                element.SetHeight(height)
            });
            if let Some(depth) = entry.baseline
                && let Ok(ui) = image.cast::<IUIElement>()
                && let Ok(transform) = ui.RenderTransform()
                && let Ok(translate) = transform.cast::<TranslateTransform>()
            {
                let _ = translate.SetY(depth * scale);
            }
            true
        });
        self.scalable_images.borrow_mut().extend(images);
    }

    // -----------------------------------------------------------------------
    // Dependency property access
    // -----------------------------------------------------------------------

    pub(crate) fn object(&self) -> Result<IInspectable> {
        self.object
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| Error::new(E_FAIL, "the control object is not attached yet"))
    }

    pub(crate) fn document(&self) -> Option<Rc<FlowDocument>> {
        self.document.get().cloned()
    }

    fn dependency_object(&self) -> Result<DependencyObject> {
        self.object()?.cast()
    }

    fn property(&self, member: &PropertyMember) -> Result<DependencyProperty> {
        member.dependency_property()?.cast()
    }

    pub(crate) fn value(&self, member: &PropertyMember) -> Result<IInspectable> {
        let property = self.property(member)?;
        self.dependency_object()?.GetValue(Some(&property))
    }

    pub(crate) fn set_value(&self, member: &PropertyMember, value: &IInspectable) -> Result<()> {
        let property = self.property(member)?;
        self.dependency_object()?.SetValue(Some(&property), value)
    }

    /// Sets the property to a local null (not `ClearValue`, which would restore the Style
    /// value). `None::<&IInspectable>` is the ABI's null parameter; no fake interface is
    /// constructed.
    pub(crate) fn set_null(&self, member: &PropertyMember) -> Result<()> {
        let property = self.property(member)?;
        self.dependency_object()?
            .SetValue(Some(&property), None::<&IInspectable>)
    }

    pub(crate) fn double(&self, member: &PropertyMember) -> Result<f64> {
        let value = self.value(member)?;
        value::double(&value)
    }

    pub(crate) fn set_double(&self, member: &PropertyMember, value: f64) -> Result<()> {
        self.set_value(member, &PropertyValue::CreateDouble(value)?)
    }

    pub(crate) fn boolean(&self, member: &PropertyMember) -> Result<bool> {
        let value = self.value(member)?;
        value::boolean(&value)
    }

    pub(crate) fn set_boolean(&self, member: &PropertyMember, value: bool) -> Result<()> {
        self.set_value(member, &PropertyValue::CreateBoolean(value)?)
    }

    pub(crate) fn string(&self, member: &PropertyMember) -> Result<HSTRING> {
        let value = self.value(member)?;
        value::string(&value)
    }

    pub(crate) fn set_wide(&self, member: &PropertyMember, value: &HSTRING) -> Result<()> {
        let boxed = create_string_wide(value)?;
        self.set_value(member, &boxed)
    }

    pub(crate) fn thickness(&self, member: &PropertyMember) -> Result<Thickness> {
        unbox::<Thickness>(&self.value(member)?)
    }

    pub(crate) fn set_thickness(&self, member: &PropertyMember, value: Thickness) -> Result<()> {
        let boxed: IInspectable = IReference::<Thickness>::from(value).into();
        self.set_value(member, &boxed)
    }

    pub(crate) fn corner_radius(&self, member: &PropertyMember) -> Result<CornerRadius> {
        unbox::<CornerRadius>(&self.value(member)?)
    }

    pub(crate) fn set_corner_radius(
        &self,
        member: &PropertyMember,
        value: CornerRadius,
    ) -> Result<()> {
        let boxed: IInspectable = IReference::<CornerRadius>::from(value).into();
        self.set_value(member, &boxed)
    }

    pub(crate) fn font_weight(&self, member: &PropertyMember) -> Result<FontWeight> {
        unbox::<FontWeight>(&self.value(member)?)
    }

    pub(crate) fn set_font_weight(&self, member: &PropertyMember, value: FontWeight) -> Result<()> {
        let boxed: IInspectable = IReference::<FontWeight>::from(value).into();
        self.set_value(member, &boxed)
    }

    pub(crate) fn stretch(&self, member: &PropertyMember) -> Result<Stretch> {
        unbox::<Stretch>(&self.value(member)?)
    }

    pub(crate) fn set_stretch(&self, member: &PropertyMember, value: Stretch) -> Result<()> {
        let boxed: IInspectable = IReference::<Stretch>::from(value).into();
        self.set_value(member, &boxed)
    }

    pub(crate) fn brush(&self, member: &PropertyMember) -> Result<Option<Brush>> {
        let value = self.value(member)?;
        Ok(value::object::<Brush>(&value))
    }

    pub(crate) fn set_brush(&self, member: &PropertyMember, value: Option<Brush>) -> Result<()> {
        match value {
            Some(brush) => self.set_value(member, &brush.cast()?),
            None => self.set_null(member),
        }
    }

    pub(crate) fn font_family(&self, member: &PropertyMember) -> Result<Option<FontFamily>> {
        let value = self.value(member)?;
        Ok(value::object::<FontFamily>(&value))
    }

    pub(crate) fn set_font_family(
        &self,
        member: &PropertyMember,
        value: Option<FontFamily>,
    ) -> Result<()> {
        match value {
            Some(font_family) => self.set_value(member, &font_family.cast()?),
            None => self.set_null(member),
        }
    }

    pub(crate) fn image_provider(&self) -> Option<IImageProvider> {
        self.value(&crate::properties::IMAGE_PROVIDER)
            .ok()
            .and_then(|value| value::object(&value))
    }

    pub(crate) fn set_image_provider(&self, value: Option<IImageProvider>) -> Result<()> {
        match value {
            Some(provider) => self.set_value(&crate::properties::IMAGE_PROVIDER, &provider.cast()?),
            None => self.set_null(&crate::properties::IMAGE_PROVIDER),
        }
    }

    // -----------------------------------------------------------------------
    // Theme reads for the elements
    // -----------------------------------------------------------------------

    pub(crate) fn heading_font_size(&self, level: u32) -> f64 {
        let member = match level {
            1 => &crate::properties::H1FontSize,
            2 => &crate::properties::H2FontSize,
            3 => &crate::properties::H3FontSize,
            4 => &crate::properties::H4FontSize,
            5 => &crate::properties::H5FontSize,
            _ => &crate::properties::H6FontSize,
        };
        self.double(member).unwrap_or(0.0)
    }

    pub(crate) fn heading_foreground(&self, level: u32) -> Option<Brush> {
        let member = match level {
            1 => &crate::properties::H1Foreground,
            2 => &crate::properties::H2Foreground,
            3 => &crate::properties::H3Foreground,
            4 => &crate::properties::H4Foreground,
            5 => &crate::properties::H5Foreground,
            _ => &crate::properties::H6Foreground,
        };
        self.brush(member).ok().flatten()
    }

    pub(crate) fn heading_font_weight(&self, level: u32) -> FontWeight {
        let member = match level {
            1 => &crate::properties::H1FontWeight,
            2 => &crate::properties::H2FontWeight,
            3 => &crate::properties::H3FontWeight,
            4 => &crate::properties::H4FontWeight,
            5 => &crate::properties::H5FontWeight,
            _ => &crate::properties::H6FontWeight,
        };
        self.font_weight(member)
            .unwrap_or(FontWeight { weight: 400 })
    }

    pub(crate) fn heading_margin(&self, level: u32) -> Thickness {
        let member = match level {
            1 => &crate::properties::H1Margin,
            2 => &crate::properties::H2Margin,
            3 => &crate::properties::H3Margin,
            4 => &crate::properties::H4Margin,
            5 => &crate::properties::H5Margin,
            _ => &crate::properties::H6Margin,
        };
        self.thickness(member).unwrap_or_default()
    }

    pub(crate) fn inline_code_foreground(&self) -> Option<Brush> {
        self.brush(&crate::properties::InlineCodeForeground)
            .ok()
            .flatten()
    }
    pub(crate) fn inline_code_background(&self) -> Option<Brush> {
        self.brush(&crate::properties::InlineCodeBackground)
            .ok()
            .flatten()
    }

    pub(crate) fn inline_code_border_brush(&self) -> Option<Brush> {
        self.brush(&crate::properties::InlineCodeBorderBrush)
            .ok()
            .flatten()
    }

    pub(crate) fn inline_code_border_thickness(&self) -> Thickness {
        self.thickness(&crate::properties::InlineCodeBorderThickness)
            .unwrap_or_default()
    }

    pub(crate) fn inline_code_corner_radius(&self) -> CornerRadius {
        self.corner_radius(&crate::properties::InlineCodeCornerRadius)
            .unwrap_or_default()
    }

    pub(crate) fn inline_code_padding(&self) -> Thickness {
        self.thickness(&crate::properties::InlineCodePadding)
            .unwrap_or_default()
    }

    pub(crate) fn inline_code_font_weight(&self) -> FontWeight {
        self.font_weight(&crate::properties::InlineCodeFontWeight)
            .unwrap_or(FontWeight { weight: 400 })
    }

    pub(crate) fn bold_font_weight(&self) -> Option<FontWeight> {
        self.font_weight(&crate::properties::BoldFontWeight).ok()
    }

    pub(crate) fn code_block_border_brush(&self) -> Option<Brush> {
        self.brush(&crate::properties::CodeBlockBorderBrush)
            .ok()
            .flatten()
    }

    pub(crate) fn code_block_border_thickness(&self) -> Thickness {
        self.thickness(&crate::properties::CodeBlockBorderThickness)
            .unwrap_or_default()
    }

    pub(crate) fn code_block_padding(&self) -> Thickness {
        self.thickness(&crate::properties::CodeBlockPadding)
            .unwrap_or_default()
    }

    pub(crate) fn code_block_margin(&self) -> Thickness {
        self.thickness(&crate::properties::CodeBlockMargin)
            .unwrap_or_default()
    }

    pub(crate) fn code_block_corner_radius(&self) -> CornerRadius {
        self.corner_radius(&crate::properties::CodeBlockCornerRadius)
            .unwrap_or_default()
    }
    pub(crate) fn code_block_font_family(&self) -> Option<FontFamily> {
        self.font_family(&crate::properties::CodeBlockFontFamily)
            .ok()
            .flatten()
    }

    pub(crate) fn code_block_foreground(&self) -> Option<Brush> {
        self.brush(&crate::properties::CodeBlockForeground)
            .ok()
            .flatten()
    }

    pub(crate) fn highlight_brush(&self, argb: u32) -> Result<SolidColorBrush> {
        self.highlight_brushes
            .borrow_mut()
            .get_or_try_create(argb, || {
                let brush = SolidColorBrush::new()?;
                brush.SetColor(xaml_color(argb))?;
                Ok(brush)
            })
    }

    pub(crate) fn horizontal_rule_brush(&self) -> Option<Brush> {
        self.brush(&crate::properties::HorizontalRuleBrush)
            .ok()
            .flatten()
    }
    pub(crate) fn horizontal_rule_thickness(&self) -> f64 {
        self.double(&crate::properties::HorizontalRuleThickness)
            .unwrap_or(0.0)
    }
    pub(crate) fn horizontal_rule_margin(&self) -> Thickness {
        self.thickness(&crate::properties::HorizontalRuleMargin)
            .unwrap_or_default()
    }

    pub(crate) fn link_foreground(&self) -> Option<Brush> {
        self.brush(&crate::properties::LinkForeground)
            .ok()
            .flatten()
    }

    pub(crate) fn paragraph_margin(&self) -> Thickness {
        self.thickness(&crate::properties::ParagraphMargin)
            .unwrap_or_default()
    }
    pub(crate) fn line_height(&self) -> f64 {
        self.double(&crate::properties::ParagraphLineHeight)
            .unwrap_or(0.0)
    }
    pub(crate) fn list_bullet_spacing(&self) -> f64 {
        self.double(&crate::properties::ListBulletSpacing)
            .unwrap_or(1.0)
    }
    pub(crate) fn list_gutter_width(&self) -> f64 {
        // The default matches MarkdownView: one nested level indents by 10 DIP.
        self.double(&crate::properties::ListGutterWidth)
            .unwrap_or(10.0)
    }

    pub(crate) fn quote_background(&self) -> Option<Brush> {
        self.brush(&crate::properties::QuoteBackground)
            .ok()
            .flatten()
    }
    pub(crate) fn quote_border_brush(&self) -> Option<Brush> {
        self.brush(&crate::properties::QuoteBorderBrush)
            .ok()
            .flatten()
    }
    pub(crate) fn quote_border_thickness(&self) -> Thickness {
        self.thickness(&crate::properties::QuoteBorderThickness)
            .unwrap_or_default()
    }
    pub(crate) fn quote_foreground(&self) -> Option<Brush> {
        self.brush(&crate::properties::QuoteForeground)
            .ok()
            .flatten()
    }
    pub(crate) fn quote_margin(&self) -> Thickness {
        self.thickness(&crate::properties::QuoteMargin)
            .unwrap_or_default()
    }
    pub(crate) fn quote_padding(&self) -> Thickness {
        self.thickness(&crate::properties::QuotePadding)
            .unwrap_or_default()
    }
    pub(crate) fn quote_bar_margin(&self) -> Thickness {
        self.thickness(&crate::properties::QuoteBarMargin)
            .unwrap_or_default()
    }
    pub(crate) fn quote_corner_radius(&self) -> CornerRadius {
        self.corner_radius(&crate::properties::QuoteCornerRadius)
            .unwrap_or_default()
    }

    pub(crate) fn table_heading_background(&self) -> Option<Brush> {
        self.brush(&crate::properties::TableHeadingBackground)
            .ok()
            .flatten()
    }
    pub(crate) fn table_border_brush(&self) -> Option<Brush> {
        self.brush(&crate::properties::TableBorderBrush)
            .ok()
            .flatten()
    }
    pub(crate) fn table_border_thickness(&self) -> f64 {
        self.double(&crate::properties::TableBorderThickness)
            .unwrap_or(0.0)
    }
    pub(crate) fn table_cell_padding(&self) -> Thickness {
        self.thickness(&crate::properties::TableCellPadding)
            .unwrap_or_default()
    }
    pub(crate) fn table_margin(&self) -> Thickness {
        self.thickness(&crate::properties::TableMargin)
            .unwrap_or_default()
    }
    pub(crate) fn table_corner_radius(&self) -> CornerRadius {
        self.corner_radius(&crate::properties::TableCornerRadius)
            .unwrap_or_default()
    }

    pub(crate) fn is_text_selection_enabled(&self) -> bool {
        self.boolean(&crate::properties::IS_TEXT_SELECTION_ENABLED)
            .unwrap_or(true)
    }

    /// The control's `FontSize`, which the rendered document inherits; 14 when unset.
    pub(crate) fn font_size(&self) -> f64 {
        self.object()
            .ok()
            .and_then(|object| object.cast::<IControl>().ok())
            .and_then(|control| control.FontSize().ok())
            .filter(|size| size.is_finite() && *size > 0.0)
            .unwrap_or(14.0)
    }

    /// The text colour for rasterized content (math): the control's solid `Foreground`,
    /// else the theme's default. A brush cannot be handed to the rasterizer.
    pub(crate) fn text_color(&self) -> Result<Color> {
        if let Ok(control) = self.object()?.cast::<IControl>()
            && let Ok(brush) = control.Foreground()
            && let Ok(solid) = brush.cast::<SolidColorBrush>()
            && let Ok(color) = solid.Color()
        {
            return Ok(color);
        }
        // `TextFillColorPrimary`: white in the dark theme, black in the light one.
        Ok(if self.is_dark_theme() {
            Color {
                a: 255,
                r: 255,
                g: 255,
                b: 255,
            }
        } else {
            Color {
                a: 255,
                r: 0,
                g: 0,
                b: 0,
            }
        })
    }

    pub(crate) fn is_dark_theme(&self) -> bool {
        self.framework_element()
            .and_then(|element| element.ActualTheme())
            .map(|theme| theme == ElementTheme::Dark)
            .unwrap_or(false)
    }

    #[cfg_attr(not(feature = "mermaid"), allow(dead_code))]
    pub(crate) fn image_max_width(&self) -> f64 {
        self.double(&crate::properties::ImageMaxWidth)
            .unwrap_or(0.0)
            .max(0.0)
    }

    #[cfg_attr(not(feature = "mermaid"), allow(dead_code))]
    pub(crate) fn image_max_height(&self) -> f64 {
        self.double(&crate::properties::ImageMaxHeight)
            .unwrap_or(0.0)
            .max(0.0)
    }

    fn framework_element(&self) -> Result<IFrameworkElement> {
        self.object()?.cast()
    }

    // -----------------------------------------------------------------------
    // The link-clicked event
    // -----------------------------------------------------------------------
    pub(crate) fn add_winrt_handler(
        &self,
        handler: Ref<'_, EventHandler<WinRTLinkClickedEventArgs>>,
    ) -> Result<i64> {
        // The projection the interface hands over is the minimal delegate type, which has
        // no callable `Invoke`; the non-minimal pass over the same metadata provides it.
        let handler: CallableEventHandler<WinRTLinkClickedEventArgs> = handler.ok()?.cast()?;
        let token = self.next_event_token.get();
        self.next_event_token.set(token.wrapping_add(1));
        self.winrt_handlers.borrow_mut().push((token, handler));
        Ok(token)
    }

    pub(crate) fn remove_winrt_handler(&self, token: i64) {
        self.winrt_handlers
            .borrow_mut()
            .retain(|(existing, _)| *existing != token);
    }

    pub(crate) fn invoke_winrt_handlers(&self, args: &IInspectable) {
        let handlers: Vec<CallableEventHandler<WinRTLinkClickedEventArgs>> = self
            .winrt_handlers
            .borrow()
            .iter()
            .map(|(_, handler)| handler.clone())
            .collect();
        if handlers.is_empty() {
            return;
        }
        let Ok(sender) = self.object() else { return };
        let Ok(args) = args.cast::<crate::winrt::LinkClickedEventArgs>() else {
            return;
        };
        for handler in handlers {
            // The event contract has no failure channel, so the Result is ignored.
            let _ = handler.Invoke(&sender, &args);
        }
    }

    // -----------------------------------------------------------------------
    // The control-object handle the elements' callbacks hold
    // -----------------------------------------------------------------------

    /// A COM weak reference to the control for a later callback: `Send`, and it cannot
    /// resurrect the control.
    pub(crate) fn control_marker(
        &self,
    ) -> Result<windows_core::Weak<crate::properties::MARKDOWN_TEXT_BLOCK_MARKER>> {
        let object = self.object()?;
        let marker: crate::properties::MARKDOWN_TEXT_BLOCK_MARKER = object.cast()?;
        marker.downgrade()
    }
}

pub(crate) fn set_image_tooltip(image: &Image, text: &str) {
    if let Ok(value) = PropertyValue::CreateString(text) {
        ToolTipService::SetToolTip(image, &value).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// One value per colour: the same key returns the cached value (pointer identity is
    /// what the brush cache relies on), a different key creates a different one, and
    /// creation runs exactly once per colour.
    #[test]
    fn color_cache_returns_one_value_per_colour() {
        let mut cache: ColorCache<Rc<u32>> = ColorCache::new();
        let created = Cell::new(0);

        let red = cache
            .get_or_try_create(0xFFFF_0000, || {
                created.set(created.get() + 1);
                Ok(Rc::new(1))
            })
            .expect("red");
        let red_again = cache
            .get_or_try_create(0xFFFF_0000, || {
                created.set(created.get() + 1);
                Ok(Rc::new(2))
            })
            .expect("red again");
        let blue = cache
            .get_or_try_create(0xFF00_00FF, || {
                created.set(created.get() + 1);
                Ok(Rc::new(3))
            })
            .expect("blue");

        assert!(
            Rc::ptr_eq(&red, &red_again),
            "same colour returned two values"
        );
        assert!(!Rc::ptr_eq(&red, &blue), "different colours share a value");
        assert_eq!(created.get(), 2, "the cached colour was recreated");
    }

    /// A failed creation is not cached: the next attempt tries again.
    #[test]
    fn color_cache_does_not_cache_failures() {
        let mut cache: ColorCache<u32> = ColorCache::new();
        let failed: Result<u32> =
            cache.get_or_try_create(0xFFFF_FFFF, || Err(Error::new(E_FAIL, "nope")));
        assert!(failed.is_err());
        assert!(cache.values.is_empty());
        assert_eq!(
            cache
                .get_or_try_create(0xFFFF_FFFF, || Ok(7))
                .expect("retry"),
            7
        );
    }

    /// The token's `0xAARRGGBB` is exactly the XAML `Color` layout (alpha first).
    #[test]
    fn xaml_color_unpacks_argb() {
        let color = xaml_color(0x8011_2233);
        assert_eq!(
            (color.a, color.r, color.g, color.b),
            (0x80, 0x11, 0x22, 0x33)
        );
    }

    #[test]
    fn list_defaults_match_the_direct2d_layout() {
        let state = State::new();
        assert_eq!(state.list_gutter_width(), 10.0);
        assert_eq!(state.list_bullet_spacing(), 1.0);
    }
}
