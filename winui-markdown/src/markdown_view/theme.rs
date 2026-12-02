//! Colours and fonts for the Direct2D renderer.
//!
//! The XAML `MarkdownTextBlock` themes every element with brushes; a D2D renderer only has
//! pixels, so a palette is resolved once per render. The defaults follow WinUI's light and
//! dark text tokens; the control's brush properties override them when set.

use crate::markdown_parse::AdmonitionKind;
use crate::winrt::*;
use windows_collections::IMap;
use windows_core::*;
use windows_reference::IReference;

/// Reads one colour from the host's XAML resources, accepting either a solid brush or a
/// raw `Color`. A transparent value is treated as missing so the caller can fall back.
fn application_current() -> windows_core::Result<Application> {
    let statics: IApplicationStatics =
        windows_core::imp::load_factory::<Application, IApplicationStatics>()?;
    let mut result = core::ptr::null_mut();
    unsafe {
        (windows_core::Interface::vtable(&statics).Current)(
            windows_core::Interface::as_raw(&statics),
            &mut result,
        )
        .ok()?;
        windows_core::imp::from_abi(result)
    }
}

fn resource_color(key: &HSTRING) -> Option<Rgba> {
    let resources = application_current().ok()?.Resources().ok()?;
    let resources: IMap<IInspectable, IInspectable> = resources.cast().ok()?;
    let key = create_string_wide(key).ok()?;
    let value = resources.Lookup(&key).ok()?;
    if let Ok(brush) = value.cast::<SolidColorBrush>() {
        let opacity = value
            .cast::<Brush>()
            .ok()
            .and_then(|brush| brush.Opacity().ok())
            .unwrap_or(1.0) as f32;
        let mut color = Rgba::from(brush.Color().ok()?);
        color.a *= opacity;
        if color.a > 0.01 {
            return Some(color);
        }
    }
    if let Ok(reference) = value.cast::<IReference<Color>>() {
        let color = Rgba::from(reference.Value().ok()?);
        if color.a > 0.01 {
            return Some(color);
        }
    }
    None
}

/// WinUI exposes the selected-text accent as a brush resource. Fall back to the raw
/// accent color (and then to UISettings) for hosts that do not merge that dictionary.
fn system_selection_color() -> Option<Rgba> {
    if let Some(color) = resource_color(windows_core::h!(
        "AccentFillColorSelectedTextBackgroundBrush"
    )) {
        return Some(color);
    }
    if let Some(color) = resource_color(windows_core::h!("SystemAccentColor")) {
        return Some(color);
    }
    let settings = UISettings::new().ok()?.cast::<IUISettings3>().ok()?;
    let color = Rgba::from(settings.GetColorValue(UIColorType::Accent).ok()?);
    (color.a > 0.01).then_some(color)
}

/// WinUI paints link text with `SystemAccentColorLight3` on dark and
/// `SystemAccentColorDark2` on light. `UISettings` exposes the same accent ramp, so the
/// colour follows the user's accent without depending on which theme dictionaries the
/// host merged into `Application.Resources`.
fn system_link_color(dark: bool) -> Option<Rgba> {
    let settings = UISettings::new().ok()?.cast::<IUISettings3>().ok()?;
    let kind = if dark {
        UIColorType::AccentLight3
    } else {
        UIColorType::AccentDark2
    };
    let color = Rgba::from(settings.GetColorValue(kind).ok()?);
    (color.a > 0.01).then_some(color)
}

/// WinUI `AccentFillColorDefault`: SystemAccentColorDark1 on light, Light2 on dark.
/// Checked task checkboxes and plain quote bars share this fill.
fn system_accent_fill_color(dark: bool) -> Option<Rgba> {
    let settings = UISettings::new().ok()?.cast::<IUISettings3>().ok()?;
    let kind = if dark {
        UIColorType::AccentLight2
    } else {
        UIColorType::AccentDark1
    };
    let color = Rgba::from(settings.GetColorValue(kind).ok()?);
    (color.a > 0.01).then_some(color)
}

/// Fallback for `system_accent_fill_color`.
const LIGHT_ACCENT_FILL: Rgba = Rgba::rgb(0x00, 0x5f, 0xb8);
const DARK_ACCENT_FILL: Rgba = Rgba::rgb(0x4c, 0xc2, 0xff);

/// WinUI paints selected text with `SystemColorHighlightTextColor`; use the same resource
/// so code/links/headings do not keep their original foreground on the highlight fill.
fn system_highlight_text_color() -> Option<Rgba> {
    if let Some(color) = resource_color(windows_core::h!("SystemColorHighlightTextColor")) {
        return Some(color);
    }
    // The XAML dictionary may not expose framework system colors directly. COLOR_HIGHLIGHTTEXT
    // is the same Win32 system color and also follows high-contrast themes.
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetSysColor(index: i32) -> u32;
    }
    const COLOR_HIGHLIGHTTEXT: i32 = 13;
    let bgr = unsafe { GetSysColor(COLOR_HIGHLIGHTTEXT) };
    Some(Rgba::rgb(
        (bgr & 0xff) as u8,
        ((bgr >> 8) & 0xff) as u8,
        ((bgr >> 16) & 0xff) as u8,
    ))
}

/// A straight (non-premultiplied) RGBA colour in the 0..=1 range Direct2D expects.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: 1.0,
        }
    }

    /// `rgba` intentionally mirrors [`Rgba::rgb`]: the colour-space suffix is the useful name.
    #[allow(clippy::self_named_constructors)]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: a as f32 / 255.0,
        }
    }

    /// `0xAARRGGBB`, the highlighter's token format.
    pub fn from_argb(argb: u32) -> Self {
        Self::rgba(
            (argb >> 16) as u8,
            (argb >> 8) as u8,
            argb as u8,
            (argb >> 24) as u8,
        )
    }

    pub fn to_d2d(self) -> crate::bindings::Windows::Win32::D2D_COLOR_F {
        crate::bindings::Windows::Win32::D2D_COLOR_F {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a,
        }
    }
}

impl From<Color> for Rgba {
    fn from(color: Color) -> Self {
        Self::rgba(color.r, color.g, color.b, color.a)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Edges {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Edges {
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn horizontal(self) -> f32 {
        (self.left + self.right).max(0.0)
    }

    pub fn vertical(self) -> f32 {
        (self.top + self.bottom).max(0.0)
    }
}

impl From<Thickness> for Edges {
    fn from(value: Thickness) -> Self {
        Self::new(
            value.left as f32,
            value.top as f32,
            value.right as f32,
            value.bottom as f32,
        )
    }
}

/// The preview heading scale, relative to the base font size.
const HEADING_FACTORS: [f32; 6] = [1.75, 1.4, 1.2, 1.0, 0.875, 0.85];
/// The default `Control.FontSize`; standalone palettes use it to size the heading ramp.
const BASE_SIZE: f32 = 16.0;
const HEADING_MARGINS: [Edges; 6] = [
    Edges::new(0.0, 24.0, 0.0, 12.0),
    Edges::new(0.0, 24.0, 0.0, 12.0),
    Edges::new(0.0, 24.0, 0.0, 12.0),
    Edges::new(0.0, 24.0, 0.0, 12.0),
    Edges::new(0.0, 24.0, 0.0, 12.0),
    Edges::new(0.0, 24.0, 0.0, 12.0),
];

fn default_heading_sizes() -> [f32; 6] {
    HEADING_FACTORS.map(|factor| BASE_SIZE * factor)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub text: Rgba,
    pub heading: Rgba,
    pub link: Rgba,
    pub code_text: Rgba,
    /// Code-block fill: a translucent recessed surface so it settles over the page or
    /// card behind the preview.
    pub code_background: Rgba,
    /// Inline-code chip fill: the same recessed surface as a code block.
    pub inline_code_background: Rgba,
    /// Inline-code text: a solid code foreground; the theme leaves it undimmed.
    pub inline_code_text: Rgba,
    pub inline_code_border: Rgba,
    /// Background behind `==highlight==` / `<mark>` text. A translucent amber works over
    /// both page themes; the text keeps the normal foreground colour.
    pub mark_background: Rgba,
    pub quote_text: Rgba,
    pub quote_background: Rgba,
    /// The vertical bar of a plain (non-admonition) quote. Shares the checked task
    /// checkbox's accent fill.
    pub quote_bar: Rgba,
    pub rule: Rgba,
    /// WinUI `DividerStrokeColorDefault`; independent of the host's resource theme.
    pub table_border: Rgba,
    pub table_header_background: Rgba,
    pub selection: Rgba,
    pub selection_text: Rgba,
    /// WinUI `CheckBox` surface: a neutral box when unchecked, an accent fill with a
    /// contrasting check when checked.
    pub checkbox_background: Rgba,
    pub checkbox_border: Rgba,
    pub checkbox_checked_background: Rgba,
    pub checkbox_checked_foreground: Rgba,
    pub checkbox_radius: f32,
    pub font_family: HSTRING,
    pub base_size: f32,
    pub paragraph_spacing: f32,
    pub dark: bool,

    pub heading_sizes: [f32; 6],
    pub heading_weights: [u16; 6],
    pub heading_colors: [Rgba; 6],
    pub heading_margins: [Edges; 6],
    pub bold_weight: u16,
    pub code_border: Rgba,
    pub code_border_thickness: Edges,
    pub code_padding: Edges,
    pub code_margin: Edges,
    pub code_radius: f32,
    pub code_font_family: HSTRING,
    pub rule_thickness: f32,
    pub rule_margin: Edges,
    pub paragraph_margin: Edges,
    pub paragraph_line_height: f32,
    pub list_spacing: f32,
    pub bullet_spacing: f32,
    pub gutter_width: f32,
    pub quote_border_thickness: Edges,
    pub quote_margin: Edges,
    pub quote_padding: Edges,
    pub quote_bar_margin: Edges,
    pub quote_radius: f32,
    /// InfoBar-style alert surface: inset and corner radius. Alerts use a tinted,
    /// bordered box instead of the plain quote's vertical bar.
    pub admonition_padding: Edges,
    pub admonition_radius: f32,
    pub image_max_width: f32,
    pub image_max_height: f32,
    pub table_border_thickness: f32,
    pub table_cell_padding: Edges,
    pub table_margin: Edges,
}

impl Palette {
    pub fn light() -> Self {
        Self {
            text: Rgba::rgb(0x1a, 0x1a, 0x1a),
            heading: Rgba::rgb(0x1a, 0x1a, 0x1a),
            link: Rgba::rgb(0x00, 0x67, 0xc0),
            code_text: Rgba::rgb(0x1a, 0x1a, 0x1a),
            code_background: Rgba::rgba(0x00, 0x00, 0x00, 0x0c),
            inline_code_background: Rgba::rgba(0x00, 0x00, 0x00, 0x0c),
            inline_code_text: Rgba::rgb(0x20, 0x20, 0x20),
            inline_code_border: Rgba::rgba(0x00, 0x00, 0x00, 0x0f),
            mark_background: Rgba::rgba(0xe1, 0x9d, 0x00, 0x59),
            quote_text: Rgba::rgba(0x00, 0x00, 0x00, 0x9e),
            quote_background: Rgba::rgba(0, 0, 0, 0),
            quote_bar: LIGHT_ACCENT_FILL,
            rule: Rgba::rgb(0xe0, 0xe0, 0xe0),
            table_border: Rgba::rgba(0x00, 0x00, 0x00, 0x0f),
            table_header_background: Rgba::rgb(0xf7, 0xf7, 0xf7),
            selection: Rgba::rgba(0x00, 0x67, 0xc0, 0x40),
            selection_text: Rgba::rgb(0xff, 0xff, 0xff),
            // WinUI `ControlAltFillColorSecondary`, `ControlStrongStrokeColorDefault`
            // and `AccentFillColorDefault` (SystemAccentColorDark1) defaults.
            checkbox_background: Rgba::rgba(0x00, 0x00, 0x00, 0x06),
            checkbox_border: Rgba::rgba(0x00, 0x00, 0x00, 0x72),
            checkbox_checked_background: LIGHT_ACCENT_FILL,
            checkbox_checked_foreground: Rgba::rgb(0xff, 0xff, 0xff),
            checkbox_radius: 4.0,
            font_family: HSTRING::clone(windows_core::h!("Segoe UI")),
            base_size: BASE_SIZE,
            paragraph_spacing: 0.0,
            dark: false,
            heading_sizes: default_heading_sizes(),
            heading_weights: [600; 6],
            heading_colors: [Rgba::rgb(0x1a, 0x1a, 0x1a); 6],
            heading_margins: HEADING_MARGINS,
            bold_weight: 600,
            code_border: Rgba::rgba(0x00, 0x00, 0x00, 0x0f),
            code_border_thickness: Edges::new(1.0, 1.0, 1.0, 1.0),
            code_padding: Edges::new(12.0, 12.0, 12.0, 12.0),
            code_margin: Edges::new(0.0, 16.0, 0.0, 16.0),
            code_radius: 6.0,
            code_font_family: HSTRING::clone(windows_core::h!(
                "Cascadia Mono, Consolas, Courier New"
            )),
            rule_thickness: 1.0,
            rule_margin: Edges::new(0.0, 16.0, 0.0, 16.0),
            paragraph_margin: Edges::new(0.0, 0.0, 0.0, 16.0),
            paragraph_line_height: 0.0,
            list_spacing: 12.0,
            bullet_spacing: 3.0,
            gutter_width: 3.0,
            quote_border_thickness: Edges::new(4.0, 0.0, 0.0, 0.0),
            quote_margin: Edges::new(0.0, 0.0, 0.0, 16.0),
            quote_padding: Edges::new(8.0, 0.0, 0.0, 0.0),
            quote_bar_margin: Edges::new(0.0, 0.0, 0.0, 0.0),
            quote_radius: 0.0,
            admonition_padding: Edges::new(12.0, 10.0, 12.0, 10.0),
            admonition_radius: 4.0,
            image_max_width: 0.0,
            image_max_height: 0.0,
            table_border_thickness: 1.0,
            table_cell_padding: Edges::new(10.0, 4.0, 10.0, 4.0),
            table_margin: Edges::new(0.0, 8.0, 0.0, 8.0),
        }
    }

    pub fn dark() -> Self {
        Self {
            text: Rgba::rgb(0xff, 0xff, 0xff),
            heading: Rgba::rgb(0xff, 0xff, 0xff),
            link: Rgba::rgb(0x60, 0xcd, 0xff),
            code_text: Rgba::rgb(0xf0, 0xf0, 0xf0),
            code_background: Rgba::rgba(0xff, 0xff, 0xff, 0x11),
            inline_code_background: Rgba::rgba(0xff, 0xff, 0xff, 0x11),
            inline_code_text: Rgba::rgb(0xbb, 0xbe, 0xbf),
            inline_code_border: Rgba::rgba(0xff, 0xff, 0xff, 0x12),
            mark_background: Rgba::rgba(0xe1, 0x9d, 0x00, 0x59),
            quote_text: Rgba::rgba(0xff, 0xff, 0xff, 0xc5),
            quote_background: Rgba::rgba(255, 255, 255, 0),
            quote_bar: DARK_ACCENT_FILL,
            rule: Rgba::rgb(0x3a, 0x3a, 0x3a),
            table_border: Rgba::rgba(0xff, 0xff, 0xff, 0x15),
            table_header_background: Rgba::rgb(0x2e, 0x2e, 0x2e),
            selection: Rgba::rgba(0x60, 0xcd, 0xff, 0x40),
            selection_text: Rgba::rgb(0xff, 0xff, 0xff),
            // WinUI's dark theme flips the accent ramp: a light fill with a black glyph.
            checkbox_background: Rgba::rgba(0x00, 0x00, 0x00, 0x19),
            checkbox_border: Rgba::rgba(0xff, 0xff, 0xff, 0x8b),
            checkbox_checked_background: DARK_ACCENT_FILL,
            checkbox_checked_foreground: Rgba::rgb(0x00, 0x00, 0x00),
            checkbox_radius: 4.0,
            font_family: HSTRING::clone(windows_core::h!("Segoe UI")),
            base_size: BASE_SIZE,
            paragraph_spacing: 0.0,
            dark: true,
            heading_sizes: default_heading_sizes(),
            heading_weights: [600; 6],
            heading_colors: [Rgba::rgb(0xff, 0xff, 0xff); 6],
            heading_margins: HEADING_MARGINS,
            bold_weight: 600,
            code_border: Rgba::rgba(0xff, 0xff, 0xff, 0x12),
            code_border_thickness: Edges::new(1.0, 1.0, 1.0, 1.0),
            code_padding: Edges::new(12.0, 12.0, 12.0, 12.0),
            code_margin: Edges::new(0.0, 16.0, 0.0, 16.0),
            code_radius: 6.0,
            code_font_family: HSTRING::clone(windows_core::h!(
                "Cascadia Mono, Consolas, Courier New"
            )),
            rule_thickness: 1.0,
            rule_margin: Edges::new(0.0, 16.0, 0.0, 16.0),
            paragraph_margin: Edges::new(0.0, 0.0, 0.0, 16.0),
            paragraph_line_height: 0.0,
            list_spacing: 12.0,
            bullet_spacing: 3.0,
            gutter_width: 3.0,
            quote_border_thickness: Edges::new(4.0, 0.0, 0.0, 0.0),
            quote_margin: Edges::new(0.0, 0.0, 0.0, 16.0),
            quote_padding: Edges::new(8.0, 0.0, 0.0, 0.0),
            quote_bar_margin: Edges::new(0.0, 0.0, 0.0, 0.0),
            quote_radius: 0.0,
            admonition_padding: Edges::new(12.0, 10.0, 12.0, 10.0),
            admonition_radius: 4.0,
            image_max_width: 0.0,
            image_max_height: 0.0,
            table_border_thickness: 1.0,
            table_cell_padding: Edges::new(10.0, 4.0, 10.0, 4.0),
            table_margin: Edges::new(0.0, 8.0, 0.0, 8.0),
        }
    }

    pub fn admonition_color(&self, kind: AdmonitionKind) -> Rgba {
        match kind {
            // A fixed pair: GitHub's blue on dark keeps the note bar deeper than the
            // WinUI accent shade, which reads too light against a dark surface. The
            // user's accent colour does not tint admonitions.
            AdmonitionKind::Note if self.dark => Rgba::rgb(0x44, 0x93, 0xf8),
            AdmonitionKind::Note => Rgba::rgb(0x00, 0x67, 0xc0),
            // Important uses its own muted violet so it is not mistaken for a Note.
            AdmonitionKind::Important if self.dark => Rgba::rgb(0x6b, 0x69, 0xd6),
            AdmonitionKind::Important => Rgba::rgb(0x61, 0x5f, 0xd3),
            AdmonitionKind::Tip if self.dark => Rgba::rgb(0x6c, 0xcb, 0x7a),
            AdmonitionKind::Tip => Rgba::rgb(0x2e, 0x7d, 0x32),
            AdmonitionKind::Warning if self.dark => Rgba::rgb(0xff, 0xb7, 0x4d),
            AdmonitionKind::Warning => Rgba::rgb(0xb2, 0x6a, 0x00),
            AdmonitionKind::Caution if self.dark => Rgba::rgb(0xef, 0x9a, 0x9a),
            AdmonitionKind::Caution => Rgba::rgb(0xc6, 0x28, 0x28),
        }
    }

    /// InfoBar-style surface behind an admonition. Values mirror WinUI's
    /// `SystemFillColor*Background` resources; Important has no InfoBar severity, so it
    /// keeps a low-key violet tint.
    pub fn admonition_background(&self, kind: AdmonitionKind) -> Rgba {
        match kind {
            AdmonitionKind::Note if self.dark => Rgba::rgba(0xff, 0xff, 0xff, 0x08),
            AdmonitionKind::Note => Rgba::rgba(0xf6, 0xf6, 0xf6, 0x80),
            AdmonitionKind::Tip if self.dark => Rgba::rgb(0x39, 0x3d, 0x1b),
            AdmonitionKind::Tip => Rgba::rgb(0xdf, 0xf6, 0xdd),
            AdmonitionKind::Important if self.dark => Rgba::rgb(0x2b, 0x2a, 0x3b),
            AdmonitionKind::Important => Rgba::rgb(0xef, 0xed, 0xfb),
            AdmonitionKind::Warning if self.dark => Rgba::rgb(0x43, 0x35, 0x19),
            AdmonitionKind::Warning => Rgba::rgb(0xff, 0xf4, 0xce),
            AdmonitionKind::Caution if self.dark => Rgba::rgb(0x44, 0x27, 0x26),
            AdmonitionKind::Caution => Rgba::rgb(0xfd, 0xe7, 0xe9),
        }
    }

    /// Reads the control's `Foreground`/`FontFamily`/`FontSize` and brush overrides.
    ///
    /// A non-solid brush (a gradient, for example) cannot be turned into one D2D colour;
    /// such a brush falls back to the theme colour instead of disappearing.
    pub fn resolve(state: &crate::markdown_view::state::ViewState) -> Self {
        let dark = state.is_dark_theme();
        let mut palette = if dark { Self::dark() } else { Self::light() };
        if let Some(color) = system_link_color(dark) {
            palette.link = color;
        }
        if let Some(color) = system_accent_fill_color(dark) {
            // Plain quote bars and checked checkboxes share the WinUI accent fill.
            palette.quote_bar = color;
            palette.checkbox_checked_background = color;
        }
        if let Some(color) = system_selection_color() {
            palette.selection = color;
        }
        if let Some(color) = system_highlight_text_color() {
            palette.selection_text = color;
        }
        if let Some(object) = state.control_object()
            && let Ok(control) = object.cast::<Control>()
        {
            if let Ok(brush) = control.Foreground()
                && let Some(color) = solid_color(&brush)
            {
                palette.text = color;
                palette.heading = color;
                // Quote body text uses the same resolved foreground as normal body text.
                // Reading TextFillColorSecondaryBrush from Application.Resources directly
                // was theme-blind and could return the light-theme black brush.
                palette.quote_text = color;
            }
            if let Ok(family) = control.FontFamily()
                && let Ok(source) = font_family_source_wide(&family)
                && !source.is_empty()
            {
                palette.font_family = source;
            }
            if let Ok(size) = control.FontSize()
                && size.is_finite()
                && size > 0.0
            {
                palette.base_size = size as f32;
            }
        }

        // MarkdownView deliberately exposes no per-element style properties. Scale the
        // built-in heading ramp with the control FontSize and keep every heading on the
        // inherited foreground.
        for index in 0..6 {
            palette.heading_sizes[index] = palette.base_size * HEADING_FACTORS[index];
            palette.heading_colors[index] = palette.heading;
        }
        palette.paragraph_line_height = palette.base_size * 1.5;
        palette
    }
}

pub(crate) fn solid_color(brush: &Brush) -> Option<Rgba> {
    let opacity = brush.Opacity().unwrap_or(1.0) as f32;
    let color = brush.cast::<SolidColorBrush>().ok()?.Color().ok()?;
    let mut color = Rgba::from(color);
    color.a = (color.a * opacity).clamp(0.0, 1.0);
    Some(color)
}
