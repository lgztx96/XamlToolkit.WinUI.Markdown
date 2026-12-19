//! XAML reference tracking: the Rust counterpart of the C++ `xtk` helpers.
//!
//! A composed control exposes `IReferenceTrackerExtension` on its outer object and takes
//! `ITrackerOwner` from the inner one. References registered through tracker handles are
//! kept alive by XAML without being GC roots, so stored handlers and template parts do
//! not pin the object graph. [`TrackerRef`] holds one such reference, [`EventSource`]
//! stores event handlers in them. UI-thread state, like the rest of the control `State`.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::rc::Rc;
use windows_core::*;

/// The opaque `TrackerHandle` (`TrackerHandle__*` in the SDK header).
pub(crate) type TrackerHandle = *mut c_void;

// Marker interface the outer exposes so XAML enables reference tracking.

windows_core::imp::define_interface!(
    IReferenceTrackerExtension,
    IReferenceTrackerExtension_Vtbl,
    0x4e897caa_59d5_4613_8f8c_f7ebd1f399b0
);
windows_core::imp::interface_hierarchy!(IReferenceTrackerExtension, IUnknown);

pub trait IReferenceTrackerExtension_Impl: IUnknownImpl {}

#[repr(C)]
pub struct IReferenceTrackerExtension_Vtbl {
    pub base__: IUnknown_Vtbl,
}

impl IReferenceTrackerExtension_Vtbl {
    pub const fn new<Identity: IReferenceTrackerExtension_Impl, const OFFSET: isize>() -> Self {
        Self {
            base__: IUnknown_Vtbl::new::<Identity, OFFSET>(),
        }
    }

    pub fn matches(iid: &GUID) -> bool {
        *iid == <IReferenceTrackerExtension as Interface>::IID
    }
}

// Implemented by the XAML inner object; call-only here (test mocks implement it).

windows_core::imp::define_interface!(
    ITrackerOwner,
    ITrackerOwner_Vtbl,
    0xeb24c20b_9816_4ac7_8cff_36f67a118f4e
);
windows_core::imp::interface_hierarchy!(ITrackerOwner, IUnknown);

// `#[implement]` on the test mock reads the runtime name from this first interface.
impl RuntimeName for ITrackerOwner {
    const NAME: &'static str = "ITrackerOwner";
}

impl ITrackerOwner {
    fn create_tracker_handle(&self) -> Result<TrackerHandle> {
        unsafe {
            let mut result: TrackerHandle = null_mut();
            (Interface::vtable(self).CreateTrackerHandle)(Interface::as_raw(self), &mut result)
                .ok()?;
            Ok(result)
        }
    }

    fn delete_tracker_handle(&self, handle: TrackerHandle) {
        unsafe {
            let _ = (Interface::vtable(self).DeleteTrackerHandle)(Interface::as_raw(self), handle);
        }
    }

    fn set_tracker_value(&self, handle: TrackerHandle, value: Option<&IUnknown>) {
        let raw = value.map_or(null_mut(), Interface::as_raw);
        unsafe {
            let _ = (Interface::vtable(self).SetTrackerValue)(
                Interface::as_raw(self),
                handle,
                raw,
            );
        }
    }

    fn try_get_safe_tracker_value(&self, handle: TrackerHandle) -> Option<IUnknown> {
        unsafe {
            let mut result: *mut c_void = null_mut();
            let ok = (Interface::vtable(self).TryGetSafeTrackerValue)(
                Interface::as_raw(self),
                handle,
                &mut result,
            );
            if result.is_null() {
                return None;
            }
            // A true return hands over the reference; a false one must not leak
            // whatever was written.
            let value = IUnknown::from_raw(result);
            (ok != 0).then_some(value)
        }
    }
}

pub trait ITrackerOwner_Impl: IUnknownImpl {
    fn CreateTrackerHandle(&self) -> Result<TrackerHandle>;
    fn DeleteTrackerHandle(&self, handle: TrackerHandle) -> Result<()>;
    fn SetTrackerValue(&self, handle: TrackerHandle, value: Option<&IUnknown>) -> Result<()>;
    fn TryGetSafeTrackerValue(&self, handle: TrackerHandle) -> Option<IUnknown>;
}

#[repr(C)]
pub struct ITrackerOwner_Vtbl {
    pub base__: IUnknown_Vtbl,
    pub CreateTrackerHandle:
        unsafe extern "system" fn(*mut c_void, *mut TrackerHandle) -> HRESULT,
    pub DeleteTrackerHandle: unsafe extern "system" fn(*mut c_void, TrackerHandle) -> HRESULT,
    pub SetTrackerValue: unsafe extern "system" fn(*mut c_void, TrackerHandle, *mut c_void) -> HRESULT,
    pub TryGetSafeTrackerValue:
        unsafe extern "system" fn(*mut c_void, TrackerHandle, *mut *mut c_void) -> u8,
}

impl ITrackerOwner_Vtbl {
    pub const fn new<Identity: ITrackerOwner_Impl, const OFFSET: isize>() -> Self {
        unsafe extern "system" fn CreateTrackerHandle<
            Identity: ITrackerOwner_Impl,
            const OFFSET: isize,
        >(
            this: *mut c_void,
            handle: *mut TrackerHandle,
        ) -> HRESULT {
            unsafe {
                let this = &*((this as *const *const ()).offset(OFFSET) as *const Identity);
                match ITrackerOwner_Impl::CreateTrackerHandle(this) {
                    Ok(value) => {
                        handle.write(value);
                        HRESULT(0)
                    }
                    Err(error) => {
                        handle.write(null_mut());
                        error.into()
                    }
                }
            }
        }
        unsafe extern "system" fn DeleteTrackerHandle<
            Identity: ITrackerOwner_Impl,
            const OFFSET: isize,
        >(
            this: *mut c_void,
            handle: TrackerHandle,
        ) -> HRESULT {
            unsafe {
                let this = &*((this as *const *const ()).offset(OFFSET) as *const Identity);
                ITrackerOwner_Impl::DeleteTrackerHandle(this, handle).into()
            }
        }
        unsafe extern "system" fn SetTrackerValue<
            Identity: ITrackerOwner_Impl,
            const OFFSET: isize,
        >(
            this: *mut c_void,
            handle: TrackerHandle,
            value: *mut c_void,
        ) -> HRESULT {
            unsafe {
                let this = &*((this as *const *const ()).offset(OFFSET) as *const Identity);
                let value = IUnknown::from_raw_borrowed(&value);
                ITrackerOwner_Impl::SetTrackerValue(this, handle, value).into()
            }
        }
        unsafe extern "system" fn TryGetSafeTrackerValue<
            Identity: ITrackerOwner_Impl,
            const OFFSET: isize,
        >(
            this: *mut c_void,
            handle: TrackerHandle,
            value: *mut *mut c_void,
        ) -> u8 {
            unsafe {
                let this = &*((this as *const *const ()).offset(OFFSET) as *const Identity);
                match ITrackerOwner_Impl::TryGetSafeTrackerValue(this, handle) {
                    Some(result) => {
                        value.write(result.into_raw());
                        1
                    }
                    None => {
                        value.write(null_mut());
                        0
                    }
                }
            }
        }
        Self {
            base__: IUnknown_Vtbl::new::<Identity, OFFSET>(),
            CreateTrackerHandle: CreateTrackerHandle::<Identity, OFFSET>,
            DeleteTrackerHandle: DeleteTrackerHandle::<Identity, OFFSET>,
            SetTrackerValue: SetTrackerValue::<Identity, OFFSET>,
            TryGetSafeTrackerValue: TryGetSafeTrackerValue::<Identity, OFFSET>,
        }
    }

    pub fn matches(iid: &GUID) -> bool {
        *iid == <ITrackerOwner as Interface>::IID
    }
}

/// The tracker of one composed control (the C++ `ITrackerHandleManager`). Created before
/// composition, [`attach`](Self::attach)ed to the inner afterwards; without an owner,
/// references fall back to strong COM pointers.
///
/// The owner is a **borrowed** pointer (C++ `m_trackerOwnerInnerNoRef`): a strong ref
/// QI'd from the inner delegates to the outer's refcount and would pin the aggregate
/// forever. `keeper` holds the non-delegating inner so the pointer stays valid.
pub(crate) struct TrackerHandleManager {
    keeper: RefCell<Option<IUnknown>>,
    owner: Cell<*mut c_void>,
}

impl TrackerHandleManager {
    pub(crate) fn new() -> Rc<Self> {
        Rc::new(Self {
            keeper: RefCell::new(None),
            owner: Cell::new(null_mut()),
        })
    }

    /// Takes the tracker from the composed inner `DependencyObject`.
    pub(crate) fn attach(&self, inner: &IInspectable) {
        self.attach_inner(IUnknown::from(inner.clone()));
    }

    /// Test/diagnostic entry point for inners reached as `IUnknown`.
    #[cfg(test)]
    pub(crate) fn attach_unknown(&self, inner: &IUnknown) {
        self.attach_inner(inner.clone());
    }

    fn attach_inner(&self, keeper: IUnknown) {
        if let Ok(owner) = keeper.cast::<ITrackerOwner>() {
            // Borrowed: a strong ref would delegate to the outer's refcount.
            let raw = Interface::as_raw(&owner);
            drop(owner);
            self.owner.set(raw);
            *self.keeper.borrow_mut() = Some(keeper);
        }
    }

    /// True without a tracker owner: references must be kept as strong pointers.
    pub(crate) fn should_fallback(&self) -> bool {
        self.owner.get().is_null()
    }

    /// Runs `f` against the borrowed owner, holding the keeper so it cannot dangle.
    fn with_owner<R>(&self, f: impl FnOnce(&ITrackerOwner) -> R) -> Option<R> {
        let mut raw = self.owner.get();
        if raw.is_null() {
            return None;
        }
        let _keeper = self.keeper.borrow();
        let owner = unsafe { ITrackerOwner::from_raw_borrowed(&mut raw) }?;
        Some(f(owner))
    }

    fn new_handle(&self) -> TrackerHandle {
        self.with_owner(|owner| owner.create_tracker_handle().ok())
            .flatten()
            .unwrap_or(null_mut())
    }

    fn delete_handle(&self, handle: TrackerHandle) {
        if handle.is_null() {
            return;
        }
        self.with_owner(|owner| owner.delete_tracker_handle(handle));
    }

    fn set_value(&self, handle: TrackerHandle, value: Option<&IUnknown>) {
        if handle.is_null() {
            return;
        }
        self.with_owner(|owner| owner.set_tracker_value(handle, value));
    }

    fn get_value(&self, handle: TrackerHandle) -> Option<IUnknown> {
        if handle.is_null() {
            return None;
        }
        self.with_owner(|owner| owner.try_get_safe_tracker_value(handle))
            .flatten()
    }
}

/// One tracked reference (the C++ `tracker_ref<T>`): the XAML tracker keeps the value
/// alive, `get` hands out strong snapshots, `safe_get` is the weak read. Without an
/// owner the value is kept as a strong COM reference (fallback mode).
pub(crate) struct TrackerRef<T: Interface> {
    manager: Rc<TrackerHandleManager>,
    /// Borrowed ABI pointer; kept valid by the tracker while set. Never released here.
    raw: Cell<*mut c_void>,
    handle: Cell<TrackerHandle>,
    /// Strong storage for the fallback mode.
    fallback: RefCell<Option<T>>,
}

impl<T: Interface> TrackerRef<T> {
    pub(crate) fn new(manager: &Rc<TrackerHandleManager>) -> Self {
        Self {
            manager: manager.clone(),
            raw: Cell::new(null_mut()),
            handle: Cell::new(null_mut()),
            fallback: RefCell::new(None),
        }
    }

    /// Replaces the value; the tracker takes over keeping it alive.
    pub(crate) fn set(&self, value: Option<T>) {
        if self.manager.should_fallback() {
            *self.fallback.borrow_mut() = value;
            self.raw.set(
                self.fallback
                    .borrow()
                    .as_ref()
                    .map_or(null_mut(), Interface::as_raw),
            );
            return;
        }
        *self.fallback.borrow_mut() = None;
        let raw = value.as_ref().map_or(null_mut(), Interface::as_raw);
        if !raw.is_null() && self.handle.get().is_null() {
            self.handle.set(self.manager.new_handle());
        }
        let handle = self.handle.get();
        if handle.is_null() {
            // Handle creation failed: fall back to a strong ref.
            *self.fallback.borrow_mut() = value;
            self.raw.set(
                self.fallback
                    .borrow()
                    .as_ref()
                    .map_or(null_mut(), Interface::as_raw),
            );
            return;
        }
        let raw_unknown = raw;
        self.manager
            .set_value(handle, unsafe { IUnknown::from_raw_borrowed(&raw_unknown) });
        self.raw.set(raw);
    }

    /// A strong snapshot of the borrowed pointer, or the fallback value.
    pub(crate) fn get(&self) -> Option<T> {
        let raw = self.raw.get();
        if raw.is_null() {
            return None;
        }
        unsafe {
            let vtbl = *(raw as *const *const IUnknown_Vtbl);
            ((*vtbl).AddRef)(raw);
            Some(T::from_raw(raw))
        }
    }

    /// The weak read: `None` once the tracker has released the target.
    pub(crate) fn safe_get(&self) -> Option<T> {
        let handle = self.handle.get();
        if handle.is_null() {
            return self.get();
        }
        self.manager.get_value(handle)?.cast::<T>().ok()
    }
}

impl<T: Interface> Drop for TrackerRef<T> {
    fn drop(&mut self) {
        // The borrowed pointer needs no release; the tracker value dies with the handle.
        self.manager.delete_handle(self.handle.get());
    }
}

/// Event handlers stored as tracker references (the C++ `event_source`); tokens count
/// from 1 and never repeat within one source.
pub(crate) struct EventSource<T: Interface> {
    manager: Rc<TrackerHandleManager>,
    next_token: Cell<i64>,
    handlers: RefCell<Vec<(i64, TrackerRef<T>)>>,
}

impl<T: Interface> EventSource<T> {
    pub(crate) fn new(manager: &Rc<TrackerHandleManager>) -> Self {
        Self {
            manager: manager.clone(),
            next_token: Cell::new(1),
            handlers: RefCell::new(Vec::new()),
        }
    }

    pub(crate) fn add(&self, handler: T) -> i64 {
        let token = self.next_token.get();
        self.next_token.set(token.wrapping_add(1));
        let holder = TrackerRef::new(&self.manager);
        holder.set(Some(handler));
        self.handlers.borrow_mut().push((token, holder));
        token
    }

    pub(crate) fn remove(&self, token: i64) {
        self.handlers
            .borrow_mut()
            .retain(|(existing, _)| *existing != token);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.handlers.borrow().is_empty()
    }

    /// Calls every live handler. The snapshot keeps re-entrant add/remove during a
    /// raise safe, like the copy-on-write map of the C++ `event_base`.
    pub(crate) fn invoke(&self, mut call: impl FnMut(&T)) {
        let handlers: Vec<T> = self
            .handlers
            .borrow()
            .iter()
            .filter_map(|(_, holder)| holder.get())
            .collect();
        for handler in &handlers {
            call(handler);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    /// Test-only wrapper: `IUnknown` is not `Send`/`Sync` in windows-core, but the
    /// mock is only ever used from the test thread.
    #[derive(Default)]
    struct Tracked(Option<IUnknown>);
    unsafe impl Send for Tracked {}
    unsafe impl Sync for Tracked {}

    #[derive(Default)]
    struct TrackerState {
        values: HashMap<usize, Tracked>,
        next: usize,
    }

    /// An `ITrackerOwner` that behaves like the XAML one: handles keep strong
    /// references, `TryGetSafeTrackerValue` hands them back while the handle lives.
    #[implement(ITrackerOwner)]
    struct MockOwner {
        state: Arc<Mutex<TrackerState>>,
    }

    impl ITrackerOwner_Impl for MockOwner_Impl {
        fn CreateTrackerHandle(&self) -> Result<TrackerHandle> {
            let mut state = self.state.lock().unwrap();
            state.next += 1;
            let id = state.next;
            state.values.insert(id, Tracked::default());
            Ok(id as TrackerHandle)
        }

        fn DeleteTrackerHandle(&self, handle: TrackerHandle) -> Result<()> {
            self.state
                .lock()
                .unwrap()
                .values
                .remove(&(handle as usize))
                .map(|_| ())
                .ok_or_else(Error::empty)
        }

        fn SetTrackerValue(&self, handle: TrackerHandle, value: Option<&IUnknown>) -> Result<()> {
            let mut state = self.state.lock().unwrap();
            let slot = state
                .values
                .get_mut(&(handle as usize))
                .ok_or_else(Error::empty)?;
            slot.0 = value.cloned();
            Ok(())
        }

        fn TryGetSafeTrackerValue(&self, handle: TrackerHandle) -> Option<IUnknown> {
            self.state
                .lock()
                .unwrap()
                .values
                .get(&(handle as usize))
                .and_then(|value| value.0.clone())
        }
    }

    fn mock_owner() -> (Arc<Mutex<TrackerState>>, IUnknown) {
        let state = Arc::new(Mutex::new(TrackerState::default()));
        let owner = MockOwner {
            state: state.clone(),
        };
        (state, owner.into())
    }

    /// Any COM object works as the tracked value; reuse the mock owner type.
    fn mock_object() -> IUnknown {
        let state = Arc::new(Mutex::new(TrackerState::default()));
        let owner = MockOwner { state };
        owner.into()
    }

    fn tracked_count(state: &Arc<Mutex<TrackerState>>) -> usize {
        state.lock().unwrap().values.len()
    }

    #[test]
    fn fallback_mode_keeps_strong_references() {
        let manager = TrackerHandleManager::new();
        assert!(manager.should_fallback());
        let holder = TrackerRef::<IUnknown>::new(&manager);
        let value = mock_object();
        let raw = Interface::as_raw(&value);
        holder.set(Some(value));
        assert_eq!(Interface::as_raw(&holder.get().unwrap()), raw);
        assert_eq!(
            Interface::as_raw(&holder.safe_get().unwrap()),
            raw,
            "safe_get falls back to the strong value without a tracker"
        );
    }

    #[test]
    fn tracked_mode_survives_caller_release_and_dies_with_the_handle() {
        let manager = TrackerHandleManager::new();
        let (owner_state, owner) = mock_owner();
        manager.attach_unknown(&owner);
        assert!(!manager.should_fallback());

        let holder = TrackerRef::<IUnknown>::new(&manager);
        let value = mock_object();
        let raw = Interface::as_raw(&value);
        holder.set(Some(value));
        // The caller's strong reference is gone; the tracker keeps the object alive.
        assert_eq!(tracked_count(&owner_state), 1);
        assert_eq!(Interface::as_raw(&holder.get().unwrap()), raw);
        assert!(holder.safe_get().is_some());

        holder.set(None);
        assert!(holder.get().is_none());
        assert!(holder.safe_get().is_none());
        assert_eq!(tracked_count(&owner_state), 1, "the handle is kept for reuse");

        drop(holder);
        assert_eq!(
            tracked_count(&owner_state),
            0,
            "Drop deletes the tracker handle"
        );
    }

    #[test]
    fn event_source_tokens_add_remove_invoke() {
        let manager = TrackerHandleManager::new();
        let source = EventSource::<IUnknown>::new(&manager);
        let first = mock_object();
        let second = mock_object();
        let first_raw = Interface::as_raw(&first);
        let second_raw = Interface::as_raw(&second);
        let token_first = source.add(first);
        let token_second = source.add(second);
        assert_ne!(token_first, token_second);

        let mut seen = Vec::new();
        source.invoke(|handler| seen.push(Interface::as_raw(handler)));
        assert_eq!(seen, vec![first_raw, second_raw]);

        source.remove(token_first);
        seen.clear();
        source.invoke(|handler| seen.push(Interface::as_raw(handler)));
        assert_eq!(seen, vec![second_raw]);

        source.remove(token_second);
        assert!(source.is_empty());
    }

    #[test]
    fn event_source_invoke_is_reentrant_safe() {
        let manager = TrackerHandleManager::new();
        let source = Rc::new(EventSource::<IUnknown>::new(&manager));
        let token = source.add(mock_object());
        source.add(mock_object());
        let callback_source = source.clone();
        let mut calls = 0;
        source.invoke(|_| {
            calls += 1;
            // A handler unsubscribing during the raise must not disturb the snapshot.
            callback_source.remove(token);
        });
        assert_eq!(calls, 2);
        assert!(!source.is_empty(), "the second handler is still subscribed");
    }
}
