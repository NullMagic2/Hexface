//! Render desktop decoration layers with HexTk vector scenes and native images.
//! Retain the resulting image between paints and invalidate it on allocation changes.
use hextk::{
    BoxOrientation, Image, OwnedWidget, PixelRect, RgbProfile, WidgetBox, WidgetObject,
    color::ProfiledColor,
    geometry::PixelDimensions,
    renderer::Renderer,
    surface::RgbaPixel,
    vector_path::{
        FlattenOptions, FlattenedPath, PathBuilder, PathCommand, PathFillRule, PathPoint,
    },
    vector_render::*,
    widget::{WidgetError, WidgetState},
};
use std::{
    cell::Cell,
    rc::{Rc, Weak},
    sync::Arc,
};
type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
pub enum DrawingAreaWindowPolicy {
    ParentWindow,
}
pub enum DrawingAreaDrawControl {
    Handled,
}
pub struct Context {
    pub local_bounds: PixelRect,
}
pub struct Canvas(Vec<VectorClippedPaintFill>);
impl Canvas {
    pub fn append_paints(&mut self, v: Vec<VectorClippedPaintFill>) -> Result {
        self.0.try_reserve(v.len())?;
        self.0.extend(v);
        Ok(())
    }
    pub fn fill_path(
        &mut self,
        path: Arc<FlattenedPath>,
        color: ProfiledColor,
        rule: PathFillRule,
    ) -> Result {
        self.append_paints(vec![
            VectorPaintFill {
                path,
                paint: VectorPaint::Solid(color),
                rule,
            }
            .unclipped(),
        ])
    }
    pub fn fill_rectangle(&mut self, rect: VectorClipRect, color: ProfiledColor) -> Result {
        let [l, t, r, b] = rect.bounds();
        if rect.is_empty() {
            return Ok(());
        }
        let mut path = PathBuilder::new();
        for c in [
            PathCommand::Move(PathPoint::new(l, t)?),
            PathCommand::Line(PathPoint::new(r, t)?),
            PathCommand::Line(PathPoint::new(r, b)?),
            PathCommand::Line(PathPoint::new(l, b)?),
            PathCommand::Close,
        ] {
            path.push(c)?;
        }
        self.fill_path(
            Arc::new(path.snapshot().flatten(FlattenOptions::default())?),
            color,
            PathFillRule::NonZero,
        )
    }
}
struct Layer {
    root: WidgetBox,
    image: Image,
    last: Cell<Option<(i32, i32)>>,
}
pub struct WeakArea(Weak<Layer>);
impl WeakArea {
    pub fn upgrade(&self) -> Option<DrawingArea> {
        self.0.upgrade().map(DrawingArea)
    }
}
#[derive(Clone)]
pub struct DrawingArea(Rc<Layer>);
impl WidgetObject for DrawingArea {
    fn widget_state(&self) -> WidgetState {
        self.widget()
    }
    fn show_all_children(&self) -> std::result::Result<Vec<OwnedWidget>, WidgetError> {
        self.0.root.show_all_children()
    }
}
impl DrawingArea {
    pub fn new() -> Self {
        Self(Rc::new(Layer {
            root: WidgetBox::new(BoxOrientation::Vertical, 0),
            image: Image::new(),
            last: Cell::new(None),
        }))
    }
    pub fn widget(&self) -> WidgetState {
        self.0.root.widget()
    }
    pub fn downgrade(&self) -> WeakArea {
        WeakArea(Rc::downgrade(&self.0))
    }
    pub fn set_window_policy(&self, _: DrawingAreaWindowPolicy) -> Result {
        self.0
            .root
            .pack_start(OwnedWidget::new(self.0.image.clone()), true, true, 0)?;
        Ok(())
    }
    pub fn queue_draw(&self) {
        self.0.last.set(None);
        let _ = self.widget().queue_draw();
    }
    pub fn connect_draw(
        &self,
        draw: impl Fn(&Context, &mut Canvas) -> Result<DrawingAreaDrawControl> + 'static,
    ) {
        let weak = self.downgrade();
        let _ = self.widget().connect_draw(move |event| {
            let Some(layer) = weak.upgrade() else {
                return false;
            };
            let b = event.widget.allocation();
            let size = (b.width, b.height);
            if b.width <= 0 || b.height <= 0 || layer.0.last.replace(Some(size)) == Some(size) {
                return false;
            }
            let paint = || -> Result {
                let dimensions = PixelDimensions::new(b.width as u32, b.height as u32)?;
                let mut canvas = Canvas(vec![]);
                draw(
                    &Context {
                        local_bounds: PixelRect::new(0, 0, b.width as u32, b.height as u32)?,
                    },
                    &mut canvas,
                )?;
                if canvas.0.is_empty() {
                    layer.0.image.set_from_pixels(None)?;
                    return Ok(());
                }
                let scene = VectorScene::prepare_clipped_paints(
                    dimensions,
                    RgbaPixel::TRANSPARENT,
                    RgbProfile::Srgb,
                    VectorCoverage::FourSamples,
                    &canvas.0,
                )?;
                let frame = Renderer::software().render_vector(&scene)?;
                layer
                    .0
                    .image
                    .set_from_surface(frame.into_surface(), RgbProfile::Srgb)?;
                Ok(())
            };
            if let Err(e) = paint() {
                eprintln!("Desktop layer: {e}");
            }
            false
        });
    }
}
