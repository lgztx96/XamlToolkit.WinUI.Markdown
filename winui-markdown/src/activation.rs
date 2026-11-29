use crate::event::LinkClickedEventArgs;
use crate::registration::ensure_properties;
use crate::winrt::LinkClickedEventArgs as WinRTLinkClickedEventArgs;
use crate::winrt::*;
use windows_core::*;

#[implement(IActivationFactory, IMarkdownTextBlockStatics)]
pub(crate) struct MarkdownTextBlockFactory;

impl IActivationFactory_Impl for MarkdownTextBlockFactory_Impl {
    fn ActivateInstance(&self) -> Result<IInspectable> {
        crate::control::activate()
    }
}

#[implement(IActivationFactory, IMarkdownViewStatics)]
pub(crate) struct MarkdownViewFactory;

impl IActivationFactory_Impl for MarkdownViewFactory_Impl {
    fn ActivateInstance(&self) -> Result<IInspectable> {
        crate::markdown_view::control::activate()
    }
}

#[implement(IActivationFactory, ILinkClickedEventArgsFactory)]
struct LinkClickedEventArgsFactory;

impl IActivationFactory_Impl for LinkClickedEventArgsFactory_Impl {
    fn ActivateInstance(&self) -> Result<IInspectable> {
        let args: IInspectable = LinkClickedEventArgs::new(None).into();
        Ok(args)
    }
}

impl ILinkClickedEventArgsFactory_Impl for LinkClickedEventArgsFactory_Impl {
    fn CreateInstance(&self, uri: Ref<Uri>) -> Result<WinRTLinkClickedEventArgs> {
        let uri = uri.ok()?.clone();
        let args: IInspectable = LinkClickedEventArgs::new(Some(uri)).into();
        args.cast()
    }
}

#[implement(IActivationFactory)]
struct XamlMetaDataProviderFactory;

impl IActivationFactory_Impl for XamlMetaDataProviderFactory_Impl {
    fn ActivateInstance(&self) -> Result<IInspectable> {
        Ok(crate::xaml::XamlMetaDataProvider.into())
    }
}

fn is_class_name(name: &HSTRING, expected: PCWSTR) -> bool {
    &**name == unsafe { expected.as_wide() }
}

#[unsafe(no_mangle)]
unsafe extern "system" fn DllGetActivationFactory(
    name: Ref<HSTRING>,
    factory: OutRef<IActivationFactory>,
) -> HRESULT {
    if let Err(error) = ensure_properties() {
        return error.into();
    }
    let name: &HSTRING = &name;
    if is_class_name(name, w!("XamlToolkit.WinUI.Markdown.MarkdownTextBlock")) {
        factory.write(Some(MarkdownTextBlockFactory.into())).into()
    } else if is_class_name(name, w!("XamlToolkit.WinUI.Markdown.MarkdownView")) {
        factory.write(Some(MarkdownViewFactory.into())).into()
    } else if is_class_name(name, w!("XamlToolkit.WinUI.Markdown.LinkClickedEventArgs")) {
        factory
            .write(Some(LinkClickedEventArgsFactory.into()))
            .into()
    } else if is_class_name(name, w!("XamlToolkit.WinUI.Markdown.XamlMetaDataProvider")) {
        factory
            .write(Some(XamlMetaDataProviderFactory.into()))
            .into()
    } else {
        let _ = factory.write(None);
        CLASS_E_CLASSNOTAVAILABLE
    }
}
