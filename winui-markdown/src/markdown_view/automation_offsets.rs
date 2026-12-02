//! Private COM bridge between UIA text ranges created by this provider.
//!
//! `ITextRangeProvider` has no offset accessors, but `Compare`, `CompareEndpoints`
//! and `MoveEndpointByRange` need the start/end of the other range. This interface is
//! deliberately defined in Rust instead of the public MIDL file: it is an internal
//! implementation detail, not part of the component's WinRT projection.

use windows_core::*;

windows_core::imp::define_winrt_interface!(
    IMarkdownTextRangeOffsets,
    IMarkdownTextRangeOffsets_Vtbl,
    0x6ec0ceaa_f1b7_57a4_917b_98c4848e5083,
    b"XamlToolkit.WinUI.Markdown.IMarkdownTextRangeOffsets"
);

windows_core::imp::interface_hierarchy!(IMarkdownTextRangeOffsets, IUnknown, IInspectable);

impl IMarkdownTextRangeOffsets {
    pub(crate) fn Start(&self) -> Result<i32> {
        unsafe {
            let mut result = 0;
            (Interface::vtable(self).Start)(Interface::as_raw(self), &mut result).ok()?;
            Ok(result)
        }
    }

    pub(crate) fn End(&self) -> Result<i32> {
        unsafe {
            let mut result = 0;
            (Interface::vtable(self).End)(Interface::as_raw(self), &mut result).ok()?;
            Ok(result)
        }
    }
}

impl RuntimeName for IMarkdownTextRangeOffsets {
    const NAME: &'static str = "XamlToolkit.WinUI.Markdown.IMarkdownTextRangeOffsets";
}

pub(crate) trait IMarkdownTextRangeOffsets_Impl: IUnknownImpl {
    fn Start(&self) -> Result<i32>;
    fn End(&self) -> Result<i32>;
}

impl IMarkdownTextRangeOffsets_Vtbl {
    pub(crate) const fn new<Identity: IMarkdownTextRangeOffsets_Impl, const OFFSET: isize>() -> Self
    {
        unsafe extern "system" fn Start<
            Identity: IMarkdownTextRangeOffsets_Impl,
            const OFFSET: isize,
        >(
            this: *mut core::ffi::c_void,
            result: *mut i32,
        ) -> HRESULT {
            unsafe {
                let this = &*((this as *const *const ()).offset(OFFSET) as *const Identity);
                match IMarkdownTextRangeOffsets_Impl::Start(this) {
                    Ok(value) => {
                        result.write(value);
                        HRESULT(0)
                    }
                    Err(error) => {
                        result.write_bytes(0, 1);
                        error.into()
                    }
                }
            }
        }

        unsafe extern "system" fn End<
            Identity: IMarkdownTextRangeOffsets_Impl,
            const OFFSET: isize,
        >(
            this: *mut core::ffi::c_void,
            result: *mut i32,
        ) -> HRESULT {
            unsafe {
                let this = &*((this as *const *const ()).offset(OFFSET) as *const Identity);
                match IMarkdownTextRangeOffsets_Impl::End(this) {
                    Ok(value) => {
                        result.write(value);
                        HRESULT(0)
                    }
                    Err(error) => {
                        result.write_bytes(0, 1);
                        error.into()
                    }
                }
            }
        }

        Self {
            base__: IInspectable_Vtbl::new::<Identity, OFFSET>(),
            Start: Start::<Identity, OFFSET>,
            End: End::<Identity, OFFSET>,
        }
    }

    pub(crate) fn matches(iid: &GUID) -> bool {
        iid == &<IMarkdownTextRangeOffsets as Interface>::IID
    }
}

#[repr(C)]
pub struct IMarkdownTextRangeOffsets_Vtbl {
    pub base__: IInspectable_Vtbl,
    pub Start: unsafe extern "system" fn(*mut core::ffi::c_void, *mut i32) -> HRESULT,
    pub End: unsafe extern "system" fn(*mut core::ffi::c_void, *mut i32) -> HRESULT,
}
