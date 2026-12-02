use super::*;
use crate::local::Local;
use std::cell::RefCell;

crate::xaml::declare_control_marker!(
    MD_TABLE_MARKER,
    MD_TABLE_MARKER_Vtbl,
    MD_TABLE_MARKER_Impl,
    "XamlToolkit.WinUI.Markdown.MdTableUIElement",
    0xb7f1c3d9_4e2a_4f18_9c6d_3a5e8b1d7f20
);

/// The layout results Measure hands to Arrange; UI-thread state, like the panel itself.
#[derive(Default)]
struct TableLayout {
    column_widths: RefCell<Vec<f64>>,
    row_heights: RefCell<Vec<f64>>,
}

/// The table's outer object: a `Panel`-derived class whose Measure/Arrange position the
/// border strips and cells.
#[implement(MD_TABLE_MARKER, IFrameworkElementOverrides, Compose = true)]
pub(crate) struct TableElementPanel {
    column_count: i32,
    row_count: i32,
    border_thickness: f64,
    layout: Local<TableLayout>,
}

impl TableElementPanel {
    fn new(column_count: i32, row_count: i32, border_thickness: f64) -> Self {
        Self {
            column_count,
            row_count,
            border_thickness,
            layout: Local::new(TableLayout::default()),
        }
    }
}

impl TableElementPanel {
    fn content_children(&self, panel: &Panel) -> Result<Vec<FrameworkElement>> {
        let children = panel_children(panel)?;
        let size = children.Size()?;
        let mut result = Vec::new();
        for index in (self.column_count + self.row_count) as u32..size {
            let child = children.GetAt(index)?;
            if let Ok(element) = child.cast::<FrameworkElement>() {
                result.push(element);
            }
        }
        Ok(result)
    }
}

impl MD_TABLE_MARKER_Impl for TableElementPanel_Impl {}

fn panel_children(panel: &Panel) -> Result<UIElementCollection> {
    let panel: IPanel = panel.cast()?;
    panel.Children()
}

fn column_of(element: &FrameworkElement) -> i32 {
    grid_get_column(element).unwrap_or(0)
}

fn row_of(element: &FrameworkElement) -> i32 {
    grid_get_row(element).unwrap_or(0)
}

impl IFrameworkElementOverrides_Impl for TableElementPanel_Impl {
    fn MeasureOverride(&self, available_size: &Size) -> Result<Size> {
        self.layout.try_with(|layout| {
            // This runs on the object XAML sees (the composed panel); the children are read
            // through its `IPanel`.
            let panel: Panel = windows_core::IUnknownImpl::to_object(self).cast()?;

            // Measure the width of each column, with no horizontal width restrictions.
            let mut natural_column_widths = vec![0.0f64; self.column_count as usize];
            for child in self.content_children(&panel)? {
                let column_index = column_of(&child).max(0) as usize;
                if column_index >= natural_column_widths.len() {
                    continue;
                }
                let ui = child.cast::<IUIElement>()?;
                ui.Measure(Size {
                    width: f32::INFINITY,
                    height: f32::INFINITY,
                })?;
                let desired = ui.DesiredSize()?;
                // Header cells render bold, but this RichTextBlock configuration reports the
                // regular advance from `DesiredSize`; reserve the weight's extra advance so
                // the last glyph does not wrap. The proportional slack also tracks larger
                // fonts.
                let header_slack = if row_of(&child) == 0 {
                    desired.width as f64 * 0.12
                } else {
                    0.0
                };
                natural_column_widths[column_index] = natural_column_widths[column_index]
                    .max(desired.width.ceil() as f64 + header_slack);
            }

            let mut remaining_content_width = available_size.width as f64
                - (self.column_count + 1) as f64 * self.border_thickness;
            let mut column_widths = vec![0.0f64; self.column_count as usize];
            let mut assigned = vec![false; self.column_count as usize];
            let mut remaining_column_count = self.column_count;
            while remaining_column_count > 0 {
                let fair_width = (remaining_content_width / remaining_column_count as f64).max(0.0);
                let mut recalculation_needed = false;
                for index in 0..self.column_count as usize {
                    if !assigned[index] && natural_column_widths[index] < fair_width {
                        column_widths[index] = natural_column_widths[index];
                        assigned[index] = true;
                        remaining_column_count -= 1;
                        remaining_content_width -= column_widths[index];
                        recalculation_needed = true;
                    }
                }
                if !recalculation_needed {
                    for (index, width) in column_widths.iter_mut().enumerate() {
                        if !assigned[index] {
                            *width = fair_width;
                        }
                    }
                    break;
                }
            }

            // Now measure row heights.
            let mut row_heights = vec![0.0f64; self.row_count as usize];
            for child in self.content_children(&panel)? {
                let column_index = column_of(&child).max(0) as usize;
                let row_index = row_of(&child).max(0) as usize;
                if column_index >= column_widths.len() || row_index >= row_heights.len() {
                    continue;
                }
                let ui = child.cast::<IUIElement>()?;
                ui.Measure(Size {
                    width: column_widths[column_index] as f32,
                    height: f32::INFINITY,
                })?;
                row_heights[row_index] =
                    row_heights[row_index].max(ui.DesiredSize()?.height as f64);
            }

            let width = column_widths.iter().sum::<f64>()
                + self.border_thickness * (self.column_count + 1) as f64;
            let height = row_heights.iter().sum::<f64>()
                + self.border_thickness * (self.row_count + 1) as f64;
            *layout.column_widths.borrow_mut() = column_widths;
            *layout.row_heights.borrow_mut() = row_heights;
            Ok(Size {
                width: width as f32,
                height: height as f32,
            })
        })?
    }

    fn ArrangeOverride(&self, final_size: &Size) -> Result<Size> {
        let (column_widths, row_heights) = self.layout.try_with(|layout| {
            if layout.column_widths.borrow().is_empty() || layout.row_heights.borrow().is_empty() {
                return Err(Error::new(
                    E_FAIL,
                    "the table has to be measured before it is arranged",
                ));
            }
            Ok((
                layout.column_widths.borrow().clone(),
                layout.row_heights.borrow().clone(),
            ))
        })??;
        let panel: Panel = windows_core::IUnknownImpl::to_object(self).cast()?;
        let children = panel.cast::<IPanel>()?.Children()?;

        // The content (the cells), each at its row and column.
        for child in self.content_children(&panel)? {
            let column_index = column_of(&child).max(0) as usize;
            let row_index = row_of(&child).max(0) as usize;
            if column_index >= column_widths.len() || row_index >= row_heights.len() {
                continue;
            }
            let x = column_widths[..column_index]
                .iter()
                .fold(self.border_thickness, |x, width| {
                    x + self.border_thickness + width
                });
            let y = row_heights[..row_index]
                .iter()
                .fold(self.border_thickness, |y, height| {
                    y + self.border_thickness + height
                });
            child.cast::<IUIElement>()?.Arrange(Rect {
                x: x as f32,
                y: y as f32,
                width: column_widths[column_index] as f32,
                height: row_heights[row_index] as f32,
            })?;
        }

        if let Ok(heading) = children.GetAt(0)
            && let Ok(element) = heading.cast::<FrameworkElement>()
        {
            let height = row_heights.first().copied().unwrap_or(0.0) + self.border_thickness * 2.0;
            element.cast::<IUIElement>()?.Arrange(Rect {
                x: 0.0,
                y: 0.0,
                width: final_size.width,
                height: height as f32,
            })?;
        }
        if let Ok(border) = children.GetAt(1)
            && let Ok(element) = border.cast::<FrameworkElement>()
        {
            element.cast::<IUIElement>()?.Arrange(Rect {
                x: 0.0,
                y: 0.0,
                width: final_size.width,
                height: final_size.height,
            })?;
        }
        // Vertical edges: children 2..=column_count.
        {
            let mut column_index = 0usize;
            let mut x = 0.0f64;
            for index in 2..(self.column_count + 1) as u32 {
                let Ok(line) = children
                    .GetAt(index)
                    .and_then(|line| line.cast::<Rectangle>())
                else {
                    continue;
                };
                if column_index >= column_widths.len() {
                    break;
                }
                x += self.border_thickness + column_widths[column_index];
                line.cast::<IUIElement>()?.Arrange(Rect {
                    x: x as f32,
                    y: 0.0,
                    width: self.border_thickness as f32,
                    height: final_size.height,
                })?;
                column_index += 1;
            }
        }
        // Horizontal edges: children column_count+1 .. column_count+row_count.
        {
            let mut row_index = 0usize;
            let mut y = 0.0f64;
            for index in (self.column_count + 1) as u32..(self.column_count + self.row_count) as u32
            {
                let Ok(line) = children
                    .GetAt(index)
                    .and_then(|line| line.cast::<Rectangle>())
                else {
                    continue;
                };
                if row_index >= row_heights.len() {
                    break;
                }
                y += self.border_thickness + row_heights[row_index];
                line.cast::<IUIElement>()?.Arrange(Rect {
                    x: 0.0,
                    y: y as f32,
                    width: final_size.width,
                    height: self.border_thickness as f32,
                })?;
                row_index += 1;
            }
        }

        Ok(*final_size)
    }

    fn OnApplyTemplate(&self) -> Result<()> {
        Ok(())
    }

    fn GoToElementStateCore(&self, _state_name: &HSTRING, _use_transitions: bool) -> Result<bool> {
        Ok(false)
    }
}

/// Composes a `Panel` (the `MdTableUIElement` base) and returns the **controlling
/// unknown** for XAML (see `crate::xaml::compose_control`: XAML must get the object whose
/// overrides are ours). `IPanelFactory::CreateInstance` does the aggregation; the plain
/// grids the cells are made of use the generated `Grid::new()`.
pub(crate) fn compose_panel<T: Compose>(implementation: T) -> Result<IInspectable> {
    // SAFETY: `slot` points into the outer object's allocation, which `outer` keeps alive.
    let (outer, slot) = unsafe { Compose::compose(implementation) };
    let factory: IPanelFactory = windows_core::imp::load_factory::<Panel, IPanelFactory>()?;
    unsafe {
        let mut inner = core::mem::zeroed();
        (Interface::vtable(&factory).CreateInstance)(
            Interface::as_raw(&factory),
            core::mem::transmute_copy(&outer),
            slot as *mut Option<IInspectable> as *mut *mut core::ffi::c_void,
            &mut inner,
        )
        .ok()?;
        // `CreateInstance` returns an owning reference to the inner object; dropping it
        // here balances that reference (as the generated `Control::compose` does).
        let _inner: IInspectable = windows_core::imp::from_abi(inner)?;
    }
    Ok(outer)
}

const TABLE_OBJECT: &str = "XamlToolkit.WinUI.Markdown.MdTableUIElement";

pub(crate) struct TableElement {
    panel: Panel,
}

impl Drop for TableElement {
    fn drop(&mut self) {
        crate::etw::object_destroyed(
            TABLE_OBJECT,
            windows_core::Interface::as_raw(&self.panel) as usize,
        );
    }
}

impl TableElement {
    pub fn new(column_count: i32, row_count: i32, state: &Rc<State>) -> Result<Self> {
        let border_thickness = state.table_border_thickness();
        let corner_radius = state.table_corner_radius();
        let border_brush = state.table_border_brush();
        let heading_brush = state.table_heading_background();
        let margin = state.table_margin();

        let outer = compose_panel(TableElementPanel::new(
            column_count,
            row_count,
            border_thickness,
        ))?;
        let panel: Panel = outer.cast()?;
        panel.cast::<IFrameworkElement>()?.SetMargin(margin)?;

        let children = panel_children(&panel)?;
        {
            // The heading background (the top row).
            let heading = Border::new()?;
            heading.SetBackground(heading_brush.as_ref())?;
            heading.SetCornerRadius(CornerRadius {
                top_left: corner_radius.top_left,
                top_right: corner_radius.top_right,
                bottom_right: 0.0,
                bottom_left: 0.0,
            })?;
            children.Append(&heading)?;
        }
        {
            // The outer border.
            let border = Border::new()?;
            border.SetBorderThickness(Thickness {
                left: border_thickness,
                top: border_thickness,
                right: border_thickness,
                bottom: border_thickness,
            })?;
            border.SetCornerRadius(corner_radius)?;
            border.SetBorderBrush(border_brush.as_ref())?;
            children.Append(&border)?;
        }
        for _ in 1..column_count {
            let line = Rectangle::new()?;
            line.cast::<IShape>()?.SetFill(border_brush.as_ref())?;
            children.Append(&line)?;
        }
        for _ in 1..row_count {
            let line = Rectangle::new()?;
            line.cast::<IShape>()?.SetFill(border_brush.as_ref())?;
            children.Append(&line)?;
        }

        crate::etw::object_created(
            TABLE_OBJECT,
            windows_core::Interface::as_raw(&panel) as usize,
        );
        Ok(Self { panel })
    }

    pub fn panel(&self) -> &Panel {
        &self.panel
    }
}
