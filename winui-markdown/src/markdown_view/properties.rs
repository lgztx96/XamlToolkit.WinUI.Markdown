//! The `MarkdownView` runtime class surface: dependency properties, the class marker and
//! the event forwarding.

use crate::markdown_view::control::{MarkdownView, MarkdownView_Impl};
use crate::markdown_view::state::ViewState;
use crate::winrt::*;
use crate::xaml::{DefaultValue, PropertyMember};
use std::rc::Rc;
use windows_core::*;

pub const CLASS_NAME: &str = "XamlToolkit.WinUI.Markdown.MarkdownView";

crate::xaml::declare_control_marker!(
    MARKDOWN_VIEW_MARKER,
    MARKDOWN_VIEW_MARKER_Vtbl,
    MARKDOWN_VIEW_MARKER_Impl,
    CLASS_NAME,
    0x4c7f2a91_1d63_4e8b_a2f5_9b6c8d0e3a17
);

pub(crate) fn state_of(marker: &MARKDOWN_VIEW_MARKER) -> Rc<ViewState> {
    // SAFETY: only `MarkdownView` implements the marker.
    let implementation: &MarkdownView = unsafe { marker.as_impl() };
    implementation.state.get()
}

pub(crate) const OWNER: &str = CLASS_NAME;

pub(crate) static TEXT: PropertyMember =
    PropertyMember::typed("Text", "String", OWNER, DefaultValue::String(""))
        .with_changed(crate::markdown_view::control::text_changed);

pub(crate) static AUTO_SCROLL_TO_END: PropertyMember = PropertyMember::typed(
    "AutoScrollToEnd",
    "Boolean",
    OWNER,
    DefaultValue::Boolean(true),
)
.with_changed(crate::markdown_view::control::auto_scroll_changed);

pub(crate) static BASE_URL: PropertyMember =
    PropertyMember::typed("BaseUrl", "String", OWNER, DefaultValue::String(""))
        .with_changed(crate::markdown_view::control::base_url_changed);

pub(crate) static IMAGE_PROVIDER: PropertyMember =
    PropertyMember::typed("ImageProvider", "Object", OWNER, DefaultValue::Null)
        .with_changed(crate::markdown_view::control::image_provider_changed);

pub(crate) static IS_TEXT_SELECTION_ENABLED: PropertyMember = PropertyMember::typed(
    "IsTextSelectionEnabled",
    "Boolean",
    OWNER,
    DefaultValue::Boolean(true),
)
.with_changed(crate::markdown_view::control::selection_changed);

/// The registered `DependencyProperty` a statics getter answers with.
pub(crate) fn statics_property(member: &PropertyMember) -> Result<DependencyProperty> {
    member.register()?;
    member.dependency_property()?.cast()
}

pub(crate) static MEMBERS: &[&PropertyMember] = &[
    &TEXT,
    &AUTO_SCROLL_TO_END,
    &BASE_URL,
    &IMAGE_PROVIDER,
    &IS_TEXT_SELECTION_ENABLED,
];

impl IMarkdownView_Impl for MarkdownView_Impl {
    fn Text(&self) -> Result<HSTRING> {
        self.state.get().string(&TEXT)
    }

    fn SetText(&self, value: &HSTRING) -> Result<()> {
        self.state.get().reset_stream();
        // A Text replacement is a new document. Drop the previous tree, layouts, decoded
        // assets and automation snapshots before storing it; an unloaded view may never
        // render again to release them.
        self.state.get().release_document_caches();
        self.state.get().set_wide(&TEXT, value)?;
        // Refresh even when the framework suppresses the callback for an identical value.
        self.state.get().bump_text_revision();
        self.state.get().invalidate();
        Ok(())
    }

    fn Append(&self, text: &HSTRING) -> Result<()> {
        if self.state.get().append_stream(text) {
            self.state.get().invalidate();
        }
        Ok(())
    }

    fn Reset(&self) -> Result<()> {
        self.state.get().reset_stream();
        // Release the parsed tree, DirectWrite layouts and decoded images now: a Reset on
        // an unloaded or hidden view must not leave a large document resident.
        self.state.get().release_document_caches();
        self.state.get().set_wide(&TEXT, &HSTRING::from(""))?;
        self.state.get().bump_text_revision();
        self.state.get().clear_hover_cursor();
        let _ = self.state.get().clear_hover_link();
        self.state.get().invalidate();
        Ok(())
    }

    fn AutoScrollToEnd(&self) -> Result<bool> {
        self.state.get().boolean(&AUTO_SCROLL_TO_END)
    }

    fn SetAutoScrollToEnd(&self, value: bool) -> Result<()> {
        self.state.get().set_boolean(&AUTO_SCROLL_TO_END, value)
    }

    fn BaseUrl(&self) -> Result<HSTRING> {
        self.state.get().string(&BASE_URL)
    }

    fn SetBaseUrl(&self, value: &HSTRING) -> Result<()> {
        self.state.get().set_wide(&BASE_URL, value)?;
        self.state.get().refresh_base_url_cache();
        Ok(())
    }

    fn ImageProvider(&self) -> Result<IImageProvider> {
        self.state.get().image_provider().ok_or_else(Error::empty)
    }

    fn SetImageProvider(&self, value: Ref<IImageProvider>) -> Result<()> {
        self.state.get().set_image_provider(value.cloned())
    }

    fn IsTextSelectionEnabled(&self) -> Result<bool> {
        self.state.get().boolean(&IS_TEXT_SELECTION_ENABLED)
    }

    fn SetIsTextSelectionEnabled(&self, value: bool) -> Result<()> {
        self.state
            .get()
            .set_boolean(&IS_TEXT_SELECTION_ENABLED, value)
    }

    fn CanCopy(&self) -> Result<bool> {
        Ok(crate::markdown_view::control::can_copy(&self.state.get()))
    }

    fn SelectAll(&self) -> Result<()> {
        crate::markdown_view::control::select_all(&self.state.get());
        Ok(())
    }

    fn ClearSelection(&self) -> Result<()> {
        crate::markdown_view::control::clear_selection(&self.state.get());
        Ok(())
    }

    fn Copy(&self) -> Result<()> {
        crate::markdown_view::control::copy_selection(&self.state.get())
    }

    fn ScrollToEnd(&self) -> Result<()> {
        crate::markdown_view::control::scroll_to_end(&self.state.get())
    }

    fn LinkClicked(&self, handler: Ref<EventHandler<LinkClickedEventArgs>>) -> Result<i64> {
        self.state.get().add_handler(handler)
    }

    fn RemoveLinkClicked(&self, token: i64) -> Result<()> {
        self.state.get().remove_handler(token);
        Ok(())
    }
}
