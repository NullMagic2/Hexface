//! Resolve named and absolute desktop icons through HexTk. Small vector
//! fallbacks keep the controls legible even without a system icon theme.
use super::*;
use crate::ScaleFactor;
use crate::image::{
    ImageError, ImageGicon, ImageIcon, ImageIconProvider, ImageIconRequest, ImagePixels,
};

pub(super) struct Icons(crate::icon_theme::IconTheme);

pub(super) fn provider(app: &App) -> Rc<Icons> {
    Rc::new(Icons(app.runtime.window_environment().icon_theme()))
}

impl ImageIconProvider for Icons {
    fn load(
        &self,
        r: &ImageIconRequest,
    ) -> std::result::Result<Option<Arc<ImagePixels>>, ImageError> {
        self.load_for_scale(r, ScaleFactor::default())
    }
    fn load_for_scale(
        &self,
        r: &ImageIconRequest,
        scale: ScaleFactor,
    ) -> std::result::Result<Option<Arc<ImagePixels>>, ImageError> {
        let name = match &r.icon {
            ImageIcon::Name(name) => name.as_ref(),
            _ => "application-x-executable",
        };
        let file;
        let query = if name.starts_with('/') {
            file = ImageIconRequest {
                icon: ImageIcon::Gicon(Arc::new(ImageGicon::File(name.into()))),
                ..r.clone()
            };
            &file
        } else {
            r
        };
        if let Ok(Some(pixels)) = self.0.load_for_scale(query, scale) {
            // Keep alpha and normalize source metadata once. Final output
            // conversion and calibration belong to the compositor.
            if let Ok(working) = crate::hex_desktop::assets::working(pixels) {
                return Ok(Some(working));
            }
        }
        let side = crate::hex_desktop::assets::physical_edge(r.width.min(r.height), scale)
            .map_err(|_| crate::ToolkitError::new(crate::ErrorDomain::Render, crate::ErrorKind::InvalidArgument, "image: invalid source"))?
            .clamp(1, 1024);
        let drawing = match name {
            "go-up" => r##"<path fill="#244f74" d="M2 12 L10 4 L18 12 L16 14 L10 8 L4 14 Z"/>"##,
            "go-down" => r##"<path fill="#244f74" d="M2 8 L10 16 L18 8 L16 6 L10 12 L4 6 Z"/>"##,
            "edit-find" => {
                r##"<circle cx="8" cy="8" r="6" fill="#236995"/><circle cx="8" cy="8" r="3.8" fill="#ddf2fa"/><path fill="#236995" d="M11 13 L13 11 L19 17 L17 19 Z"/>"##
            }
            "folder" => {
                r##"<path fill="#d18726" d="M1 4 H8 L10 6 H19 V17 H1 Z"/><rect x="1" y="8" width="18" height="9" fill="#f6c65b"/>"##
            }
            "user-bookmarks" => r##"<path fill="#ab4667" d="M4 2 H16 V18 L10 14 L4 18 Z"/>"##,
            "document-open-recent" | "system-run" => {
                r##"<rect x="1" y="3" width="18" height="14" rx="2" fill="#273f53"/><path fill="#88ddc7" d="M3 6 L8 10 L3 14 V12 L5 10 L3 8 Z M9 12 H15 V14 H9 Z"/>"##
            }
            "applications-other" => {
                r##"<path fill="#087c85" d="M2 2 H9 V9 H2 Z M11 2 H18 V9 H11 Z M2 11 H9 V18 H2 Z M11 11 H18 V18 H11 Z"/>"##
            }
            _ => {
                r##"<rect x="1" y="2" width="18" height="16" rx="2" fill="#3576ad"/><rect x="3" y="7" width="14" height="9" fill="#e1effa"/><rect x="4" y="4" width="3" height="1" fill="#fff"/><rect x="5" y="9" width="9" height="2" fill="#5795c1"/><rect x="5" y="12" width="6" height="2" fill="#5795c1"/>"##
            }
        };
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20" viewBox="0 0 20 20">{drawing}</svg>"#
        );
        let doc = crate::svg::SvgDocument::parse(svg.as_bytes())
            .map_err(|_| crate::ToolkitError::new(crate::ErrorDomain::Render, crate::ErrorKind::InvalidArgument, "image: invalid source"))?;
        doc.render(side, side, None)
            .map(|image| Some(Arc::new(image)))
            .map_err(|_| crate::ToolkitError::new(crate::ErrorDomain::Render, crate::ErrorKind::InvalidArgument, "image: invalid source"))
    }
}
