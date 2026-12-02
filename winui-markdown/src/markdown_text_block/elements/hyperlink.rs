use super::*;
use crate::bindings::Windows::System::Launcher;
use crate::extension;
use crate::local::handler as local_handler;

fn on_link_clicked(state: &Rc<State>, uri: &Uri, element: &impl Interface) -> bool {
    if crate::event::raise_link_clicked(state, uri) {
        if let Ok(hyperlink) = element.cast::<IHyperlink>() {
            let _ = hyperlink.SetNavigateUri(None::<&crate::winrt::Uri>);
        }
        if let Ok(button) = element.cast::<IHyperlinkButton>() {
            let _ = button.SetNavigateUri(None::<&crate::winrt::Uri>);
        }
        true
    } else {
        false
    }
}

pub(crate) struct Hyperlink {
    pub(crate) hyperlink: crate::winrt::Hyperlink,
    inline: Inline,
}

impl Hyperlink {
    pub fn new(url: &str, base_url: &str, state: &Rc<State>) -> Result<Self> {
        let hyperlink = crate::winrt::Hyperlink::new()?;
        let inline = hyperlink.cast::<Inline>()?;
        hyperlink.SetNavigateUri(&extension::get_uri(url, base_url)?)?;
        set_foreground(&hyperlink, state.link_foreground().as_ref())?;

        let weak = state.control_marker()?;
        let click = hyperlink.Click(local_handler(
            move |sender: Ref<crate::winrt::Hyperlink>,
                  _args: Ref<crate::winrt::HyperlinkClickEventArgs>| {
                let Some(hyperlink) = sender.as_ref() else {
                    return;
                };
                let Some(marker) = weak.upgrade() else {
                    return;
                };
                let state = crate::properties::state_of(&marker);
                let Ok(uri) = hyperlink.NavigateUri() else {
                    return;
                };
                on_link_clicked(&state, &uri, hyperlink);
            },
        ))?;

        let _ = click.into_token();
        Ok(Self { hyperlink, inline })
    }
}

impl Element for Hyperlink {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::Inline(self.inline.clone())
    }

    fn add_child(&mut self, child: Node, _state: &Rc<State>) {
        if let Some(inline) = child.text_element().as_inline() {
            self.hyperlink
                .cast::<ISpan>()
                .and_then(|span| span.Inlines())
                .and_then(|inlines| inlines.Append(&inline))
                .ok();
        }
    }
}

/// A clickable inline image. XAML forbids `InlineUIContainer` inside a `Hyperlink`, and a
/// `HyperlinkButton` cannot host one either, so the image stays a plain inline image and
/// its tap raises the same `LinkClicked` event (falling back to the system launcher).
pub(crate) struct ImageLink {
    inline: Inline,
}

impl ImageLink {
    fn new(child: &Node, url: &str, base_url: &str, state: &Rc<State>) -> Result<Self> {
        let Node::Image(image) = child else {
            return Err(Error::empty());
        };
        let inline = child.text_element().as_inline().ok_or_else(Error::empty)?;
        let uri = extension::get_uri(url, base_url)?;
        let weak = state.control_marker()?;
        let tapped_uri = uri.clone();
        let tap = image.handle().cast::<IUIElement>()?.Tapped(local_handler(
            move |_, args: Ref<TappedRoutedEventArgs>| {
                let Some(marker) = weak.upgrade() else {
                    return;
                };
                let state = crate::properties::state_of(&marker);
                if let Some(args) = args.as_ref() {
                    let _ = args.SetHandled(true);
                }
                if !crate::event::raise_link_clicked(&state, &tapped_uri) {
                    let _ = Launcher::LaunchUriAsync(&tapped_uri);
                }
            },
        ))?;
        let _ = tap.into_token();
        Ok(Self { inline })
    }
}

impl Element for ImageLink {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::Inline(self.inline.clone())
    }

    fn add_child(&mut self, _child: Node, _state: &Rc<State>) {}
}

enum HyperlinkKind {
    Hyperlink(Hyperlink),
    Image(ImageLink),
}

pub(crate) struct HyperlinkNode {
    inner: Option<HyperlinkKind>,
    url: String,
    base_url: String,
}

impl HyperlinkNode {
    pub fn new(url: &str, base_url: &str) -> Result<Self> {
        extension::get_uri(url, base_url)?;
        Ok(Self {
            inner: None,
            url: url.to_string(),
            base_url: base_url.to_string(),
        })
    }
}

impl Element for HyperlinkNode {
    fn text_element(&self) -> TextElementKind {
        match &self.inner {
            Some(HyperlinkKind::Hyperlink(node)) => node.text_element(),
            Some(HyperlinkKind::Image(node)) => node.text_element(),
            None => TextElementKind::None,
        }
    }

    fn add_child(&mut self, child: Node, state: &Rc<State>) {
        let _ = (|| -> Result<()> {
            if self.inner.is_none() {
                self.inner = Some(if matches!(child, Node::Image(_)) {
                    HyperlinkKind::Image(ImageLink::new(&child, &self.url, &self.base_url, state)?)
                } else {
                    HyperlinkKind::Hyperlink(Hyperlink::new(&self.url, &self.base_url, state)?)
                });
            }
            match &mut self.inner {
                Some(HyperlinkKind::Hyperlink(node)) => node.add_child(child, state),
                Some(HyperlinkKind::Image(node)) => node.add_child(child, state),
                None => {}
            }
            Ok(())
        })();
    }
}

pub(crate) struct Autolink {
    hyperlink: Hyperlink,
}

impl Autolink {
    pub fn new(url: &str, base_url: &str, state: &Rc<State>) -> Result<Self> {
        Ok(Self {
            hyperlink: Hyperlink::new(url, base_url, state)?,
        })
    }
}

impl Element for Autolink {
    fn text_element(&self) -> TextElementKind {
        self.hyperlink.text_element()
    }

    fn add_child(&mut self, child: Node, _state: &Rc<State>) {
        if let Node::InlineText(text) = &child {
            let run = text.run();
            self.hyperlink
                .hyperlink
                .cast::<ISpan>()
                .and_then(|span| span.Inlines())
                .and_then(|inlines| inlines.Append(&inline_from(&run)?))
                .ok();
        }
    }
}

fn inline_from(element: &impl Interface) -> Result<Inline> {
    element.cast()
}
