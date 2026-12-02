//! UI-thread dispatch for callers that may be on another thread.
//!
//! UI Automation is the one COM surface in this component that can be entered from a
//! worker. Automation methods marshal their state access here and receive pure data back;
//! COM interfaces never cross the dispatcher.

use crate::winrt::{DispatcherQueue, DispatcherQueueHandler};
use std::sync::{Mutex, mpsc};
use std::thread::{self, ThreadId};
use std::time::Duration;
use windows_core::{Error, HRESULT, Result};

const RPC_E_DISCONNECTED: HRESULT = HRESULT(0x80010108u32 as i32);
const INVOKE_TIMEOUT: Duration = Duration::from_secs(5);

/// The thread that owns a control's UI state and its dispatcher.
#[derive(Clone)]
pub(crate) struct UiThread {
    dispatcher: DispatcherQueue,
    owner: ThreadId,
}

impl UiThread {
    pub(crate) fn current() -> Result<Self> {
        Ok(Self {
            dispatcher: DispatcherQueue::GetForCurrentThread()?,
            owner: thread::current().id(),
        })
    }

    pub(crate) fn is_current(&self) -> bool {
        thread::current().id() == self.owner
    }

    /// Runs `callback` on the owning thread and returns its result.
    ///
    /// The callback itself must be `Send`: callers capture weak handles and pure values,
    /// and resolve UI state only inside the callback on the UI thread.
    pub(crate) fn invoke<R: Send + 'static>(
        &self,
        callback: impl FnOnce() -> R + Send + 'static,
    ) -> Result<R> {
        if self.is_current() {
            return Ok(callback());
        }
        let (sender, receiver) = mpsc::channel();
        let sender = Mutex::new(sender);
        let callback = Mutex::new(Some(callback));
        let handler = DispatcherQueueHandler::new(move || {
            let callback = callback
                .lock()
                .ok()
                .and_then(|mut callback| callback.take());
            let Some(callback) = callback else {
                return;
            };
            let value = callback();
            if let Ok(sender) = sender.lock() {
                let _ = sender.send(value);
            }
        });
        if !self.dispatcher.TryEnqueue(&handler)? {
            return Err(Error::from_hresult(RPC_E_DISCONNECTED));
        }
        receiver
            .recv_timeout(INVOKE_TIMEOUT)
            .map_err(|_| Error::from_hresult(RPC_E_DISCONNECTED))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_thread_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<UiThread>();
    }
}
