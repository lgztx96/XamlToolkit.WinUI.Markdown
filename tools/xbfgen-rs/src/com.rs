use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::schema::{Schema, TypeInfo};

type HResult = i32;
const S_OK: HResult = 0;
const E_NOINTERFACE: HResult = 0x8000_4002u32 as i32;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const IID_IUNKNOWN: Guid = Guid {
    data1: 0,
    data2: 0,
    data3: 0,
    data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
};
const IID_PROVIDER: Guid = Guid {
    data1: 0xef46_679c,
    data2: 0x4ec5,
    data3: 0x447a,
    data4: [0xbd, 0x26, 0xe0, 0x4f, 0x1d, 0x2c, 0x25, 0x51],
};
const IID_TYPE: Guid = Guid {
    data1: 0xa50f_c345,
    data2: 0x4c61,
    data3: 0x411b,
    data4: [0x8a, 0x68, 0x13, 0xda, 0x7b, 0x7c, 0x4e, 0xe4],
};

type QueryInterface =
    unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HResult;
type AddRef = unsafe extern "system" fn(*mut c_void) -> u32;
type Release = unsafe extern "system" fn(*mut c_void) -> u32;

#[repr(C)]
struct VtblBase {
    query_interface: QueryInterface,
    add_ref: AddRef,
    release: Release,
}

#[repr(C)]
struct ProviderVtbl {
    base: VtblBase,
    get_xaml_type: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HResult,
    get_xaml_type_by_name:
        unsafe extern "system" fn(*mut c_void, *mut u16, *mut *mut c_void) -> HResult,
    get_xmlns_definitions: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HResult,
}

#[repr(C)]
struct ProviderObject {
    vtbl: *const ProviderVtbl,
    refs: AtomicUsize,
    schema: Arc<Schema>,
}

#[repr(C)]
struct TypeVtbl {
    base: VtblBase,
    base_type: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HResult,
    content_property: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HResult,
    full_name: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> HResult,
    is_array: unsafe extern "system" fn(*mut c_void, *mut u8) -> HResult,
    is_collection: unsafe extern "system" fn(*mut c_void, *mut u8) -> HResult,
    is_constructible: unsafe extern "system" fn(*mut c_void, *mut u8) -> HResult,
    is_dictionary: unsafe extern "system" fn(*mut c_void, *mut u8) -> HResult,
    is_markup_extension: unsafe extern "system" fn(*mut c_void, *mut u8) -> HResult,
    is_bindable: unsafe extern "system" fn(*mut c_void, *mut u8) -> HResult,
    item_type: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HResult,
    key_type: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HResult,
    boxed_type: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HResult,
    underlying_type: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HResult,
    activate_instance: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HResult,
    create_from_string:
        unsafe extern "system" fn(*mut c_void, *mut u16, *mut *mut c_void) -> HResult,
    get_member: unsafe extern "system" fn(*mut c_void, *mut u16, *mut *mut c_void) -> HResult,
    add_to_vector: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> HResult,
    add_to_map:
        unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> HResult,
    run_initializer: unsafe extern "system" fn(*mut c_void) -> HResult,
}

#[repr(C)]
struct TypeObject {
    vtbl: *const TypeVtbl,
    refs: AtomicUsize,
    schema: Arc<Schema>,
    info: TypeInfo,
}

static PROVIDER_VTBL: ProviderVtbl = ProviderVtbl {
    base: VtblBase {
        query_interface: provider_query_interface,
        add_ref: provider_add_ref,
        release: provider_release,
    },
    get_xaml_type: provider_get_xaml_type,
    get_xaml_type_by_name: provider_get_xaml_type_by_name,
    get_xmlns_definitions: provider_get_xmlns_definitions,
};

static TYPE_VTBL: TypeVtbl = TypeVtbl {
    base: VtblBase {
        query_interface: type_query_interface,
        add_ref: type_add_ref,
        release: type_release,
    },
    base_type: type_base_type,
    content_property: type_content_property,
    full_name: type_full_name,
    is_array: type_is_array,
    is_collection: type_is_collection,
    is_constructible: type_is_constructible,
    is_dictionary: type_is_dictionary,
    is_markup_extension: type_is_markup_extension,
    is_bindable: type_is_bindable,
    item_type: type_item_type,
    key_type: type_key_type,
    boxed_type: type_boxed_type,
    underlying_type: type_underlying_type,
    activate_instance: type_activate_instance,
    create_from_string: type_create_from_string,
    get_member: type_get_member,
    add_to_vector: type_add_to_vector,
    add_to_map: type_add_to_map,
    run_initializer: type_run_initializer,
};

/// The `IXbfMetadataProvider` handed to `GenXbf.Write`.
///
/// Owns the COM object; dropping it releases the reference that [`Provider::new`] created.
pub struct Provider(*mut c_void);

impl Provider {
    pub fn new(schema: Arc<Schema>) -> Self {
        let object = ProviderObject {
            vtbl: &PROVIDER_VTBL,
            refs: AtomicUsize::new(1),
            schema,
        };
        Self(Box::into_raw(Box::new(object)).cast())
    }

    pub(crate) fn as_raw(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for Provider {
    fn drop(&mut self) {
        unsafe {
            provider_release(self.0);
        }
    }
}

unsafe fn type_object(info: TypeInfo, schema: &Arc<Schema>) -> *mut c_void {
    let object = TypeObject {
        vtbl: &TYPE_VTBL,
        refs: AtomicUsize::new(1),
        schema: Arc::clone(schema),
        info,
    };
    Box::into_raw(Box::new(object)).cast()
}

unsafe extern "system" fn provider_query_interface(
    this: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HResult {
    unsafe {
        if iid.is_null() || out.is_null() {
            return E_NOINTERFACE;
        }
        if *iid == IID_IUNKNOWN || *iid == IID_PROVIDER {
            *out = this;
            provider_add_ref(this);
            S_OK
        } else {
            *out = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn provider_add_ref(this: *mut c_void) -> u32 {
    unsafe {
        let object = &*(this as *const ProviderObject);
        object.refs.fetch_add(1, Ordering::Relaxed) as u32 + 1
    }
}

unsafe extern "system" fn provider_release(this: *mut c_void) -> u32 {
    unsafe {
        let object = &*(this as *const ProviderObject);
        let previous = object.refs.fetch_sub(1, Ordering::Release);
        if previous == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this as *mut ProviderObject));
            0
        } else {
            (previous - 1) as u32
        }
    }
}

unsafe extern "system" fn provider_get_xaml_type(
    _this: *mut c_void,
    _type: *mut c_void,
    out: *mut *mut c_void,
) -> HResult {
    unsafe {
        if !out.is_null() {
            *out = std::ptr::null_mut();
        }
        S_OK
    }
}

unsafe extern "system" fn provider_get_xaml_type_by_name(
    this: *mut c_void,
    name: *mut u16,
    out: *mut *mut c_void,
) -> HResult {
    unsafe {
        if out.is_null() {
            return S_OK;
        }
        let object = &*(this as *const ProviderObject);
        let name = bstr_to_string(name);
        let info = object.schema.resolve(&name);
        eprintln!(
            "xbfgen: GetXamlType({name}) base={:?} constructible={} collection={} dictionary={}",
            info.base, info.is_constructible, info.is_collection, info.is_dictionary
        );
        *out = type_object(info, &object.schema);
        S_OK
    }
}

unsafe extern "system" fn provider_get_xmlns_definitions(
    _this: *mut c_void,
    out: *mut *mut c_void,
) -> HResult {
    unsafe {
        if !out.is_null() {
            *out = std::ptr::null_mut();
        }
        S_OK
    }
}

unsafe extern "system" fn type_query_interface(
    this: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HResult {
    unsafe {
        if iid.is_null() || out.is_null() {
            return E_NOINTERFACE;
        }
        if *iid == IID_IUNKNOWN || *iid == IID_TYPE {
            *out = this;
            type_add_ref(this);
            S_OK
        } else {
            *out = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn type_add_ref(this: *mut c_void) -> u32 {
    unsafe {
        let object = &*(this as *const TypeObject);
        object.refs.fetch_add(1, Ordering::Relaxed) as u32 + 1
    }
}

unsafe extern "system" fn type_release(this: *mut c_void) -> u32 {
    unsafe {
        let object = &*(this as *const TypeObject);
        let previous = object.refs.fetch_sub(1, Ordering::Release);
        if previous == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this as *mut TypeObject));
            0
        } else {
            (previous - 1) as u32
        }
    }
}

unsafe fn type_info(this: *mut c_void) -> &'static TypeInfo {
    unsafe { &(*(this as *const TypeObject)).info }
}

unsafe fn type_schema(this: *mut c_void) -> &'static Arc<Schema> {
    unsafe { &(*(this as *const TypeObject)).schema }
}

unsafe fn set_out_type(out: *mut *mut c_void, value: *mut c_void) -> HResult {
    unsafe {
        if !out.is_null() {
            *out = value;
        }
        S_OK
    }
}

unsafe extern "system" fn type_base_type(this: *mut c_void, out: *mut *mut c_void) -> HResult {
    unsafe {
        let info = type_info(this);
        let value = match &info.base {
            Some(base) => {
                let resolved = type_schema(this).resolve(base);
                type_object(resolved, type_schema(this))
            }
            None => std::ptr::null_mut(),
        };
        set_out_type(out, value)
    }
}

unsafe extern "system" fn type_content_property(
    _this: *mut c_void,
    out: *mut *mut c_void,
) -> HResult {
    unsafe { set_out_type(out, std::ptr::null_mut()) }
}

unsafe extern "system" fn type_full_name(this: *mut c_void, out: *mut *mut u16) -> HResult {
    unsafe {
        if !out.is_null() {
            *out = bstr(&type_info(this).full_name);
        }
        S_OK
    }
}

unsafe fn set_bool(out: *mut u8, value: bool) -> HResult {
    unsafe {
        if !out.is_null() {
            *out = u8::from(value);
        }
        S_OK
    }
}

unsafe extern "system" fn type_is_array(_this: *mut c_void, out: *mut u8) -> HResult {
    unsafe { set_bool(out, false) }
}
unsafe extern "system" fn type_is_collection(this: *mut c_void, out: *mut u8) -> HResult {
    unsafe { set_bool(out, type_info(this).is_collection) }
}
unsafe extern "system" fn type_is_constructible(this: *mut c_void, out: *mut u8) -> HResult {
    unsafe { set_bool(out, type_info(this).is_constructible) }
}
unsafe extern "system" fn type_is_dictionary(this: *mut c_void, out: *mut u8) -> HResult {
    unsafe { set_bool(out, type_info(this).is_dictionary) }
}
unsafe extern "system" fn type_is_markup_extension(this: *mut c_void, out: *mut u8) -> HResult {
    unsafe { set_bool(out, type_info(this).is_markup_extension) }
}
unsafe extern "system" fn type_is_bindable(_this: *mut c_void, out: *mut u8) -> HResult {
    unsafe { set_bool(out, false) }
}
unsafe extern "system" fn type_item_type(_this: *mut c_void, out: *mut *mut c_void) -> HResult {
    unsafe { set_out_type(out, std::ptr::null_mut()) }
}
unsafe extern "system" fn type_key_type(_this: *mut c_void, out: *mut *mut c_void) -> HResult {
    unsafe { set_out_type(out, std::ptr::null_mut()) }
}
unsafe extern "system" fn type_boxed_type(_this: *mut c_void, out: *mut *mut c_void) -> HResult {
    unsafe { set_out_type(out, std::ptr::null_mut()) }
}
unsafe extern "system" fn type_underlying_type(
    _this: *mut c_void,
    out: *mut *mut c_void,
) -> HResult {
    unsafe { set_out_type(out, std::ptr::null_mut()) }
}
unsafe extern "system" fn type_activate_instance(
    _this: *mut c_void,
    out: *mut *mut c_void,
) -> HResult {
    unsafe { set_out_type(out, std::ptr::null_mut()) }
}
unsafe extern "system" fn type_create_from_string(
    _this: *mut c_void,
    _value: *mut u16,
    out: *mut *mut c_void,
) -> HResult {
    unsafe { set_out_type(out, std::ptr::null_mut()) }
}
unsafe extern "system" fn type_get_member(
    _this: *mut c_void,
    _name: *mut u16,
    out: *mut *mut c_void,
) -> HResult {
    unsafe { set_out_type(out, std::ptr::null_mut()) }
}
unsafe extern "system" fn type_add_to_vector(
    _this: *mut c_void,
    _instance: *mut c_void,
    _value: *mut c_void,
) -> HResult {
    S_OK
}
unsafe extern "system" fn type_add_to_map(
    _this: *mut c_void,
    _instance: *mut c_void,
    _key: *mut c_void,
    _value: *mut c_void,
) -> HResult {
    S_OK
}
unsafe extern "system" fn type_run_initializer(_this: *mut c_void) -> HResult {
    S_OK
}

#[link(name = "oleaut32")]
unsafe extern "system" {
    fn SysAllocString(text: *const u16) -> *mut u16;
}

fn bstr(value: &str) -> *mut u16 {
    let wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { SysAllocString(wide.as_ptr()) }
}

unsafe fn bstr_to_string(value: *mut u16) -> String {
    unsafe {
        if value.is_null() {
            return String::new();
        }
        let bytes = *(value.sub(2) as *const u32) as usize;
        String::from_utf16_lossy(std::slice::from_raw_parts(value, bytes / 2))
    }
}
