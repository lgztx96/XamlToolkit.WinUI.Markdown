use super::*;
use crate::image_loader::{ImageRequest, load};
use std::rc::Rc;

pub(crate) struct Image {
    inline: Inline,
    image: crate::winrt::Image,
}

impl Image {
    pub fn new(source: &str, base_url: &str, state: &Rc<State>) -> Result<Self> {
        let container = InlineUIContainer::new()?;
        let inline = container.cast::<Inline>()?;
        let image = crate::winrt::Image::new()?;

        let uri = crate::extension::get_image_uri(source, base_url)?;
        let size = crate::extension::get_markdown_image_size(source);
        let request = ImageRequest::new(&uri, size, state);
        let loaded_revoker = on_loaded(&image, move |sender| {
            let Ok(image) = sender.cast::<crate::winrt::Image>() else {
                return;
            };
            if !request.begin() {
                return;
            }
            load(&image, &request);
        })?;
        // This node is dropped once its inline is appended, so the revoker cannot live in
        // it. `into_token` keeps the registration while dropping the revoker's reference
        // to the image: the handler then lives on the element and dies with it.
        let _ = loaded_revoker.into_token();

        container.SetChild(&image)?;
        Ok(Self { inline, image })
    }

    pub fn handle(&self) -> crate::winrt::Image {
        self.image.clone()
    }
}

impl Element for Image {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::Inline(self.inline.clone())
    }
}
