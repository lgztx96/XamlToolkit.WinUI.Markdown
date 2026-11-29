use super::*;

pub(crate) struct TaskCheckBox {
    inline: Inline,
}

impl TaskCheckBox {
    pub fn new(task_mark: char) -> Result<Self> {
        let grid = Grid::new()?;
        translate_y(&grid, 2.0)?;

        let element = grid.cast::<IFrameworkElement>()?;
        element.SetWidth(16.0)?;
        element.SetHeight(16.0)?;
        element.SetMargin(Thickness {
            left: 2.0,
            top: 0.0,
            right: 2.0,
            bottom: 0.0,
        })?;

        let gray = SolidColorBrush::new()?;
        gray.SetColor(Colors::Gray()?)?;
        grid.SetBorderThickness(Thickness {
            left: 1.0,
            top: 1.0,
            right: 1.0,
            bottom: 1.0,
        })?;
        grid.SetBorderBrush(&gray)?;

        if task_mark == 'x' || task_mark == 'X' {
            let icon = FontIcon::new()?;
            icon.SetFontSize(16.0)?;
            let element = icon.cast::<IFrameworkElement>()?;
            element.SetHorizontalAlignment(HorizontalAlignment::Center)?;
            element.SetVerticalAlignment(VerticalAlignment::Center)?;
            icon.SetGlyph("\u{E73E}")?;
            grid.cast::<IPanel>()?.Children()?.Append(&icon)?;
        }
        grid.SetPadding(Thickness {
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
        })?;
        grid.SetCornerRadius(CornerRadius {
            top_left: 2.0,
            top_right: 2.0,
            bottom_right: 2.0,
            bottom_left: 2.0,
        })?;

        let element = InlineUIContainer::new()?;
        element.SetChild(&grid)?;
        Ok(Self {
            inline: element.cast::<Inline>()?,
        })
    }
}

impl Element for TaskCheckBox {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::Inline(self.inline.clone())
    }
}
