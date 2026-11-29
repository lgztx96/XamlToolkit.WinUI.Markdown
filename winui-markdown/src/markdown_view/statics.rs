// @generated from the member list in `src/markdown_view/properties.rs`.
// Do not edit.

use super::properties::*;
use crate::activation::MarkdownViewFactory_Impl;
use crate::winrt::*;

impl IMarkdownViewStatics_Impl for MarkdownViewFactory_Impl {
    fn TextProperty(&self) -> Option<DependencyProperty> {
        statics_property(&TEXT).ok()
    }
    fn AutoScrollToEndProperty(&self) -> Option<DependencyProperty> {
        statics_property(&AUTO_SCROLL_TO_END).ok()
    }
    fn BaseUrlProperty(&self) -> Option<DependencyProperty> {
        statics_property(&BASE_URL).ok()
    }
    fn ImageProviderProperty(&self) -> Option<DependencyProperty> {
        statics_property(&IMAGE_PROVIDER).ok()
    }
    fn IsTextSelectionEnabledProperty(&self) -> Option<DependencyProperty> {
        statics_property(&IS_TEXT_SELECTION_ENABLED).ok()
    }
}
