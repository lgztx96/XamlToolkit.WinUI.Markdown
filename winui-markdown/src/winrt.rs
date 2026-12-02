//! Flattened re-exports of the generated WinRT bindings.
//!
//! `bindings` mirrors the metadata namespaces (`Microsoft::UI::Xaml::...`). The control's
//! modules use one `use crate::winrt::*` instead of repeating those paths, so this file
//! deliberately re-exports the whole generated surface.

#![allow(unused_imports)]

pub(crate) use crate::bindings::Microsoft::Graphics::DirectX::*;
pub(crate) use crate::bindings::Microsoft::UI::Composition::*;
pub(crate) use crate::bindings::Microsoft::UI::Dispatching::*;
pub(crate) use crate::bindings::Microsoft::UI::Input::*;
pub(crate) use crate::bindings::Microsoft::UI::Text::*;
pub(crate) use crate::bindings::Microsoft::UI::Xaml::Automation::Peers::*;
pub(crate) use crate::bindings::Microsoft::UI::Xaml::Automation::Provider::*;
pub(crate) use crate::bindings::Microsoft::UI::Xaml::Automation::Text::*;
pub(crate) use crate::bindings::Microsoft::UI::Xaml::Automation::*;
pub(crate) use crate::bindings::Microsoft::UI::Xaml::Controls::Primitives::*;
pub(crate) use crate::bindings::Microsoft::UI::Xaml::Controls::*;
pub(crate) use crate::bindings::Microsoft::UI::Xaml::Data::*;
pub(crate) use crate::bindings::Microsoft::UI::Xaml::Documents::*;
pub(crate) use crate::bindings::Microsoft::UI::Xaml::Hosting::*;
pub(crate) use crate::bindings::Microsoft::UI::Xaml::Input::*;
pub(crate) use crate::bindings::Microsoft::UI::Xaml::Markup::*;
pub(crate) use crate::bindings::Microsoft::UI::Xaml::Media::Animation::*;
pub(crate) use crate::bindings::Microsoft::UI::Xaml::Media::Imaging::*;
pub(crate) use crate::bindings::Microsoft::UI::Xaml::Media::Media3D::*;
pub(crate) use crate::bindings::Microsoft::UI::Xaml::Media::*;
pub(crate) use crate::bindings::Microsoft::UI::Xaml::Shapes::*;
pub(crate) use crate::bindings::Microsoft::UI::Xaml::XamlTypeInfo::*;
pub(crate) use crate::bindings::Microsoft::UI::Xaml::*;
pub(crate) use crate::bindings::Microsoft::UI::*;
pub(crate) use crate::bindings::Microsoft::Windows::ApplicationModel::Resources::*;
pub(crate) use crate::bindings::Windows::ApplicationModel::DataTransfer::*;
pub(crate) use crate::bindings::Windows::Foundation::*;
pub(crate) use crate::bindings::Windows::Media::Casting::*;
pub(crate) use crate::bindings::Windows::Storage::Streams::*;
pub(crate) use crate::bindings::Windows::UI::Core::*;
pub(crate) use crate::bindings::Windows::UI::Text::*;
pub(crate) use crate::bindings::Windows::UI::ViewManagement::*;
pub(crate) use crate::bindings::Windows::UI::Xaml::Interop::*;
pub(crate) use crate::bindings::Windows::UI::*;
pub(crate) use crate::bindings::Windows::Web::Http::Headers::*;
pub(crate) use crate::bindings::Windows::Web::Http::*;
pub(crate) use crate::bindings::Windows::Win32::*;
pub(crate) use crate::bindings::XamlToolkit::WinUI::Markdown::*;

fn grid_statics() -> windows_core::Result<IGridStatics> {
    windows_core::imp::load_factory::<Grid, IGridStatics>()
}

pub(crate) fn grid_get_row(element: &FrameworkElement) -> windows_core::Result<i32> {
    let statics = grid_statics()?;
    let mut value = 0;
    unsafe {
        (windows_core::Interface::vtable(&statics).GetRow)(
            windows_core::Interface::as_raw(&statics),
            windows_core::Interface::as_raw(element),
            &mut value,
        )
        .ok()?;
    }
    Ok(value)
}

pub(crate) fn grid_get_column(element: &FrameworkElement) -> windows_core::Result<i32> {
    let statics = grid_statics()?;
    let mut value = 0;
    unsafe {
        (windows_core::Interface::vtable(&statics).GetColumn)(
            windows_core::Interface::as_raw(&statics),
            windows_core::Interface::as_raw(element),
            &mut value,
        )
        .ok()?;
    }
    Ok(value)
}

pub(crate) fn grid_set_row(element: &FrameworkElement, value: i32) -> windows_core::Result<()> {
    let statics = grid_statics()?;
    unsafe {
        (windows_core::Interface::vtable(&statics).SetRow)(
            windows_core::Interface::as_raw(&statics),
            windows_core::Interface::as_raw(element),
            value,
        )
        .ok()
    }
}

pub(crate) fn grid_set_column(element: &FrameworkElement, value: i32) -> windows_core::Result<()> {
    let statics = grid_statics()?;
    unsafe {
        (windows_core::Interface::vtable(&statics).SetColumn)(
            windows_core::Interface::as_raw(&statics),
            windows_core::Interface::as_raw(element),
            value,
        )
        .ok()
    }
}

pub(crate) fn grid_set_row_span(
    element: &FrameworkElement,
    value: i32,
) -> windows_core::Result<()> {
    let statics = grid_statics()?;
    unsafe {
        (windows_core::Interface::vtable(&statics).SetRowSpan)(
            windows_core::Interface::as_raw(&statics),
            windows_core::Interface::as_raw(element),
            value,
        )
        .ok()
    }
}

pub(crate) fn grid_set_column_span(
    element: &FrameworkElement,
    value: i32,
) -> windows_core::Result<()> {
    let statics = grid_statics()?;
    unsafe {
        (windows_core::Interface::vtable(&statics).SetColumnSpan)(
            windows_core::Interface::as_raw(&statics),
            windows_core::Interface::as_raw(element),
            value,
        )
        .ok()
    }
}

/// Creates a WinRT string property value without converting the HSTRING to UTF-8.
/// The generated `PropertyValue::CreateString` wrapper only accepts `&str`, while the
/// underlying ABI already takes an HSTRING.
pub(crate) fn create_string_wide(
    value: &windows_core::HSTRING,
) -> windows_core::Result<windows_core::IInspectable> {
    static SHARED: windows_core::imp::FactoryCache<PropertyValue, IPropertyValueStatics> =
        windows_core::imp::FactoryCache::new();
    // SAFETY: the ABI passes HSTRING by value and the callee borrows it for the call;
    // `value` stays alive across the call, exactly like the generated wrapper's temporary.
    SHARED.call(|this| unsafe {
        let mut result = core::mem::zeroed();
        (windows_core::Interface::vtable(this).CreateString)(
            windows_core::Interface::as_raw(this),
            core::mem::transmute_copy(value),
            &mut result,
        )
        .and_then(|| windows_core::imp::from_abi(result))
    })
}

/// `DataPackage::SetText` in the generated bindings only accepts `&str`; the ABI takes
/// an HSTRING, so the clipboard copy can stay UTF-16 end to end.
pub(crate) fn set_data_package_text_wide(
    package: &DataPackage,
    value: &windows_core::HSTRING,
) -> windows_core::Result<()> {
    // SAFETY: `IDataPackage::SetText` borrows the HSTRING for the duration of the call.
    unsafe {
        (windows_core::Interface::vtable(package).SetText)(
            windows_core::Interface::as_raw(package),
            core::mem::transmute_copy(value),
        )
        .ok()
    }
}

/// Reads `FontFamily.Source` as an HSTRING. The generated getter converts it to a
/// `String`; the theme keeps the family name in UTF-16 instead.
pub(crate) fn font_family_source_wide(
    family: &FontFamily,
) -> windows_core::Result<windows_core::HSTRING> {
    // SAFETY: `IFontFamily::Source` returns an owned HSTRING through its out parameter.
    unsafe {
        let mut source = core::ptr::null_mut();
        (windows_core::Interface::vtable(family).Source)(
            windows_core::Interface::as_raw(family),
            &mut source,
        )
        .ok()?;
        let source: windows_core::HSTRING = core::mem::transmute(source);
        Ok(source)
    }
}
