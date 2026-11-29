use std::sync::OnceLock;
use win_etw_macros::trace_logging_provider;

/// ObjectCreated / ObjectDestroyed: `Object` is the class name, `Instance` the object's
/// address (creation and destruction match on it), `ThreadId` the emitting thread.
#[trace_logging_provider(
    name = "XamlToolkit-WinUI-Profiler",
    guid = "099ac36f-e0dd-4795-bc1e-852aa54ef08f"
)]
pub trait ToolkitProfilerTracing {
    #[event(level = "info")]
    fn ObjectCreated(Object: &str, Instance: u64, ThreadId: u32);
    #[event(level = "info")]
    fn ObjectDestroyed(Object: &str, Instance: u64, ThreadId: u32);
}

fn provider() -> &'static ToolkitProfilerTracing {
    static PROVIDER: OnceLock<ToolkitProfilerTracing> = OnceLock::new();
    PROVIDER.get_or_init(ToolkitProfilerTracing::new)
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
}

pub(crate) fn object_created(object: &str, instance: usize) {
    provider().ObjectCreated(None, object, instance as u64, unsafe {
        GetCurrentThreadId()
    });
}

pub(crate) fn object_destroyed(object: &str, instance: usize) {
    provider().ObjectDestroyed(None, object, instance as u64, unsafe {
        GetCurrentThreadId()
    });
}
