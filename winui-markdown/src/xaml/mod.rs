//! Dependency properties, XAML metadata and composition over `Control`.

use crate::winrt::{
    Control, E_FAIL, E_NOTIMPL, FontWeight, IControlFactory, IControlProtected,
    IXamlMetadataProvider, IXamlMetadataProvider_Impl, IXamlType_Impl, PropertyMetadata,
    PropertyValue, XamlControlsXamlMetaDataProvider, XmlnsDefinition,
};
use std::cell::OnceCell;
use std::sync::OnceLock;
use windows_core::*;

// The interfaces a host implements and the values the provider answers with, re-exported
// so they can be named without reaching into `crate::winrt`.
pub(crate) use crate::winrt::{
    CornerRadius, DependencyObject, DependencyProperty, DependencyPropertyChangedEventArgs,
    IXamlMember, IXamlMember_Impl, IXamlType, PropertyChangedCallback, Stretch, Thickness,
    TypeKind, TypeName,
};
pub use windows_reference::IReference;

#[derive(Clone, Copy, Debug)]
pub enum DefaultValue {
    Null,
    Double(f64),
    Boolean(bool),
    String(&'static str),
    Thickness(Thickness),
    CornerRadius(CornerRadius),
    FontWeight(FontWeight),
    Stretch(Stretch),
    Enum(i32),
}

impl DefaultValue {
    pub fn boxed(self) -> Result<IInspectable> {
        match self {
            DefaultValue::Null => Err(Error::new(
                E_FAIL,
                "`DefaultValue::Null` has no boxed form; pass `None::<&IInspectable>` to the API",
            )),
            DefaultValue::Double(value) => PropertyValue::CreateDouble(value),
            DefaultValue::Boolean(value) => PropertyValue::CreateBoolean(value),
            DefaultValue::String(value) => PropertyValue::CreateString(value),
            DefaultValue::Thickness(value) => Ok(IReference::<Thickness>::from(value).into()),
            DefaultValue::CornerRadius(value) => Ok(IReference::<CornerRadius>::from(value).into()),
            DefaultValue::FontWeight(value) => Ok(IReference::<FontWeight>::from(value).into()),
            DefaultValue::Stretch(value) => Ok(IReference::<Stretch>::from(value).into()),
            DefaultValue::Enum(value) => PropertyValue::CreateInt32(value),
        }
    }
}

pub type PropertyChangedFn =
    fn(Ref<'_, DependencyObject>, Ref<'_, DependencyPropertyChangedEventArgs>) -> Result<()>;

pub struct PropertyMember {
    name: &'static str,
    type_name: &'static str,
    owner: &'static str,
    default: DefaultValue,
    changed: Option<PropertyChangedFn>,
    dp: OnceLock<DependencyProperty>,
}

impl PropertyMember {
    pub const fn typed(
        name: &'static str,
        type_name: &'static str,
        owner: &'static str,
        default: DefaultValue,
    ) -> Self {
        Self {
            name,
            type_name,
            owner,
            default,
            changed: None,
            dp: OnceLock::new(),
        }
    }

    pub const fn with_changed(mut self, changed: PropertyChangedFn) -> Self {
        self.changed = Some(changed);
        self
    }

    #[cfg(test)]
    pub(crate) fn default_value(&self) -> DefaultValue {
        self.default
    }

    pub fn register(&self) -> Result<()> {
        if self.dp.get().is_some() {
            return Ok(());
        }
        // A `Null` default goes through `Param` as `None::<&IInspectable>` (a null ABI
        // pointer the framework reads as "no default value"); a boxed value is created
        // only when there is one, so the null interface is never owned.
        //
        // This crate's `PropertyChangedCallback` projection takes a closure that returns
        // nothing (the delegate's HRESULT is always S_OK), so the callback's `Result` is
        // dropped here; every callback in this control returns `Ok(())`.
        let metadata = match (self.default, self.changed) {
            (DefaultValue::Null, Some(changed)) => {
                PropertyMetadata::CreateWithDefaultValueAndCallback(
                    None::<&IInspectable>,
                    &PropertyChangedCallback::new(move |d, e| {
                        let _ = changed(d, e);
                    }),
                )?
            }
            // A metadata object with no default value at all.
            (DefaultValue::Null, None) => {
                PropertyMetadata::CreateInstanceWithDefaultValue(None::<&IInspectable>)?
            }
            (default, Some(changed)) => PropertyMetadata::CreateWithDefaultValueAndCallback(
                &default.boxed()?,
                &PropertyChangedCallback::new(move |d, e| {
                    let _ = changed(d, e);
                }),
            )?,
            (default, None) => PropertyMetadata::CreateWithDefaultValue(&default.boxed()?)?,
        };
        let property = DependencyProperty::Register(
            self.name,
            &xaml_typename(self.type_name),
            &xaml_typename(self.owner),
            &metadata,
        )?;
        let _ = self.dp.set(property);
        Ok(())
    }

    pub fn dependency_property(&self) -> Result<&DependencyProperty> {
        self.dp()
    }

    fn dp(&self) -> Result<&DependencyProperty> {
        self.dp
            .get()
            .ok_or_else(|| Error::new(E_FAIL, format!("`{}` is not registered yet", self.name)))
    }
}

pub mod value {
    use super::*;

    pub fn reference<T>(value: &IInspectable) -> Result<T>
    where
        T: RuntimeType + Clone + 'static,
    {
        value.cast::<IReference<T>>()?.Value()
    }

    pub fn double(value: &IInspectable) -> Result<f64> {
        reference::<f64>(value)
    }

    pub fn boolean(value: &IInspectable) -> Result<bool> {
        reference::<bool>(value)
    }

    pub fn string(value: &IInspectable) -> Result<HSTRING> {
        reference::<HSTRING>(value)
    }

    pub fn object<T: Interface>(value: &IInspectable) -> Option<T> {
        value.cast().ok()
    }

    pub fn changed_new_value(args: &DependencyPropertyChangedEventArgs) -> Result<IInspectable> {
        args.NewValue()
    }
}

pub struct ControlType {
    pub name: &'static str,
    pub base: &'static str,
    pub activate: fn() -> Result<IInspectable>,
    pub members: &'static [&'static PropertyMember],
}

/// IXamlMetadataProvider for locally registered control types.
pub struct MetadataProvider {
    types: &'static [ControlType],
}

impl MetadataProvider {
    pub const fn new(types: &'static [ControlType]) -> Self {
        Self { types }
    }

    pub fn register_dependency_properties(&self) -> Result<()> {
        for control in self.types {
            for member in control.members {
                member.register()?;
            }
        }
        Ok(())
    }

    fn type_of(&self, name: &str) -> Option<&'static ControlType> {
        self.types.iter().find(|control| control.name == name)
    }

    fn framework(&self) -> Result<XamlControlsXamlMetaDataProvider> {
        framework_provider()
    }

    pub fn get_xaml_type(&self, r#type: &TypeName) -> Result<IXamlType> {
        if r#type.kind == TypeKind::Metadata {
            let name = r#type.name.to_string_lossy();
            if let Some(spec) = self.type_of(&name) {
                return Ok(ControlXamlType(spec).into());
            }
        }
        self.framework()?.GetXamlType(r#type)
    }

    pub fn get_xaml_type_by_full_name(&self, full_name: &str) -> Result<IXamlType> {
        if let Some(spec) = self.type_of(full_name) {
            return Ok(ControlXamlType(spec).into());
        }
        self.framework()?.GetXamlTypeByFullName(full_name)
    }

    pub fn get_xmlns_definitions(&self) -> Result<Array<XmlnsDefinition>> {
        self.framework()?.GetXmlnsDefinitions()
    }
}

#[implement(IXamlMetadataProvider)]
pub(crate) struct XamlMetaDataProvider;

impl IXamlMetadataProvider_Impl for XamlMetaDataProvider_Impl {
    fn GetXamlType(&self, r#type: &TypeName) -> Result<IXamlType> {
        crate::properties::PROVIDER.get_xaml_type(r#type)
    }

    fn GetXamlTypeByFullName(&self, full_name: &HSTRING) -> Result<IXamlType> {
        crate::properties::PROVIDER.get_xaml_type_by_full_name(&full_name.to_string_lossy())
    }

    fn GetXmlnsDefinitions(&self) -> Result<Array<XmlnsDefinition>> {
        crate::properties::PROVIDER.get_xmlns_definitions()
    }
}

/// `IXamlType` for one of the registered control types.
#[implement(IXamlType)]
struct ControlXamlType(&'static ControlType);

impl IXamlType_Impl for ControlXamlType_Impl {
    fn BaseType(&self) -> Result<IXamlType> {
        framework_provider()?.GetXamlTypeByFullName(self.0.base)
    }

    fn ContentProperty(&self) -> Result<IXamlMember> {
        absent_member("ContentProperty")
    }

    fn FullName(&self) -> Result<HSTRING> {
        Ok(self.0.name.into())
    }

    fn IsArray(&self) -> Result<bool> {
        Ok(false)
    }

    fn IsCollection(&self) -> Result<bool> {
        Ok(false)
    }

    fn IsConstructible(&self) -> Result<bool> {
        Ok(true)
    }

    fn IsDictionary(&self) -> Result<bool> {
        Ok(false)
    }

    fn IsMarkupExtension(&self) -> Result<bool> {
        Ok(false)
    }

    fn IsBindable(&self) -> Result<bool> {
        Ok(true)
    }

    fn ItemType(&self) -> Result<IXamlType> {
        absent_type("ItemType")
    }

    fn KeyType(&self) -> Result<IXamlType> {
        absent_type("KeyType")
    }

    fn BoxedType(&self) -> Result<IXamlType> {
        absent_type("BoxedType")
    }

    fn UnderlyingType(&self) -> Result<TypeName> {
        Ok(xaml_typename(self.0.name))
    }

    fn ActivateInstance(&self) -> Result<IInspectable> {
        (self.0.activate)()
    }

    fn CreateFromString(&self, _value: &HSTRING) -> Result<IInspectable> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn GetMember(&self, name: &HSTRING) -> Result<IXamlMember> {
        let name = name.to_string_lossy();
        if let Some(member) = self.0.members.iter().find(|member| member.name == name) {
            return Ok(PropertyXamlMember::new(member).into());
        }
        self.BaseType()?.GetMember(name.as_str())
    }

    fn AddToVector(&self, _instance: Ref<IInspectable>, _value: Ref<IInspectable>) -> Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn AddToMap(
        &self,
        _instance: Ref<IInspectable>,
        _key: Ref<IInspectable>,
        _value: Ref<IInspectable>,
    ) -> Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn RunInitializer(&self) -> Result<()> {
        Ok(())
    }
}

#[implement(IXamlMember)]
struct PropertyXamlMember {
    member: &'static PropertyMember,
}

impl PropertyXamlMember {
    fn new(member: &'static PropertyMember) -> Self {
        Self { member }
    }
}

impl IXamlMember_Impl for PropertyXamlMember_Impl {
    fn IsAttachable(&self) -> Result<bool> {
        Ok(false)
    }

    fn IsDependencyProperty(&self) -> Result<bool> {
        Ok(true)
    }

    fn IsReadOnly(&self) -> Result<bool> {
        Ok(false)
    }

    fn Name(&self) -> Result<HSTRING> {
        Ok(self.member.name.into())
    }

    fn TargetType(&self) -> Result<IXamlType> {
        absent_type("TargetType")
    }

    fn Type(&self) -> Result<IXamlType> {
        framework_provider()?.GetXamlTypeByFullName(self.member.type_name)
    }

    fn GetValue(&self, instance: Ref<IInspectable>) -> Result<IInspectable> {
        instance
            .ok()?
            .cast::<DependencyObject>()?
            .GetValue(self.member.dp()?)
    }

    fn SetValue(&self, instance: Ref<IInspectable>, value: Ref<IInspectable>) -> Result<()> {
        instance
            .ok()?
            .cast::<DependencyObject>()?
            .SetValue(self.member.dp()?, value.ok()?)
    }
}

/// Thread-local framework metadata provider.
fn framework_provider() -> Result<XamlControlsXamlMetaDataProvider> {
    FRAMEWORK_PROVIDER.with(|provider| {
        if let Some(provider) = provider.get() {
            return Ok(provider.clone());
        }
        let created = XamlControlsXamlMetaDataProvider::new()?;
        Ok(provider.get_or_init(|| created.clone()).clone())
    })
}

thread_local! {
    static FRAMEWORK_PROVIDER: OnceCell<XamlControlsXamlMetaDataProvider> = const { OnceCell::new() };
}

pub fn absent_member(_what: &str) -> Result<IXamlMember> {
    Err(windows_core::Error::empty())
}

pub fn absent_type(_what: &str) -> Result<IXamlType> {
    Err(windows_core::Error::empty())
}

/// The `Windows.UI.Xaml.Interop.TypeName` for a XAML name.
pub fn xaml_typename(full_name: &str) -> TypeName {
    TypeName {
        name: full_name.into(),
        kind: TypeKind::Metadata,
    }
}

/// Composes a control and returns the **controlling unknown** to XAML plus the inner
/// non-delegating object the overrides forward to.
///
/// The marker interface must come first in `#[implement]` (it supplies the runtime class
/// name); `DefaultStyleKey` is pointed at the class name so XAML finds the implicit style.
pub fn compose_control<T: Compose>(
    implementation: T,
    class_name: &str,
) -> Result<(IInspectable, IInspectable)> {
    // SAFETY: the returned slot points into the outer object's allocation and `outer`
    // stays alive for the duration of the factory call.
    let (outer, slot) = unsafe { Compose::compose(implementation) };
    let factory: IControlFactory = windows_core::imp::load_factory::<Control, IControlFactory>()?;
    let inner = unsafe { create_instance(&factory, &outer, slot) }?;
    let control: IInspectable = inner.cast()?;
    set_default_style_key(&control, class_name)?;
    let base = slot
        .as_ref()
        .cloned()
        .ok_or_else(windows_core::Error::empty)?;
    Ok((outer, base))
}

/// # Safety
/// `slot` must point into `outer`'s allocation, which must stay alive for the call.
unsafe fn create_instance(
    factory: &IControlFactory,
    outer: &IInspectable,
    slot: &mut Option<IInspectable>,
) -> Result<Control> {
    unsafe {
        let mut result__ = core::mem::zeroed();
        (Interface::vtable(factory).CreateInstance)(
            Interface::as_raw(factory),
            core::mem::transmute_copy(outer),
            slot as *mut Option<IInspectable> as *mut *mut core::ffi::c_void,
            &mut result__,
        )
        .ok()?;
        windows_core::imp::from_abi(result__)
    }
}

/// Sets `IControlProtected::DefaultStyleKey` to a boxed `TypeName` for `class_name`.
pub fn set_default_style_key(instance: &IInspectable, class_name: &str) -> Result<()> {
    // `IControlProtected` is `ExclusiveTo(Control)`; this crate's projection keeps it as
    // its own interface, so it is reached with a cast (the library's generated `Control`
    // folded the same cast into its method).
    let control: IControlProtected = instance.cast()?;
    let key: IInspectable = IReference::<TypeName>::from(xaml_typename(class_name)).cast()?;
    control.SetDefaultStyleKey(&key)
}

/// Declares the marker interface that carries a control's runtime class name.
///
/// The interface is hand-written in the shape `windows-bindgen` emits, with one change:
/// its `RuntimeName` is the *class* name rather than the interface name, because
/// `#[implement]` takes `GetRuntimeClassName` from the first implemented interface and
/// XAML resolves an instance's type from that name.
///
/// Pass the interface, its vtable and its `_Impl` trait (macro_rules cannot concatenate
/// identifiers), then implement it for the control and list it first in `#[implement]`.
macro_rules! declare_control_marker {
    ($name:ident, $vtbl:ident, $impl_trait:ident, $class_name:expr, $guid:literal) => {
        ::windows_core::imp::define_interface!($name, $vtbl, $guid, inspectable);
        impl ::windows_core::RuntimeType for $name {
            const SIGNATURE: ::windows_core::imp::ConstBuffer =
                ::windows_core::imp::ConstBuffer::for_interface::<Self>();
        }
        impl ::windows_core::RuntimeName for $name {
            const NAME: &'static str = $class_name;
        }
        ::windows_core::imp::interface_hierarchy!(
            $name,
            ::windows_core::IUnknown,
            ::windows_core::IInspectable
        );
        pub trait $impl_trait: ::windows_core::IUnknownImpl {}
        impl $vtbl {
            pub const fn new<Identity: $impl_trait, const OFFSET: isize>() -> Self {
                Self {
                    base__: ::windows_core::IInspectable_Vtbl::new::<Identity, OFFSET>(),
                }
            }
            pub fn matches(iid: &::windows_core::GUID) -> bool {
                iid == &<$name as ::windows_core::Interface>::IID
            }
        }
        #[repr(C)]
        pub struct $vtbl {
            pub base__: ::windows_core::IInspectable_Vtbl,
        }
    };
}

pub(crate) use declare_control_marker;
