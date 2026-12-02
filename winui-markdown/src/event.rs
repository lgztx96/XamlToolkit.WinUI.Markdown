use crate::state::State;
use crate::winrt::*;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use windows_core::*;

crate::xaml::declare_control_marker!(
    LINK_CLICKED_EVENT_ARGS_MARKER,
    LINK_CLICKED_EVENT_ARGS_MARKER_Vtbl,
    LINK_CLICKED_EVENT_ARGS_MARKER_Impl,
    "XamlToolkit.WinUI.Markdown.LinkClickedEventArgs",
    0x5b1e7f42_9c88_4a1d_9f3e_6d2a4c8b0e57
);

#[implement(LINK_CLICKED_EVENT_ARGS_MARKER, ILinkClickedEventArgs)]
pub(crate) struct LinkClickedEventArgs {
    uri: Option<Uri>,
    handled: AtomicBool,
}

impl LinkClickedEventArgs {
    pub(crate) fn new(uri: Option<Uri>) -> Self {
        Self {
            uri,
            handled: AtomicBool::new(false),
        }
    }
}

impl LINK_CLICKED_EVENT_ARGS_MARKER_Impl for LinkClickedEventArgs_Impl {}

impl ILinkClickedEventArgs_Impl for LinkClickedEventArgs_Impl {
    fn Uri(&self) -> Option<Uri> {
        self.uri.clone()
    }

    fn Handled(&self) -> Result<bool> {
        Ok(self.handled.load(Ordering::Acquire))
    }

    fn SetHandled(&self, value: bool) -> Result<()> {
        self.handled.store(value, Ordering::Release);
        Ok(())
    }
}

pub(crate) fn raise_link_clicked(state: &Rc<State>, uri: &Uri) -> bool {
    let args: IInspectable = LinkClickedEventArgs::new(Some(uri.clone())).into();

    state.invoke_winrt_handlers(&args);
    args.cast::<ILinkClickedEventArgs>()
        .and_then(|args| args.Handled())
        .unwrap_or(false)
}
