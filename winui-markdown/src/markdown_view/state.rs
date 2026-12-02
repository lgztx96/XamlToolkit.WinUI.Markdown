//! UI-thread state of a `MarkdownView`: its control handle, template parts, the persistent
//! DirectWrite state, the last laid-out document and the queued render.

use super::assets::AssetStore;
use super::document::Document;
use super::layout::{DocumentLayout, LazyLayout, TextSystem};
use super::properties;
use super::renderer::SurfaceRenderer;
use super::selection::{self, SelectionState};
use super::theme::Palette;
use crate::delegate_bindings::Windows::Foundation::EventHandler as CallableEventHandler;
use crate::local::UiWeak;
use crate::winrt::*;
use crate::xaml::{PropertyMember, value};
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_core::*;

/// A multi-megabyte stream must not be copied into the `Text` dependency property on
/// every frame. Keep rendering at display rate, but publish the accumulated source at
/// most this often; a trailing timer flushes the final chunk.
const STREAM_TEXT_SYNC_INTERVAL: Duration = Duration::from_millis(100);
const STREAM_TEXT_TIMER_TICK_MS: i64 = 25;
/// A worker that cannot enqueue its result would otherwise leave `parse_pending` set
/// forever and suppress every later parse. This is far above any legitimate parse of a
/// document the control can display.
const PARSE_PENDING_TIMEOUT: Duration = Duration::from_secs(60);

/// Identity of the source behind a cached document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DocumentKey {
    /// The stream revision whose document was cached.
    Stream(u64),
    /// A static `Text` revision whose document shares the HSTRING.
    Static(u64),
}

pub struct ViewState {
    object: OnceCell<Weak<IInspectable>>,
    /// The inner non-delegating object the overrides forward to.
    pub(crate) base: OnceCell<IInspectable>,
    pub(crate) scroll_viewer: RefCell<Option<ScrollViewer>>,
    pub(crate) surface_host: RefCell<Option<Grid>>,
    pub(crate) content_sizer: RefCell<Option<Grid>>,
    pub(crate) revokers: RefCell<Vec<EventRevoker>>,
    pub(crate) renderer: RefCell<Option<SurfaceRenderer>>,
    pub(crate) document_layout: RefCell<Option<DocumentLayout>>,
    pub(crate) lazy_layout: RefCell<Option<LazyLayout>>,
    pub(crate) document_cache: RefCell<Option<(DocumentKey, Rc<Document>)>>,
    /// Rc identity tells an asynchronous parse result from the displayed document.
    pub(crate) rendered_document: RefCell<Option<Rc<Document>>>,
    pub(crate) stream_state: RefCell<super::streaming::StreamState>,
    /// Append-only UTF-16 source; renders take a cheap Arc snapshot.
    stream_source: RefCell<Option<Arc<Vec<u16>>>>,
    stream_text_dirty: Cell<bool>,
    stream_text_timer: RefCell<Option<DispatcherQueueTimer>>,
    stream_text_revoker: RefCell<Option<EventRevoker>>,
    stream_text_timer_running: Cell<bool>,
    last_stream_text_sync: Cell<Option<Instant>>,
    last_view_offset: Cell<Option<f32>>,
    /// True while `sync_stream_text` writes the stream buffer to `Text`, so the
    /// dependency-property callback does not treat that write as an app-side replacement.
    text_sync_in_progress: Cell<bool>,
    base_url_cache: RefCell<Option<Arc<str>>>,
    stream_active: Cell<bool>,
    stream_revision: Cell<u64>,
    /// Incremented only when the stream is replaced/reset, not on Append. An async
    /// parse from an older session must be discarded, but one from an older revision of
    /// the same session is still a useful provisional snapshot.
    stream_session: Cell<u64>,
    text_revision: Cell<u64>,
    static_text_len: Cell<usize>,
    parse_generation: Cell<u64>,
    document_revision: Cell<u64>,
    parse_pending: Cell<bool>,
    parse_key: RefCell<Option<DocumentKey>>,
    parse_started: Cell<Option<Instant>>,
    pub(crate) text_system: RefCell<TextSystem>,
    pub(crate) assets: RefCell<AssetStore>,
    pub(crate) selection: RefCell<SelectionState>,
    /// Set from ContextRequested until the context flyout closes, so focus moving into
    /// the menu does not hide the selection.
    pub(crate) context_flyout_active: Cell<bool>,
    pub(crate) context_flyout_revokers: RefCell<Vec<EventRevoker>>,
    pub(crate) selection_paint: RefCell<selection::SelectionPaint>,
    pub(crate) selection_paint_key: RefCell<Option<(u64, selection::SelectionPaintKey)>>,
    layout_paint_revision: Cell<u64>,
    pub(crate) palette: RefCell<Rc<Palette>>,
    /// Palette the current layout was measured with.
    layout_palette: RefCell<Rc<Palette>>,
    palette_dirty: Cell<bool>,
    palette_cache_enabled: Cell<bool>,
    ui_settings_revoker: RefCell<Option<EventRevoker>>,
    pub(crate) animation_revoker: RefCell<Option<EventRevoker>>,
    resize_timer: RefCell<Option<DispatcherQueueTimer>>,
    resize_revoker: RefCell<Option<EventRevoker>>,
    last_layout_width: Cell<f32>,
    /// True while the parent measures the control with an unbounded height (a chat
    /// message in a StackPanel, a gallery document flow). The control is then sized by
    /// its content: eager layout, no lazy viewport and no internal scrolling.
    content_sized: Cell<bool>,
    last_scheduled_size: Cell<(f32, f32)>,
    last_sizer_height: Cell<f32>,
    pub(crate) last_document_height: Cell<f32>,
    dirty: Cell<bool>,
    tap_registered: Cell<bool>,
    control_events_registered: Cell<bool>,
    /// Weak source: the subscription must not extend XamlRoot's lifetime.
    xaml_root_subscription: RefCell<Option<(Weak<XamlRoot>, i64)>>,
    last_scale: Cell<f32>,
    render_failures: Cell<u32>,
    follow_bottom: Cell<bool>,
    /// True after the user scrolls away from the bottom while auto-follow was active.
    /// Returning to the bottom re-arms following.
    follow_suspended: Cell<bool>,
    /// Consumed by ViewChanged so anchor correction repaints without rebuilding.
    anchor_scroll_target: Cell<Option<f32>>,
    /// A one-shot scroll target for a command or follow correction whose extent may not
    /// have committed yet. The next coalesced render applies it after layout.
    pending_scroll_target: Cell<Option<f32>>,
    /// An explicit ScrollToEnd waits for lazy height estimates to settle. This chain only
    /// runs after the command.
    scroll_end_active: Cell<bool>,
    scroll_end_attempts: Cell<u8>,
    hover_is_link: Cell<bool>,
    hover_link: RefCell<Option<Arc<str>>>,
    hand_cursor: RefCell<Option<InputSystemCursor>>,
    keyboard_accelerators: RefCell<Vec<KeyboardAccelerator>>,
    handlers: RefCell<Vec<(i64, CallableEventHandler<LinkClickedEventArgs>)>>,
    next_handler: Cell<i64>,
    /// UIA calls are not per frame, but they should not rebuild the whole text and span
    /// table on every range query either. These caches are revision-keyed and only
    /// populated when an automation client asks for them.
    automation_text_cache: RefCell<Option<(u64, Arc<Vec<u16>>)>>,
    automation_flat_cache: RefCell<Option<(u64, u64, Arc<selection::FlatLayout>)>>,
}

impl ViewState {
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            object: OnceCell::new(),
            base: OnceCell::new(),
            scroll_viewer: RefCell::new(None),
            surface_host: RefCell::new(None),
            content_sizer: RefCell::new(None),
            revokers: RefCell::new(Vec::new()),
            renderer: RefCell::new(None),
            document_layout: RefCell::new(None),
            lazy_layout: RefCell::new(None),
            document_cache: RefCell::new(None),
            rendered_document: RefCell::new(None),
            stream_state: RefCell::new(super::streaming::StreamState::default()),
            stream_source: RefCell::new(None),
            stream_text_dirty: Cell::new(false),
            stream_text_timer: RefCell::new(None),
            stream_text_revoker: RefCell::new(None),
            stream_text_timer_running: Cell::new(false),
            last_stream_text_sync: Cell::new(None),
            last_view_offset: Cell::new(None),
            text_sync_in_progress: Cell::new(false),
            base_url_cache: RefCell::new(None),
            stream_active: Cell::new(false),
            stream_revision: Cell::new(0),
            stream_session: Cell::new(0),
            text_revision: Cell::new(0),
            static_text_len: Cell::new(0),
            parse_generation: Cell::new(0),
            document_revision: Cell::new(0),
            parse_pending: Cell::new(false),
            parse_key: RefCell::new(None),
            parse_started: Cell::new(None),
            text_system: RefCell::new(TextSystem::default()),
            assets: RefCell::new(AssetStore::default()),
            selection: RefCell::new(SelectionState::default()),
            context_flyout_active: Cell::new(false),
            context_flyout_revokers: RefCell::new(Vec::new()),
            selection_paint: RefCell::new(selection::SelectionPaint::default()),
            selection_paint_key: RefCell::new(None),
            layout_paint_revision: Cell::new(0),
            palette: RefCell::new(Rc::new(Palette::light())),
            layout_palette: RefCell::new(Rc::new(Palette::light())),
            palette_dirty: Cell::new(true),
            palette_cache_enabled: Cell::new(true),
            ui_settings_revoker: RefCell::new(None),
            animation_revoker: RefCell::new(None),
            resize_timer: RefCell::new(None),
            resize_revoker: RefCell::new(None),
            last_layout_width: Cell::new(0.0),
            content_sized: Cell::new(false),
            last_scheduled_size: Cell::new((0.0, 0.0)),
            last_sizer_height: Cell::new(-1.0),
            last_document_height: Cell::new(0.0),
            dirty: Cell::new(false),
            tap_registered: Cell::new(false),
            control_events_registered: Cell::new(false),
            xaml_root_subscription: RefCell::new(None),
            last_scale: Cell::new(0.0),
            render_failures: Cell::new(0),
            follow_bottom: Cell::new(false),
            follow_suspended: Cell::new(false),
            anchor_scroll_target: Cell::new(None),
            pending_scroll_target: Cell::new(None),
            scroll_end_active: Cell::new(false),
            scroll_end_attempts: Cell::new(0),
            hover_is_link: Cell::new(false),
            hover_link: RefCell::new(None),
            hand_cursor: RefCell::new(None),
            keyboard_accelerators: RefCell::new(Vec::new()),
            handlers: RefCell::new(Vec::new()),
            next_handler: Cell::new(1),
            automation_text_cache: RefCell::new(None),
            automation_flat_cache: RefCell::new(None),
        })
    }

    pub(crate) fn object(&self) -> Result<IInspectable> {
        self.object
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| Error::new(E_FAIL, "the control object is not attached yet"))
    }

    pub(crate) fn control_object(&self) -> Option<IInspectable> {
        self.object.get().and_then(Weak::upgrade)
    }

    pub(crate) fn set_object(&self, object: &IInspectable) -> Result<()> {
        self.object
            .set(object.downgrade()?)
            .map_err(|_| Error::new(E_FAIL, "the control object is already attached"))
    }

    pub(crate) fn marker(&self) -> Result<properties::MARKDOWN_VIEW_MARKER> {
        self.object()?.cast()
    }

    pub(crate) fn scroll_viewer(&self) -> Option<ScrollViewer> {
        self.scroll_viewer.borrow().clone()
    }

    pub(crate) fn surface_host(&self) -> Option<Grid> {
        self.surface_host.borrow().clone()
    }

    pub(crate) fn content_sizer(&self) -> Option<Grid> {
        self.content_sizer.borrow().clone()
    }

    pub(crate) fn horizontal_scroll_offset(&self) -> f32 {
        self.scroll_viewer
            .borrow()
            .as_ref()
            .and_then(|viewer| viewer.HorizontalOffset().ok())
            .map(|offset| offset as f32)
            .unwrap_or(0.0)
    }

    /// The offset an internal anchor correction is scrolling to.
    pub(crate) fn set_anchor_scroll_target(&self, target: f32) {
        self.anchor_scroll_target.set(Some(target));
    }

    /// Takes the pending anchor target, if any.
    pub(crate) fn take_anchor_scroll_target(&self) -> Option<f32> {
        self.anchor_scroll_target.take()
    }

    /// Queues one scroll target to apply after the next layout commit.
    pub(crate) fn request_scroll_target(&self, target: f32) {
        self.pending_scroll_target.set(Some(target));
    }

    pub(crate) fn take_scroll_target(&self) -> Option<f32> {
        self.pending_scroll_target.take()
    }

    pub(crate) fn clear_scroll_target(&self) {
        self.pending_scroll_target.set(None);
    }

    pub(crate) fn begin_scroll_to_end(&self) {
        self.scroll_end_active.set(true);
        // A lazy document can grow while its bottom slots are measured; allow a bounded
        // chain of post-layout corrections without affecting ordinary scrolling.
        self.scroll_end_attempts.set(16);
    }

    pub(crate) fn scroll_to_end_active(&self) -> bool {
        self.scroll_end_active.get()
    }

    pub(crate) fn take_scroll_to_end_attempt(&self) -> bool {
        let attempts = self.scroll_end_attempts.get();
        if attempts == 0 {
            return false;
        }
        self.scroll_end_attempts.set(attempts - 1);
        true
    }

    pub(crate) fn end_scroll_to_end(&self) {
        self.scroll_end_active.set(false);
        self.scroll_end_attempts.set(0);
    }

    pub(crate) fn scroll_offset(&self) -> f32 {
        self.scroll_viewer
            .borrow()
            .as_ref()
            .and_then(|viewer| viewer.VerticalOffset().ok())
            .map(|offset| offset as f32)
            .unwrap_or(0.0)
    }

    /// Maps a captured drag position to document space, scrolling the template
    /// `ScrollViewer` while the pointer is near an edge. Pointer capture keeps move
    /// events arriving after the pointer leaves the control, so no timer is needed.
    pub(crate) fn document_point_for_drag(&self, x: f32, y: f32) -> (f32, f32) {
        let Some(scroller) = self.scroll_viewer() else {
            return (x, y);
        };
        let viewport_height = scroller.ViewportHeight().unwrap_or(0.0);
        let horizontal = scroller.HorizontalOffset().unwrap_or(0.0);
        let mut vertical = scroller.VerticalOffset().unwrap_or(0.0);

        const EDGE: f64 = 24.0;
        const MAX_STEP: f64 = 40.0;
        let y64 = f64::from(y);
        let delta = if viewport_height > 0.0 && y64 < EDGE {
            (y64 - EDGE).clamp(-MAX_STEP, 0.0)
        } else if viewport_height > 0.0 && y64 > viewport_height - EDGE {
            (y64 - (viewport_height - EDGE)).clamp(0.0, MAX_STEP)
        } else {
            0.0
        };
        if delta.abs() >= 0.5 {
            let scrollable = scroller.ScrollableHeight().unwrap_or(0.0);
            let target = (vertical + delta).clamp(0.0, scrollable);
            if (target - vertical).abs() >= 0.5
                && scroller
                    .ChangeViewWithOptionalAnimation(None, Some(target), None, true)
                    .is_ok()
            {
                vertical = target;
            }
        }
        (
            (f64::from(x) + horizontal) as f32,
            (f64::from(y) + vertical) as f32,
        )
    }

    pub(crate) fn set_cursor_hand(&self, hand: bool) {
        if self.hover_is_link.replace(hand) == hand {
            return;
        }
        let Ok(object) = self.object() else {
            return;
        };
        let Ok(element) = object.cast::<UIElement>() else {
            return;
        };
        let Ok(protected) = element.cast::<IUIElementProtected>() else {
            return;
        };
        if hand {
            let cursor: InputCursor = {
                let mut slot = self.hand_cursor.borrow_mut();
                if slot.is_none() {
                    match InputSystemCursor::Create(InputSystemCursorShape::Hand) {
                        Ok(cursor) => *slot = Some(cursor),
                        Err(_) => return,
                    }
                }
                let Some(cursor) = slot.as_ref() else {
                    return;
                };
                match cursor.cast() {
                    Ok(cursor) => cursor,
                    Err(_) => return,
                }
            };
            let _ = protected.SetProtectedCursor(&cursor);
        } else {
            let _ = protected.SetProtectedCursor(None::<&InputCursor>);
        }
    }

    pub(crate) fn clear_hover_cursor(&self) {
        self.set_cursor_hand(false);
    }

    pub(crate) fn hover_link(&self) -> Option<Arc<str>> {
        self.hover_link.borrow().clone()
    }

    /// Returns true when the hovered link occurrence changed.
    pub(crate) fn set_hover_link(&self, link: Option<Arc<str>>) -> bool {
        let changed = match (self.hover_link.borrow().as_ref(), link.as_ref()) {
            (None, None) => false,
            (Some(current), Some(next)) => !Arc::ptr_eq(current, next),
            _ => true,
        };
        if changed {
            *self.hover_link.borrow_mut() = link;
        }
        changed
    }

    /// Clears the hovered link and returns true when there was one.
    pub(crate) fn clear_hover_link(&self) -> bool {
        self.set_hover_link(None)
    }

    pub(crate) fn document_height(&self) -> f32 {
        self.last_document_height.get()
    }

    pub(crate) fn set_document_height(&self, height: f32) {
        self.last_document_height.set(height);
    }

    pub(crate) fn rasterization_scale(&self) -> f32 {
        self.object()
            .ok()
            .and_then(|object| object.cast::<UIElement>().ok())
            .and_then(|element| element.XamlRoot().ok())
            .and_then(|root| root.RasterizationScale().ok())
            .map(|scale| scale as f32)
            .filter(|scale| scale.is_finite() && *scale > 0.0)
            .unwrap_or(1.0)
    }

    pub(crate) fn is_dark_theme(&self) -> bool {
        self.object()
            .ok()
            .and_then(|object| object.cast::<IFrameworkElement>().ok())
            .and_then(|element| element.ActualTheme().ok())
            .map(|theme| theme == ElementTheme::Dark)
            .unwrap_or(false)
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

    fn set_value(&self, member: &PropertyMember, value: &IInspectable) -> Result<()> {
        let property = self.property(member)?;
        self.dependency_object()?.SetValue(Some(&property), value)
    }

    fn set_null(&self, member: &PropertyMember) -> Result<()> {
        let property = self.property(member)?;
        self.dependency_object()?
            .SetValue(Some(&property), None::<&IInspectable>)
    }

    pub(crate) fn string(&self, member: &PropertyMember) -> Result<HSTRING> {
        let value = self.value(member)?;
        value::string(&value)
    }

    /// Sets a string property from an HSTRING without a UTF-8 round trip.
    pub(crate) fn set_wide(&self, member: &PropertyMember, value: &HSTRING) -> Result<()> {
        let boxed = create_string_wide(value)?;
        self.set_value(member, &boxed)
    }

    pub(crate) fn boolean(&self, member: &PropertyMember) -> Result<bool> {
        let value = self.value(member)?;
        value::boolean(&value)
    }

    pub(crate) fn set_boolean(&self, member: &PropertyMember, value: bool) -> Result<()> {
        self.set_value(member, &PropertyValue::CreateBoolean(value)?)
    }

    pub(crate) fn image_provider(&self) -> Option<IImageProvider> {
        self.value(&crate::markdown_view::properties::IMAGE_PROVIDER)
            .ok()
            .and_then(|value| value::object(&value))
    }

    pub(crate) fn set_image_provider(&self, value: Option<IImageProvider>) -> Result<()> {
        match value {
            Some(provider) => self.set_value(
                &crate::markdown_view::properties::IMAGE_PROVIDER,
                &provider.cast()?,
            ),
            None => self.set_null(&crate::markdown_view::properties::IMAGE_PROVIDER),
        }
    }

    /// Queues one render at low dispatcher priority.
    ///
    /// Normal-priority work (text changes, image completions) runs first, so a burst of
    /// updates coalesces into one draw pass without a fixed timer delay. Returns false
    /// when a render is already queued.
    pub(crate) fn invalidate(self: &Rc<Self>) -> bool {
        if self.dirty.replace(true) {
            return false;
        }
        let Ok(marker) = self.marker() else {
            self.dirty.set(false);
            return false;
        };
        let Ok(weak) = marker.downgrade() else {
            self.dirty.set(false);
            return false;
        };
        let Ok(dispatcher) = DispatcherQueue::GetForCurrentThread() else {
            self.dirty.set(false);
            return false;
        };
        let Ok(queue) = dispatcher.cast::<IDispatcherQueue>() else {
            self.dirty.set(false);
            return false;
        };
        let handler = DispatcherQueueHandler::new(crate::local::task(move || {
            if let Some(marker) = weak.upgrade() {
                let state = properties::state_of(&marker);
                if !state.dirty.replace(false) {
                    return;
                }
                super::control::render_now(&state);
            }
        }));
        if !queue
            .TryEnqueueWithPriority(DispatcherQueuePriority::Low, &handler)
            .is_ok_and(|queued| queued)
        {
            self.dirty.set(false);
            return false;
        }
        true
    }

    pub(crate) fn is_dirty(&self) -> bool {
        self.dirty.get()
    }

    pub(crate) fn last_layout_width(&self) -> f32 {
        self.last_layout_width.get()
    }

    /// The parent measured with an unbounded height, so the control lays out the whole
    /// document and reports its height instead of owning a scroll viewport.
    pub(crate) fn is_content_sized(&self) -> bool {
        self.content_sized.get()
    }

    /// Returns whether the mode changed, so the caller can rebuild the layout.
    pub(crate) fn set_content_sized(&self, content_sized: bool) -> bool {
        self.content_sized.replace(content_sized) != content_sized
    }

    pub(crate) fn set_last_layout_width(&self, width: f32) {
        self.last_layout_width.set(width);
    }

    pub(crate) fn last_scheduled_size(&self) -> (f32, f32) {
        self.last_scheduled_size.get()
    }

    pub(crate) fn set_last_scheduled_size(&self, size: (f32, f32)) {
        self.last_scheduled_size.set(size);
    }

    pub(crate) fn last_sizer_height(&self) -> f32 {
        self.last_sizer_height.get()
    }

    pub(crate) fn set_last_sizer_height(&self, height: f32) {
        self.last_sizer_height.set(height);
    }

    pub(crate) fn stop_resize_timer(&self) {
        if let Some(timer) = self.resize_timer.borrow().as_ref() {
            let _ = timer.Stop();
        }
    }

    /// Restarts the one-shot resize timer. While it runs, the caller repaints the old
    /// layout so a drag stays responsive; the timer reflows once the size settles.
    pub(crate) fn schedule_resize_layout(self: &Rc<Self>) -> bool {
        let exists = self.resize_timer.borrow().is_some();
        if !exists && self.create_resize_timer().is_err() {
            return false;
        }
        let Some(timer) = self.resize_timer.borrow().as_ref().cloned() else {
            return false;
        };
        let _ = timer.Stop();
        // A very tall document costs seconds to reflow, so wait a little longer
        // after the drag; normal documents reflow almost immediately.
        let delay_ms = if self.document_height() > 50_000.0 {
            180
        } else {
            60
        };
        let _ = timer.SetInterval(windows_time::TimeSpan::from_millis(delay_ms));
        timer.Start().is_ok()
    }

    fn create_resize_timer(self: &Rc<Self>) -> Result<()> {
        let dispatcher = DispatcherQueue::GetForCurrentThread()?;
        let queue = dispatcher.cast::<IDispatcherQueue>()?;
        let timer = queue.CreateTimer()?;
        timer.SetInterval(windows_time::TimeSpan::from_millis(60))?;
        timer.SetIsRepeating(false)?;
        let weak = UiWeak::new(self.marker()?.downgrade()?);
        let revoker = timer.Tick(move |_, _| {
            if let Some(marker) = weak.upgrade() {
                super::control::on_resize_settled(&properties::state_of(&marker));
            }
        })?;
        *self.resize_timer.borrow_mut() = Some(timer);
        *self.resize_revoker.borrow_mut() = Some(revoker);
        Ok(())
    }

    pub(crate) fn add_handler(
        &self,
        handler: Ref<'_, EventHandler<LinkClickedEventArgs>>,
    ) -> Result<i64> {
        let handler: CallableEventHandler<LinkClickedEventArgs> = handler.ok()?.cast()?;
        let token = self.next_handler.get();
        self.next_handler.set(token.wrapping_add(1));
        self.handlers.borrow_mut().push((token, handler));
        Ok(token)
    }

    pub(crate) fn remove_handler(&self, token: i64) {
        self.handlers
            .borrow_mut()
            .retain(|(existing, _)| *existing != token);
    }

    pub(crate) fn invoke_handlers(&self, args: &IInspectable) -> bool {
        let handlers: Vec<CallableEventHandler<LinkClickedEventArgs>> = self
            .handlers
            .borrow()
            .iter()
            .map(|(_, handler)| handler.clone())
            .collect();
        if handlers.is_empty() {
            return false;
        }
        let Ok(sender) = self.object() else {
            return false;
        };
        let Ok(args) = args.cast::<LinkClickedEventArgs>() else {
            return false;
        };
        for handler in handlers {
            let _ = handler.Invoke(&sender, &args);
        }
        self.object()
            .ok()
            .and_then(|_| args.cast::<ILinkClickedEventArgs>().ok())
            .and_then(|args| args.Handled().ok())
            .unwrap_or(false)
    }

    pub(crate) fn begin_parse(&self, key: DocumentKey) -> u64 {
        let generation = self.parse_generation.get().wrapping_add(1);
        self.parse_generation.set(generation);
        self.parse_pending.set(true);
        *self.parse_key.borrow_mut() = Some(key);
        self.parse_started.set(Some(Instant::now()));
        generation
    }

    pub(crate) fn pending_parse_key(&self) -> Option<DocumentKey> {
        self.parse_key.borrow().clone()
    }

    pub(crate) fn parse_generation(&self) -> u64 {
        self.parse_generation.get()
    }

    pub(crate) fn layout_paint_revision(&self) -> u64 {
        self.layout_paint_revision.get()
    }

    fn is_palette_dirty(&self) -> bool {
        self.palette_dirty.get() || !self.palette_cache_enabled.get()
    }

    /// Resolves the palette only when a theme or input change marked it dirty.
    pub(crate) fn resolved_palette(&self) -> Rc<Palette> {
        if self.is_palette_dirty() {
            Rc::new(Palette::resolve(self))
        } else {
            Rc::clone(&*self.palette.borrow())
        }
    }

    pub(crate) fn mark_palette_dirty(&self) {
        self.palette_dirty.set(true);
    }

    pub(crate) fn disable_palette_cache(&self) {
        self.palette_cache_enabled.set(false);
        self.palette_dirty.set(true);
    }

    pub(crate) fn clear_palette_dirty(&self) {
        if self.palette_cache_enabled.get() {
            self.palette_dirty.set(false);
        }
    }

    /// Whether the current layout was measured with `palette`.
    pub(crate) fn layout_palette_matches(&self, palette: &Palette) -> bool {
        self.layout_palette.borrow().as_ref() == palette
    }

    pub(crate) fn set_layout_palette(&self, palette: &Rc<Palette>) {
        *self.layout_palette.borrow_mut() = Rc::clone(palette);
    }

    pub(crate) fn set_ui_settings_revoker(&self, revoker: EventRevoker) {
        *self.ui_settings_revoker.borrow_mut() = Some(revoker);
    }

    pub(crate) fn bump_layout_paint_revision(&self) {
        self.layout_paint_revision
            .set(self.layout_paint_revision.get().wrapping_add(1));
        *self.automation_flat_cache.borrow_mut() = None;
    }

    pub(crate) fn document_revision(&self) -> u64 {
        self.document_revision.get()
    }

    pub(crate) fn bump_document_revision(&self) {
        self.document_revision
            .set(self.document_revision.get().wrapping_add(1));
        *self.automation_text_cache.borrow_mut() = None;
        *self.automation_flat_cache.borrow_mut() = None;
    }

    /// The rendered document text used by UI Automation, cached until the displayed
    /// document changes.
    pub(crate) fn automation_text(&self) -> Arc<Vec<u16>> {
        let revision = self.document_revision();
        if let Some((cached_revision, text)) = self.automation_text_cache.borrow().as_ref()
            && *cached_revision == revision
        {
            return Arc::clone(text);
        }
        let text = if let Some(document) = self.rendered_document.borrow().as_ref() {
            Arc::new(document.rendered_wide())
        } else if let Some((_, document)) = self.document_cache.borrow().as_ref() {
            Arc::new(document.rendered_wide())
        } else {
            self.string(&properties::TEXT)
                .map(|text| Arc::new(text.to_string_lossy().encode_utf16().collect()))
                .unwrap_or_default()
        };
        *self.automation_text_cache.borrow_mut() = Some((revision, Arc::clone(&text)));
        text
    }

    /// The flattened text/span map used by automation selection, visible ranges and
    /// scrolling. Only eager layouts have one; lazy layouts answer from the document text.
    pub(crate) fn automation_flat(&self) -> Option<Arc<selection::FlatLayout>> {
        let layout = self.document_layout.borrow();
        let layout = layout.as_ref()?;
        let document_revision = self.document_revision();
        let layout_revision = self.layout_paint_revision();
        if let Some((cached_document, cached_layout, map)) =
            self.automation_flat_cache.borrow().as_ref()
            && *cached_document == document_revision
            && *cached_layout == layout_revision
        {
            return Some(Arc::clone(map));
        }
        let map = Arc::new(selection::flat_layout(layout));
        *self.automation_flat_cache.borrow_mut() =
            Some((document_revision, layout_revision, Arc::clone(&map)));
        Some(map)
    }

    pub(crate) fn has_pending_parse(&self) -> bool {
        if !self.parse_pending.get() {
            return false;
        }
        if self
            .parse_started
            .get()
            .is_some_and(|started| started.elapsed() > PARSE_PENDING_TIMEOUT)
        {
            // The worker never delivered a result (a failed enqueue, for example).
            // Invalidate its generation so a late result is ignored, then let the next
            // render schedule a fresh parse.
            self.cancel_parse();
            return false;
        }
        true
    }

    pub(crate) fn finish_parse(&self, key: DocumentKey, document: Rc<Document>) {
        self.parse_pending.set(false);
        *self.parse_key.borrow_mut() = None;
        self.parse_started.set(None);
        *self.document_cache.borrow_mut() = Some((key, document));
    }

    pub(crate) fn cancel_parse(&self) {
        self.parse_generation
            .set(self.parse_generation.get().wrapping_add(1));
        self.parse_pending.set(false);
        *self.parse_key.borrow_mut() = None;
        self.parse_started.set(None);
    }

    /// Reads a string property through a cache refreshed by its callback.
    fn cached_string(
        &self,
        member: &PropertyMember,
        cache: &RefCell<Option<Arc<str>>>,
    ) -> Arc<str> {
        if let Some(text) = cache.borrow().as_ref() {
            return Arc::clone(text);
        }
        match self.string(member) {
            Ok(text) => {
                let text: Arc<str> = Arc::from(text.to_string_lossy());
                *cache.borrow_mut() = Some(Arc::clone(&text));
                text
            }
            // The property system may not be attached yet; do not cache the empty
            // fallback or a later render would keep using it.
            Err(_) => Arc::from(""),
        }
    }

    fn refresh_cached_string(&self, member: &PropertyMember, cache: &RefCell<Option<Arc<str>>>) {
        *cache.borrow_mut() = self
            .string(member)
            .ok()
            .map(|text| Arc::from(text.to_string_lossy()));
    }

    pub(crate) fn text_revision(&self) -> u64 {
        self.text_revision.get()
    }

    pub(crate) fn static_text_len(&self) -> usize {
        self.static_text_len.get()
    }

    pub(crate) fn set_static_text_len(&self, len: usize) {
        self.static_text_len.set(len);
    }

    /// Marks the app-supplied `Text` as changed.
    pub(crate) fn bump_text_revision(&self) {
        self.text_revision
            .set(self.text_revision.get().wrapping_add(1));
    }

    pub(crate) fn stream_source(&self) -> Option<Arc<Vec<u16>>> {
        self.stream_source.borrow().as_ref().map(Arc::clone)
    }

    pub(crate) fn is_streaming(&self) -> bool {
        self.stream_active.get()
    }

    pub(crate) fn stream_revision(&self) -> u64 {
        self.stream_revision.get()
    }

    pub(crate) fn stream_session(&self) -> u64 {
        self.stream_session.get()
    }

    pub(crate) fn set_stream_active(&self, active: bool) {
        self.stream_active.set(active);
    }

    /// Appends a chunk, seeding the stream from `Text` on the first append.
    pub(crate) fn append_stream(&self, chunk: &HSTRING) -> bool {
        let chunk_units: &[u16] = chunk;
        if chunk_units.is_empty() {
            return false;
        }
        self.stream_active.set(true);
        self.stream_revision
            .set(self.stream_revision.get().wrapping_add(1));
        // A raw completed source shares this buffer. Drop that alias before growing it
        // so `Arc::make_mut` can extend in place instead of copying the whole stream.
        self.stream_state.borrow_mut().forget_completed();
        let mut source = self.stream_source.borrow_mut();
        match source.as_mut() {
            // The render snapshot is dropped before the next Append, so this usually
            // mutates the existing allocation instead of copying the whole buffer.
            Some(buffer) => Arc::make_mut(buffer).extend_from_slice(chunk_units),
            None => {
                self.set_follow_suspended(false);
                self.set_follow_bottom(self.auto_scroll_to_end());
                let base = self.string(&properties::TEXT).unwrap_or_default();
                let base_units: &[u16] = &base;
                self.stream_state.borrow_mut().reset();
                self.stream_state.borrow_mut().forget_completed();
                self.cancel_parse();
                *self.document_cache.borrow_mut() = None;
                let mut buffer = Vec::with_capacity(base_units.len() + chunk_units.len());
                buffer.extend_from_slice(base_units);
                buffer.extend_from_slice(chunk_units);
                *source = Some(Arc::new(buffer));
            }
        }
        drop(source);
        self.stream_text_dirty.set(true);
        true
    }

    /// Publishes the stream buffer to `Text` immediately.
    pub(crate) fn sync_stream_text(&self, source: &[u16]) {
        if !self.stream_text_dirty.replace(false) {
            return;
        }
        self.text_sync_in_progress.set(true);
        let result = self.set_wide(&properties::TEXT, &HSTRING::from_wide(source));
        self.text_sync_in_progress.set(false);
        // Record the attempt even on failure so a broken property system is retried at
        // the same throttled rate instead of on every dispatcher tick.
        self.last_stream_text_sync.set(Some(Instant::now()));
        if result.is_err() {
            // The property system may not be ready yet (for example, before the control
            // is attached to a XAML tree). Retry on a later tick.
            self.stream_text_dirty.set(true);
        }
    }

    pub(crate) fn sync_stream_text_now(&self) {
        if !self.stream_text_dirty.get() {
            return;
        }
        if let Some(source) = self.stream_source() {
            self.sync_stream_text(&source);
        }
    }

    fn stream_text_sync_due(&self) -> bool {
        self.last_stream_text_sync.get().is_none_or(|last| {
            Instant::now().saturating_duration_since(last) >= STREAM_TEXT_SYNC_INTERVAL
        })
    }

    /// Publishes the stream to `Text` at most every [`STREAM_TEXT_SYNC_INTERVAL`]. A
    /// trailing repeating timer writes the last chunk after rendering has stopped.
    pub(crate) fn schedule_stream_text_sync(self: &Rc<Self>) {
        if !self.stream_text_dirty.get() {
            return;
        }
        if self.stream_text_sync_due() {
            self.sync_stream_text_now();
            return;
        }
        if self.stream_text_timer_running.get() {
            return;
        }
        if self.ensure_stream_text_timer().is_err() {
            self.sync_stream_text_now();
            return;
        }
        let Some(timer) = self.stream_text_timer.borrow().as_ref().cloned() else {
            self.sync_stream_text_now();
            return;
        };
        if timer.Start().is_ok() {
            self.stream_text_timer_running.set(true);
        } else {
            self.sync_stream_text_now();
        }
    }

    fn ensure_stream_text_timer(self: &Rc<Self>) -> Result<()> {
        if self.stream_text_timer.borrow().is_some() {
            return Ok(());
        }
        let dispatcher = DispatcherQueue::GetForCurrentThread()?;
        let queue = dispatcher.cast::<IDispatcherQueue>()?;
        let timer = queue.CreateTimer()?;
        timer.SetInterval(windows_time::TimeSpan::from_millis(
            STREAM_TEXT_TIMER_TICK_MS,
        ))?;
        timer.SetIsRepeating(true)?;
        let weak = UiWeak::new(self.marker()?.downgrade()?);
        let revoker = timer.Tick(move |_, _| {
            if let Some(marker) = weak.upgrade() {
                let state = properties::state_of(&marker);
                if state.stream_text_sync_due() {
                    state.sync_stream_text_now();
                    // A failed property write must not keep a timer alive forever; the
                    // next render or Append schedules another throttled attempt.
                    if state.stream_text_dirty.get() {
                        state.stop_stream_text_timer();
                    }
                } else if !state.stream_text_dirty.get() {
                    state.stop_stream_text_timer();
                }
            }
        })?;
        *self.stream_text_timer.borrow_mut() = Some(timer);
        *self.stream_text_revoker.borrow_mut() = Some(revoker);
        Ok(())
    }

    fn stop_stream_text_timer(&self) {
        if let Some(timer) = self.stream_text_timer.borrow().as_ref() {
            let _ = timer.Stop();
        }
        self.stream_text_timer_running.set(false);
    }

    pub(crate) fn take_text_sync(&self) -> bool {
        self.text_sync_in_progress.replace(false)
    }

    pub(crate) fn text_is_stream_source(&self) -> bool {
        let source = self.stream_source.borrow();
        let Some(source) = source.as_deref() else {
            return false;
        };
        self.string(&properties::TEXT).is_ok_and(|text| {
            let text: &[u16] = &text;
            text == source.as_slice()
        })
    }

    pub(crate) fn reset_stream(&self) {
        self.stop_stream_text_timer();
        self.last_stream_text_sync.set(None);
        self.stream_active.set(false);
        self.stream_text_dirty.set(false);
        self.stream_source.borrow_mut().take();
        self.stream_revision
            .set(self.stream_revision.get().wrapping_add(1));
        self.stream_session
            .set(self.stream_session.get().wrapping_add(1));
        self.stream_state.borrow_mut().reset();
        self.stream_state.borrow_mut().forget_completed();
        self.cancel_parse();
        *self.document_cache.borrow_mut() = None;
    }

    /// Releases the document tree, measured layout and decoded assets immediately, even
    /// while the control is unloaded. `Reset` uses this so a discarded large document does
    /// not stay resident until the next render.
    pub(crate) fn release_document_caches(&self) {
        *self.document_cache.borrow_mut() = None;
        *self.rendered_document.borrow_mut() = None;
        *self.document_layout.borrow_mut() = None;
        *self.lazy_layout.borrow_mut() = None;
        *self.automation_text_cache.borrow_mut() = None;
        *self.automation_flat_cache.borrow_mut() = None;
        *self.selection_paint.borrow_mut() = selection::SelectionPaint::default();
        *self.selection_paint_key.borrow_mut() = None;
        self.selection.borrow_mut().clear();
        self.assets.borrow_mut().clear();
        if let Some(renderer) = self.renderer.borrow_mut().as_mut() {
            renderer.clear_bitmaps();
        }
        self.static_text_len.set(0);
        self.set_document_height(0.0);
        self.set_follow_bottom(false);
        self.set_follow_suspended(false);
        let _ = self.take_anchor_scroll_target();
        self.clear_scroll_target();
        self.end_scroll_to_end();
    }

    pub(crate) fn tap_registered(&self) -> bool {
        self.tap_registered.get()
    }

    pub(crate) fn mark_tap_registered(&self) {
        self.tap_registered.set(true);
    }

    pub(crate) fn control_events_registered(&self) -> bool {
        self.control_events_registered.get()
    }

    pub(crate) fn mark_control_events_registered(&self) {
        self.control_events_registered.set(true);
    }

    pub(crate) fn has_xaml_root_subscription_for(&self, root: &XamlRoot) -> bool {
        self.xaml_root_subscription
            .borrow()
            .as_ref()
            .and_then(|(weak, _)| weak.upgrade())
            .is_some_and(|current| current == *root)
    }

    pub(crate) fn set_xaml_root_subscription(&self, root: Weak<XamlRoot>, token: i64) {
        *self.xaml_root_subscription.borrow_mut() = Some((root, token));
    }

    pub(crate) fn take_xaml_root_subscription(&self) -> Option<(Weak<XamlRoot>, i64)> {
        self.xaml_root_subscription.borrow_mut().take()
    }

    /// Records a render failure; returns whether one retry is useful.
    pub(crate) fn record_render_failure(&self) -> bool {
        let failures = self.render_failures.get().saturating_add(1);
        self.render_failures.set(failures);
        failures <= 1
    }

    pub(crate) fn reset_render_failures(&self) {
        self.render_failures.set(0);
    }

    pub(crate) fn last_scale(&self) -> f32 {
        self.last_scale.get()
    }

    pub(crate) fn set_last_scale(&self, scale: f32) {
        self.last_scale.set(scale);
    }

    pub(crate) fn follow_bottom(&self) -> bool {
        self.follow_bottom.get()
    }

    pub(crate) fn set_follow_bottom(&self, value: bool) {
        self.follow_bottom.set(value);
    }

    pub(crate) fn follow_suspended(&self) -> bool {
        self.follow_suspended.get()
    }

    pub(crate) fn set_follow_suspended(&self, value: bool) {
        self.follow_suspended.set(value);
    }

    /// Records the offset seen by `ViewChanged`; true means the user moved upward. The
    /// settle correction only scrolls down, so an upward move is a user gesture and must
    /// release the auto-follow latch instead of fighting it.
    pub(crate) fn observe_scroll_offset(&self, offset: f32) -> bool {
        let previous = self.last_view_offset.replace(Some(offset));
        previous.is_some_and(|previous| offset < previous - 1.0)
    }

    /// Applies a pending invalidation before layout-reading API calls.
    pub(crate) fn flush_render(self: &Rc<Self>) {
        if self.dirty.replace(false) {
            super::control::render_now(self);
        }
    }

    pub(crate) fn auto_scroll_to_end(&self) -> bool {
        self.boolean(&properties::AUTO_SCROLL_TO_END)
            .unwrap_or(true)
    }

    pub(crate) fn is_text_selection_enabled(&self) -> bool {
        self.boolean(&properties::IS_TEXT_SELECTION_ENABLED)
            .unwrap_or(true)
    }

    pub(crate) fn set_keyboard_accelerators(&self, accelerators: Vec<KeyboardAccelerator>) {
        *self.keyboard_accelerators.borrow_mut() = accelerators;
    }

    pub(crate) fn set_selection_accelerators_enabled(&self, enabled: bool) {
        // `IsEnabled` rather than removing them: the control keeps its accelerators for
        // its lifetime, and toggling the property is enough to stop Ctrl+A/C.
        for accelerator in self.keyboard_accelerators.borrow().iter() {
            let _ = accelerator.SetIsEnabled(enabled);
        }
    }

    /// Scopes accelerators once the control is in the visual tree.
    pub(crate) fn attach_accelerator_scope(&self, scope: &DependencyObject) {
        for accelerator in self.keyboard_accelerators.borrow().iter() {
            let _ = accelerator.SetScopeOwner(scope);
        }
    }

    pub(crate) fn clear_accelerator_scope(&self) {
        for accelerator in self.keyboard_accelerators.borrow().iter() {
            let _ = accelerator.SetScopeOwner(None::<&DependencyObject>);
        }
    }

    pub(crate) fn base_url(&self) -> Arc<str> {
        self.cached_string(&properties::BASE_URL, &self.base_url_cache)
    }

    pub(crate) fn refresh_base_url_cache(&self) {
        self.refresh_cached_string(&properties::BASE_URL, &self.base_url_cache);
    }
}

impl Drop for ViewState {
    fn drop(&mut self) {
        if let Some((root, token)) = self.xaml_root_subscription.get_mut().take()
            && let Some(root) = root.upgrade()
        {
            super::control::remove_xaml_root_changed(&root, token);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::streaming::SourceText;
    use super::{DocumentKey, ViewState};
    use std::rc::Rc;
    use std::sync::Arc;
    use windows_core::HSTRING;

    #[test]
    fn append_stream_extends_and_resets() {
        let state = ViewState::new();
        assert!(!state.is_streaming());
        assert!(!state.append_stream(&HSTRING::from("")));
        assert!(state.append_stream(&HSTRING::from("one")));
        assert_eq!(
            state
                .stream_source()
                .as_deref()
                .map(|units| String::from_utf16_lossy(units)),
            Some("one".to_string())
        );
        assert!(state.append_stream(&HSTRING::from(" two")));
        assert_eq!(
            state
                .stream_source()
                .as_deref()
                .map(|units| String::from_utf16_lossy(units)),
            Some("one two".to_string())
        );
        assert!(state.append_stream(&HSTRING::from(" 😀")));
        assert_eq!(
            state
                .stream_source()
                .as_deref()
                .map(|units| String::from_utf16_lossy(units)),
            Some("one two 😀".to_string())
        );
        assert!(state.is_streaming());

        state.reset_stream();
        assert!(!state.is_streaming());
        assert!(state.stream_source().is_none());
    }

    #[test]
    fn a_new_stream_arms_auto_follow() {
        let state = ViewState::new();
        state.set_follow_bottom(false);
        state.set_follow_suspended(true);
        assert!(state.append_stream(&HSTRING::from("one")));
        assert!(state.follow_bottom());
        assert!(!state.follow_suspended());

        // A continuation chunk must not re-arm following after the user scrolled away.
        state.set_follow_bottom(false);
        state.set_follow_suspended(true);
        assert!(state.append_stream(&HSTRING::from(" two")));
        assert!(!state.follow_bottom());
        assert!(state.follow_suspended());
    }

    #[test]
    fn a_raw_completed_source_does_not_force_stream_cow() {
        let state = ViewState::new();
        assert!(state.append_stream(&HSTRING::from("x".repeat(70 * 1024))));
        let revision = state.stream_revision();
        let snapshot = state.stream_source().unwrap();
        let completed = state
            .stream_state
            .borrow_mut()
            .completed_source(&snapshot, revision);
        assert!(matches!(completed, SourceText::Raw(_)));
        drop(completed);
        drop(snapshot);

        let before = Arc::as_ptr(&state.stream_source().unwrap());
        assert!(state.append_stream(&HSTRING::from(" more")));
        let after = Arc::as_ptr(&state.stream_source().unwrap());
        assert_eq!(
            before, after,
            "append must reuse the buffer after the raw cache is dropped"
        );
    }

    #[test]
    fn pending_parse_is_tracked_until_completion() {
        let state = ViewState::new();
        assert!(!state.has_pending_parse());
        let generation = state.begin_parse(DocumentKey::Stream(1));
        assert!(state.has_pending_parse());
        assert_eq!(state.parse_generation(), generation);
        assert_eq!(state.pending_parse_key(), Some(DocumentKey::Stream(1)));
        state.finish_parse(
            DocumentKey::Stream(1),
            Rc::new(crate::markdown_view::document::Document::default()),
        );
        assert!(!state.has_pending_parse());
        state.begin_parse(DocumentKey::Stream(2));
        state.cancel_parse();
        assert!(!state.has_pending_parse());
        assert_eq!(state.pending_parse_key(), None);
    }

    #[test]
    fn a_lost_parse_completion_expires() {
        let state = ViewState::new();
        state.begin_parse(DocumentKey::Stream(1));
        state.parse_started.set(Some(
            std::time::Instant::now() - std::time::Duration::from_secs(61),
        ));
        // The worker never delivered a result; the latch must not suppress later parses.
        assert!(!state.has_pending_parse());
        assert_eq!(state.pending_parse_key(), None);
    }

    #[test]
    fn release_document_caches_drops_document_layout_and_assets() {
        let state = ViewState::new();
        let id = crate::markdown_view::assets::AssetStore::image_id("a.png", "", (0.0, 0.0));
        state.assets.borrow_mut().insert_test_loading_image(id);
        *state.document_cache.borrow_mut() = Some((
            DocumentKey::Stream(1),
            Rc::new(crate::markdown_view::document::Document::default()),
        ));
        *state.rendered_document.borrow_mut() =
            Some(Rc::new(crate::markdown_view::document::Document::default()));
        *state.document_layout.borrow_mut() =
            Some(crate::markdown_view::layout::DocumentLayout::default());

        let _ = state.automation_text();
        assert!(state.automation_text_cache.borrow().is_some());

        state.release_document_caches();

        assert!(state.document_cache.borrow().is_none());
        assert!(state.rendered_document.borrow().is_none());
        assert!(state.document_layout.borrow().is_none());
        assert!(state.lazy_layout.borrow().is_none());
        assert!(state.automation_text_cache.borrow().is_none());
        assert!(state.assets.borrow().get(id).is_none());
        assert_eq!(state.document_height(), 0.0);
    }

    #[test]
    fn disabling_palette_cache_forces_resolution_on_every_redraw() {
        let state = ViewState::new();
        assert!(state.is_palette_dirty());
        state.clear_palette_dirty();
        assert!(!state.is_palette_dirty());
        state.mark_palette_dirty();
        assert!(state.is_palette_dirty());
        state.clear_palette_dirty();

        state.disable_palette_cache();
        assert!(state.is_palette_dirty());
        state.clear_palette_dirty();
        assert!(state.is_palette_dirty());
    }
}

#[cfg(test)]
mod automation_cache_tests {
    use super::super::assets::AssetStore;
    use super::super::document::parse;
    use super::super::layout::{TextSystem, layout_document};
    use super::super::theme::Palette;
    use super::ViewState;
    use std::rc::Rc;
    use std::sync::Arc;

    #[test]
    fn automation_text_and_flat_maps_are_cached_per_revision() {
        let state = ViewState::new();
        let document = Rc::new(parse("hello world\n"));
        *state.rendered_document.borrow_mut() = Some(Rc::clone(&document));
        let text = state.automation_text();
        assert!(Arc::ptr_eq(&text, &state.automation_text()));
        state.bump_document_revision();
        assert!(!Arc::ptr_eq(&text, &state.automation_text()));

        let mut ts = TextSystem::default();
        let layout = layout_document(
            &document,
            400.0,
            &Palette::light(),
            &AssetStore::default(),
            "",
            &mut ts,
        );
        *state.document_layout.borrow_mut() = Some(layout);
        let flat = state.automation_flat().expect("eager layout map");
        assert!(Arc::ptr_eq(
            &flat,
            &state.automation_flat().expect("cached map")
        ));
        state.bump_layout_paint_revision();
        assert!(!Arc::ptr_eq(
            &flat,
            &state.automation_flat().expect("new layout map")
        ));
    }
}
