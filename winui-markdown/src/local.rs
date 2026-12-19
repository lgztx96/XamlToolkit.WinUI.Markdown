//! UI-thread state and callbacks kept out of the COM object.
//!
//! A COM object may be released from any thread. The values it exposes are XAML/DirectWrite
//! state that must live and die on the UI thread, so the object holds only a [`Local`] handle:
//! an id into the owning thread's registry, the owner id, and the dispatcher. The handle is
//! `Send + Sync` without unsafe code; dropping it from another thread queues the removal of
//! the registered value back to the UI thread.
//!
//! [`task`] and [`handler`] use the same registry for delegate callbacks. windows-core 0.101
//! requires delegate closures to be `Send + Sync`, while XAML event callbacks routinely
//! capture `Rc`/`RefCell`; the registry keeps the closure on the UI thread and only the id
//! crosses threads.

use crate::winrt::{DispatcherQueue, DispatcherQueueHandler, DispatcherQueuePriority};
use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::thread::{self, ThreadId};
use windows_core::{Error, HRESULT, InRef, Interface, Result, RuntimeType, Weak};

thread_local! {
    static VALUES: RefCell<HashMap<u64, Rc<dyn Any>>> = RefCell::new(HashMap::new());
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

const RPC_E_WRONG_THREAD: HRESULT = HRESULT(0x8001010Eu32 as i32);
const RO_E_CLOSED: HRESULT = HRESULT(0x80000013u32 as i32);

fn register<T: 'static>(value: T) -> u64 {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    VALUES.with(|values| {
        assert!(values.borrow_mut().insert(id, Rc::new(value)).is_none());
    });
    id
}

fn remove(id: u64) {
    // Teardown can destroy the registry before XAML releases the last control; it is
    // too late to run destructors then anyway.
    let value = VALUES
        .try_with(|values| values.borrow_mut().remove(&id))
        .unwrap_or(None);
    drop(value);
}

fn with_value<T: 'static>(id: u64, owner: ThreadId, callback: impl FnOnce(&T)) {
    assert_eq!(
        thread::current().id(),
        owner,
        "UI state accessed off its owning thread"
    );
    let value = VALUES
        .try_with(|values| values.borrow().get(&id).cloned())
        .unwrap_or(None);
    if let Some(value) = value {
        callback(value.downcast_ref::<T>().unwrap());
    }
}

fn try_with_value<T: 'static, R>(
    id: u64,
    owner: ThreadId,
    callback: impl FnOnce(&T) -> R,
) -> Result<R> {
    if thread::current().id() != owner {
        return Err(Error::from_hresult(RPC_E_WRONG_THREAD));
    }
    let value = VALUES
        .try_with(|values| values.borrow().get(&id).cloned())
        .unwrap_or(None);
    let value = value.ok_or_else(|| Error::from_hresult(RO_E_CLOSED))?;
    Ok(callback(value.downcast_ref::<T>().unwrap()))
}

struct Registration {
    id: u64,
    owner: ThreadId,
    dispatcher: DispatcherQueue,
    handles: AtomicUsize,
}

/// A handle to a value registered on its creating thread.
///
/// The handle itself is `Send + Sync`; it does not expose the value on any other thread.
/// The owner-side registry is cleaned up when the last handle is dropped, when the UI
/// thread clears it, or when the thread exits.
pub(crate) struct Local<T: 'static> {
    registration: Arc<Registration>,
    marker: PhantomData<fn() -> T>,
}

impl<T: 'static> Clone for Local<T> {
    fn clone(&self) -> Self {
        self.registration.handles.fetch_add(1, Ordering::Relaxed);
        Self {
            registration: Arc::clone(&self.registration),
            marker: PhantomData,
        }
    }
}

impl<T: 'static> Local<T> {
    pub(crate) fn new(value: T) -> Self {
        let dispatcher = DispatcherQueue::GetForCurrentThread()
            .expect("UI state must be created on a thread with a DispatcherQueue");
        Self {
            registration: Arc::new(Registration {
                id: register(value),
                owner: thread::current().id(),
                dispatcher,
                handles: AtomicUsize::new(1),
            }),
            marker: PhantomData,
        }
    }

    pub(crate) fn id(&self) -> u64 {
        self.registration.id
    }

    /// Runs `callback` with the registered value. Missing state (the handle outlived the
    /// registry during shutdown) is ignored; a different thread panics.
    pub(crate) fn with(&self, callback: impl FnOnce(&T)) {
        with_value(self.registration.id, self.registration.owner, callback);
    }

    pub(crate) fn try_with<R>(&self, callback: impl FnOnce(&T) -> R) -> Result<R> {
        try_with_value(self.registration.id, self.registration.owner, callback)
    }

    pub(crate) fn get(&self) -> T
    where
        T: Clone,
    {
        self.try_with(T::clone)
            .unwrap_or_else(|error| panic!("UI state is no longer available: {error}"))
    }
}

impl<T: 'static> Drop for Local<T> {
    fn drop(&mut self) {
        if self.registration.handles.fetch_sub(1, Ordering::AcqRel) != 1 {
            return;
        }
        if thread::current().id() == self.registration.owner {
            remove(self.registration.id);
            return;
        }
        let id = self.registration.id;
        let handler = DispatcherQueueHandler::new(move || remove(id));
        // A rejected cleanup is covered by the owning thread's registry teardown. Dropping
        // the value here would run XAML/DirectWrite destructors on the wrong thread.
        _ = self
            .registration
            .dispatcher
            .TryEnqueueWithPriority(DispatcherQueuePriority::Normal, &handler);
    }
}

/// A weak reference to a UI object that can be captured by a worker.
///
/// The `Weak` itself stays in the owning thread's registry; only the [`Local`] handle
/// crosses threads. [`upgrade`](Self::upgrade) must run on the owning thread.
pub(crate) struct UiWeak<T: Interface + 'static> {
    local: Local<Weak<T>>,
}

impl<T: Interface + 'static> Clone for UiWeak<T> {
    fn clone(&self) -> Self {
        Self {
            local: self.local.clone(),
        }
    }
}

impl<T: Interface + 'static> UiWeak<T> {
    pub(crate) fn new(weak: Weak<T>) -> Self {
        Self {
            local: Local::new(weak),
        }
    }

    pub(crate) fn upgrade(&self) -> Option<T> {
        self.local.get().upgrade()
    }
}

/// Wraps a zero-argument UI-thread callback for a delegate that requires `Send + Sync`.
pub(crate) fn task(callback: impl Fn() + 'static) -> impl Fn() + Send + Sync {
    let callback = Local::new(callback);
    move || callback.with(|callback| callback())
}

/// Wraps a two-argument UI-thread callback for a delegate that requires `Send + Sync`.
pub(crate) fn handler<A, B, F>(callback: F) -> impl Fn(InRef<'_, A>, InRef<'_, B>) + Send + Sync
where
    A: RuntimeType + 'static,
    B: RuntimeType + 'static,
    F: Fn(InRef<'_, A>, InRef<'_, B>) + 'static,
{
    let callback = Local::new(callback);
    move |sender, args| callback.with(|callback| callback(sender, args))
}

#[cfg(test)]
pub(crate) fn clear() {
    let values = VALUES.with(|values| std::mem::take(&mut *values.borrow_mut()));
    drop(values);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn local_handle_is_send_sync() {
        assert_send_sync::<Local<Rc<Cell<i32>>>>();
        assert_send_sync::<UiWeak<crate::winrt::DispatcherQueue>>();
    }

    #[test]
    fn owner_thread_access_and_removal() {
        let owner = thread::current().id();
        let id = register(Rc::new(Cell::new(7)));
        with_value::<Rc<Cell<i32>>>(id, owner, |value| assert_eq!(value.get(), 7));
        thread::spawn(move || {
            let error = try_with_value::<Rc<Cell<i32>>, _>(id, owner, |_| ()).unwrap_err();
            assert_eq!(error.code(), RPC_E_WRONG_THREAD);
        })
        .join()
        .unwrap();
        remove(id);
        let error = try_with_value::<Rc<Cell<i32>>, _>(id, owner, |_| ()).unwrap_err();
        assert_eq!(error.code(), RO_E_CLOSED);
    }

    #[test]
    fn removal_during_callback_keeps_the_value_alive() {
        let owner = thread::current().id();
        let id = register(Rc::new(Cell::new(1)));
        with_value::<Rc<Cell<i32>>>(id, owner, |value| {
            remove(id);
            value.set(2);
            with_value::<Rc<Cell<i32>>>(id, owner, |_| panic!("state was removed"));
        });
        clear();
    }

    #[test]
    fn shutdown_cancels_callbacks() {
        let owner = thread::current().id();
        let id = register(Rc::new(Cell::new(1)));
        clear();
        with_value::<Rc<Cell<i32>>>(id, owner, |_| panic!("callback after shutdown"));
        remove(id);
    }
}
