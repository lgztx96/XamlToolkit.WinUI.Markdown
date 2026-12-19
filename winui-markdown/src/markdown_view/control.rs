//! The `MarkdownView` control: template wiring, scroll input, and the render entry points.

use super::document;
use super::layout::{DocumentLayout, DrawOp, LazyLayout, Rect, layout_document, union};
use super::properties::{self, MARKDOWN_VIEW_MARKER, MARKDOWN_VIEW_MARKER_Impl, state_of};
use super::renderer::SurfaceRenderer;
use super::selection;
use super::state::{DocumentKey, ViewState};
use super::streaming::SourceText;
use super::theme::Palette;
use crate::bindings::Windows::System::{Launcher, VirtualKey, VirtualKeyModifiers};
use crate::event::LinkClickedEventArgs;
use crate::local::Local;
use crate::local::{UiWeak, handler as local_handler};
use crate::tracker::{IReferenceTrackerExtension, IReferenceTrackerExtension_Impl};
use crate::winrt::*;
use crate::xaml::value;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use windows_core::*;

const SCROLL_VIEWER: &str = "PART_ScrollViewer";
const CONTENT_SIZER: &str = "PART_ContentSizer";
const SURFACE_HOST: &str = "PART_SurfaceHost";
/// Documents above this block count use lazy slot layout.
const LAZY_LAYOUT_BLOCK_THRESHOLD: usize = 512;
/// Large sources also use lazy layout even with few blocks.
const LAZY_LAYOUT_SOURCE_THRESHOLD: usize = ASYNC_PARSE_THRESHOLD;
/// Sources above this size are parsed on a worker.
const ASYNC_PARSE_THRESHOLD: usize = 256 * 1024;

#[implement(
    MARKDOWN_VIEW_MARKER,
    IMarkdownView,
    IFrameworkElementOverrides,
    IUIElementOverrides,
    IReferenceTrackerExtension,
    Compose = true
)]
pub struct MarkdownView {
    pub(crate) state: Local<Rc<ViewState>>,
}

impl MARKDOWN_VIEW_MARKER_Impl for MarkdownView_Impl {}

// Marker interface: lets XAML enable reference tracking for the composed object.
impl IReferenceTrackerExtension_Impl for MarkdownView_Impl {}

impl Drop for MarkdownView {
    fn drop(&mut self) {
        crate::etw::object_destroyed(properties::CLASS_NAME, self.state.id() as usize);
    }
}

pub(crate) fn activate() -> Result<IInspectable> {
    crate::registration::ensure_properties()?;
    let control = MarkdownView {
        state: Local::new(ViewState::new()),
    };
    let state_id = control.state.id();
    let (outer, base) = crate::xaml::compose_control(control, properties::CLASS_NAME)?;
    let marker: MARKDOWN_VIEW_MARKER = outer.cast()?;
    let state = state_of(&marker);
    // The inner object owns the reference tracker.
    state.trackers.attach(&base);
    let _ = state.base.set(base);
    state.set_object(&outer)?;
    crate::etw::object_created(properties::CLASS_NAME, state_id as usize);
    // Keep accelerator setup best-effort: a host that overrides the template or the XAML
    // subsystem should still get a working view without selection shortcuts.
    let _ = install_selection_accelerators(&state, &outer);

    let framework: IFrameworkElement = outer.cast()?;
    // Keep the registration for the control's lifetime; a stored revoker would retain it.
    let theme = framework.ActualThemeChanged(local_handler(
        move |sender: Ref<FrameworkElement>, _args: Ref<IInspectable>| {
            if let Some(state) = sender.as_ref().and_then(try_state_of) {
                state.mark_palette_dirty();
                state.invalidate();
            }
        },
    ))?;
    let _ = theme.into_token();
    // Inherited typography and the system accent can change at runtime. The callbacks only
    // mark the palette dirty; the next render resolves it once instead of on every scroll.
    if install_palette_inputs(&state, &outer).is_err() {
        // A partial/failed listener installation must not leave a cache that never
        // receives invalidation; fall back to resolving the palette on every redraw.
        state.disable_palette_cache();
    }
    Ok(outer)
}

fn install_palette_inputs(state: &Rc<ViewState>, object: &IInspectable) -> Result<()> {
    install_typography_listeners(state, object)?;
    install_system_color_listener(state)
}

fn install_typography_listeners(state: &Rc<ViewState>, object: &IInspectable) -> Result<()> {
    let scope: DependencyObject = object.cast()?;
    let weak = state.marker()?.downgrade()?;
    for property in [
        Control::ForegroundProperty()?,
        Control::FontFamilyProperty()?,
        Control::FontSizeProperty()?,
    ] {
        let weak = weak.clone();
        let callback = DependencyPropertyChangedCallback::new(local_handler(
            move |_: Ref<DependencyObject>, _: Ref<DependencyProperty>| {
                if let Some(marker) = weak.upgrade() {
                    let state = state_of(&marker);
                    state.mark_palette_dirty();
                    state.invalidate();
                }
            },
        ));
        let _ = scope.RegisterPropertyChangedCallback(&property, &callback)?;
    }
    Ok(())
}

/// UISettings raises its event on a worker; state access is deferred to the dispatcher.
fn install_system_color_listener(state: &Rc<ViewState>) -> Result<()> {
    let settings = UISettings::new()?.cast::<IUISettings3>()?;
    let weak = UiWeak::new(state.marker()?.downgrade()?);
    let dispatcher = DispatcherQueue::GetForCurrentThread()?;
    let revoker = settings.ColorValuesChanged(move |_, _| {
        let weak = weak.clone();
        let handler = DispatcherQueueHandler::new(move || {
            if let Some(marker) = weak.upgrade() {
                let state = state_of(&marker);
                state.mark_palette_dirty();
                state.invalidate();
            }
        });
        let _ = dispatcher.TryEnqueue(&handler);
    })?;
    state.set_ui_settings_revoker(revoker);
    Ok(())
}

fn try_state_of(object: &impl windows_core::Interface) -> Option<Rc<ViewState>> {
    let marker: MARKDOWN_VIEW_MARKER = object.cast().ok()?;
    Some(state_of(&marker))
}

const DRAG_THRESHOLD: f32 = 4.0;

#[derive(Clone, Copy)]
enum SelectionShortcut {
    Copy,
    SelectAll,
}

fn install_selection_accelerators(state: &Rc<ViewState>, object: &IInspectable) -> Result<()> {
    let element: UIElement = object.cast()?;
    let marker: MARKDOWN_VIEW_MARKER = object.cast()?;
    let accelerators = element.KeyboardAccelerators()?;
    let enabled = state.is_text_selection_enabled();
    let mut installed = Vec::with_capacity(2);
    let _ = element.SetKeyboardAcceleratorPlacementMode(KeyboardAcceleratorPlacementMode::Hidden);
    for (key, shortcut) in [
        (VirtualKey::C, SelectionShortcut::Copy),
        (VirtualKey::A, SelectionShortcut::SelectAll),
    ] {
        let accelerator = KeyboardAccelerator::new()?;
        accelerator.SetKey(key)?;
        accelerator.SetModifiers(VirtualKeyModifiers::Control)?;
        // The scope is attached in `OnApplyTemplate`, once the control is in a tree.
        // Setting it here as well would keep a reference to a control that never loads.
        accelerator.SetIsEnabled(enabled)?;
        let weak = marker.downgrade()?;
        let revoker = accelerator.Invoked(local_handler(
            move |_, args: Ref<KeyboardAcceleratorInvokedEventArgs>| {
                let Some(marker) = weak.upgrade() else {
                    return;
                };
                let state = state_of(&marker);
                if !state.is_text_selection_enabled() {
                    return;
                }
                match shortcut {
                    SelectionShortcut::Copy => {
                        let _ = copy_selection(&state);
                    }
                    SelectionShortcut::SelectAll => select_all(&state),
                }
                if let Ok(args) = args.ok() {
                    let _ = args.SetHandled(true);
                }
            },
        ))?;
        // The registration lives with the accelerator, which the collection owns.
        let _ = revoker.into_token();
        installed.push(accelerator);
    }
    // Build the complete set before exposing any of it: a partially installed pair
    // would leave an unscoped accelerator on the control if a later step failed.
    let initial = accelerators.Size()?;
    for (appended, accelerator) in installed.iter().enumerate() {
        if let Err(error) = accelerators.Append(accelerator) {
            // Remove exactly the entries this call appended; never probe Size in a loop,
            // which could spin if the collection itself is failing.
            for _ in 0..appended {
                let _ = accelerators.RemoveAt(initial);
            }
            return Err(error);
        }
    }
    state.set_keyboard_accelerators(installed);
    Ok(())
}

/// Focuses the content sizer so the control-scoped accelerators work.
fn focus_view(state: &Rc<ViewState>) {
    if let Some(sizer) = state.content_sizer()
        && let Ok(element) = sizer.cast::<UIElement>()
        && element.Focus(FocusState::Pointer).unwrap_or(false)
    {
        return;
    }
    if let Some(object) = state.control_object()
        && let Ok(element) = object.cast::<UIElement>()
    {
        let _ = element.Focus(FocusState::Pointer);
    }
}

fn set_selection_highlight(state: &Rc<ViewState>, visible: bool) {
    let changed = {
        let mut selection = state.selection.borrow_mut();
        if selection.visible == visible {
            false
        } else {
            selection.visible = visible;
            true
        }
    };
    if changed {
        repaint(state);
    }
}

fn control_ui(state: &ViewState) -> Option<UIElement> {
    state
        .control_object()
        .and_then(|object| object.cast::<UIElement>().ok())
}

fn view_has_focus(state: &ViewState) -> bool {
    let focused = |element: &UIElement| {
        element
            .FocusState()
            .is_ok_and(|focus| focus != FocusState::Unfocused)
    };
    state
        .content_sizer()
        .and_then(|sizer| sizer.cast::<UIElement>().ok())
        .is_some_and(|sizer| focused(&sizer))
        || control_ui(state).is_some_and(|element| focused(&element))
}

fn context_flyout_is_open(state: &ViewState) -> bool {
    state.context_flyout_active.get()
        || control_ui(state)
            .and_then(|element| element.ContextFlyout().ok())
            .and_then(|flyout| flyout.IsOpen().ok())
            .unwrap_or(false)
}

/// The context flyout belongs to the application, so it can be assigned after the
/// template. Subscribe lazily when the menu is first requested.
fn ensure_context_flyout_subscription(state: &Rc<ViewState>) {
    if !state.context_flyout_revokers.borrow().is_empty() {
        return;
    }
    let Some(element) = control_ui(state) else {
        return;
    };
    let Ok(flyout) = element.ContextFlyout() else {
        return;
    };

    let weak_opened = Rc::downgrade(state);
    let opened = flyout.Opened(local_handler(move |_, _: Ref<IInspectable>| {
        if let Some(state) = weak_opened.upgrade() {
            state.context_flyout_active.set(true);
            set_selection_highlight(&state, true);
        }
    }));
    let weak_closed = Rc::downgrade(state);
    let closed = flyout.Closed(local_handler(move |_, _: Ref<IInspectable>| {
        if let Some(state) = weak_closed.upgrade() {
            state.context_flyout_active.set(false);
            if !view_has_focus(&state) {
                set_selection_highlight(&state, false);
            }
        }
    }));
    if let (Ok(opened), Ok(closed)) = (opened, closed) {
        let mut revokers = state.context_flyout_revokers.borrow_mut();
        revokers.push(opened);
        revokers.push(closed);
    }
}

fn begin_selection(state: &Rc<ViewState>, args: &PointerRoutedEventArgs) {
    if !state.is_text_selection_enabled() {
        return;
    }
    focus_view(state);
    let Some((view_x, view_y, pressed)) = pointer_viewport(state, args) else {
        return;
    };
    if !pressed {
        return;
    }
    // Any press dismisses the existing selection, even when it lands on blank space
    // outside every text layout.
    let had_selection = state.selection.borrow().is_active();
    if had_selection {
        state.selection.borrow_mut().clear();
        redraw(state);
    }
    let Some((x, y, _)) = pointer_position(state, args) else {
        return;
    };
    let Some(point) = state
        .document_layout
        .borrow()
        .as_ref()
        .and_then(|layout| selection::point_at(layout, x, y))
    else {
        return;
    };
    let mut current = state.selection.borrow_mut();
    current.anchor = Some(point);
    current.focus = Some(point);
    current.dragging = false;
    current.visible = true;
    current.press = Some((view_x, view_y));
    drop(current);
    // Do not capture or mark the pointer handled yet: a click must still reach Tapped.
    state.clear_hover_cursor();
}

fn end_selection(state: &Rc<ViewState>, args: &PointerRoutedEventArgs) {
    let (dragging, press) = {
        let current = state.selection.borrow();
        (current.dragging, current.press)
    };
    if !dragging && press.is_none() {
        return;
    }
    if !dragging {
        // A press without a drag is a click. Clear any selection that survived a press
        // outside the text layout, and repaint so the highlight disappears immediately.
        let had_selection = state.selection.borrow().is_active();
        state.selection.borrow_mut().clear();
        if had_selection {
            redraw(state);
        }
        state.clear_hover_cursor();
        return;
    }
    if let Some((x, y, _)) = pointer_position(state, args)
        && let Some(point) = state
            .document_layout
            .borrow()
            .as_ref()
            .and_then(|layout| selection::point_at(layout, x, y))
    {
        state.selection.borrow_mut().focus = Some(point);
    }
    {
        let mut current = state.selection.borrow_mut();
        current.dragging = false;
        current.press = None;
    }
    if let Some(sizer) = state.content_sizer()
        && let Ok(ui) = sizer.cast::<UIElement>()
    {
        let _ = ui.ReleasePointerCaptures();
    }
    state.clear_hover_cursor();
    let _ = args.SetHandled(true);
    redraw(state);
}

fn move_selection(state: &Rc<ViewState>, args: &PointerRoutedEventArgs) {
    let Some((x, y, pressed)) = pointer_viewport(state, args) else {
        return;
    };
    let dragging = state.selection.borrow().dragging;
    if !pressed {
        update_hover_cursor(state, x, y);
        return;
    }
    if !dragging {
        let Some((press_x, press_y)) = state.selection.borrow().press else {
            update_hover_cursor(state, x, y);
            return;
        };
        let dx = x - press_x;
        let dy = y - press_y;
        if dx * dx + dy * dy < DRAG_THRESHOLD * DRAG_THRESHOLD {
            update_hover_cursor(state, x, y);
            return;
        }
        state.selection.borrow_mut().dragging = true;
        if let Some(sizer) = state.content_sizer()
            && let Ok(ui) = sizer.cast::<UIElement>()
            && let Ok(pointer) = args.Pointer()
        {
            let _ = ui.CapturePointer(&pointer);
        }
    }
    let (x, y) = state.document_point_for_drag(x, y);
    let Some(point) = state
        .document_layout
        .borrow()
        .as_ref()
        .and_then(|layout| selection::point_at(layout, x, y))
    else {
        return;
    };
    let changed = {
        let mut current = state.selection.borrow_mut();
        if current.focus == Some(point) {
            false
        } else {
            current.focus = Some(point);
            true
        }
    };
    let _ = args.SetHandled(true);
    if changed {
        redraw(state);
    }
}

fn cancel_selection(state: &Rc<ViewState>) {
    let dragging = state.selection.borrow().dragging;
    {
        let mut current = state.selection.borrow_mut();
        current.dragging = false;
        current.press = None;
    }
    state.clear_hover_cursor();
    if let Some(sizer) = state.content_sizer()
        && let Ok(ui) = sizer.cast::<UIElement>()
    {
        let _ = ui.ReleasePointerCaptures();
    }
    if dragging {
        redraw(state);
    }
}

fn update_hover_cursor(state: &Rc<ViewState>, x: f32, y: f32) {
    let x = x + state.horizontal_scroll_offset();
    let y = y + state.scroll_offset();
    let link = {
        let layout = state.document_layout.borrow();
        layout
            .as_ref()
            .and_then(|layout| layout.link_at(x, y))
            .map(|link| Arc::clone(&link.source))
    };
    state.set_cursor_hand(link.is_some());
    if state.set_hover_link(link) {
        repaint(state);
    }
}

pub(crate) fn auto_scroll_changed(
    d: Ref<'_, DependencyObject>,
    e: Ref<'_, DependencyPropertyChangedEventArgs>,
) -> Result<()> {
    let enabled = e
        .as_ref()
        .and_then(|args| value::changed_new_value(args).ok())
        .and_then(|value| value::boolean(&value).ok())
        .unwrap_or(true);
    if let Some(object) = d.as_ref()
        && let Ok(marker) = object.cast::<MARKDOWN_VIEW_MARKER>()
    {
        let state = state_of(&marker);
        state.set_follow_suspended(false);
        state.set_follow_bottom(enabled);
        if !enabled {
            state.clear_scroll_target();
            state.end_scroll_to_end();
        }
        state.invalidate();
    }
    Ok(())
}

pub(crate) fn text_changed(
    d: Ref<'_, DependencyObject>,
    _e: Ref<'_, DependencyPropertyChangedEventArgs>,
) -> Result<()> {
    if let Some(object) = d.as_ref()
        && let Ok(marker) = object.cast::<MARKDOWN_VIEW_MARKER>()
    {
        let state = state_of(&marker);
        // A render publishes the raw append buffer to `Text`. That write is not an
        // app-side replacement, so it must not cancel the stream.
        if state.take_text_sync() || state.text_is_stream_source() {
            return Ok(());
        }
        state.reset_stream();
        // The callback also fires for bindings and SetText. Text now names a different
        // document, so release the old rendered tree even when no render follows.
        state.release_document_caches();
        state.bump_text_revision();
        state.invalidate();
    }
    Ok(())
}

pub(crate) fn image_provider_changed(
    d: Ref<'_, DependencyObject>,
    _e: Ref<'_, DependencyPropertyChangedEventArgs>,
) -> Result<()> {
    if let Some(object) = d.as_ref()
        && let Ok(marker) = object.cast::<MARKDOWN_VIEW_MARKER>()
    {
        let state = state_of(&marker);
        state.assets.borrow_mut().clear_images();
        state.invalidate();
    }
    Ok(())
}

pub(crate) fn base_url_changed(
    d: Ref<'_, DependencyObject>,
    _e: Ref<'_, DependencyPropertyChangedEventArgs>,
) -> Result<()> {
    if let Some(object) = d.as_ref()
        && let Ok(marker) = object.cast::<MARKDOWN_VIEW_MARKER>()
    {
        let state = state_of(&marker);
        state.refresh_base_url_cache();
        // Image asset ids include the base URL. Measured lazy slots recorded the
        // previous ids, so a load of the new ids would never invalidate them.
        // Rebuild the slot estimates; `prepare` then requests the new assets.
        *state.lazy_layout.borrow_mut() = None;
        state.invalidate();
    }
    Ok(())
}

impl IFrameworkElementOverrides_Impl for MarkdownView_Impl {
    fn OnApplyTemplate(&self) -> Result<()> {
        if let Some(inner) = self.state.get().base.get() {
            let base: IFrameworkElementOverrides = inner.cast()?;
            base.OnApplyTemplate()?;
        }
        on_apply_template(&self.state.get())
    }

    fn MeasureOverride(&self, available_size: &Size) -> Result<Size> {
        // An unbounded height is the measure signal for content sizing: the parent (a
        // StackPanel, a Grid Auto row, an AI chat list) scrolls, not this control. The
        // control then lays out the whole document at the available width and publishes
        // its height through the sizer. A bounded height keeps the scroll viewport.
        let content_sized = !available_size.height.is_finite()
            && available_size.width.is_finite()
            && available_size.width > 0.0;
        let state = self.state.get();
        let mode_changed = state.set_content_sized(content_sized);
        let needs_layout =
            content_sized && !state.is_dirty() && state.document_layout.borrow().is_none();
        if mode_changed || needs_layout {
            // The first content-sized measure happens before the control has a height.
            // The render pass is what lays the document out and sets the sizer height;
            // that invalidates measure and the parent remeasures to the content height.
            state.invalidate();
        }

        let measured = match self.state.get().base.get() {
            Some(inner) => inner
                .cast::<IFrameworkElementOverrides>()?
                .MeasureOverride(*available_size)?,
            None => *available_size,
        };
        // The control fills its slot. Capping the base result keeps a template that
        // remembers its old size from forcing the star column to stay wide.
        let final_size = Size {
            width: if available_size.width.is_finite() {
                measured.width.min(available_size.width).max(0.0)
            } else {
                measured.width
            },
            height: if available_size.height.is_finite() {
                measured.height.min(available_size.height).max(0.0)
            } else {
                measured.height
            },
        };
        Ok(final_size)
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

impl IUIElementOverrides_Impl for MarkdownView_Impl {
    fn OnCreateAutomationPeer(&self) -> Result<AutomationPeer> {
        super::automation::create_peer(self.state.get())
    }

    fn OnDisconnectVisualChildren(&self) -> Result<()> {
        match self.state.get().base.get() {
            Some(inner) => inner
                .cast::<IUIElementOverrides>()?
                .OnDisconnectVisualChildren(),
            None => Ok(()),
        }
    }

    fn FindSubElementsForTouchTargeting(
        &self,
        point: &Point,
        bounding_rect: &crate::bindings::Windows::Foundation::Rect,
    ) -> Result<windows_collections::IIterable<windows_collections::IIterable<Point>>> {
        match self.state.get().base.get() {
            Some(inner) => inner
                .cast::<IUIElementOverrides>()?
                .FindSubElementsForTouchTargeting(*point, *bounding_rect),
            None => Err(Error::from(E_NOTIMPL)),
        }
    }

    fn GetChildrenInTabFocusOrder(
        &self,
    ) -> Result<windows_collections::IIterable<DependencyObject>> {
        match self.state.get().base.get() {
            Some(inner) => inner
                .cast::<IUIElementOverrides>()?
                .GetChildrenInTabFocusOrder(),
            None => Err(Error::from(E_NOTIMPL)),
        }
    }

    fn OnKeyboardAcceleratorInvoked(
        &self,
        args: Ref<KeyboardAcceleratorInvokedEventArgs>,
    ) -> Result<()> {
        match self.state.get().base.get() {
            Some(inner) => inner
                .cast::<IUIElementOverrides>()?
                .OnKeyboardAcceleratorInvoked(args.as_ref()),
            None => Ok(()),
        }
    }

    fn OnProcessKeyboardAccelerators(
        &self,
        args: Ref<ProcessKeyboardAcceleratorEventArgs>,
    ) -> Result<()> {
        match self.state.get().base.get() {
            Some(inner) => inner
                .cast::<IUIElementOverrides>()?
                .OnProcessKeyboardAccelerators(args.as_ref()),
            None => Ok(()),
        }
    }

    fn OnBringIntoViewRequested(&self, e: Ref<BringIntoViewRequestedEventArgs>) -> Result<()> {
        match self.state.get().base.get() {
            Some(inner) => inner
                .cast::<IUIElementOverrides>()?
                .OnBringIntoViewRequested(e.as_ref()),
            None => Ok(()),
        }
    }

    fn PopulatePropertyInfoOverride(
        &self,
        property_name: &HSTRING,
        animation_property_info: Ref<AnimationPropertyInfo>,
    ) -> Result<()> {
        match self.state.get().base.get() {
            Some(inner) => inner
                .cast::<IUIElementOverrides>()?
                .PopulatePropertyInfoOverride(
                    &property_name.to_string_lossy(),
                    animation_property_info.as_ref(),
                ),
            None => Ok(()),
        }
    }
}

/// windows-bindgen has no `remove_Changed` wrapper; call the projected vtable directly.
pub(crate) fn remove_xaml_root_changed(root: &XamlRoot, token: i64) {
    unsafe {
        let _ = (windows_core::Interface::vtable(root).RemoveChanged)(
            windows_core::Interface::as_raw(root),
            token,
        );
    }
}

fn ensure_xaml_root_subscription(state: &Rc<ViewState>) {
    let Ok(object) = state.object() else {
        return;
    };
    let Ok(element) = object.cast::<UIElement>() else {
        return;
    };
    let Ok(root) = element.XamlRoot() else {
        return;
    };
    if state.has_xaml_root_subscription_for(&root) {
        return;
    }
    // Re-parenting can change the root; drop the old registration before subscribing.
    if let Some((old_root, token)) = state.take_xaml_root_subscription()
        && let Some(old_root) = old_root.upgrade()
    {
        remove_xaml_root_changed(&old_root, token);
    }
    let Ok(marker) = state.marker() else {
        return;
    };
    let Ok(weak) = marker.downgrade() else {
        return;
    };
    let Ok(weak_root) = root.downgrade() else {
        return;
    };
    let Ok(revoker) = root.Changed(local_handler(
        move |_: Ref<XamlRoot>, _: Ref<XamlRootChangedEventArgs>| {
            if let Some(marker) = weak.upgrade() {
                let state = state_of(&marker);
                state.reset_render_failures();
                schedule_resize(&state);
            }
        },
    )) else {
        return;
    };
    state.set_xaml_root_subscription(weak_root, revoker.into_token());
}

fn clear_template(state: &Rc<ViewState>) {
    // A captured pointer can outlive the template parts during unload or re-application.
    // Release it before dropping the sizer and its PointerCaptureLost handler.
    cancel_selection(state);
    state.stop_resize_timer();
    // CompositionTarget::Rendering is a process-wide frame source. Do not keep a
    // subscription alive when the template has no surface to paint.
    stop_animation_rendering(state);
    // The accelerators belong to the control for its lifetime, but their scope owner
    // must not keep the control reachable while its template is gone.
    state.clear_accelerator_scope();
    if let Some((root, token)) = state.take_xaml_root_subscription()
        && let Some(root) = root.upgrade()
    {
        remove_xaml_root_changed(&root, token);
    }
    state.set_last_sizer_height(-1.0);
    state.scroll_viewer.set(None);
    state.content_sizer.set(None);
    state.surface_host.set(None);
    state.revokers.borrow_mut().clear();
    state.context_flyout_revokers.borrow_mut().clear();
    state.context_flyout_active.set(false);
    *state.renderer.borrow_mut() = None;
    state.clear_hover_cursor();
    let _ = state.clear_hover_link();
}

fn on_apply_template(state: &Rc<ViewState>) -> Result<()> {
    let result = on_apply_template_core(state);
    if result.is_err() {
        // Template application is transactional from the state's point of view. If a
        // required event hookup fails midway, do not retain a mixture of old and new
        // template parts or leave the previous revokers attached.
        clear_template(state);
    }
    result
}

struct TemplateParts {
    scroll: ScrollViewer,
    sizer: Grid,
    host: Grid,
}

/// Resolves the required template children, clearing partial templates.
fn resolve_template_parts(
    state: &Rc<ViewState>,
    protected: &IControlProtected,
) -> Result<Option<TemplateParts>> {
    let Ok(scroll) = protected
        .GetTemplateChild(SCROLL_VIEWER)
        .and_then(|part| part.cast::<ScrollViewer>())
    else {
        clear_template(state);
        return Ok(None);
    };
    let Ok(sizer) = protected
        .GetTemplateChild(CONTENT_SIZER)
        .and_then(|part| part.cast::<Grid>())
    else {
        clear_template(state);
        return Ok(None);
    };
    let Ok(host) = protected
        .GetTemplateChild(SURFACE_HOST)
        .and_then(|part| part.cast::<Grid>())
    else {
        clear_template(state);
        return Ok(None);
    };
    Ok(Some(TemplateParts {
        scroll,
        sizer,
        host,
    }))
}

fn on_apply_template_core(state: &Rc<ViewState>) -> Result<()> {
    state.reset_render_failures();
    // A tab can be detached while the window theme changes, so this element may not see
    // ActualThemeChanged until it is reattached. Resolve the palette on every load.
    state.mark_palette_dirty();
    let object = state.object()?;
    let protected: IControlProtected = object.cast()?;
    let Some(TemplateParts {
        scroll,
        sizer,
        host,
    }) = resolve_template_parts(state, &protected)?
    else {
        return Ok(());
    };

    let sizer_input: UIElement = sizer.cast()?;
    // The sizer is the focus target for selection: pressing anywhere in the document
    // focuses it, which activates the control-scoped Ctrl+C/Ctrl+A accelerators.
    if let Ok(element) = sizer.cast::<IFrameworkElement>() {
        let _ = element.SetAllowFocusOnInteraction(true);
    }
    let _ = sizer_input.SetIsTabStop(state.is_text_selection_enabled());

    state.scroll_viewer.set(Some(scroll.clone()));
    state.content_sizer.set(Some(sizer));
    state.surface_host.set(Some(host.clone()));

    let marker: MARKDOWN_VIEW_MARKER = object.cast()?;
    let weak = marker.downgrade()?;
    let mut revokers = Vec::new();
    subscribe_scroll_events(&weak, &scroll, &host, &mut revokers)?;
    subscribe_sizer_events(&weak, &sizer_input, &mut revokers)?;

    let control_input: UIElement = object.cast()?;
    install_control_events(state, &object, &control_input)?;
    install_tap_handler(state, &control_input)?;
    ensure_context_flyout_subscription(state);

    *state.revokers.borrow_mut() = revokers;
    if let Ok(scope) = object.cast::<DependencyObject>() {
        state.attach_accelerator_scope(&scope);
    }
    render_now(state);
    Ok(())
}

/// Whether a ScrollViewer offset change is the user scrolling away from the bottom.
/// Layout settling can move the offset up while the view remains at the bottom.
fn user_left_bottom(scrolled_up: bool, at_bottom: bool, has_anchor_target: bool) -> bool {
    scrolled_up && !at_bottom && !has_anchor_target
}

fn subscribe_scroll_events(
    weak: &Weak<MARKDOWN_VIEW_MARKER>,
    scroll: &ScrollViewer,
    host: &Grid,
    revokers: &mut Vec<EventRevoker>,
) -> Result<()> {
    let weak_view = weak.clone();
    revokers.push(scroll.ViewChanged(local_handler(
        move |_, _: Ref<ScrollViewerViewChangedEventArgs>| {
            if let Some(marker) = weak_view.upgrade() {
                let state = state_of(&marker);
                // A downward move can be our follow/settle scroll; an upward move is the
                // user taking control, so stop pulling the view back to the end.
                let anchor_target = state.take_anchor_scroll_target();
                let offset = state.scroll_offset();
                let scrollable = state
                    .scroll_viewer()
                    .and_then(|scroll| scroll.ScrollableHeight().ok())
                    .unwrap_or(0.0) as f32;
                let at_bottom = scrollable <= 1.0 || scrollable - offset <= 1.0;
                let scrolled_up = state.observe_scroll_offset(offset);
                // A shrinking layout clamps the offset upward while the user is still at the
                // bottom; only a scroll that actually leaves the bottom is user intent.
                if user_left_bottom(scrolled_up, at_bottom, anchor_target.is_some()) {
                    if state.follow_bottom() {
                        state.set_follow_suspended(true);
                    }
                    state.set_follow_bottom(false);
                    state.clear_scroll_target();
                    state.end_scroll_to_end();
                }
                // Once the user drags back to the bottom, resume an auto-scroll that their
                // earlier upward gesture suspended.
                if anchor_target.is_none()
                    && !scrolled_up
                    && at_bottom
                    && state.follow_suspended()
                    && state.auto_scroll_to_end()
                {
                    state.set_follow_suspended(false);
                    state.set_follow_bottom(true);
                }
                // Our own anchor correction leaves the content in place, so the snapshot is
                // already valid; only repaint instead of promoting/trimming everything again.
                if anchor_target.is_some_and(|target| (offset - target).abs() < 0.5) {
                    redraw_impl(&state, false);
                    return;
                }
                // The content can move under a stationary pointer; don't retain a hover
                // state for a link that is no longer beneath it.
                state.clear_hover_cursor();
                state.clear_hover_link();
                redraw(&state);
            }
        },
    ))?);

    let weak_size = weak.clone();
    let scroll_element: IFrameworkElement = scroll.cast()?;
    revokers.push(scroll_element.SizeChanged(local_handler(
        move |_, _: Ref<SizeChangedEventArgs>| {
            if let Some(marker) = weak_size.upgrade() {
                schedule_resize(&state_of(&marker));
            }
        },
    ))?);

    let weak_host = weak.clone();
    if let Ok(framework) = host.cast::<IFrameworkElement>() {
        revokers.push(framework.SizeChanged(local_handler(
            move |_, _: Ref<SizeChangedEventArgs>| {
                if let Some(marker) = weak_host.upgrade() {
                    schedule_resize(&state_of(&marker));
                }
            },
        ))?);
    }
    Ok(())
}

fn subscribe_sizer_events(
    weak: &Weak<MARKDOWN_VIEW_MARKER>,
    sizer_input: &UIElement,
    revokers: &mut Vec<EventRevoker>,
) -> Result<()> {
    // The content sizer is the hit-test source inside the ScrollViewer: a transparent
    // background makes it receive pointer events without hiding the composition surface.
    let weak_press = weak.clone();
    revokers.push(sizer_input.PointerPressed(local_handler(
        move |_, args: Ref<PointerRoutedEventArgs>| {
            if let Some(marker) = weak_press.upgrade()
                && let Ok(args) = args.ok()
            {
                begin_selection(&state_of(&marker), args);
            }
        },
    ))?);

    // PointerMoved is handled on the control below; registering it on the sizer too
    // would invoke move_selection twice because the event bubbles to the control.

    let weak_release = weak.clone();
    revokers.push(sizer_input.PointerReleased(local_handler(
        move |_, args: Ref<PointerRoutedEventArgs>| {
            if let Some(marker) = weak_release.upgrade()
                && let Ok(args) = args.ok()
            {
                end_selection(&state_of(&marker), args);
            }
        },
    ))?);

    let weak_exit = weak.clone();
    revokers.push(sizer_input.PointerExited(local_handler(
        move |_, _: Ref<PointerRoutedEventArgs>| {
            if let Some(marker) = weak_exit.upgrade() {
                let state = state_of(&marker);
                state.clear_hover_cursor();
                if state.clear_hover_link() {
                    repaint(&state);
                }
            }
        },
    ))?);

    let weak_cancel = weak.clone();
    revokers.push(sizer_input.PointerCanceled(local_handler(
        move |_, _: Ref<PointerRoutedEventArgs>| {
            if let Some(marker) = weak_cancel.upgrade() {
                cancel_selection(&state_of(&marker));
            }
        },
    ))?);

    let weak_lost = weak.clone();
    revokers.push(sizer_input.PointerCaptureLost(local_handler(
        move |_, _: Ref<PointerRoutedEventArgs>| {
            if let Some(marker) = weak_lost.upgrade() {
                cancel_selection(&state_of(&marker));
            }
        },
    ))?);
    Ok(())
}

fn install_control_events(
    state: &Rc<ViewState>,
    object: &IInspectable,
    control_input: &UIElement,
) -> Result<()> {
    if state.control_events_registered() {
        return Ok(());
    }
    // Keep temporary revokers until every handler is installed: if a later registration
    // fails, dropping them removes the earlier ones so a retry cannot register duplicates.
    // Once complete they become raw tokens, because a stored revoker would form
    // control -> state -> revoker -> control. The sender is the control, so no weak
    // capture is needed.
    let framework = object.cast::<IFrameworkElement>().ok();
    let mut unloaded = None;
    let mut loaded = None;
    if let Some(framework) = &framework {
        unloaded = Some(framework.Unloaded(local_handler(
            move |sender: Ref<IInspectable>, _: Ref<RoutedEventArgs>| {
                if let Some(state) = sender.as_ref().and_then(try_state_of) {
                    // A template child can reference its parent, so drop it while unloaded.
                    clear_template(&state);
                }
            },
        ))?);
        loaded = Some(framework.Loaded(local_handler(
            move |sender: Ref<IInspectable>, _: Ref<RoutedEventArgs>| {
                if let Some(state) = sender.as_ref().and_then(try_state_of) {
                    // Rebuild after Unloaded; OnApplyTemplate retries if parts are missing.
                    let _ = on_apply_template(&state);
                }
            },
        ))?);
    }

    // Keep drag handlers on the control so selection can continue below the sizer.
    let moved = control_input.PointerMoved(local_handler(
        move |sender: Ref<IInspectable>, args: Ref<PointerRoutedEventArgs>| {
            if let Some(state) = sender.as_ref().and_then(try_state_of)
                && let Ok(args) = args.ok()
            {
                move_selection(&state, args);
            }
        },
    ))?;
    let released = control_input.PointerReleased(local_handler(
        move |sender: Ref<IInspectable>, args: Ref<PointerRoutedEventArgs>| {
            if let Some(state) = sender.as_ref().and_then(try_state_of)
                && let Ok(args) = args.ok()
            {
                end_selection(&state, args);
            }
        },
    ))?;
    let got_focus = control_input.GotFocus(local_handler(
        move |sender: Ref<IInspectable>, _: Ref<RoutedEventArgs>| {
            if let Some(state) = sender.as_ref().and_then(try_state_of) {
                set_selection_highlight(&state, true);
            }
        },
    ))?;
    let lost_focus = control_input.LostFocus(local_handler(
        move |sender: Ref<IInspectable>, _: Ref<RoutedEventArgs>| {
            let Some(state) = sender.as_ref().and_then(try_state_of) else {
                return;
            };
            if context_flyout_is_open(&state) {
                ensure_context_flyout_subscription(&state);
            } else {
                set_selection_highlight(&state, false);
            }
        },
    ))?;
    let context_requested = control_input.ContextRequested(local_handler(
        move |sender: Ref<UIElement>, _: Ref<ContextRequestedEventArgs>| {
            let Some(state) = sender.as_ref().and_then(try_state_of) else {
                return;
            };
            if control_ui(&state)
                .and_then(|element| element.ContextFlyout().ok())
                .is_none()
            {
                return;
            }
            state.context_flyout_active.set(true);
            ensure_context_flyout_subscription(&state);
            set_selection_highlight(&state, true);
        },
    ))?;
    let context_canceled = control_input.ContextCanceled(local_handler(
        move |sender: Ref<UIElement>, _: Ref<RoutedEventArgs>| {
            if let Some(state) = sender.as_ref().and_then(try_state_of) {
                state.context_flyout_active.set(false);
                if !view_has_focus(&state) {
                    set_selection_highlight(&state, false);
                }
            }
        },
    ))?;

    if let Some(revoker) = unloaded {
        let _ = revoker.into_token();
    }
    if let Some(revoker) = loaded {
        let _ = revoker.into_token();
    }
    let _ = moved.into_token();
    let _ = released.into_token();
    let _ = got_focus.into_token();
    let _ = lost_focus.into_token();
    let _ = context_requested.into_token();
    let _ = context_canceled.into_token();
    state.mark_control_events_registered();
    Ok(())
}

fn install_tap_handler(state: &Rc<ViewState>, control_input: &UIElement) -> Result<()> {
    if state.tap_registered() {
        return Ok(());
    }
    let tap = control_input.Tapped(local_handler(
        move |sender: Ref<IInspectable>, args: Ref<TappedRoutedEventArgs>| {
            let Some(state) = sender.as_ref().and_then(try_state_of) else {
                return;
            };
            if state.selection.borrow().is_active() {
                return;
            }
            let Ok(args) = args.ok() else {
                return;
            };
            let Some(scroll) = state.scroll_viewer() else {
                return;
            };
            let Ok(scroll_element) = scroll.cast::<UIElement>() else {
                return;
            };
            let Ok(point) = args.GetPosition(&scroll_element) else {
                return;
            };
            let y = point.y + state.scroll_offset();
            let x = point.x + state.horizontal_scroll_offset();
            let url = state
                .document_layout
                .borrow()
                .as_ref()
                .and_then(|layout| layout.link_at(x, y))
                .map(|link| link.url.clone());
            let Some(url) = url else {
                return;
            };
            if let Some(fragment) = url.strip_prefix('#')
                && scroll_to_anchor(&state, fragment)
            {
                let _ = args.SetHandled(true);
                return;
            }
            let _ = args.SetHandled(true);
            if let Ok(uri) = crate::extension::get_uri(&url, &state.base_url()) {
                let args: IInspectable = LinkClickedEventArgs::new(Some(uri.clone())).into();
                if !state.invoke_handlers(&args) {
                    let _ = Launcher::LaunchUriAsync(&uri);
                }
            }
        },
    ))?;
    let _ = tap.into_token();
    state.mark_tap_registered();
    Ok(())
}

/// Scrolls vertically without changing the horizontal offset. Programmatic corrections
/// always run immediately: overlapping animated corrections would race with the user's
/// scroll and make a large document feel jerky.
fn scroll_vertical(scroll: &ScrollViewer, vertical: f64) -> bool {
    scroll
        .ChangeViewWithOptionalAnimation(None, Some(vertical), None, true)
        .is_ok()
}

/// Scrolls to an in-page anchor; false when it is not part of this document.
fn scroll_to_anchor(state: &Rc<ViewState>, fragment: &str) -> bool {
    state.flush_render();
    let decoded = crate::extension::percent_decode(fragment);
    let target = if decoded.is_empty() && fragment.is_empty() {
        Some(0.0)
    } else {
        anchor_target(state, &decoded, fragment)
    };
    let Some(target) = target else {
        return false;
    };
    let Some(scroll) = state.scroll_viewer() else {
        return false;
    };
    if state.follow_bottom() {
        state.set_follow_suspended(true);
    }
    state.set_follow_bottom(false);
    scroll_vertical(&scroll, target as f64)
}

/// Resolves an in-page anchor against the current lazy slots.
fn anchor_target(state: &ViewState, decoded: &str, fragment: &str) -> Option<f32> {
    let lazy_target = state.lazy_layout.borrow().as_ref().and_then(|lazy| {
        let document = lazy.document()?;
        lazy.anchor_position(document, decoded)
            .or_else(|| lazy.anchor_position(document, fragment))
    });
    lazy_target.or_else(|| {
        let layout = state.document_layout.borrow();
        layout.as_ref().and_then(|layout| {
            layout
                .anchors
                .get(decoded)
                .or_else(|| layout.anchors.get(fragment))
                .copied()
        })
    })
}

fn pointer_viewport(state: &ViewState, args: &PointerRoutedEventArgs) -> Option<(f32, f32, bool)> {
    let scroll = state.scroll_viewer()?;
    let scroll_element: UIElement = scroll.cast().ok()?;
    let point = args.GetCurrentPoint(&scroll_element).ok()?;
    let position = point.Position().ok()?;
    let properties = point.Properties().ok()?;
    let right = properties.IsRightButtonPressed().unwrap_or(false);
    let middle = properties.IsMiddleButtonPressed().unwrap_or(false);
    let pressed = !right
        && !middle
        && (properties.IsLeftButtonPressed().unwrap_or(false)
            || point.IsInContact().unwrap_or(false));
    Some((position.x, position.y, pressed))
}

fn pointer_position(state: &ViewState, args: &PointerRoutedEventArgs) -> Option<(f32, f32, bool)> {
    let (x, y, pressed) = pointer_viewport(state, args)?;
    Some((
        x + state.horizontal_scroll_offset(),
        y + state.scroll_offset(),
        pressed,
    ))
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
        && let Ok(marker) = object.cast::<MARKDOWN_VIEW_MARKER>()
    {
        let state = state_of(&marker);
        state.set_selection_accelerators_enabled(enabled);
        if let Some(sizer) = state.content_sizer()
            && let Ok(element) = sizer.cast::<UIElement>()
        {
            // Ctrl+A/C only reach the view while its content can take focus.
            let _ = element.SetIsTabStop(enabled);
        }
        if !enabled {
            state.selection.borrow_mut().clear();
        }
        redraw(&state);
    }
    Ok(())
}

pub(crate) fn select_all(state: &Rc<ViewState>) {
    if !state.is_text_selection_enabled() {
        return;
    }
    state.flush_render();
    let mut current = state.selection.borrow_mut();
    current.anchor = None;
    current.focus = None;
    current.dragging = false;
    // No layout promotion: Copy reads Document::rendered_wide() and the visible
    // snapshot paints the full selection.
    current.select_all = true;
    current.visible = true;
    drop(current);
    redraw(state);
}

pub(crate) fn clear_selection(state: &Rc<ViewState>) {
    state.selection.borrow_mut().clear();
    redraw(state);
}

pub(crate) fn can_copy(state: &Rc<ViewState>) -> bool {
    if !state.is_text_selection_enabled() {
        return false;
    }
    state.flush_render();
    let selection = state.selection.borrow();
    if !selection.is_active() {
        return false;
    }
    // A lazy selection can span slots that are not measured for the current viewport.
    // Enabling Copy must not depend on the visible snapshot; copy promotes the selected
    // range itself when invoked.
    state
        .rendered_document
        .borrow()
        .as_ref()
        .is_some_and(|document| document.has_text())
}

/// Drives an explicit ScrollToEnd until the lazy layout's height and the ScrollViewer's
/// extent agree. This is deliberately command-scoped: ordinary scrolling never runs it.
fn drive_scroll_to_end(state: &Rc<ViewState>, scroll: Option<&ScrollViewer>, document_height: f32) {
    if !state.scroll_to_end_active() {
        return;
    }
    let Some(scroll) = scroll else {
        state.end_scroll_to_end();
        return;
    };
    let viewport_height = scroll.ViewportHeight().unwrap_or(0.0) as f32;
    let desired = (document_height - viewport_height).max(0.0);
    let scrollable = scroll.ScrollableHeight().unwrap_or(0.0) as f32;
    let offset = scroll.VerticalOffset().unwrap_or(0.0) as f32;
    if scrollable + 0.5 >= desired && offset + 0.5 >= desired {
        state.end_scroll_to_end();
        return;
    }
    if !state.take_scroll_to_end_attempt() {
        state.end_scroll_to_end();
        return;
    }
    let _ = scroll_vertical(scroll, document_height as f64);
    state.invalidate();
}

pub(crate) fn scroll_to_end(state: &Rc<ViewState>) -> Result<()> {
    state.flush_render();
    if state.scroll_viewer().is_none() {
        return Ok(());
    }
    state.begin_scroll_to_end();
    // The render applies the target after layout and keeps correcting while lazy height
    // estimates settle. Doing it here would race a second ChangeView.
    state.invalidate();
    Ok(())
}

/// Builds a snapshot that covers the selected slot range. Normal rendering promotes only
/// the viewport; Copy is the one operation that needs every selected block's text.
fn selection_layout(state: &Rc<ViewState>) -> Option<DocumentLayout> {
    let range = selection_slot_range(state)?;
    let document = state.rendered_document.borrow().as_ref().map(Rc::clone)?;
    let palette = state.resolved_palette();
    let base_url = state.base_url();
    let assets = state.assets.borrow();
    let mut text_system = state.text_system.borrow_mut();
    let mut lazy_guard = state.lazy_layout.borrow_mut();
    let lazy = lazy_guard.as_mut()?;
    if !lazy.belongs_to(document.as_ref()) {
        return None;
    }
    // A zero viewport promotes only the requested range, not the slots between it.
    Some(lazy.snapshot_keep(
        document.as_ref(),
        &palette,
        &assets,
        &base_url,
        &mut text_system,
        0.0,
        0.0,
        0.0,
        Some(range),
    ))
}

pub(crate) fn copy_selection(state: &Rc<ViewState>) -> Result<()> {
    if !state.is_text_selection_enabled() {
        return Ok(());
    }
    state.flush_render();
    let selection = state.selection.borrow();
    let text = if selection.select_all {
        state
            .document_cache
            .borrow()
            .as_ref()
            .map(|(_, document)| document.rendered_wide())
            .unwrap_or_default()
    } else if !selection.is_active() {
        Vec::new()
    } else if let Some(layout) = selection_layout(state) {
        selection::selected_wide(&layout, &selection)
    } else {
        let layout = state.document_layout.borrow();
        let Some(layout) = layout.as_ref() else {
            return Ok(());
        };
        selection::selected_wide(layout, &selection)
    };
    drop(selection);
    if text.is_empty() {
        return Ok(());
    }
    let package = DataPackage::new()?;
    set_data_package_text_wide(&package, &HSTRING::from_wide(&text))?;
    Clipboard::SetContent(&package)?;
    // Copy may have measured off-screen slots for the selected range. Let the coalesced
    // render republish the viewport snapshot and the sizer against the updated layout.
    state.invalidate();
    Ok(())
}

/// Repaints immediately and reflows once the resize settles.
fn schedule_resize(state: &Rc<ViewState>) {
    let Some(host) = state.surface_host() else {
        return;
    };
    let (width, height) = host_size(&host);
    if width < 1.0 || (height < 1.0 && !state.is_content_sized()) {
        return;
    }
    state.reset_render_failures();
    if state.last_scheduled_size() != (width, height) {
        state.set_last_scheduled_size((width, height));
        redraw(state);
    }
    if !state.schedule_resize_layout() {
        // Timer creation can fail before the control's dispatcher is available; fall
        // back to the ordinary coalesced render rather than never reflowing.
        state.invalidate();
    }
}

pub(crate) fn on_resize_settled(state: &Rc<ViewState>) {
    let Some(host) = state.surface_host() else {
        return;
    };
    let (width, height) = host_size(&host);
    if width < 16.0 || (height < 1.0 && !state.is_content_sized()) {
        return;
    }
    if state.is_dirty() {
        // A text/image/theme render is already queued; it will lay out at this size.
        state.invalidate();
        return;
    }
    let scale = state.rasterization_scale();
    if (state.last_layout_width() - width).abs() > 0.5
        || state.last_scale() != scale
        || state.document_layout.borrow().is_none()
    {
        state.invalidate();
        return;
    }
    sync_sizer_height(state, state.document_height());
    redraw(state);
}

fn target_sizer_height(document_height: f32, viewport_height: f32, content_sized: bool) -> f32 {
    if content_sized {
        document_height
    } else {
        document_height.max(viewport_height)
    }
}

fn sync_sizer_height(state: &Rc<ViewState>, document_height: f32) -> bool {
    // The sizer is a bare template Grid; this pass always assigns its extent, so the
    // template does not need an initial Height.
    let Some(scroll) = state.scroll_viewer() else {
        return false;
    };
    let viewport_height = scroll.ViewportHeight().unwrap_or(0.0) as f32;
    let sizer_height =
        target_sizer_height(document_height, viewport_height, state.is_content_sized());
    if (sizer_height - state.last_sizer_height()).abs() < 0.01 {
        return false;
    }
    let Some(sizer) = state.content_sizer() else {
        return false;
    };
    let Ok(framework) = sizer.cast::<IFrameworkElement>() else {
        return false;
    };
    if framework.SetHeight(sizer_height as f64).is_err() {
        return false;
    }
    // Record only after the height was accepted. A failed set must be retried by the
    // next layout pass instead of being treated as already synchronized.
    state.set_last_sizer_height(sizer_height);
    // Do not force UpdateLayout here: this is called from scroll/size callbacks, and a
    // synchronous measure/arrange can re-enter ViewChanged. The next dispatcher turn
    // reads the committed extent; follow rendering retries once when it was still stale.
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParseSchedule {
    /// A worker was started for this request.
    Started,
    /// A worker for the same request is already in flight.
    Pending,
    /// The request could not be scheduled; the caller may parse synchronously.
    Failed,
}

fn schedule_parse(state: &Rc<ViewState>, source: &SourceText, revision: u64) -> ParseSchedule {
    // Running a full parse per streaming chunk wastes CPU: an older worker would keep
    // parsing text nobody will display. Coalesce: the in-flight result lands first, and
    // the render it invalidates schedules one parse for the latest source.
    if state.has_pending_parse() {
        return ParseSchedule::Pending;
    }
    let key = DocumentKey::Stream(revision);
    let generation = state.begin_parse(key);
    let Ok(marker) = state.marker() else {
        // Nothing was scheduled; allow the caller's synchronous fallback instead of
        // leaving the pending flag set, which would suppress every later worker parse.
        state.cancel_parse();
        return ParseSchedule::Failed;
    };
    let Ok(weak) = marker.downgrade().map(UiWeak::new) else {
        state.cancel_parse();
        return ParseSchedule::Failed;
    };
    let Ok(dispatcher) = DispatcherQueue::GetForCurrentThread() else {
        state.cancel_parse();
        return ParseSchedule::Failed;
    };
    // Validate the interface on the UI thread; the worker casts again because the raw
    // interface is not `Send` in this projection, while `DispatcherQueue` is agile.
    if dispatcher.cast::<IDispatcherQueue>().is_err() {
        state.cancel_parse();
        return ParseSchedule::Failed;
    }
    let worker_source = source.snapshot();
    let session = state.stream_session();
    let _ = windows_future::IAsyncAction::spawn(move || {
        let Ok(queue) = dispatcher.cast::<IDispatcherQueue>() else {
            return Ok(());
        };
        let parsed = document::parse_wide(&worker_source);
        let payload = Mutex::new(Some((generation, parsed)));
        let handler = DispatcherQueueHandler::new(move || {
            let Some((generation, parsed)) =
                payload.lock().ok().and_then(|mut payload| payload.take())
            else {
                return;
            };
            let Some(marker) = weak.upgrade() else {
                return;
            };
            let state = state_of(&marker);
            if state.parse_generation() != generation || state.stream_session() != session {
                return;
            }
            // The stream may have grown while this worker was parsing. The parsed revision is
            // still a valid prefix of the append-only stream, so publish it as a
            // provisional snapshot; the render it wakes schedules a worker for the latest
            // revision. Discarding every stale result would freeze the layout at the
            // pre-async revision until the stream ended.
            state.finish_parse(DocumentKey::Stream(revision), Rc::new(parsed));
            state.invalidate();
        });
        enqueue_result(&queue, &handler);
        Ok(())
    });
    ParseSchedule::Started
}

/// Enqueues a worker result. The queue only rejects work while it is shutting down; retry
/// briefly so a transient failure does not strand the asset/parse in a pending state.
fn enqueue_result(queue: &IDispatcherQueue, handler: &DispatcherQueueHandler) {
    for attempt in 0..3 {
        if queue.TryEnqueue(handler).is_ok_and(|queued| queued) {
            return;
        }
        if attempt < 2 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

/// Parses a large static HSTRING on a worker; the document keeps ranges into it.
fn schedule_parse_hstring(
    state: &Rc<ViewState>,
    key: DocumentKey,
    text: &HSTRING,
) -> ParseSchedule {
    if state.has_pending_parse() {
        return if state.pending_parse_key().as_ref() == Some(&key) {
            ParseSchedule::Pending
        } else {
            // A stale stream/static parse is in flight. The caller cancels it and parses
            // synchronously so the new revision is not stamped with an older document.
            ParseSchedule::Failed
        };
    }
    let generation = state.begin_parse(key.clone());
    let Ok(marker) = state.marker() else {
        state.cancel_parse();
        return ParseSchedule::Failed;
    };
    let Ok(weak) = marker.downgrade().map(UiWeak::new) else {
        state.cancel_parse();
        return ParseSchedule::Failed;
    };
    let Ok(dispatcher) = DispatcherQueue::GetForCurrentThread() else {
        state.cancel_parse();
        return ParseSchedule::Failed;
    };
    if dispatcher.cast::<IDispatcherQueue>().is_err() {
        state.cancel_parse();
        return ParseSchedule::Failed;
    }
    let worker_text = text.clone();
    let _ = windows_future::IAsyncAction::spawn(move || {
        let Ok(queue) = dispatcher.cast::<IDispatcherQueue>() else {
            return Ok(());
        };
        let parsed = document::parse_hstring(&worker_text);
        let payload = Mutex::new(Some((generation, key, parsed)));
        let handler = DispatcherQueueHandler::new(move || {
            let Some((generation, key, parsed)) =
                payload.lock().ok().and_then(|mut payload| payload.take())
            else {
                return;
            };
            let Some(marker) = weak.upgrade() else {
                return;
            };
            let state = state_of(&marker);
            if state.parse_generation() != generation {
                return;
            }
            state.finish_parse(key, Rc::new(parsed));
            state.invalidate();
        });
        enqueue_result(&queue, &handler);
        Ok(())
    });
    ParseSchedule::Started
}

/// Returns the static document for the current `Text` revision.
fn load_static_document(state: &Rc<ViewState>) -> Rc<document::Document> {
    let revision = state.text_revision();
    if let Some((DocumentKey::Static(cached_revision), document)) =
        state.document_cache.borrow().as_ref()
        && *cached_revision == revision
    {
        return Rc::clone(document);
    }
    let Some(text) = state.string(&properties::TEXT).ok() else {
        return Rc::new(document::Document::default());
    };
    state.set_static_text_len(text.len());
    let scheduled = text.len() >= ASYNC_PARSE_THRESHOLD
        && schedule_parse_hstring(state, DocumentKey::Static(revision), &text)
            != ParseSchedule::Failed;
    if scheduled {
        // The worker owns the new revision. Return the last document as a placeholder
        // without re-stamping it as `Static(revision)`: the cache must keep the real key
        // of whatever document it actually contains.
        return state
            .document_cache
            .borrow()
            .as_ref()
            .map(|(_, document)| Rc::clone(document))
            .unwrap_or_else(|| Rc::new(document::Document::default()));
    }
    state.cancel_parse();
    let document = Rc::new(document::parse_hstring(&text));
    *state.document_cache.borrow_mut() =
        Some((DocumentKey::Static(revision), Rc::clone(&document)));
    document
}

/// The document this render shows, plus the facts the layout pass needs to reuse work.
struct RenderDocument {
    document: Rc<document::Document>,
    /// Leading blocks whose parsed content and measured slots did not change.
    preserve_blocks: usize,
    /// True while the source is the append buffer rather than the `Text` property.
    incremental: bool,
    /// Source length, used to choose between eager and lazy layout.
    source_len: usize,
}

/// Selects the document for one render. Static `Text` is parsed straight from its
/// HSTRING; a stream first completes its unstable tail, then either reuses the cached
/// revision, updates only the newly stable prefix and tail, or hands a large revision to a
/// worker and keeps the previous document as a provisional frame.
fn resolve_render_document(state: &Rc<ViewState>) -> RenderDocument {
    let stream_source = state.stream_source();
    let incremental = stream_source.is_some();
    // Static text is parsed straight from its HSTRING by `load_static_document`, so
    // normal text nodes retain source ranges instead of owning copies. Streaming takes
    // a snapshot of its growable UTF-16 buffer instead.
    let stream_revision = state.stream_revision();
    let source: SourceText = if let Some(raw_source) = &stream_source {
        state
            .stream_state
            .borrow_mut()
            .completed_source(raw_source, stream_revision)
    } else {
        state.stream_state.borrow_mut().reset();
        SourceText::empty()
    };
    let mut preserve_blocks = 0;
    let cached_document = state
        .document_cache
        .borrow()
        .as_ref()
        .filter(|(cached, _)| {
            matches!(cached, DocumentKey::Stream(cached) if *cached == stream_revision)
        })
        .map(|(_, document)| Rc::clone(document));
    let document = if !incremental {
        load_static_document(state)
    } else if let Some(document) = cached_document {
        document
    } else if incremental
        && source.len() >= ASYNC_PARSE_THRESHOLD
        && source
            .len()
            .saturating_sub(state.stream_state.borrow().stable_prefix_len())
            >= ASYNC_PARSE_THRESHOLD
        && schedule_parse(state, &source, stream_revision) != ParseSchedule::Failed
    {
        // Keep the stable-prefix tracker across the worker. It refers to the same
        // append-only raw source, so the next chunk can still parse only its tail instead
        // of forcing another full-document parse.
        state
            .document_cache
            .borrow()
            .as_ref()
            .map(|(_, document)| Rc::clone(document))
            .unwrap_or_else(|| Rc::new(document::Document::default()))
    } else {
        let mut update = if let Some(raw_source) = &stream_source {
            state
                .stream_state
                .borrow()
                .prepare(raw_source.as_slice(), &source)
        } else {
            None
        };
        if incremental && update.is_none() {
            // A document-wide dependency can make an otherwise frozen prefix unsafe.
            state.stream_state.borrow_mut().reset();
            update = state.stream_state.borrow().prepare(
                stream_source
                    .as_ref()
                    .expect("an incremental source")
                    .as_slice(),
                &source,
            );
        }
        let tail_len = update
            .map(|update| source.len().saturating_sub(update.previous_stable_len))
            .unwrap_or(source.len());
        let schedule = if source.len() >= ASYNC_PARSE_THRESHOLD && tail_len >= ASYNC_PARSE_THRESHOLD
        {
            schedule_parse(state, &source, stream_revision)
        } else {
            ParseSchedule::Failed
        };
        if schedule != ParseSchedule::Failed {
            // The worker parses the complete source. Keep the prefix tracker; a later
            // chunk can still update only the tail and reuse the document's blocks.
            state
                .document_cache
                .borrow()
                .as_ref()
                .map(|(_, document)| Rc::clone(document))
                .unwrap_or_else(|| Rc::new(document::Document::default()))
        } else if let Some(update) = update.filter(|_| incremental) {
            state.cancel_parse();
            let previous_rendered = state.rendered_document.borrow_mut().take();
            let mut cache = state.document_cache.borrow_mut();
            let can_mutate = previous_rendered.as_ref().is_none_or(|rendered| {
                cache
                    .as_ref()
                    .is_some_and(|(_, cached)| Rc::ptr_eq(rendered, cached))
            });
            let mut stable_blocks = 0;
            let document = if can_mutate {
                let can_reuse_layout = previous_rendered.is_some();
                // Release the rendered reference so the cache becomes uniquely owned.
                drop(previous_rendered);
                let mut updated_document = None;
                if let Some((_, cached)) = cache.as_mut()
                    && let Some(document) = Rc::get_mut(cached)
                {
                    if update.stable_len == 0 {
                        let parsed = document::parse_wide(&source);
                        if can_reuse_layout {
                            preserve_blocks = document
                                .blocks
                                .iter()
                                .zip(&parsed.blocks)
                                .take_while(|(old, new)| old == new)
                                .count();
                        }
                        *document = parsed;
                    } else {
                        let (parsed_stable_blocks, reusable_blocks) =
                            document::update_streaming_wide(
                                document,
                                &source,
                                update.previous_stable_len,
                                update.previous_stable_blocks,
                                update.stable_len,
                            );
                        stable_blocks = parsed_stable_blocks;
                        preserve_blocks = if can_reuse_layout { reusable_blocks } else { 0 };
                    }
                    updated_document = Some(Rc::clone(cached));
                }

                if let Some(document) = updated_document {
                    *cache = Some((DocumentKey::Stream(stream_revision), Rc::clone(&document)));
                    document
                } else {
                    let (parsed, parsed_stable_blocks) = if update.stable_len == 0 {
                        (document::parse_wide(&source), 0)
                    } else {
                        document::parse_streaming_wide(None, &source, 0, update.stable_len)
                    };
                    stable_blocks = parsed_stable_blocks;
                    let document = Rc::new(parsed);
                    *cache = Some((DocumentKey::Stream(stream_revision), Rc::clone(&document)));
                    document
                }
            } else {
                let previous_document = cache.as_ref().map(|(_, document)| Rc::clone(document));
                let (parsed, parsed_stable_blocks) = if update.stable_len == 0 {
                    (document::parse_wide(&source), 0)
                } else if update.previous_stable_len > 0 && previous_document.is_none() {
                    document::parse_streaming_wide(None, &source, 0, update.stable_len)
                } else {
                    document::parse_streaming_wide(
                        previous_document
                            .as_deref()
                            .map(|document| (document, update.previous_stable_blocks)),
                        &source,
                        update.previous_stable_len,
                        update.stable_len,
                    )
                };
                stable_blocks = parsed_stable_blocks;
                preserve_blocks = previous_rendered
                    .as_ref()
                    .map(|previous| {
                        previous
                            .blocks
                            .iter()
                            .zip(&parsed.blocks)
                            .take_while(|(old, new)| old == new)
                            .count()
                    })
                    .unwrap_or(0);
                let document = Rc::new(parsed);
                *cache = Some((DocumentKey::Stream(stream_revision), Rc::clone(&document)));
                document
            };
            drop(cache);
            state
                .stream_state
                .borrow_mut()
                .commit(update.stable_len, stable_blocks);
            document
        } else {
            state.cancel_parse();
            let document = Rc::new(document::parse_wide(&source));
            *state.document_cache.borrow_mut() =
                Some((DocumentKey::Stream(stream_revision), Rc::clone(&document)));
            document
        }
    };
    RenderDocument {
        document,
        preserve_blocks,
        incremental,
        source_len: if incremental {
            source.len()
        } else {
            state.static_text_len()
        },
    }
}

pub(crate) fn render_now(state: &Rc<ViewState>) {
    let Some(host) = state.surface_host() else {
        // The source is committed to the view state; the first template render will
        // parse and display it.
        state.schedule_stream_text_sync();
        return;
    };
    let (width, height) = host_size(&host);
    // A 1-pixel width degenerates into one glyph per line and can produce an enormous
    // height; wait for a usable width instead of freezing the UI. A zero height is only
    // fatal when the control owns its scrolling: a content-sized control (unbounded
    // measure) has no viewport and must still lay out to publish the document height.
    let content_sized = state.is_content_sized();
    if width < 16.0 || (height < 1.0 && !content_sized) {
        // The template has not reached a usable size. Keep the source for the first real
        // layout instead.
        state.schedule_stream_text_sync();
        return;
    }

    ensure_xaml_root_subscription(state);
    let scale = state.rasterization_scale();
    let scale_changed = state.last_scale() != scale;
    if scale_changed {
        state.set_last_scale(scale);
        state.assets.borrow_mut().clear_images();
        if let Some(renderer) = state.renderer.borrow_mut().as_mut() {
            renderer.clear_bitmaps();
        }
    }

    let RenderDocument {
        document,
        preserve_blocks,
        incremental,
        source_len,
    } = resolve_render_document(state);
    let document_changed = state
        .rendered_document
        .borrow()
        .as_ref()
        .is_none_or(|rendered| !Rc::ptr_eq(rendered, &document));
    // Clear before building the snapshot: an old selection range would otherwise
    // make `snapshot_keep` lay out every slot between its endpoints only for the
    // clear to discard the result.
    if document_changed {
        state.bump_document_revision();
        // Appending to a stream replaces only the mutable tail. A selection that ends
        // inside the equal prefix still addresses the same text, so keep it instead of
        // clearing the highlight on every chunk. Every other document change invalidates
        // the slot/text/index points.
        let keeps_selection = {
            let selection = state.selection.borrow();
            selection.is_active() && selection.endpoints_within(preserve_blocks)
        };
        if !keeps_selection {
            state.selection.borrow_mut().clear();
        }
    }
    let palette = state.resolved_palette();
    let palette_changed = !state.layout_palette_matches(&palette);
    let use_lazy = !content_sized
        && (document.blocks.len() >= LAZY_LAYOUT_BLOCK_THRESHOLD
            || source_len >= LAZY_LAYOUT_SOURCE_THRESHOLD);
    let reuse_prefix = if incremental && state.is_streaming() && preserve_blocks > 0 {
        Some(preserve_blocks)
    } else {
        None
    };
    // Lazy layout only measures the viewport. Defer image/formula work to the matching
    // activation pass after layout instead of fetching every asset in a huge document.
    let referenced = super::assets::prepare(state, &document, &palette, reuse_prefix, use_lazy);
    let changed_assets = state.assets.borrow_mut().take_changed();
    let width_changed = (state.last_layout_width() - width).abs() > 0.5;
    if document_changed
        || scale_changed
        || palette_changed
        || width_changed
        || !changed_assets.is_empty()
    {
        // Layout invalidation can move links beneath a stationary pointer.
        state.clear_hover_cursor();
        state.clear_hover_link();
    }
    let base_url = state.base_url();
    let scroll = state.scroll_viewer();
    let viewport_height = scroll
        .as_ref()
        .and_then(|scroll| scroll.ViewportHeight().ok())
        .unwrap_or(0.0) as f32;
    let scroll_y = scroll
        .as_ref()
        .and_then(|scroll| scroll.VerticalOffset().ok())
        .unwrap_or(0.0) as f32;
    let mut layout_anchor_delta: Option<f32> = None;
    let new_height = if use_lazy {
        let mut anchor_capture = None;
        {
            let mut slot = state.lazy_layout.borrow_mut();
            let needs_new = scale_changed || palette_changed || slot.is_none();
            let width_changed = slot
                .as_ref()
                .is_some_and(|layout| (layout.width - width).abs() > 0.5);
            if needs_new {
                *slot = Some(LazyLayout::estimate(document.as_ref(), width, &palette));
            } else if document_changed {
                if preserve_blocks > 0 {
                    slot.as_mut()
                        .expect("the lazy layout exists")
                        .update_document_prefix(document.as_ref(), preserve_blocks, &palette);
                } else {
                    let previous = state.rendered_document.borrow();
                    if let Some(previous) = previous.as_ref() {
                        slot.as_mut()
                            .expect("the lazy layout exists")
                            .update_document(previous, document.as_ref(), &palette);
                    } else {
                        *slot = Some(LazyLayout::estimate(document.as_ref(), width, &palette));
                    }
                }
            }
            let lazy = slot.as_mut().expect("the lazy layout was just built");
            lazy.attach_document(&document);
            if !needs_new && (width_changed || !changed_assets.is_empty()) {
                // Keep the viewport's first slot anchored when reflow or asset loading
                // changes the geometry of slots above it.
                anchor_capture = if viewport_height > 0.0 {
                    let index = lazy
                        .slots
                        .partition_point(|slot| slot.top + slot.height <= scroll_y);
                    lazy.slots.get(index).map(|slot| (index, slot.top))
                } else {
                    None
                };
                if width_changed {
                    lazy.reflow_width(document.as_ref(), width, &palette);
                } else {
                    // Image/math loads arrive here with the same document and width;
                    // remeasure only the slots that reference an asset that changed.
                    lazy.invalidate_assets(document.as_ref(), &palette, &changed_assets);
                }
            }
        }
        let (height, delta) = prepare_lazy_view(
            state,
            &document,
            &palette,
            scroll_y,
            viewport_height,
            anchor_capture,
        );
        layout_anchor_delta = delta;
        height
    } else {
        *state.lazy_layout.borrow_mut() = None;
        let eager = {
            let assets = state.assets.borrow();
            let mut text_system = state.text_system.borrow_mut();
            layout_document(
                document.as_ref(),
                width,
                &palette,
                &assets,
                &base_url,
                &mut text_system,
            )
        };
        if let Some(renderer) = state.renderer.borrow_mut().as_mut() {
            renderer.retain_assets(referenced.as_ref());
        }
        let height = eager.height.max(1.0);
        *state.document_layout.borrow_mut() = Some(eager);
        state.bump_layout_paint_revision();
        height
    };
    // Capture the pre-layout scroll position: after the sizer grows, the old offset is
    // no longer at the bottom and an image load would stop following the document.
    let at_bottom = scroll.as_ref().is_some_and(|scroll| {
        let offset = scroll.VerticalOffset().unwrap_or(0.0);
        let scrollable = scroll.ScrollableHeight().unwrap_or(0.0);
        scrollable <= 1.0 || scrollable - offset <= 1.0
    });
    // A layout settle can move the offset without any user gesture. If a suspension
    // happened while the view is still at the bottom, re-arm rather than stopping
    // auto-scroll for the rest of the stream.
    if at_bottom && state.follow_suspended() && state.auto_scroll_to_end() {
        state.set_follow_suspended(false);
        state.set_follow_bottom(true);
    }
    // The sizer is the pointer hit-test source and the ScrollViewer's only content. A
    // single updater owns its height; the next layout turn commits the new extent.
    let sizer_changed = sync_sizer_height(state, new_height);

    // Commands such as ScrollToEnd queue a target. Apply it after the sizer update; if
    // the ScrollViewer still reports the old extent, keep the target for one more
    // coalesced render instead of forcing layout here.
    if let Some(target) = state.take_scroll_target()
        && let Some(scroll) = scroll.as_ref()
    {
        let target = target.min(new_height);
        let _ = scroll_vertical(scroll, target as f64);
        let expected = (target - scroll.ViewportHeight().unwrap_or(0.0) as f32).max(0.0);
        if sizer_changed && scroll.ScrollableHeight().unwrap_or(0.0) as f32 + 0.5 < expected {
            state.request_scroll_target(target);
            state.invalidate();
        }
    }

    drive_scroll_to_end(state, scroll.as_ref(), new_height);

    let streaming = state.is_streaming();
    // An async parse finishes after the last Append has already cleared `streaming`.
    // Keep following in that case; the source is still the append buffer, and clearing
    // the flag here would leave the final (taller) document short of the bottom.
    if document_changed && !streaming && !incremental {
        state.set_follow_bottom(false);
        state.set_follow_suspended(false);
    }
    // A large stream can finish its last Append while an async parse is still pending.
    // In that case `streaming` is already false when the parsed document lands, but the
    // append buffer is still the current source and the user has asked to follow it.
    // Keep following until the source is reset, the toggle is turned off, or the user
    // scrolls away from the bottom.
    let follow = state.auto_scroll_to_end()
        && state.follow_bottom()
        && (streaming || at_bottom || incremental);
    if let Some(scroll) = scroll.as_ref()
        && follow
    {
        // Streaming updates arrive before the previous ScrollTo has necessarily
        // committed; checking the old offset here makes the view stop following after
        // the first chunk. The final session update clears the active flag, so include the
        // streaming -> completed transition. Images that finish after the stream
        // grow the document later, so keep following when the view was already at the
        // bottom before this re-layout.
        let viewport_height = scroll.ViewportHeight().unwrap_or(0.0) as f32;
        let scrollable = scroll.ScrollableHeight().unwrap_or(0.0);
        let offset = scroll.VerticalOffset().unwrap_or(0.0);
        // Pass the document height (not height - viewport): ScrollViewer clamps it to
        // its actual maximum, which also covers a pending extent update that is a few
        // pixels larger than the offset we computed from the previous layout.
        let target = new_height as f64;
        let document_beyond_extent = target - viewport_height as f64 > scrollable + 0.5;
        if document_beyond_extent || scrollable - offset > 0.5 {
            // Follow immediately. Animated follow updates can still be in flight when the
            // next chunk (or the final one) arrives; a rejected ScrollTo would then
            // leave the view permanently short of the bottom with no later render to
            // correct it.
            let _ = scroll_vertical(scroll, target);
            // SetHeight above does not force a layout pass. If the ScrollViewer still
            // reports the old extent, request one cheap coalesced render; it will retry
            // against the committed extent instead of blocking in UpdateLayout.
            let expected_max =
                (new_height - scroll.ViewportHeight().unwrap_or(0.0) as f32).max(0.0);
            if sizer_changed && scroll.ScrollableHeight().unwrap_or(0.0) as f32 + 0.5 < expected_max
            {
                state.request_scroll_target(new_height);
                state.invalidate();
            }
        }
        state.set_follow_bottom(true);
    } else if !streaming && !follow {
        state.set_follow_bottom(false);
    }
    // This render consumed the pending chunks; the next render should not keep forcing
    // the viewport to the bottom unless another Append arrives.
    state.set_stream_active(false);
    if !follow
        && let Some(delta) = layout_anchor_delta
        && delta.abs() >= 0.5
        && let Some(scroll) = scroll.as_ref()
    {
        let scrollable = scroll.ScrollableHeight().unwrap_or(0.0) as f32;
        let target = (scroll_y + delta).clamp(0.0, scrollable);
        let offset = scroll.VerticalOffset().unwrap_or(0.0) as f32;
        if (target - offset).abs() >= 0.5 {
            let _ = scroll_vertical(scroll, target as f64);
        }
    }
    state.set_document_height(new_height);
    *state.rendered_document.borrow_mut() = Some(Rc::clone(&document));
    state.set_last_layout_width(width);
    state.set_layout_palette(&palette);
    redraw_with_palette(state, false, Some(palette));
    // Publish the accumulated stream to `Text` at a throttled rate. The write is ignored
    // by `text_changed`, so the stream stays active.
    state.schedule_stream_text_sync();
}

/// Decoded assets and animation workers are kept for three viewports around the visible
/// range. A lazy document activates only those blocks; everything else keeps its size
/// metadata but releases pixels until it scrolls back in.
const VIEWPORT_KEEP_SCREENS: f32 = 3.0;

fn active_lazy_assets(
    state: &Rc<ViewState>,
    document: &Rc<document::Document>,
    palette: &Palette,
    scroll_y: f32,
    viewport_height: f32,
) -> Option<HashSet<super::assets::AssetId>> {
    if viewport_height < 1.0 {
        return None;
    }
    let activate_top = scroll_y - viewport_height;
    let activate_bottom = scroll_y + 2.0 * viewport_height;
    let keep_top = scroll_y - VIEWPORT_KEEP_SCREENS * viewport_height;
    let keep_bottom = scroll_y + viewport_height + VIEWPORT_KEEP_SCREENS * viewport_height;
    let mut loading_blocks = Vec::new();
    let mut active = HashSet::new();
    let mut keep = HashSet::new();
    {
        let lazy = state.lazy_layout.borrow();
        let lazy = lazy.as_ref()?;
        let assets = state.assets.borrow();
        if let Some((first, last)) = lazy.slot_range(keep_top, keep_bottom) {
            for slot in &lazy.slots[first..=last] {
                keep.extend(slot.assets.iter().copied());
            }
        }
        if let Some((first, last)) = lazy.slot_range(activate_top, activate_bottom) {
            for slot in &lazy.slots[first..=last] {
                active.extend(slot.assets.iter().copied());
                if assets.has_deferred(&slot.assets) {
                    loading_blocks.push(slot.block);
                }
            }
        }
    }
    if !loading_blocks.is_empty() {
        loading_blocks.sort_unstable();
        loading_blocks.dedup();
        keep.extend(super::assets::activate_blocks(
            state,
            document,
            palette,
            &loading_blocks,
        ));
    }
    keep.extend(active);
    state.assets.borrow_mut().evict_outside(&keep);
    Some(keep)
}

fn host_size(host: &Grid) -> (f32, f32) {
    let Ok(element) = host.cast::<IFrameworkElement>() else {
        return (0.0, 0.0);
    };
    (
        element.ActualWidth().unwrap_or(0.0) as f32,
        element.ActualHeight().unwrap_or(0.0) as f32,
    )
}

/// Promotes the viewport, trims far detail, publishes the snapshot and retains only the
/// assets around the viewport. Both the render pipeline and scroll repaints use this one
/// implementation; they differ only in the document they pass and whether they need an
/// anchor correction afterwards.
fn prepare_lazy_view(
    state: &Rc<ViewState>,
    document: &Rc<document::Document>,
    palette: &Palette,
    scroll_y: f32,
    viewport_height: f32,
    anchor: Option<(usize, f32)>,
) -> (f32, Option<f32>) {
    let base_url = state.base_url();
    let assets = state.assets.borrow();
    let mut text_system = state.text_system.borrow_mut();
    let mut lazy_guard = state.lazy_layout.borrow_mut();
    let lazy = lazy_guard
        .as_mut()
        .expect("prepare_lazy_view requires a lazy layout");
    debug_assert!(
        lazy.belongs_to(document.as_ref()),
        "lazy slots must belong to the document being rendered"
    );
    // Release detail far outside the viewport before measuring new slots.
    let trimmed_before = lazy.trim_details(scroll_y, viewport_height, 3.0, None);
    let promoted = lazy.promote_for_snapshot(
        document.as_ref(),
        palette,
        &assets,
        &base_url,
        &mut text_system,
        scroll_y,
        viewport_height,
        viewport_height,
        None,
    );
    let anchor_delta = anchor.and_then(|(index, old_top)| {
        lazy.slots
            .get(index)
            .map(|slot| slot.top - old_top)
            .filter(|delta| delta.abs() >= 0.5)
    });
    let height = lazy.height;
    let trimmed_after = lazy.trim_details(scroll_y, viewport_height, 3.0, None);
    let rebuild = promoted > 0
        || trimmed_before > 0
        || trimmed_after > 0
        || state.document_layout.borrow().is_none();
    let snapshot = rebuild.then(|| lazy.measured_snapshot());
    drop(lazy_guard);
    drop(text_system);
    drop(assets);
    if let Some(active) = active_lazy_assets(state, document, palette, scroll_y, viewport_height)
        && let Some(renderer) = state.renderer.borrow_mut().as_mut()
    {
        renderer.retain_assets(&active);
    }
    if let Some(snapshot) = snapshot {
        *state.document_layout.borrow_mut() = Some(snapshot);
        state.bump_layout_paint_revision();
    }
    (height.max(1.0), anchor_delta)
}

fn selection_slot_range(state: &Rc<ViewState>) -> Option<(usize, usize)> {
    let selection = state.selection.borrow();
    let anchor = selection.anchor?;
    let focus = selection.focus?;
    Some((anchor.slot.min(focus.slot), anchor.slot.max(focus.slot)))
}

fn refresh_lazy_snapshot(state: &Rc<ViewState>, palette: &Palette) {
    let Some(scroll) = state.scroll_viewer() else {
        return;
    };
    let viewport_height = scroll.ViewportHeight().unwrap_or(0.0) as f32;
    let scroll_y = scroll.VerticalOffset().unwrap_or(0.0) as f32;
    let was_at_bottom = {
        let scrollable = scroll.ScrollableHeight().unwrap_or(0.0) as f32;
        scrollable <= 1.0 || scrollable - scroll_y <= 1.0
    };
    let Some(document) = state.rendered_document.borrow().as_ref().map(Rc::clone) else {
        return;
    };
    let anchor = {
        let lazy_guard = state.lazy_layout.borrow();
        let Some(lazy) = lazy_guard.as_ref() else {
            return;
        };
        if !lazy.belongs_to(document.as_ref()) {
            // A newer document is waiting for its low-priority render. Its block indices
            // do not belong to these slots; keep painting the previous snapshot until then.
            return;
        }
        // Keep the first slot at the viewport top anchored while earlier estimates are
        // replaced with measured heights.
        if was_at_bottom {
            None
        } else {
            let index = lazy
                .slots
                .partition_point(|slot| slot.top + slot.height <= scroll_y);
            lazy.slots.get(index).map(|slot| (index, slot.top))
        }
    };
    let (height, anchor_delta) =
        prepare_lazy_view(state, &document, palette, scroll_y, viewport_height, anchor);
    state.set_document_height(height);
    let sizer_changed = sync_sizer_height(state, height);
    drive_scroll_to_end(state, Some(&scroll), height);

    let target = if was_at_bottom {
        // Correct the bottom from the document height; the ScrollViewer clamps this to
        // its current extent. If the extent is still committing, the follow retry below
        // requests one more coalesced render.
        Some((height - viewport_height).max(0.0))
    } else {
        anchor_delta.map(|delta| scroll_y + delta)
    };
    if let Some(target) = target {
        let scrollable = scroll.ScrollableHeight().unwrap_or(0.0) as f32;
        let target = target.clamp(0.0, scrollable);
        if (target - scroll_y).abs() >= 0.5 {
            state.set_anchor_scroll_target(target);
            let _ = scroll_vertical(&scroll, target as f64);
            if was_at_bottom && sizer_changed && scrollable + 0.5 < height - viewport_height {
                state.request_scroll_target(height);
                state.invalidate();
            }
        }
    }
}

pub(crate) fn redraw(state: &Rc<ViewState>) {
    redraw_impl(state, true);
}

fn repaint(state: &Rc<ViewState>) {
    redraw_impl(state, false);
}

fn redraw_impl(state: &Rc<ViewState>, refresh_lazy: bool) {
    redraw_with_palette(state, refresh_lazy, None);
}

fn redraw_with_palette(state: &Rc<ViewState>, refresh_lazy: bool, palette: Option<Rc<Palette>>) {
    let Some(host) = state.surface_host() else {
        return;
    };
    let (width, height) = host_size(&host);
    if width < 1.0 || height < 1.0 {
        return;
    }
    let scale = state.rasterization_scale();
    // Resolve only once the viewport is paintable, so an unloaded control cannot cache
    // a palette resolved before its theme/template is ready.
    let palette = palette.unwrap_or_else(|| state.resolved_palette());
    *state.palette.borrow_mut() = Rc::clone(&palette);
    state.clear_palette_dirty();
    let has_lazy_layout = state.lazy_layout.borrow().is_some();
    if has_lazy_layout && refresh_lazy {
        refresh_lazy_snapshot(state, &palette);
    }
    let scroll = state.scroll_offset();

    let layout_guard = state.document_layout.borrow();
    let Some(layout) = layout_guard.as_ref() else {
        return;
    };
    let key = (
        state.layout_paint_revision(),
        state.selection.borrow().paint_key(),
    );
    if state.selection_paint_key.borrow().as_ref() != Some(&key) {
        let paint = selection::paint(layout, &state.selection.borrow());
        *state.selection_paint.borrow_mut() = paint;
        *state.selection_paint_key.borrow_mut() = Some(key);
    }
    let selection_paint = state.selection_paint.borrow();
    let hover_link = state.hover_link();

    let mut slot = state.renderer.borrow_mut();
    if slot.is_none() {
        *slot = SurfaceRenderer::new().ok();
    }
    let Some(renderer) = slot.as_mut() else {
        drop(slot);
        drop(layout_guard);
        stop_animation_rendering(state);
        if state.record_render_failure() {
            state.invalidate();
        }
        return;
    };
    let failed = renderer.attach(&host).is_err()
        || renderer.resize(width, height, scale).is_err()
        || renderer
            .draw(
                layout,
                scroll,
                &palette,
                &selection_paint,
                hover_link.as_ref(),
            )
            .is_err();
    let device_lost = renderer.device_lost();
    drop(slot);
    drop(layout_guard);
    if failed {
        if device_lost {
            *state.renderer.borrow_mut() = None;
        } else if let Some(renderer) = state.renderer.borrow_mut().as_mut() {
            // A transient surface/attach/resize failure does not invalidate the D3D/D2D
            // devices. Drop only the composition surface and retry on the next render.
            renderer.reset_surface();
        }
        stop_animation_rendering(state);
        if state.record_render_failure() {
            state.invalidate();
        }
    } else {
        state.reset_render_failures();
        ensure_animation_rendering(state);
    }
}

fn asset_visible(rect: Rect, scroll_y: f32, viewport_height: f32) -> bool {
    rect.bottom() >= scroll_y && rect.y <= scroll_y + viewport_height
}

fn has_unfinished_animation(layout: &DocumentLayout) -> bool {
    layout.ops.iter().any(|op| {
        let DrawOp::Asset {
            image: Some(image), ..
        } = op
        else {
            return false;
        };
        image.is_animated() && !image.is_finished()
    })
}

fn stop_animation_rendering(state: &ViewState) {
    // Dropping the revoker unsubscribes from CompositionTarget::Rendering.
    let _ = state.animation_revoker.borrow_mut().take();
}

/// Keeps the frame callback alive while an animation is unfinished.
fn ensure_animation_rendering(state: &Rc<ViewState>) {
    let should_run = state
        .document_layout
        .borrow()
        .as_ref()
        .is_some_and(has_unfinished_animation);
    if !should_run {
        stop_animation_rendering(state);
        return;
    }
    if state.animation_revoker.borrow().is_some() {
        return;
    }

    let Ok(marker) = state.marker() else {
        return;
    };
    let Ok(weak) = marker.downgrade() else {
        return;
    };
    let weak = UiWeak::new(weak);
    let Ok(revoker) = CompositionTarget::Rendering(move |_, _| {
        if let Some(marker) = weak.upgrade() {
            tick_animations(&state_of(&marker));
        }
    }) else {
        return;
    };
    *state.animation_revoker.borrow_mut() = Some(revoker);
}

fn tick_animations(state: &Rc<ViewState>) {
    if state.is_dirty() {
        return;
    }
    let layout = state.document_layout.borrow();
    let Some(layout) = layout.as_ref() else {
        stop_animation_rendering(state);
        return;
    };
    if !has_unfinished_animation(layout) {
        stop_animation_rendering(state);
        return;
    }
    let Some(scroll) = state.scroll_viewer() else {
        // Keep the subscription; the template can be re-applied while this callback is
        // still alive, and the next frame will find the new ScrollViewer.
        return;
    };
    let scroll_y = scroll.VerticalOffset().unwrap_or(0.0) as f32;
    let viewport_height = scroll.ViewportHeight().unwrap_or(0.0) as f32;
    if viewport_height <= 0.0 {
        return;
    }
    let now = Instant::now();
    let mut changed = HashSet::new();

    for op in &layout.ops {
        let DrawOp::Asset {
            id,
            rect,
            image: Some(image),
            ..
        } = op
        else {
            continue;
        };
        if !image.is_animated() || image.is_finished() {
            continue;
        }
        if !asset_visible(*rect, scroll_y, viewport_height) {
            continue;
        }
        if image.advance(now) {
            changed.insert(*id);
        }
    }

    if changed.is_empty() {
        return;
    }

    let palette = Rc::clone(&*state.palette.borrow());
    let selection_paint = state.selection_paint.borrow();
    let hover_link = state.hover_link();
    let rects: Vec<Rect> = layout
        .ops
        .iter()
        .filter_map(|op| match op {
            DrawOp::Asset {
                id,
                rect,
                image: Some(_),
                ..
            } if changed.contains(id) => Some(*rect),
            _ => None,
        })
        .collect();

    let mut slot = state.renderer.borrow_mut();
    let Some(renderer) = slot.as_mut() else {
        drop(slot);
        stop_animation_rendering(state);
        return;
    };
    // Every animated asset is in the viewport (advance skipped the others), so the
    // union is at most one viewport tall. One BeginDraw/EndDraw and one op pass for all
    // animations beats one submission per image.
    let Some(dirty) = rects.into_iter().reduce(union) else {
        return;
    };
    if renderer
        .draw_region(
            layout,
            scroll_y,
            &palette,
            &selection_paint,
            hover_link.as_ref(),
            dirty,
        )
        .is_err()
    {
        *slot = None;
        drop(slot);
        stop_animation_rendering(state);
        if state.record_render_failure() {
            state.invalidate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown_view::assets::{self, AssetStatus, AssetStore};
    use crate::markdown_view::document;
    use crate::markdown_view::layout::LazyLayout;
    use crate::markdown_view::theme::Palette;

    #[test]
    fn content_sized_sizer_can_shrink_below_the_previous_viewport() {
        assert_eq!(target_sizer_height(120.0, 500.0, true), 120.0);
        assert_eq!(target_sizer_height(620.0, 500.0, true), 620.0);
        assert_eq!(target_sizer_height(120.0, 500.0, false), 500.0);
    }

    #[test]
    fn only_leaving_the_bottom_suspends_following() {
        assert!(user_left_bottom(true, false, false));
        assert!(!user_left_bottom(true, true, false));
        assert!(!user_left_bottom(true, false, true));
        assert!(!user_left_bottom(false, false, false));
    }

    #[test]
    fn lazy_assets_activate_visible_blocks_and_evict_far_ones() {
        let state = ViewState::new();
        let document = Rc::new(document::parse("![near](near.png)\n\n![far](far.png)"));
        let palette = Rc::new(Palette::light());
        assets::prepare(&state, &document, &palette, None, true);

        let near = AssetStore::image_id("near.png", "", (0.0, 0.0));
        let far = AssetStore::image_id("far.png", "", (0.0, 0.0));
        let mut lazy = LazyLayout::estimate(&document, 500.0, &palette);
        lazy.slots[0].top = 0.0;
        lazy.slots[0].height = 20.0;
        lazy.slots[1].top = 10_000.0;
        lazy.slots[1].height = 20.0;
        lazy.slots[0].assets.insert(near);
        lazy.slots[1].assets.insert(far);
        // A pending load far outside the prefetch range must be cancelled by eviction.
        state.assets.borrow_mut().insert_test_loading_image(far);
        *state.lazy_layout.borrow_mut() = Some(lazy);

        let active = active_lazy_assets(&state, &document, &palette, 0.0, 100.0).unwrap();
        assert!(active.contains(&near));
        assert!(!active.contains(&far));
        let store = state.assets.borrow();
        assert_eq!(store.get(near).unwrap().status, AssetStatus::Loading);
        assert_eq!(store.get(far).unwrap().status, AssetStatus::Deferred);
    }
}
