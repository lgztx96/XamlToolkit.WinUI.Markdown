//! The control's XAML metadata: its runtime class name, the dependency-property table, and
//! the provider tables an application forwards to.

use crate::control::{MarkdownTextBlock, MarkdownTextBlock_Impl};
use crate::state::State;
use crate::winrt::*;
use crate::xaml::{DefaultValue, PropertyMember};
use std::rc::Rc;
use windows_core::*;

/// The XAML name of the control.
pub const CLASS_NAME: &str = "XamlToolkit.WinUI.Markdown.MarkdownTextBlock";

// XAML resolves an instance's type from the first implemented interface's runtime name,
// so the marker stays first in `MarkdownTextBlock`'s `#[implement]` list.
crate::xaml::declare_control_marker!(
    MARKDOWN_TEXT_BLOCK_MARKER,
    MARKDOWN_TEXT_BLOCK_MARKER_Vtbl,
    MARKDOWN_TEXT_BLOCK_MARKER_Impl,
    CLASS_NAME,
    0x8d3c1a54_5f21_4c8e_b6a7_2d9e0f4b7c31
);

/// The [`State`] behind a control object, reachable from any of its interfaces.
pub(crate) fn state_of(marker: &MARKDOWN_TEXT_BLOCK_MARKER) -> Rc<State> {
    // SAFETY: only `MarkdownTextBlock` implements the marker.
    let implementation: &MarkdownTextBlock = unsafe { marker.as_impl() };
    implementation.state.get()
}

/// The dependency-property owner: the control's own class.
pub(crate) const OWNER: &str = CLASS_NAME;

/// Declares every dependency property once: its [`PropertyMember`] table entry, the
/// `IMarkdownTextBlock` forwarding methods, `MEMBERS`, and a typed Rust setter when the
/// entry names one (only accessors with a caller are kept).
macro_rules! interface_members {
    ($(($get:ident, $set:ident, $member:ident, $kind:ident $(, $setter:ident)?)),* $(,)?) => {
        $(
            pub(crate) static $member: PropertyMember =
                interface_members!(@member $get, $kind);
        )*

        pub(crate) static MEMBERS: &[&PropertyMember] = &[$( &$member, )*];

        impl IMarkdownTextBlock_Impl for MarkdownTextBlock_Impl {
            $(
                interface_members!(@get $get, $member, $kind);
                interface_members!(@set $set, $member, $kind);
            )*

            fn LinkClicked(
                &self,
                handler: Ref<EventHandler<LinkClickedEventArgs>>,
            ) -> Result<i64> {
                self.state.get().add_winrt_handler(handler)
            }

            fn RemoveLinkClicked(&self, token: i64) -> Result<()> {
                self.state.get().remove_winrt_handler(token);
                Ok(())
            }
        }

        impl MarkdownTextBlock {
            $(
                $( interface_members!(@accessor $member, $kind, $setter); )?
            )*
        }
    };

    (@member $name:ident, text) => {
        PropertyMember::typed(stringify!($name), "String", OWNER, DefaultValue::String(""))
            .with_changed(crate::control::text_changed)
    };
    (@member $name:ident, string) => {
        PropertyMember::typed(stringify!($name), "String", OWNER, DefaultValue::String(""))
    };
    (@member $name:ident, interface) => {
        PropertyMember::typed(stringify!($name), "Object", OWNER, DefaultValue::Null)
            .with_changed(crate::control::theme_changed)
    };
    (@member $name:ident, bool) => {
        PropertyMember::typed(stringify!($name), "Boolean", OWNER, DefaultValue::Boolean(true))
            .with_changed(crate::control::selection_changed)
    };
    (@member $name:ident, double) => {
        PropertyMember::typed(stringify!($name), "Double", OWNER, DefaultValue::Double(0.0))
            .with_changed(crate::control::theme_changed)
    };
    (@member $name:ident, list_bullet) => {
        // Spaces after the marker. One space at the body size is about 4 DIP, matching
        // MarkdownView's bullet-to-content gap.
        PropertyMember::typed(stringify!($name), "Double", OWNER, DefaultValue::Double(1.0))
            .with_changed(crate::control::theme_changed)
    };
    (@member $name:ident, list_gutter) => {
        // One nested list level indents by this many DIPs (MarkdownView uses 10).
        PropertyMember::typed(stringify!($name), "Double", OWNER, DefaultValue::Double(10.0))
            .with_changed(crate::control::theme_changed)
    };
    (@member $name:ident, thickness) => {
        PropertyMember::typed(
            stringify!($name),
            "Microsoft.UI.Xaml.Thickness",
            OWNER,
            DefaultValue::Thickness(Thickness {
                left: 0.0,
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
            }),
        )
        .with_changed(crate::control::theme_changed)
    };
    (@member $name:ident, corner_radius) => {
        PropertyMember::typed(
            stringify!($name),
            "Microsoft.UI.Xaml.CornerRadius",
            OWNER,
            DefaultValue::CornerRadius(CornerRadius {
                top_left: 0.0,
                top_right: 0.0,
                bottom_right: 0.0,
                bottom_left: 0.0,
            }),
        )
        .with_changed(crate::control::theme_changed)
    };
    (@member $name:ident, font_weight) => {
        PropertyMember::typed(
            stringify!($name),
            "Windows.UI.Text.FontWeight",
            OWNER,
            DefaultValue::FontWeight(FontWeight { weight: 0 }),
        )
        .with_changed(crate::control::theme_changed)
    };
    (@member $name:ident, brush) => {
        PropertyMember::typed(
            stringify!($name),
            "Microsoft.UI.Xaml.Media.Brush",
            OWNER,
            DefaultValue::Null,
        )
        .with_changed(crate::control::theme_changed)
    };
    (@member $name:ident, font_family) => {
        PropertyMember::typed(
            stringify!($name),
            "Microsoft.UI.Xaml.Media.FontFamily",
            OWNER,
            DefaultValue::Null,
        )
        .with_changed(crate::control::theme_changed)
    };
    (@member $name:ident, stretch) => {
        PropertyMember::typed(
            stringify!($name),
            "Microsoft.UI.Xaml.Media.Stretch",
            OWNER,
            DefaultValue::Stretch(Stretch::None),
        )
        .with_changed(crate::control::theme_changed)
    };

    (@get $get:ident, $member:ident, text) => {
        interface_members!(@get $get, $member, string);
    };
    (@set $set:ident, $member:ident, text) => {
        interface_members!(@set $set, $member, string);
    };
    (@get $get:ident, $member:ident, string) => {
        fn $get(&self) -> Result<HSTRING> {
            self.state.get().string(&$member)
        }
    };
    (@set $set:ident, $member:ident, string) => {
        fn $set(&self, value: &HSTRING) -> Result<()> {
            self.state.get().set_wide(&$member, value)
        }
    };
    (@get $get:ident, $member:ident, bool) => {
        fn $get(&self) -> Result<bool> {
            self.state.get().boolean(&$member)
        }
    };
    (@set $set:ident, $member:ident, bool) => {
        fn $set(&self, value: bool) -> Result<()> {
            self.state.get().set_boolean(&$member, value)
        }
    };
    (@get $get:ident, $member:ident, double) => {
        fn $get(&self) -> Result<f64> {
            self.state.get().double(&$member)
        }
    };
    (@set $set:ident, $member:ident, double) => {
        fn $set(&self, value: f64) -> Result<()> {
            self.state.get().set_double(&$member, value)
        }
    };
    (@get $get:ident, $member:ident, list_bullet) => {
        interface_members!(@get $get, $member, double);
    };
    (@set $set:ident, $member:ident, list_bullet) => {
        interface_members!(@set $set, $member, double);
    };
    (@get $get:ident, $member:ident, list_gutter) => {
        interface_members!(@get $get, $member, double);
    };
    (@set $set:ident, $member:ident, list_gutter) => {
        interface_members!(@set $set, $member, double);
    };
    (@get $get:ident, $member:ident, thickness) => {
        fn $get(&self) -> Result<Thickness> {
            self.state.get().thickness(&$member)
        }
    };
    (@set $set:ident, $member:ident, thickness) => {
        fn $set(&self, value: &Thickness) -> Result<()> {
            self.state.get().set_thickness(&$member, *value)
        }
    };
    (@get $get:ident, $member:ident, corner_radius) => {
        fn $get(&self) -> Result<CornerRadius> {
            self.state.get().corner_radius(&$member)
        }
    };
    (@set $set:ident, $member:ident, corner_radius) => {
        fn $set(&self, value: &CornerRadius) -> Result<()> {
            self.state.get().set_corner_radius(&$member, *value)
        }
    };
    (@get $get:ident, $member:ident, font_weight) => {
        fn $get(&self) -> Result<FontWeight> {
            self.state.get().font_weight(&$member)
        }
    };
    (@set $set:ident, $member:ident, font_weight) => {
        fn $set(&self, value: &FontWeight) -> Result<()> {
            self.state.get().set_font_weight(&$member, *value)
        }
    };
    (@get $get:ident, $member:ident, brush) => {
        // A reference property: unset is null, matching the CLR `Brush` property.
        fn $get(&self) -> Result<Brush> {
            self.state.get().brush(&$member)?.ok_or_else(Error::empty)
        }
    };
    (@set $set:ident, $member:ident, brush) => {
        fn $set(&self, value: Ref<Brush>) -> Result<()> {
            self.state.get().set_brush(&$member, value.cloned())
        }
    };
    (@get $get:ident, $member:ident, font_family) => {
        // A reference property: unset is null, matching the CLR `FontFamily` property.
        fn $get(&self) -> Result<FontFamily> {
            self.state.get().font_family(&$member)?.ok_or_else(Error::empty)
        }
    };
    (@set $set:ident, $member:ident, font_family) => {
        fn $set(&self, value: Ref<FontFamily>) -> Result<()> {
            self.state.get().set_font_family(&$member, value.cloned())
        }
    };
    (@get $get:ident, $member:ident, interface) => {
        // windows-bindgen projects this nullable interface property as a non-null return.
        // `Error::empty()` maps to S_OK and the generated vtable leaves the caller's
        // zeroed out pointer untouched, so C#/WinRT and C++/WinRT observe null. Rust
        // callers must use `State::image_provider` instead.
        fn $get(&self) -> Result<IImageProvider> {
            self.state.get().image_provider().ok_or_else(Error::empty)
        }
    };
    (@set $set:ident, $member:ident, interface) => {
        fn $set(&self, value: Ref<IImageProvider>) -> Result<()> {
            self.state.get().set_image_provider(value.cloned())
        }
    };
    (@get $get:ident, $member:ident, stretch) => {
        fn $get(&self) -> Result<Stretch> {
            self.state.get().stretch(&$member)
        }
    };
    (@set $set:ident, $member:ident, stretch) => {
        fn $set(&self, value: Stretch) -> Result<()> {
            self.state.get().set_stretch(&$member, value)
        }
    };

    // Typed Rust setters, emitted only for list entries that name one. Add an arm when a
    // caller needs another kind.
    (@accessor $member:ident, text, $setter:ident) => {
        /// Sets the markdown source (re-renders immediately).
        pub fn $setter(&self, value: &HSTRING) -> Result<()> {
            self.state.get().set_wide(&$member, value)
        }
    };
}

interface_members! {
    (Text, SetText, TEXT, text, set_text),
    (IsTextSelectionEnabled, SetIsTextSelectionEnabled, IS_TEXT_SELECTION_ENABLED, bool),
    (BaseUrl, SetBaseUrl, BASE_URL, string),
    (ImageProvider, SetImageProvider, IMAGE_PROVIDER, interface),

    (H1FontSize, SetH1FontSize, H1FontSize, double),
    (H1Foreground, SetH1Foreground, H1Foreground, brush),
    (H1FontWeight, SetH1FontWeight, H1FontWeight, font_weight),
    (H1Margin, SetH1Margin, H1Margin, thickness),
    (H2FontSize, SetH2FontSize, H2FontSize, double),
    (H2Foreground, SetH2Foreground, H2Foreground, brush),
    (H2FontWeight, SetH2FontWeight, H2FontWeight, font_weight),
    (H2Margin, SetH2Margin, H2Margin, thickness),
    (H3FontSize, SetH3FontSize, H3FontSize, double),
    (H3Foreground, SetH3Foreground, H3Foreground, brush),
    (H3FontWeight, SetH3FontWeight, H3FontWeight, font_weight),
    (H3Margin, SetH3Margin, H3Margin, thickness),
    (H4FontSize, SetH4FontSize, H4FontSize, double),
    (H4Foreground, SetH4Foreground, H4Foreground, brush),
    (H4FontWeight, SetH4FontWeight, H4FontWeight, font_weight),
    (H4Margin, SetH4Margin, H4Margin, thickness),
    (H5FontSize, SetH5FontSize, H5FontSize, double),
    (H5Foreground, SetH5Foreground, H5Foreground, brush),
    (H5FontWeight, SetH5FontWeight, H5FontWeight, font_weight),
    (H5Margin, SetH5Margin, H5Margin, thickness),
    (H6FontSize, SetH6FontSize, H6FontSize, double),
    (H6Foreground, SetH6Foreground, H6Foreground, brush),
    (H6FontWeight, SetH6FontWeight, H6FontWeight, font_weight),
    (H6Margin, SetH6Margin, H6Margin, thickness),

    (InlineCodeBackground, SetInlineCodeBackground, InlineCodeBackground, brush),
    (InlineCodeForeground, SetInlineCodeForeground, InlineCodeForeground, brush),
    (InlineCodeBorderBrush, SetInlineCodeBorderBrush, InlineCodeBorderBrush, brush),
    (InlineCodeBorderThickness, SetInlineCodeBorderThickness, InlineCodeBorderThickness, thickness),
    (InlineCodeCornerRadius, SetInlineCodeCornerRadius, InlineCodeCornerRadius, corner_radius),
    (InlineCodePadding, SetInlineCodePadding, InlineCodePadding, thickness),
    (InlineCodeFontWeight, SetInlineCodeFontWeight, InlineCodeFontWeight, font_weight),

    (BoldFontWeight, SetBoldFontWeight, BoldFontWeight, font_weight),

    (CodeBlockBorderBrush, SetCodeBlockBorderBrush, CodeBlockBorderBrush, brush),
    (CodeBlockBorderThickness, SetCodeBlockBorderThickness, CodeBlockBorderThickness, thickness),
    (CodeBlockPadding, SetCodeBlockPadding, CodeBlockPadding, thickness),
    (CodeBlockMargin, SetCodeBlockMargin, CodeBlockMargin, thickness),
    (CodeBlockCornerRadius, SetCodeBlockCornerRadius, CodeBlockCornerRadius, corner_radius),
    (CodeBlockFontFamily, SetCodeBlockFontFamily, CodeBlockFontFamily, font_family),
    (CodeBlockForeground, SetCodeBlockForeground, CodeBlockForeground, brush),

    (HorizontalRuleBrush, SetHorizontalRuleBrush, HorizontalRuleBrush, brush),
    (HorizontalRuleThickness, SetHorizontalRuleThickness, HorizontalRuleThickness, double),
    (HorizontalRuleMargin, SetHorizontalRuleMargin, HorizontalRuleMargin, thickness),

    (LinkForeground, SetLinkForeground, LinkForeground, brush),

    (ParagraphMargin, SetParagraphMargin, ParagraphMargin, thickness),
    (ParagraphLineHeight, SetParagraphLineHeight, ParagraphLineHeight, double),
    (ListBulletSpacing, SetListBulletSpacing, ListBulletSpacing, list_bullet),
    (ListGutterWidth, SetListGutterWidth, ListGutterWidth, list_gutter),

    (QuoteBackground, SetQuoteBackground, QuoteBackground, brush),
    (QuoteBorderBrush, SetQuoteBorderBrush, QuoteBorderBrush, brush),
    (QuoteBorderThickness, SetQuoteBorderThickness, QuoteBorderThickness, thickness),
    (QuoteForeground, SetQuoteForeground, QuoteForeground, brush),
    (QuoteMargin, SetQuoteMargin, QuoteMargin, thickness),
    (QuotePadding, SetQuotePadding, QuotePadding, thickness),
    (QuoteBarMargin, SetQuoteBarMargin, QuoteBarMargin, thickness),
    (QuoteCornerRadius, SetQuoteCornerRadius, QuoteCornerRadius, corner_radius),

    (ImageMaxWidth, SetImageMaxWidth, ImageMaxWidth, double),
    (ImageMaxHeight, SetImageMaxHeight, ImageMaxHeight, double),
    (ImageStretch, SetImageStretch, ImageStretch, stretch),

    (TableHeadingBackground, SetTableHeadingBackground, TableHeadingBackground, brush),
    (TableBorderBrush, SetTableBorderBrush, TableBorderBrush, brush),
    (TableBorderThickness, SetTableBorderThickness, TableBorderThickness, double),
    (TableCellPadding, SetTableCellPadding, TableCellPadding, thickness),
    (TableMargin, SetTableMargin, TableMargin, thickness),
    (TableCornerRadius, SetTableCornerRadius, TableCornerRadius, corner_radius),
}

/// The component's metadata provider, which also answers for `MarkdownView`.
pub(crate) use crate::registration::PROVIDER;

/// Registers every dependency property; idempotent, so every entry point can call it.
pub(crate) fn ensure_properties() -> Result<()> {
    crate::registration::ensure_properties()
}

/// The registered `DependencyProperty` a statics getter answers with.
fn statics_property(member: &PropertyMember) -> Result<DependencyProperty> {
    member.register()?;
    member.dependency_property()?.cast()
}

mod statics;

#[cfg(test)]
mod tests {
    use super::*;

    /// Value types register `default(T)`; only reference types register null. This is what
    /// a CLR `GetValue` observes before a style sets the property.
    #[test]
    fn value_type_properties_have_typed_defaults() {
        assert!(matches!(
            H1Margin.default_value(),
            DefaultValue::Thickness(_)
        ));
        assert!(matches!(
            CodeBlockCornerRadius.default_value(),
            DefaultValue::CornerRadius(_)
        ));
        assert!(matches!(
            H1FontWeight.default_value(),
            DefaultValue::FontWeight(_)
        ));
        assert!(matches!(
            ImageStretch.default_value(),
            DefaultValue::Stretch(_)
        ));

        assert!(matches!(H1Foreground.default_value(), DefaultValue::Null));
        assert!(matches!(
            CodeBlockFontFamily.default_value(),
            DefaultValue::Null
        ));
    }
}
