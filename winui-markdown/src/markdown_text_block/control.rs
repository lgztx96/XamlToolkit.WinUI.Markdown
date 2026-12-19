//! The control: composition of `Microsoft.UI.Xaml.Controls.Control`, the dependency
//! property change callbacks, and the template wiring.

use crate::elements::FlowDocument;
use crate::local::{Local, handler as local_handler, task as local_task};
use crate::properties::{
    self, MARKDOWN_TEXT_BLOCK_MARKER, MARKDOWN_TEXT_BLOCK_MARKER_Impl, state_of,
};
use crate::renderer::WinUIRenderer;
use crate::state::State;
use crate::tracker::{IReferenceTrackerExtension, IReferenceTrackerExtension_Impl};
use crate::winrt::*;
use crate::xaml::value;
use std::rc::Rc;
use windows_core::*;

/// The template element the document is hosted in.
const MARKDOWN_CONTAINER: &str = "PART_MarkdownContainer";

/// The control implementation: the aggregation's controlling unknown, holding the
/// UI-thread [`State`].
///
/// The marker stays first because XAML reads the runtime class name from it; a missing
/// interface surfaces on the other side as an `InvalidCastException` after activation.
#[implement(
    MARKDOWN_TEXT_BLOCK_MARKER,
    IMarkdownTextBlock,
    IFrameworkElementOverrides,
    IReferenceTrackerExtension,
    Compose = true
)]
pub struct MarkdownTextBlock {
    pub(crate) state: Local<Rc<State>>,
}

impl MARKDOWN_TEXT_BLOCK_MARKER_Impl for MarkdownTextBlock_Impl {}

// Marker interface: lets XAML enable reference tracking for the composed object.
impl IReferenceTrackerExtension_Impl for MarkdownTextBlock_Impl {}

/// The state of a control object, for handlers whose sender is the control.
fn try_state_of(object: &impl windows_core::Interface) -> Option<Rc<State>> {
    let marker: MARKDOWN_TEXT_BLOCK_MARKER = object.cast().ok()?;
    Some(state_of(&marker))
}

/// Composes the control and wires the default style key, the document, and the theme
/// tracking.
pub(crate) fn activate() -> Result<IInspectable> {
    // Properties must be registered before anything can look them up.
    properties::ensure_properties()?;
    let control = MarkdownTextBlock {
        state: Local::new(State::new()),
    };
    let state_id = control.state.id();
    let (outer, base) = crate::xaml::compose_control(control, properties::CLASS_NAME)?;

    let marker: MARKDOWN_TEXT_BLOCK_MARKER = outer.cast()?;
    let state = state_of(&marker);
    // The inner object owns the reference tracker.
    state.trackers.attach(&base);
    let _ = state.base.set(base);
    if state.object.set(outer.downgrade()?).is_err() {
        return Err(Error::new(E_FAIL, "the control object is already attached"));
    }
    let document = Rc::new(FlowDocument::new()?);
    // Widening/narrowing the host re-fits the formula and diagram images. The document's
    // width is the limit (the images are inside its flow), and this fires on the first
    // layout too, which covers a fill that landed before the control had a size.
    let weak = marker.downgrade()?;
    let size_changed = document
        .rich_text_block
        .cast::<IFrameworkElement>()?
        .SizeChanged(local_handler(move |_, _: Ref<SizeChangedEventArgs>| {
            if let Some(marker) = weak.upgrade() {
                state_of(&marker).fit_scalable_images();
            }
        }))?;
    let _ = state.document_size_revoker.set(size_changed);
    if state.document.set(document).is_err() {
        return Err(Error::new(E_FAIL, "the document is already attached"));
    }
    // The renderer is built at activation: `Text` that arrives later renders into the
    // document, which `OnApplyTemplate` has already put into the template's grid (or will).
    build(&state);

    // No revoker is stored: it would strongly reference the control. The sender is the
    // control, so no weak capture is needed either.
    let framework: IFrameworkElement = outer.cast()?;
    let theme = framework.ActualThemeChanged(local_handler(
        move |sender: Ref<FrameworkElement>, _args: Ref<IInspectable>| {
            if let Some(state) = sender.as_ref().and_then(try_state_of) {
                queue_theme_rerender(&state);
            }
        },
    ))?;
    let _ = theme.into_token();

    crate::etw::object_created(properties::CLASS_NAME, state_id as usize);
    Ok(outer)
}

impl Drop for MarkdownTextBlock {
    fn drop(&mut self) {
        crate::etw::object_destroyed(properties::CLASS_NAME, self.state.id() as usize);
    }
}

// ---------------------------------------------------------------------------
// Dependency property change callbacks
// ---------------------------------------------------------------------------

/// Every theme DP shares this: one queued re-render per batch of changes.
pub(crate) fn theme_changed(
    d: Ref<'_, DependencyObject>,
    _e: Ref<'_, DependencyPropertyChangedEventArgs>,
) -> Result<()> {
    if let Some(object) = d.as_ref()
        && let Ok(marker) = object.cast::<MARKDOWN_TEXT_BLOCK_MARKER>()
    {
        queue_theme_rerender(&state_of(&marker));
    }
    Ok(())
}

pub(crate) fn text_changed(
    d: Ref<'_, DependencyObject>,
    e: Ref<'_, DependencyPropertyChangedEventArgs>,
) -> Result<()> {
    let has_new_value = e
        .as_ref()
        .and_then(|args| value::changed_new_value(args).ok())
        .is_some();
    if has_new_value
        && let Some(object) = d.as_ref()
        && let Ok(marker) = object.cast::<MARKDOWN_TEXT_BLOCK_MARKER>()
    {
        apply_text(&state_of(&marker));
    }
    Ok(())
}

pub(crate) fn selection_changed(
    d: Ref<'_, DependencyObject>,
    e: Ref<'_, DependencyPropertyChangedEventArgs>,
) -> Result<()> {
    let enabled = e
        .as_ref()
        .and_then(|args| value::changed_new_value(args).ok())
        .and_then(|value| value::boolean(&value).ok())
        .unwrap_or(true);
    if let Some(object) = d.as_ref()
        && let Ok(marker) = object.cast::<MARKDOWN_TEXT_BLOCK_MARKER>()
    {
        let state = state_of(&marker);
        let document = state.document();
        if let Some(document) = document {
            document
                .rich_text_block
                .SetIsTextSelectionEnabled(enabled)
                .ok();
        }
    }
    Ok(())
}

/// One render per batch of theme changes: the first change queues, the rest fold in.
fn queue_theme_rerender(state: &Rc<State>) {
    if state.theme_change_queued.replace(true) {
        return;
    }
    let Ok(weak) = state.control_marker() else {
        state.theme_change_queued.set(false);
        return;
    };
    let Ok(dispatcher) = DispatcherQueue::GetForCurrentThread() else {
        state.theme_change_queued.set(false);
        return;
    };
    let Ok(queue) = dispatcher.cast::<IDispatcherQueue>() else {
        state.theme_change_queued.set(false);
        return;
    };
    let handler = DispatcherQueueHandler::new(local_task(move || {
        if let Some(marker) = weak.upgrade() {
            let state = state_of(&marker);
            state.theme_change_queued.set(false);
            apply_text(&state);
        }
    }));
    if queue.TryEnqueue(&handler).is_err() {
        state.theme_change_queued.set(false);
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

pub(crate) fn apply_text(state: &Rc<State>) {
    // Take the renderer out of the cell while it touches XAML: a re-entrant apply_text
    // then sees `None` instead of panicking on a second mutable borrow.
    let mut renderer = state.renderer.borrow_mut().take();
    let Some(renderer_ref) = renderer.as_mut() else {
        return;
    };
    state
        .render_generation
        .set(state.render_generation.get().wrapping_add(1));
    // The blocks are about to be replaced: the formula/diagram images go with them, so
    // drop their weak handles too.
    state.scalable_images.borrow_mut().clear();
    renderer_ref.reload_document();
    let text = state.string(&crate::properties::TEXT).unwrap_or_default();
    if !text.is_empty() {
        renderer_ref.render_wide(&text);
    }
    *state.renderer.borrow_mut() = renderer;
}

fn build(state: &Rc<State>) {
    if state.renderer.borrow().is_none()
        && let Some(document) = state.document()
    {
        *state.renderer.borrow_mut() =
            Some(Box::new(WinUIRenderer::new(state, (*document).clone())));
    }
    apply_text(state);
}

impl IFrameworkElementOverrides_Impl for MarkdownTextBlock_Impl {
    /// The base is the inner non-delegating object stored with the state; a QI through the
    /// outer object would delegate back to this override.
    fn OnApplyTemplate(&self) -> Result<()> {
        if let Some(inner) = self.state.get().base.get() {
            let base: IFrameworkElementOverrides = inner.cast()?;
            base.OnApplyTemplate()?;
        }
        on_apply_template(&self.state.get())
    }

    fn MeasureOverride(&self, available_size: &Size) -> Result<Size> {
        match self.state.get().base.get() {
            Some(inner) => inner
                .cast::<IFrameworkElementOverrides>()?
                .MeasureOverride(*available_size),
            None => Ok(*available_size),
        }
    }

    fn ArrangeOverride(&self, final_size: &Size) -> Result<Size> {
        match self.state.get().base.get() {
            Some(inner) => inner
                .cast::<IFrameworkElementOverrides>()?
                .ArrangeOverride(*final_size),
            None => Ok(*final_size),
        }
    }

    fn GoToElementStateCore(&self, state_name: &HSTRING, use_transitions: bool) -> Result<bool> {
        match self.state.get().base.get() {
            Some(inner) => inner
                .cast::<IFrameworkElementOverrides>()?
                .GoToElementStateCore(&state_name.to_string_lossy(), use_transitions),
            None => Ok(false),
        }
    }
}

fn on_apply_template(state: &Rc<State>) -> Result<()> {
    let object = state.object()?;
    let protected: IControlProtected = object.cast()?;
    let container: Grid = protected.GetTemplateChild(MARKDOWN_CONTAINER)?.cast()?;
    let children = container.cast::<IPanel>()?.Children()?;
    children.Clear()?;
    let Some(document) = state.document() else {
        return Ok(());
    };
    children.Append(&document.rich_text_block)?;
    Ok(())
}
