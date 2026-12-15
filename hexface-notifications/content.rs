//! Select the visible content before constructing titles, labels or accessible objects.
use hexface_core::ui::accessibility::WidgetAccessibility as _;
use super::*;
use hex_toolkit::text_markup::{TextMarkup, TextMarkupOptions};
use hex_toolkit::widget::WidgetState;
use hex_toolkit::xfconf::{XfconfChannel, XfconfValue as V};

#[derive(Default, Clone, Debug, PartialEq)]
pub(super) enum Fields {
    #[default]
    Full,
    Summary,
    Application,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Appearance {
    pub override_redirect: bool,
    pub layout: placement::Layout,
    pub fields: Fields,
    pub gauge_text: bool,
    pub width: i32,
    pub opacity: f64,
    pub theme: String,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            override_redirect: false,
            layout: Default::default(),
            fields: Fields::Full,
            gauge_text: false,
            width: BUBBLE_WIDTH,
            opacity: 0.9,
            theme: "Default".into(),
        }
    }
}
impl Appearance {
    pub fn read(c: &XfconfChannel) -> Self {
        let mut a = Self::default();
        a.override_redirect = matches!(
            c.cached("/compat/use-override-redirect-windows"),
            Some(V::Bool(true))
        );
        a.layout = placement::Layout::read(c);
        a.fields = match c.cached("/notification-display-fields") {
            Some(V::String(v)) if v == "icon-summary" => Fields::Summary,
            Some(V::String(v)) if v == "icon-appname" => Fields::Application,
            Some(V::U32(1) | V::I32(1)) => Fields::Summary,
            Some(V::U32(2) | V::I32(2)) => Fields::Application,
            _ => Fields::Full,
        };
        a.gauge_text = matches!(c.cached("/show-text-with-gauge"), Some(V::Bool(true)));
        if matches!(c.cached("/min-width-enabled"), Some(V::Bool(true))) {
            a.width = match c.cached("/min-width") {
                Some(V::U32(n)) => (*n).clamp(120, 1600) as i32,
                Some(V::I32(n)) => (*n).clamp(120, 1600),
                _ => 150,
            };
        }
        if let Some(V::Double(v)) = c
            .cached("/initial-opacity")
            .filter(|v| matches!(v,V::Double(n) if n.is_finite()))
        {
            a.opacity = v.clamp(0.1, 1.);
        }
        if let Some(V::String(v)) = c.cached("/theme") {
            a.theme = v.clone();
        }
        a
    }

    pub(super) fn action_label(&self, index: usize, key: &str, caption: &str) -> String {
        if self.fields == Fields::Application || caption.is_empty() {
            if key == "default" {
                "Open".into()
            } else {
                format!("Action {}", index + 1)
            }
        } else {
            caption.chars().take(80).collect()
        }
    }

    pub fn visible<'a>(&self, n: &'a Notice, has_icon: bool) -> (&'a str, &'a str) {
        if (n.hints.icon_only && has_icon) || (n.hints.value.is_some() && !self.gauge_text) {
            return ("", "");
        }
        let name = if n.app.is_empty() {
            "Application"
        } else {
            n.app.as_str()
        };
        let summary = if n.summary.is_empty() {
            name
        } else {
            &n.summary
        };
        match self.fields {
            Fields::Full => (summary, &n.body),
            Fields::Summary => (summary, ""),
            Fields::Application => (name, ""),
        }
    }
}

fn safe_uri(uri: &str) -> bool {
    if uri.len() > 2048
        || uri.chars().any(|c| {
            c.is_control() || c.is_whitespace() || matches!(c, '\\' | '\'' | '"' | '<' | '>')
        })
    {
        return false;
    }
    let Some((scheme, rest)) = uri.split_once(':') else {
        return false;
    };
    match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" => rest.strip_prefix("//").is_some_and(|r| {
            let host = r.split(['/', '?', '#']).next().unwrap_or_default();
            !host.is_empty() && !host.contains('@')
        }),
        "mailto" => {
            !rest.is_empty()
                && !rest.to_ascii_lowercase().contains("%0a")
                && !rest.to_ascii_lowercase().contains("%0d")
        }
        _ => false,
    }
}

// Parse quoted attributes without handing untrusted attributes to a CSS or URI engine.
fn attribute<'a>(mut attrs: &'a str, wanted: &str) -> Option<&'a str> {
    while let Some((key, tail)) = attrs.trim_start().split_once('=') {
        let tail = tail.trim_start();
        let quote = tail.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
        let (value, rest) = tail[1..].split_once(quote)?;
        if key.trim() == wanted {
            return Some(value);
        }
        attrs = rest;
    }
    None
}

fn escaped(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
fn decoded(raw: &str) -> String {
    let text = raw.replace('<', "&lt;").replace('>', "&gt;");
    TextMarkup::parse(&text)
        .map(|p| p.into_text())
        .unwrap_or_else(|_| raw.into())
}

// Only emit a small, balanced subset. Keep the readable text in parallel
// so broken nesting cannot leave a partial link or expose raw markup.
pub(super) fn sanitize(mut body: &str) -> (String, String) {
    let mut markup = String::new();
    let mut plain = String::new();
    let mut stack = Vec::new();
    let mut valid = true;
    let mut count = 0;
    while !body.is_empty() {
        let start = body.find('<').unwrap_or(body.len());
        let text = decoded(&body[..start]);
        markup.push_str(&escaped(&text));
        plain.push_str(&text);
        body = &body[start..];
        if body.is_empty() {
            break;
        }
        let Some((tag, rest)) = body[1..].split_once('>') else {
            plain.push_str(body);
            valid = false;
            break;
        };
        body = rest;
        count += 1;
        if count > 256 {
            plain.push_str(body);
            valid = false;
            break;
        }
        let close = tag.starts_with('/');
        let tag = tag.trim_start_matches('/').trim_end_matches('/').trim();
        let (key, attrs) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
        match key {
            "b" | "i" | "u" | "a" if close => {
                valid &= stack.pop() == Some(key);
                markup.push_str(&format!("</{key}>"));
            }
            "b" | "i" | "u" | "a" => {
                if key == "a" {
                    let href = decoded(attribute(attrs, "href").unwrap_or_default());
                    valid &= safe_uri(&href) && !stack.contains(&"a");
                    markup.push_str(&format!("<a href=\"{}\">", escaped(&href)));
                } else {
                    markup.push_str(&format!("<{key}>"));
                }
                stack.push(key);
                valid &= stack.len() <= 16;
            }
            "img" if !close => {
                let alt = decoded(attribute(attrs, "alt").unwrap_or_default());
                markup.push_str(&escaped(&alt));
                plain.push_str(&alt);
            }
            "br" => {
                markup.push('\n');
                plain.push('\n');
            }
            _ if !key.starts_with(char::is_alphabetic) || tag.starts_with(char::is_whitespace) => {
                plain.push('<');
                plain.push_str(tag);
                plain.push('>');
                valid = false;
            }
            _ => (),
        }
    }
    if !valid || !stack.is_empty() {
        markup = escaped(&plain);
    }
    (plain, markup)
}

fn open_link(app: &std::rc::Weak<App>, uri: &str) -> bool {
    let Some(app) = app.upgrade().filter(|_| safe_uri(uri)) else {
        return true;
    };
    let env = hex_toolkit::uri_launcher::UriLaunchEnvironment {
        display: Some(app.display.get_name().into()),
        parent: None,
    };
    let _ = hex_toolkit::uri_launcher::launch_default_for_uri(uri, &app.directories, &env);
    true
}

// Give links a native, keyboard-addressable control even when the label's
// inline hit testing is unavailable on the current display backend.
pub fn links(app: &Rc<App>, body: &str) -> (Vec<hex_toolkit::Button>, bool) {
    if !body.contains("<a ") {
        return (Vec::new(), false);
    }
    let (plain, markup) = sanitize(body);
    let Ok(parsed) = TextMarkup::parse_with_options(
        &markup,
        TextMarkupOptions {
            allow_links: true,
            ..Default::default()
        },
    ) else {
        return (Vec::new(), false);
    };
    let mut links = Vec::new();
    let mut standalone = false;
    for l in parsed.links().iter().take(8) {
        if !safe_uri(&l.uri) {
            continue;
        }
        let title = plain
            .get(l.bytes.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&l.uri);
        let caption = title.chars().take(72).collect::<String>();
        {
            let button=hex_toolkit::Button::new(caption);
            let uri=l.uri.clone();
            let weak = Rc::downgrade(app);
            if button.connect_clicked(move |_|{open_link(&weak,&uri);}).is_err(){continue;}
            standalone = l.bytes.start == 0 && l.bytes.end == plain.len();
            links.push(button);
        }
    }
    (links, standalone)
}

pub fn text_label(app: &Rc<App>, text: &str, rich: bool) -> Result<Label> {
    let (plain, markup) = if rich {
        sanitize(text)
    } else {
        (text.into(), String::new())
    };
    // Bound shaping before passing unusually long text to the renderer.
    // Keep the complete privacy-filtered string for accessibility.
    let limit = if rich { 300 } else { 100 };
    let clipped = plain.chars().count() > limit;
    let shown = if clipped {
        format!("{}…", plain.chars().take(limit).collect::<String>())
    } else {
        plain.clone()
    };
    let label = Label::new(&shown);
    if rich
        && !clipped
        && markup.contains('<')
        && TextMarkup::parse_with_options(
            &markup,
            TextMarkupOptions {
                allow_links: true,
                ..Default::default()
            },
        )
        .is_ok()
    {
        let weak = Rc::downgrade(app);
        label.connect_activate_link(move |uri| open_link(&weak, uri));
        if label.set_markup(markup).is_err() {
            label.set_text(&plain)?;
        }
    }
    label.widget().desktop_accessible()?.set_name(Some(&plain));
    label.set_xalign(0.)?;
    label.set_line_wrap(true)?;
    label.set_ellipsize(hex_toolkit::TextEllipsizeMode::End)?;
    label.set_lines(if rich { 6 } else { 1 })?;
    label.set_line_wrap_mode(hex_toolkit::LabelWrapMode::WordCharacter)?;
    label.widget().set_name(Some(if rich {
        "notification-body"
    } else {
        "notification-summary"
    }))?;
    Ok(label)
}

pub fn action(app: &App, key: &str, caption: &str, icons: bool) -> Result<Button> {
    let name = if !caption.is_empty() {
        caption
    } else if key == "default" {
        "Open"
    } else {
        key
    };
    let theme = app.runtime.window_environment().icon_theme();
    let icon = if icons {
        Some(key)
    } else if caption.is_empty() {
        Some("emblem-default-symbolic")
    } else {
        None
    };
    let button = if let Some(icon) = icon.filter(|s| !s.contains('/') && theme.has_icon(s)) {
        let b = Button::new("");
        let image = Image::new_from_icon_name(
            Some(icon),
            hex_toolkit::icon_set::IconSize::BUTTON,
            Rc::new(theme),
        )?;
        b.set_image(Some(&image))?;
        b.set_always_show_image(true)?;
        b.widget().set_tooltip_text(Some(name))?;
        b
    } else {
        Button::new(name)
    };
    button.widget().desktop_accessible()?.set_name(Some(name));
    Ok(button)
}

pub fn apply(widget: &WidgetState, provider: &hex_toolkit::css::CssProvider) -> Result<()> {
    widget
        .get_style_context()?
        .add_css_provider(provider, STYLE_PRIORITY + 1);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn markup_and_alternatives() {
        let (plain, markup) = sanitize(
            "<b>重 &amp; <i>x</i></b><img src='ignored' alt=' photo'/><a href=\"https://example.org/\">GO</a>",
        );
        let parsed = TextMarkup::parse_with_options(
            &markup,
            TextMarkupOptions {
                allow_links: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(plain, "重 & x photoGO");
        assert_eq!(parsed.text(), plain);
        assert!(!parsed.runs().is_empty());
        assert_eq!(parsed.links().len(), 1);
        for input in [
            "<b>error</i>",
            "<a href='file:///tmp/no'>error</a>",
            "<span size='huge'>error</span>",
        ] {
            assert_eq!(sanitize(input), ("error".into(), "error".into()));
        }
        for bad in [
            "javascript:go",
            "https://",
            "https://fake@host",
            "http://a\nb",
            "data:test",
        ] {
            assert!(!safe_uri(bad));
        }
    }
}

// The installed SDK's progress widget has no filled trough with all themes.
// Paint both tracks in logical coordinates, including a visible empty state.
pub(super) fn gauge(value: i32) -> Result<OwnedWidget> {
    use hex_toolkit::{
        color::{ProfiledColor, RgbProfile},
        drawing_area::{DrawingArea, DrawingAreaDrawControl, DrawingAreaWindowPolicy},
        vector_render::VectorClipRect,
    };
    let percent = value.clamp(0, 100);
    let bar = DrawingArea::new();
    bar.set_window_policy(DrawingAreaWindowPolicy::ParentWindow)?;
    bar.widget().set_size_request(100, 20)?;
    bar.widget()
        .desktop_accessible()?
        .set_name(Some(&format!("{percent}%")));
    let track = ProfiledColor::new([0.70, 0.75, 0.82], 1., RgbProfile::Srgb)?;
    let fill = ProfiledColor::new([0.02, 0.37, 0.77], 1., RgbProfile::Srgb)?;
    bar.connect_draw(move |ctx, canvas| {
        let width = f64::from(ctx.local_bounds.width());
        let height = f64::from(ctx.local_bounds.height());
        if width > 0. && height > 0. {
            canvas.fill_rectangle(VectorClipRect::new(0., 0., width, height)?, track)?;
            if percent > 0 {
                canvas.fill_rectangle(
                    VectorClipRect::new(0., 0., width * f64::from(percent) / 100., height)?,
                    fill,
                )?;
            }
        }
        Ok(DrawingAreaDrawControl::Handled)
    });
    Ok(OwnedWidget::new(bar))
}
