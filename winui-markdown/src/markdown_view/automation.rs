//! Read-only UI Automation text pattern for `MarkdownView`.
//!
//! The control paints its own text, so it has no XAML text element for the framework's
//! `TextBlockAutomationPeer`. This module gives it the equivalent of that peer's
//! `TextPattern`: a document range over the rendered plain text, with text-unit navigation.
//!
//! The provider and its ranges work on a UTF-16 snapshot. That keeps UIA calls independent
//! of the UI thread's live layout; selection and geometry are deliberately limited in this
//! first phase.

use super::automation_offsets::{IMarkdownTextRangeOffsets, IMarkdownTextRangeOffsets_Impl};
use super::properties::{MARKDOWN_VIEW_MARKER, state_of};
use super::selection;
use super::state::ViewState;
use crate::local::UiWeak;
use crate::ui_thread::UiThread;
use crate::winrt::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use windows_core::*;

/// Creates the peer for the control's `OnCreateAutomationPeer`.
pub(crate) fn create_peer(state: std::rc::Rc<ViewState>) -> Result<AutomationPeer> {
    let owner: FrameworkElement = state.object()?.cast()?;
    // UIA objects are kept alive by the automation client; don't let a provider or range
    // extend the control's state (document, layout, assets) beyond the control's lifetime.
    let implementation = MarkdownViewAutomationPeer {
        state: UiWeak::new(state.marker()?.downgrade()?),
        ui: UiThread::current()?,
        base: Arc::new(OnceLock::new()),
    };
    let base = Arc::clone(&implementation.base);
    let (peer, inner) = compose_peer(&owner, implementation)?;
    // A base reference that cannot be marshaled only loses the standard peer properties;
    // the text pattern still works.
    if let Ok(reference) = AgileReference::new(&inner) {
        let _ = base.set(reference);
    }
    peer.cast()
}

/// The generated compose helper discards the inner non-delegating peer; keep it so the
/// overrides can forward standard automation behavior.
fn compose_peer(
    owner: &FrameworkElement,
    implementation: MarkdownViewAutomationPeer,
) -> Result<(AutomationPeer, IInspectable)> {
    let factory: IFrameworkElementAutomationPeerFactory = windows_core::imp::load_factory::<
        FrameworkElementAutomationPeer,
        IFrameworkElementAutomationPeerFactory,
    >()?;
    let (outer, slot) = unsafe { Compose::compose(implementation) };
    let mut result = core::ptr::null_mut();
    // SAFETY: `slot` points into the outer allocation and stays valid across the call.
    unsafe {
        (Interface::vtable(&factory).CreateInstanceWithOwner)(
            Interface::as_raw(&factory),
            Interface::as_raw(owner),
            core::mem::transmute_copy(&outer),
            slot as *mut Option<IInspectable> as *mut *mut core::ffi::c_void,
            &mut result,
        )
        .ok()?;
    }
    let peer: AutomationPeer = unsafe { windows_core::imp::from_abi(result)? };
    let inner = slot.as_ref().cloned().ok_or_else(|| Error::from(E_FAIL))?;
    Ok((peer, inner))
}

fn composed_overrides(
    base: &OnceLock<AgileReference<IInspectable>>,
) -> Result<IAutomationPeerOverrides> {
    base.get()
        .ok_or_else(|| Error::from(E_FAIL))?
        .resolve()?
        .cast()
}

#[implement(IAutomationPeerOverrides, Compose = true)]
struct MarkdownViewAutomationPeer {
    state: UiWeak<MARKDOWN_VIEW_MARKER>,
    ui: UiThread,
    base: Arc<OnceLock<AgileReference<IInspectable>>>,
}

impl IAutomationPeerOverrides_Impl for MarkdownViewAutomationPeer_Impl {
    fn GetPatternCore(&self, pattern_interface: PatternInterface) -> Result<IInspectable> {
        if pattern_interface == PatternInterface::Text {
            let provider: IInspectable = MarkdownTextProvider {
                state: self.state.clone(),
                ui: self.ui.clone(),
            }
            .into();
            Ok(provider)
        } else {
            composed_overrides(&self.base)?.GetPatternCore(pattern_interface)
        }
    }

    fn GetAcceleratorKeyCore(&self) -> Result<HSTRING> {
        Ok(composed_overrides(&self.base)?
            .GetAcceleratorKeyCore()?
            .into())
    }

    fn GetAccessKeyCore(&self) -> Result<HSTRING> {
        Ok(composed_overrides(&self.base)?.GetAccessKeyCore()?.into())
    }

    fn GetAutomationControlTypeCore(&self) -> Result<AutomationControlType> {
        Ok(AutomationControlType::Document)
    }

    fn GetAutomationIdCore(&self) -> Result<HSTRING> {
        Ok(composed_overrides(&self.base)?
            .GetAutomationIdCore()?
            .into())
    }

    fn GetBoundingRectangleCore(&self) -> Result<Rect> {
        composed_overrides(&self.base)?.GetBoundingRectangleCore()
    }

    fn GetChildrenCore(&self) -> Result<windows_collections::IVector<AutomationPeer>> {
        composed_overrides(&self.base)?.GetChildrenCore()
    }

    fn NavigateCore(&self, direction: AutomationNavigationDirection) -> Result<IInspectable> {
        composed_overrides(&self.base)?.NavigateCore(direction)
    }

    fn GetClassNameCore(&self) -> Result<HSTRING> {
        Ok(HSTRING::from("MarkdownView"))
    }

    fn GetClickablePointCore(&self) -> Result<Point> {
        composed_overrides(&self.base)?.GetClickablePointCore()
    }

    fn GetHelpTextCore(&self) -> Result<HSTRING> {
        Ok(composed_overrides(&self.base)?.GetHelpTextCore()?.into())
    }

    fn GetItemStatusCore(&self) -> Result<HSTRING> {
        Ok(composed_overrides(&self.base)?.GetItemStatusCore()?.into())
    }

    fn GetItemTypeCore(&self) -> Result<HSTRING> {
        Ok(composed_overrides(&self.base)?.GetItemTypeCore()?.into())
    }

    fn GetLabeledByCore(&self) -> Result<AutomationPeer> {
        composed_overrides(&self.base)?.GetLabeledByCore()
    }

    fn GetLocalizedControlTypeCore(&self) -> Result<HSTRING> {
        Ok(HSTRING::from("Markdown document"))
    }

    fn GetNameCore(&self) -> Result<HSTRING> {
        // Keep a name supplied through AutomationProperties.Name; fall back to a
        // descriptive name for the painted document.
        let name = composed_overrides(&self.base)?.GetNameCore()?;
        if name.is_empty() {
            Ok(HSTRING::from("Markdown document"))
        } else {
            Ok(name.into())
        }
    }

    fn GetOrientationCore(&self) -> Result<AutomationOrientation> {
        composed_overrides(&self.base)?.GetOrientationCore()
    }

    fn HasKeyboardFocusCore(&self) -> Result<bool> {
        composed_overrides(&self.base)?.HasKeyboardFocusCore()
    }

    fn IsContentElementCore(&self) -> Result<bool> {
        Ok(true)
    }

    fn IsControlElementCore(&self) -> Result<bool> {
        Ok(true)
    }

    fn IsEnabledCore(&self) -> Result<bool> {
        composed_overrides(&self.base)?.IsEnabledCore()
    }

    fn IsKeyboardFocusableCore(&self) -> Result<bool> {
        composed_overrides(&self.base)?.IsKeyboardFocusableCore()
    }

    fn IsOffscreenCore(&self) -> Result<bool> {
        composed_overrides(&self.base)?.IsOffscreenCore()
    }

    fn IsPasswordCore(&self) -> Result<bool> {
        composed_overrides(&self.base)?.IsPasswordCore()
    }

    fn IsRequiredForFormCore(&self) -> Result<bool> {
        composed_overrides(&self.base)?.IsRequiredForFormCore()
    }

    fn SetFocusCore(&self) -> Result<()> {
        composed_overrides(&self.base)?.SetFocusCore()
    }

    fn GetPeerFromPointCore(&self, _point: &Point) -> Result<AutomationPeer> {
        // Return the composed peer itself. Delegating this to a separate base peer makes
        // point selection resolve to another UIA element (often the parent TabView).
        let base = self
            .base
            .get()
            .ok_or_else(|| Error::from(E_FAIL))?
            .resolve()?;
        base.cast()
    }

    fn GetElementFromPointCore(&self, _point: &Point) -> Result<IInspectable> {
        let base = self
            .base
            .get()
            .ok_or_else(|| Error::from(E_FAIL))?
            .resolve()?;
        Ok(base)
    }

    fn GetFocusedElementCore(&self) -> Result<IInspectable> {
        composed_overrides(&self.base)?.GetFocusedElementCore()
    }

    fn GetLiveSettingCore(&self) -> Result<AutomationLiveSetting> {
        composed_overrides(&self.base)?.GetLiveSettingCore()
    }

    fn ShowContextMenuCore(&self) -> Result<()> {
        composed_overrides(&self.base)?.ShowContextMenuCore()
    }

    fn GetControlledPeersCore(&self) -> Result<windows_collections::IVectorView<AutomationPeer>> {
        composed_overrides(&self.base)?.GetControlledPeersCore()
    }

    fn GetAnnotationsCore(&self) -> Result<windows_collections::IVector<AutomationPeerAnnotation>> {
        composed_overrides(&self.base)?.GetAnnotationsCore()
    }

    fn GetPositionInSetCore(&self) -> Result<i32> {
        composed_overrides(&self.base)?.GetPositionInSetCore()
    }

    fn GetSizeOfSetCore(&self) -> Result<i32> {
        composed_overrides(&self.base)?.GetSizeOfSetCore()
    }

    fn GetLevelCore(&self) -> Result<i32> {
        composed_overrides(&self.base)?.GetLevelCore()
    }

    fn GetLandmarkTypeCore(&self) -> Result<AutomationLandmarkType> {
        composed_overrides(&self.base)?.GetLandmarkTypeCore()
    }

    fn GetLocalizedLandmarkTypeCore(&self) -> Result<HSTRING> {
        Ok(composed_overrides(&self.base)?
            .GetLocalizedLandmarkTypeCore()?
            .into())
    }

    fn IsPeripheralCore(&self) -> Result<bool> {
        composed_overrides(&self.base)?.IsPeripheralCore()
    }

    fn IsDataValidForFormCore(&self) -> Result<bool> {
        composed_overrides(&self.base)?.IsDataValidForFormCore()
    }

    fn GetFullDescriptionCore(&self) -> Result<HSTRING> {
        Ok(composed_overrides(&self.base)?
            .GetFullDescriptionCore()?
            .into())
    }

    fn GetDescribedByCore(&self) -> Result<windows_collections::IIterable<AutomationPeer>> {
        composed_overrides(&self.base)?.GetDescribedByCore()
    }

    fn GetFlowsToCore(&self) -> Result<windows_collections::IIterable<AutomationPeer>> {
        composed_overrides(&self.base)?.GetFlowsToCore()
    }

    fn GetFlowsFromCore(&self) -> Result<windows_collections::IIterable<AutomationPeer>> {
        composed_overrides(&self.base)?.GetFlowsFromCore()
    }

    fn GetCultureCore(&self) -> Result<i32> {
        composed_overrides(&self.base)?.GetCultureCore()
    }

    fn GetHeadingLevelCore(&self) -> Result<AutomationHeadingLevel> {
        composed_overrides(&self.base)?.GetHeadingLevelCore()
    }

    fn IsDialogCore(&self) -> Result<bool> {
        composed_overrides(&self.base)?.IsDialogCore()
    }
}

#[implement(ITextProvider)]
struct MarkdownTextProvider {
    state: UiWeak<MARKDOWN_VIEW_MARKER>,
    ui: UiThread,
}

impl MarkdownTextProvider {
    fn text(&self) -> Result<Arc<Vec<u16>>> {
        let weak = self.state.clone();
        self.ui
            .invoke(move || {
                let marker = weak.upgrade()?;
                let state = state_of(&marker);
                Some(state.automation_text())
            })?
            .ok_or_else(|| Error::from(E_FAIL))
    }

    fn selection(&self, text_len: usize) -> Result<Option<(usize, usize)>> {
        let weak = self.state.clone();
        self.ui
            .invoke(move || {
                let marker = weak.upgrade()?;
                let state = state_of(&marker);
                Some(selection_range(&state, text_len))
            })?
            .ok_or_else(|| Error::from(E_FAIL))
    }

    fn visible_range(&self, text_len: usize) -> Result<Option<(usize, usize)>> {
        let weak = self.state.clone();
        self.ui
            .invoke(move || {
                let marker = weak.upgrade()?;
                let state = state_of(&marker);
                Some(visible_range(&state, text_len))
            })?
            .ok_or_else(|| Error::from(E_FAIL))
    }

    fn range(&self, text: &Arc<Vec<u16>>, start: usize, end: usize) -> Result<ITextRangeProvider> {
        let start = start.min(text.len());
        let object: IInspectable = MarkdownTextRange {
            state: self.state.clone(),
            ui: self.ui.clone(),
            text: Arc::clone(text),
            start: AtomicUsize::new(start),
            end: AtomicUsize::new(end.min(text.len()).max(start)),
        }
        .into();
        object.cast()
    }
}

impl ITextProvider_Impl for MarkdownTextProvider_Impl {
    fn DocumentRange(&self) -> Result<ITextRangeProvider> {
        let text = self.text()?;
        self.range(&text, 0, text.len())
    }

    fn SupportedTextSelection(&self) -> Result<SupportedTextSelection> {
        let text = self.text()?;
        Ok(if self.selection(text.len())?.is_some() {
            SupportedTextSelection::Single
        } else {
            SupportedTextSelection::None
        })
    }

    fn GetSelection(&self) -> Result<Array<ITextRangeProvider>> {
        let text = self.text()?;
        match self.selection(text.len())? {
            Some((start, end)) => {
                let range = self.range(&text, start, end)?;
                Ok(Array::from_slice(&[Some(range)]))
            }
            None => Ok(Array::new()),
        }
    }

    fn GetVisibleRanges(&self) -> Result<Array<ITextRangeProvider>> {
        let text = self.text()?;
        let (start, end) = self.visible_range(text.len())?.unwrap_or((0, text.len()));
        let range = self.range(&text, start, end)?;
        Ok(Array::from_slice(&[Some(range)]))
    }

    fn RangeFromChild(&self, _child: Ref<IRawElementProviderSimple>) -> Result<ITextRangeProvider> {
        let text = self.text()?;
        self.range(&text, 0, text.len())
    }

    fn RangeFromPoint(&self, _screen_location: &Point) -> Result<ITextRangeProvider> {
        let text = self.text()?;
        self.range(&text, 0, text.len())
    }
}

#[implement(ITextRangeProvider, IMarkdownTextRangeOffsets)]
struct MarkdownTextRange {
    state: UiWeak<MARKDOWN_VIEW_MARKER>,
    ui: UiThread,
    text: Arc<Vec<u16>>,
    start: AtomicUsize,
    end: AtomicUsize,
}

impl MarkdownTextRange {
    fn bounds(&self) -> (usize, usize) {
        let start = self.start.load(Ordering::Relaxed).min(self.text.len());
        let end = self
            .end
            .load(Ordering::Relaxed)
            .min(self.text.len())
            .max(start);
        (start, end)
    }

    fn clone_range(&self) -> Result<ITextRangeProvider> {
        let (start, end) = self.bounds();
        let object: IInspectable = MarkdownTextRange {
            state: self.state.clone(),
            ui: self.ui.clone(),
            text: Arc::clone(&self.text),
            start: AtomicUsize::new(start),
            end: AtomicUsize::new(end),
        }
        .into();
        object.cast()
    }

    fn unit_bounds(&self, unit: TextUnit) -> (usize, usize) {
        let (start, end) = self.bounds();
        match unit {
            TextUnit::Character => {
                let start = start.min(self.text.len().saturating_sub(1));
                let end = next_char_boundary(&self.text, start).max(start + 1);
                (start, end.min(self.text.len()))
            }
            TextUnit::Word => word_bounds(&self.text, start, end),
            TextUnit::Line => line_bounds(&self.text, start, end),
            TextUnit::Paragraph => paragraph_bounds(&self.text, start, end),
            TextUnit::Document => (0, self.text.len()),
            // `Format` and `Page` have no finer model in phase one.
            _ => (start, end),
        }
    }
}

impl IMarkdownTextRangeOffsets_Impl for MarkdownTextRange_Impl {
    fn Start(&self) -> Result<i32> {
        Ok(self.bounds().0.min(i32::MAX as usize) as i32)
    }

    fn End(&self) -> Result<i32> {
        Ok(self.bounds().1.min(i32::MAX as usize) as i32)
    }
}

impl ITextRangeProvider_Impl for MarkdownTextRange_Impl {
    fn Clone(&self) -> Result<ITextRangeProvider> {
        self.clone_range()
    }

    fn Compare(&self, text_range_provider: Ref<ITextRangeProvider>) -> Result<bool> {
        let Some(other) = text_range_provider.as_ref() else {
            return Ok(false);
        };
        let Ok(other) = other.cast::<IMarkdownTextRangeOffsets>() else {
            return Ok(false);
        };
        let (start, end) = self.bounds();
        Ok(other.Start()? as usize == start && other.End()? as usize == end)
    }

    fn CompareEndpoints(
        &self,
        endpoint: TextPatternRangeEndpoint,
        text_range_provider: Ref<ITextRangeProvider>,
        target_endpoint: TextPatternRangeEndpoint,
    ) -> Result<i32> {
        let Some(other) = text_range_provider.as_ref() else {
            return Ok(0);
        };
        let other = other.cast::<IMarkdownTextRangeOffsets>()?;
        let (start, end) = self.bounds();
        let left = if endpoint == TextPatternRangeEndpoint::Start {
            start
        } else {
            end
        };
        let right = if target_endpoint == TextPatternRangeEndpoint::Start {
            other.Start()? as usize
        } else {
            other.End()? as usize
        };
        Ok(match left.cmp(&right) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        })
    }

    fn ExpandToEnclosingUnit(&self, unit: TextUnit) -> Result<()> {
        let (start, end) = self.unit_bounds(unit);
        self.start.store(start, Ordering::Relaxed);
        self.end.store(end, Ordering::Relaxed);
        Ok(())
    }

    fn FindAttribute(
        &self,
        _attribute_id: i32,
        _value: Ref<IInspectable>,
        _backward: bool,
    ) -> Result<ITextRangeProvider> {
        Err(Error::from(E_NOTIMPL))
    }

    fn FindText(
        &self,
        text: &HSTRING,
        backward: bool,
        ignore_case: bool,
    ) -> Result<ITextRangeProvider> {
        let needle = text.to_string_lossy();
        if needle.is_empty() {
            return self.clone_range();
        }
        let haystack = String::from_utf16_lossy(&self.text);
        let found = if ignore_case {
            find_text_utf16(&haystack, &needle, backward, true)
        } else {
            find_text_utf16(&haystack, &needle, backward, false)
        };
        match found {
            Some((start, end)) => {
                let object: IInspectable = MarkdownTextRange {
                    state: self.state.clone(),
                    ui: self.ui.clone(),
                    text: Arc::clone(&self.text),
                    start: AtomicUsize::new(start),
                    end: AtomicUsize::new(end),
                }
                .into();
                object.cast()
            }
            None => Err(Error::from(E_NOTIMPL)),
        }
    }

    fn GetAttributeValue(&self, _attribute_id: i32) -> Result<IInspectable> {
        // Formatting attributes are a later phase; a null value tells UIA the attribute is
        // not available without failing the whole TextPattern.
        Err(Error::from(E_NOTIMPL))
    }

    fn GetBoundingRectangles(&self, return_value: &mut Array<f64>) -> Result<()> {
        // Geometry is intentionally not part of the first phase.
        *return_value = Array::new();
        Ok(())
    }

    fn GetEnclosingElement(&self) -> Result<IRawElementProviderSimple> {
        Err(Error::from(E_NOTIMPL))
    }

    fn GetText(&self, max_length: i32) -> Result<HSTRING> {
        let (start, end) = self.bounds();
        let end = if max_length < 0 {
            end
        } else {
            (start + max_length as usize).min(end)
        };
        Ok(HSTRING::from_wide(&self.text[start..end]))
    }

    fn Move(&self, unit: TextUnit, count: i32) -> Result<i32> {
        let (start, end) = self.bounds();
        if unit == TextUnit::Document {
            let (new_start, new_end) = if count > 0 {
                (self.text.len(), self.text.len())
            } else if count < 0 {
                (0, 0)
            } else {
                (start, end)
            };
            self.start.store(new_start, Ordering::Relaxed);
            self.end.store(new_end, Ordering::Relaxed);
            return Ok(count.signum() * i32::from(new_start != start || new_end != end));
        }
        let mut start = start;
        let mut end = end;
        let mut moved = 0;
        for _ in 0..count.abs() {
            if count > 0 {
                let next = next_unit(&self.text, end, unit);
                if next == end {
                    break;
                }
                start = end;
                end = next;
            } else {
                let previous = previous_unit(&self.text, start, unit);
                if previous == start {
                    break;
                }
                end = start;
                start = previous;
            }
            moved += count.signum();
        }
        self.start.store(start, Ordering::Relaxed);
        self.end.store(end, Ordering::Relaxed);
        Ok(moved)
    }

    fn MoveEndpointByUnit(
        &self,
        endpoint: TextPatternRangeEndpoint,
        unit: TextUnit,
        count: i32,
    ) -> Result<i32> {
        let mut value = if endpoint == TextPatternRangeEndpoint::Start {
            self.start.load(Ordering::Relaxed)
        } else {
            self.end.load(Ordering::Relaxed)
        };
        let mut moved = 0;
        for _ in 0..count.abs() {
            let next = if count > 0 {
                next_unit(&self.text, value, unit)
            } else {
                previous_unit(&self.text, value, unit)
            };
            if next == value {
                break;
            }
            value = next;
            moved += count.signum();
        }
        if endpoint == TextPatternRangeEndpoint::Start {
            self.start.store(
                value.min(self.end.load(Ordering::Relaxed)),
                Ordering::Relaxed,
            );
        } else {
            self.end.store(
                value.max(self.start.load(Ordering::Relaxed)),
                Ordering::Relaxed,
            );
        }
        Ok(moved)
    }

    fn MoveEndpointByRange(
        &self,
        endpoint: TextPatternRangeEndpoint,
        text_range_provider: Ref<ITextRangeProvider>,
        target_endpoint: TextPatternRangeEndpoint,
    ) -> Result<()> {
        let Some(other) = text_range_provider.as_ref() else {
            return Ok(());
        };
        let Ok(other) = other.cast::<IMarkdownTextRangeOffsets>() else {
            return Ok(());
        };
        let value = if target_endpoint == TextPatternRangeEndpoint::Start {
            other.Start()? as usize
        } else {
            other.End()? as usize
        };
        if endpoint == TextPatternRangeEndpoint::Start {
            self.start.store(
                value.min(self.end.load(Ordering::Relaxed)),
                Ordering::Relaxed,
            );
        } else {
            self.end.store(
                value.max(self.start.load(Ordering::Relaxed)),
                Ordering::Relaxed,
            );
        }
        Ok(())
    }

    fn Select(&self) -> Result<()> {
        let weak = self.state.clone();
        let (start, end) = self.bounds();
        let text_len = self.text.len();
        self.ui.invoke(move || {
            let Some(marker) = weak.upgrade() else {
                return;
            };
            let state = state_of(&marker);
            let Some(map) = state.automation_flat() else {
                return;
            };
            if map.text.len() != text_len {
                return;
            }
            let (Some(anchor), Some(focus)) = (
                selection::point_at_flat_offset(&map, start),
                selection::point_at_flat_offset(&map, end),
            ) else {
                return;
            };
            let mut selection = state.selection.borrow_mut();
            selection.anchor = Some(anchor);
            selection.focus = Some(focus);
            selection.select_all = false;
            selection.visible = true;
            selection.dragging = false;
            selection.press = None;
            drop(selection);
            state.invalidate();
        })?;
        Ok(())
    }

    fn AddToSelection(&self) -> Result<()> {
        self.Select()
    }

    fn RemoveFromSelection(&self) -> Result<()> {
        let weak = self.state.clone();
        self.ui.invoke(move || {
            let Some(marker) = weak.upgrade() else {
                return;
            };
            let state = state_of(&marker);
            state.selection.borrow_mut().clear();
            state.invalidate();
        })?;
        Ok(())
    }

    fn ScrollIntoView(&self, _align_to_top: bool) -> Result<()> {
        let weak = self.state.clone();
        let (start, _) = self.bounds();
        let text_len = self.text.len();
        self.ui.invoke(move || {
            let Some(marker) = weak.upgrade() else {
                return;
            };
            let state = state_of(&marker);
            let Some(map) = state.automation_flat() else {
                return;
            };
            if map.text.len() != text_len {
                return;
            }
            let Some(span) = map
                .spans
                .iter()
                .find(|span| span.flat_start <= start && start < span.flat_end)
                .or_else(|| map.spans.iter().find(|span| span.flat_start >= start))
            else {
                return;
            };
            if let Some(scroll) = state.scroll_viewer.borrow().as_ref() {
                let _ = scroll.ScrollToVerticalOffset(span.top as f64 - 8.0);
            }
        })?;
        Ok(())
    }

    fn GetChildren(&self) -> Result<Array<IRawElementProviderSimple>> {
        Ok(Array::new())
    }
}

fn visible_range(state: &ViewState, text_len: usize) -> Option<(usize, usize)> {
    let map = state.automation_flat()?;
    if map.text.len() != text_len {
        return None;
    }
    let scroll = state.scroll_viewer.borrow();
    let scroll = scroll.as_ref()?;
    let top = scroll.VerticalOffset().unwrap_or(0.0) as f32;
    let viewport = scroll.ViewportHeight().unwrap_or(0.0) as f32;
    if viewport <= 0.0 {
        return None;
    }
    let first = map
        .spans
        .iter()
        .find(|span| span.top + span.height >= top && span.top <= top + viewport)?;
    let last = map
        .spans
        .iter()
        .rev()
        .find(|span| span.top + span.height >= top && span.top <= top + viewport)?;
    Some((first.flat_start, last.flat_end))
}

fn selection_range(state: &ViewState, text_len: usize) -> Option<(usize, usize)> {
    let selection = state.selection.borrow();
    if selection.select_all {
        return Some((0, text_len));
    }
    let anchor = selection.anchor?;
    let focus = selection.focus?;
    let map = state.automation_flat()?;
    if map.text.len() != text_len {
        return None;
    }
    let anchor = selection::flat_offset(&map, anchor)?;
    let focus = selection::flat_offset(&map, focus)?;
    Some((anchor.min(focus), anchor.max(focus)))
}

fn char_len(text: &[u16], index: usize) -> usize {
    if index >= text.len() {
        return 0;
    }
    if (0xD800..=0xDBFF).contains(&text[index])
        && text
            .get(index + 1)
            .is_some_and(|low| (0xDC00..=0xDFFF).contains(low))
    {
        2
    } else {
        1
    }
}

fn next_char_boundary(text: &[u16], index: usize) -> usize {
    (index + char_len(text, index)).min(text.len())
}

fn is_word_unit(value: u16) -> bool {
    let Some(Ok(ch)) = char::decode_utf16([value]).next() else {
        return false;
    };
    ch.is_alphanumeric() || ch == '_'
}

fn word_bounds(text: &[u16], start: usize, end: usize) -> (usize, usize) {
    let mut start = start.min(text.len());
    let mut end = end.min(text.len()).max(start);
    while start > 0 && is_word_unit(text[start - 1]) {
        start -= 1;
    }
    while end < text.len() && is_word_unit(text[end]) {
        end += 1;
    }
    if start == end && end < text.len() {
        end = next_char_boundary(text, end);
    }
    (start, end)
}

fn line_bounds(text: &[u16], start: usize, end: usize) -> (usize, usize) {
    let mut start = start.min(text.len());
    let mut end = end.min(text.len()).max(start);
    while start > 0 && text[start - 1] != u16::from(b'\n') {
        start -= 1;
    }
    while end < text.len() && text[end] != u16::from(b'\n') {
        end += 1;
    }
    if end < text.len() {
        end += 1;
    }
    (start, end)
}

fn paragraph_bounds(text: &[u16], start: usize, end: usize) -> (usize, usize) {
    let mut start = start.min(text.len());
    let mut end = end.min(text.len()).max(start);
    while start > 0 {
        if start >= 2 && text[start - 1] == u16::from(b'\n') && text[start - 2] == u16::from(b'\n')
        {
            break;
        }
        start -= 1;
    }
    while end < text.len() {
        if end + 1 < text.len()
            && text[end] == u16::from(b'\n')
            && text[end + 1] == u16::from(b'\n')
        {
            end += 2;
            break;
        }
        end += 1;
    }
    (start, end)
}

fn next_unit(text: &[u16], value: usize, unit: TextUnit) -> usize {
    let (start, end) = (value.min(text.len()), value.min(text.len()));
    match unit {
        TextUnit::Character => next_char_boundary(text, start),
        TextUnit::Word => word_bounds(text, start, end).1,
        TextUnit::Line => line_bounds(text, start, end).1,
        TextUnit::Paragraph => paragraph_bounds(text, start, end).1,
        TextUnit::Document => text.len(),
        _ => next_char_boundary(text, start),
    }
}

fn previous_unit(text: &[u16], value: usize, unit: TextUnit) -> usize {
    let (start, end) = (value.min(text.len()), value.min(text.len()));
    match unit {
        TextUnit::Character => {
            let mut previous = 0;
            while previous < start {
                let next = next_char_boundary(text, previous);
                if next >= start {
                    break;
                }
                previous = next;
            }
            previous
        }
        TextUnit::Word => word_bounds(text, start, end).0,
        TextUnit::Line => line_bounds(text, start, end).0,
        TextUnit::Paragraph => paragraph_bounds(text, start, end).0,
        TextUnit::Document => 0,
        _ => 0,
    }
}

fn find_text_utf16(
    haystack: &str,
    needle: &str,
    backward: bool,
    ignore_case: bool,
) -> Option<(usize, usize)> {
    let haystack_fold;
    let needle_fold;
    let (haystack, needle) = if ignore_case {
        haystack_fold = haystack.to_lowercase();
        needle_fold = needle.to_lowercase();
        (haystack_fold.as_str(), needle_fold.as_str())
    } else {
        (haystack, needle)
    };
    let byte_index = if backward {
        haystack.rfind(needle)?
    } else {
        haystack.find(needle)?
    };
    let start = haystack[..byte_index].encode_utf16().count();
    let end = start + needle.encode_utf16().count();
    Some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().collect()
    }

    #[test]
    fn character_units_do_not_split_surrogate_pairs() {
        let text = wide("a😀b");
        assert_eq!(char_len(&text, 0), 1);
        assert_eq!(char_len(&text, 1), 2);
        assert_eq!(next_char_boundary(&text, 1), 3);
        assert_eq!(next_char_boundary(&text, 3), 4);
    }

    #[test]
    fn word_and_line_units_use_utf16_offsets() {
        let text = wide("hello world\nnext");
        assert_eq!(word_bounds(&text, 0, 0), (0, 5));
        assert_eq!(word_bounds(&text, 6, 6), (6, 11));
        assert_eq!(line_bounds(&text, 7, 7), (0, 12));
        assert_eq!(line_bounds(&text, 12, 12), (12, 16));
    }

    #[test]
    fn paragraph_units_stop_at_blank_lines() {
        let text = wide("first\nstill\n\nsecond");
        assert_eq!(paragraph_bounds(&text, 0, 0), (0, 13));
        assert_eq!(paragraph_bounds(&text, 13, 13), (13, 19));
    }

    #[test]
    fn find_text_returns_utf16_offsets() {
        assert_eq!(
            find_text_utf16("😀 hello", "hello", false, false),
            Some((3, 8))
        );
        assert_eq!(
            find_text_utf16("😀 hello", "HELLO", false, true),
            Some((3, 8))
        );
        assert_eq!(
            find_text_utf16("one two one", "one", true, false),
            Some((8, 11))
        );
        assert_eq!(find_text_utf16("one", "missing", false, false), None);
    }
}
