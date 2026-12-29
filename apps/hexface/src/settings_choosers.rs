//! Bind installed HexTk choosers to the editors' drafts. Only the host's
//! Apply / Import action persists a choice.
use crate::application::ApplicationRuntime;
use crate::{
    ColorButton, Entry, FontButton, GdkRgba, MainContext, ResponseId, Window,
    file_chooser::{FileChooserAction, FileChooserButton, FileChooserNative},
    file_filter::{FileFilter, FilterMimeDatabase},
};
use std::{
    path::{Path, PathBuf},
    rc::Rc,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(crate) fn font(
    runtime: &ApplicationRuntime,
    entry: &Entry,
    name: &str,
    title: &str,
) -> Result<FontButton> {
    let button = FontButton::new(crate::system_fonts::default_font_map())?;
    button.widget().set_name(Some(name))?;
    button
        .button()
        .widget()
        .get_accessible()?
        .set_name(Some(title));
    button.set_title(Some(title))?;
    button.set_use_font(true)?;
    button.size_label().widget().set_margin_start(6);
    // HexTk creates this dialog lazily in an independent window environment.
    // The first click must also attach the session display to that environment.
    let services = runtime.window_environment().native_services();
    let owner = button.downgrade();
    button.button().connect_clicked(move |_| {
        let Some(owner) = owner.upgrade() else { return };
        let prepare = || -> Result<()> {
            let window = owner.open_dialog()?.window();
            if window.environment().native_services().is_none() {
                window.widget().hide()?;
                window.environment().set_native_services(services.clone());
                window.set_default_size(620, 520);
                window.set_destroy_with_parent(true);
                window.widget().show()?;
            }
            Ok(())
        };
        if let Err(error) = prepare() {
            eprintln!("Unable to open font chooser: {error}");
        }
    })?;
    let default = button.font_name();
    // Invalid or unavailable families must survive opening and cancelling.
    let sync = button.downgrade();
    let update = move |text: &str| {
        if let Some(button) = sync.upgrade() {
            let text = text.trim();
            let text = if text.is_empty() { &default } else { text };
            if button.font_name() != text {
                let _ = button.set_font_name(text);
            }
        }
    };
    update(&entry.get_text()?);
    entry
        .editable()
        .connect_text_changed(move |draft| update(&draft.text));
    let target = entry.downgrade();
    button.connect_font_set(move |selected| {
        if let Some(entry) = target.upgrade() {
            let _ = entry.set_text(&selected.font_name());
        }
    });
    Ok(button)
}

fn swatch(text: &str, alpha: bool) -> Option<GdkRgba> {
    if alpha {
        let [r, g, b, a] = serde_json::from_str::<[f64; 4]>(text).ok()?;
        [r, g, b, a]
            .iter()
            .all(|n| (0.0..=1.0).contains(n))
            .then_some(GdkRgba::new(r, g, b, a))
    } else {
        let hex = text.trim().strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let value = u32::from_str_radix(hex, 16).ok()?;
        let component = |shift: u32| f64::from((value >> shift) & 255) / 255.0;
        Some(GdkRgba::new(component(16), component(8), component(0), 1.0))
    }
}

pub(crate) fn color(entry: &Entry, name: &str, title: &str, alpha: bool) -> Result<ColorButton> {
    let button = ColorButton::new()?;
    button.widget().set_name(Some(name))?;
    button.widget().get_accessible()?.set_name(Some(title));
    button.set_title(Some(title))?;
    button.set_use_alpha(alpha)?;
    let sync = button.clone();
    let update = move |text: &str| {
        if let Some(rgba) = swatch(text, alpha) {
            let _ = sync.set_rgba(rgba);
        }
    };
    update(&entry.get_text()?);
    entry
        .editable()
        .connect_text_changed(move |draft| update(&draft.text));
    let target = entry.downgrade();
    button.connect_color_set(move |rgba| {
        let Some(entry) = target
            .upgrade()
            .filter(|e| e.widget().is_sensitive() && e.widget().is_visible())
        else {
            return;
        };
        let text = if alpha {
            format!(
                "[{}, {}, {}, {}]",
                rgba.red, rgba.green, rgba.blue, rgba.alpha
            )
        } else {
            let byte = |n: f64| (n * 255.0).round() as u8;
            format!(
                "#{:02X}{:02X}{:02X}",
                byte(rgba.red),
                byte(rgba.green),
                byte(rgba.blue)
            )
        };
        let _ = entry.set_text(&text);
    });
    Ok(button)
}

pub(crate) fn directory(entry: &Entry) -> Result<PathBuf> {
    let path = PathBuf::from(entry.get_text()?);
    if !path.is_absolute() || !path.is_dir() {
        return Err("Choose an existing directory using an absolute path.".into());
    }
    std::fs::read_dir(&path)?;
    Ok(path)
}

fn filter(label: &str, patterns: &[&str]) -> FileFilter {
    let f = FileFilter::new();
    f.set_name(Some(label));
    for pattern in patterns {
        f.add_pattern(pattern);
    }
    f
}

pub(crate) fn path_button(
    runtime: &ApplicationRuntime,
    entry: &Entry,
    name: &str,
    title: &str,
    action: FileChooserAction,
) -> Result<FileChooserButton> {
    let button = FileChooserButton::new(
        Some(title),
        action,
        runtime.context(),
        FilterMimeDatabase::new(),
    )?;
    button.widget().set_name(Some(name))?;
    button.widget().get_accessible()?.set_name(Some(title));
    // The adjacent entry already shows the complete path. Keep a single
    // browse action even when the host calls show_all on the settings page.
    button.folder_combo().widget().set_no_show_all(true)?;
    button.folder_combo().widget().hide()?;
    button
        .button()
        .set_label(if action == FileChooserAction::Open {
            "Choose image…"
        } else {
            "Choose folder…"
        })?;
    button.button().widget().show()?;
    let dialog = button.dialog();
    dialog
        .window()
        .environment()
        .set_native_services(runtime.window_environment().native_services());
    dialog.window().set_destroy_with_parent(true);
    let chooser = dialog.chooser();
    chooser.set_create_folders(false)?;
    chooser.set_local_only(true)?;
    if action == FileChooserAction::Open {
        let png = filter("PNG images", &["*.png", "*.PNG"]);
        chooser.add_filter(&png)?;
        chooser.set_filter(Some(&png))?;
    }
    seed(&button, &entry.get_text()?);
    let target = entry.downgrade();
    button.connect_file_set(move |event| {
        if let (Some(entry), Some(file)) = (target.upgrade(), &event.file)
            && entry.widget().is_sensitive()
            && entry.widget().is_visible()
            && let Some(path) = file.path().to_str()
        {
            let _ = entry.set_text(path);
        }
    });
    Ok(button)
}

pub(crate) fn seed(button: &FileChooserButton, value: &str) {
    let path = Path::new(value);
    let initial = if button.dialog().chooser().get_action() == FileChooserAction::SelectFolder {
        Some(path)
    } else {
        path.parent()
    };
    let _ = button
        .dialog()
        .chooser()
        .set_current_folder(&starting_folder(initial));
}

pub(crate) fn starting_folder(preferred: Option<&Path>) -> PathBuf {
    preferred
        .map(Path::to_owned)
        .filter(|p| p.is_absolute() && p.is_dir())
        .or_else(|| std::env::home_dir().filter(|p| p.is_absolute() && p.is_dir()))
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub(crate) fn profile(
    context: MainContext,
    window: &Window,
    entry: &Entry,
) -> Result<Rc<FileChooserNative>> {
    let dialog = Rc::new(FileChooserNative::new(
        Some("Select ICC profile"),
        Some(window),
        FileChooserAction::Open,
        Some("Select"),
        Some("Cancel"),
        context,
        FilterMimeDatabase::new(),
    )?);
    let files = dialog.chooser();
    files.set_local_only(true)?;
    files.set_create_folders(false)?;
    let icc = filter("Color profiles", &["*.icc", "*.icm", "*.ICC", "*.ICM"]);
    files.add_filter(&icc)?;
    files.set_filter(Some(&icc))?;
    dialog.native_dialog().set_modal(true)?;
    let source = Rc::downgrade(&dialog);
    let target = entry.downgrade();
    dialog
        .native_dialog()
        .connect_response(move |(_, response)| {
            if *response == ResponseId::ACCEPT
                && let (Some(dialog), Some(entry)) = (source.upgrade(), target.upgrade())
                && entry.widget().is_sensitive()
                && let Ok(Some(path)) = dialog.get_filename()
                && let Some(path) = path.to_str()
            {
                let _ = entry.set_text(path);
            }
        });
    Ok(dialog)
}

pub(crate) fn panel_style(
    current: crate::panel_customization::BackgroundStyle,
) -> Result<crate::ComboBoxText> {
    use crate::panel_customization::BackgroundStyle;
    let control = crate::ComboBoxText::new()?;
    control.widget().set_name(Some("panel-background-style"))?;
    control
        .widget()
        .get_accessible()?
        .set_name(Some("Panel background style"));
    for (value, label) in [
        (BackgroundStyle::Theme, "Theme"),
        (BackgroundStyle::Color, "Color"),
        (BackgroundStyle::Image, "Image"),
    ] {
        control.append(Some(value.key()), label)?;
    }
    if !control.set_active_id(Some(current.key()))? {
        return Err("Unknown panel style".into());
    }
    Ok(control)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn draft(text: &str) -> Result<Entry> {
        let entry = Entry::new(text)?;
        entry.widget().show()?;
        Ok(entry)
    }

    #[test]
    fn font_accept_cancel_and_reset_are_independent() -> Result<()> {
        let runtime = ApplicationRuntime::default();
        let first = draft("")?;
        let second = draft("Missing Family 15")?;
        let a = font(&runtime, &first, "interface", "Interface")?;
        let b = font(&runtime, &second, "mono", "Monospace")?;
        let default = a.font_name();
        let dialog = a.open_dialog()?;
        dialog.set_font("Sans Bold 16")?;
        dialog.dialog().response(ResponseId::OK)?;
        assert_eq!(first.get_text()?, a.font_name());
        assert!(first.get_text()?.ends_with("16"));
        let other = b.open_dialog()?;
        other.set_font("Sans 10")?;
        other.dialog().response(ResponseId::CANCEL)?;
        assert_eq!(second.get_text()?, "Missing Family 15");
        first.set_text("")?;
        assert_eq!(a.font_name(), default);
        Ok(())
    }

    #[test]
    fn swatches_preserve_alpha_locks_and_panel_style() -> Result<()> {
        use crate::panel_customization::BackgroundStyle;
        let style = panel_style(BackgroundStyle::Image)?;
        assert_eq!(
            style.get_active_id().as_deref(),
            Some(BackgroundStyle::Image.key())
        );
        assert!(style.set_active_id(Some(BackgroundStyle::Color.key()))?);
        let panel = draft("#0077CC")?;
        let rgb = color(&panel, "panel", "RGB", false)?;
        rgb.widget().show()?;
        let edit = rgb.open_editor()?;
        edit.set_rgba(GdkRgba::new(1.0, 0.5, 0.0, 1.0))?;
        edit.dialog().response(ResponseId::CANCEL)?;
        assert_eq!(panel.get_text()?, "#0077CC");
        let accept = |btn: &ColorButton, rgba: GdkRgba| -> Result<()> {
            let edit = btn.open_editor()?;
            edit.set_rgba(rgba)?;
            edit.dialog().response(ResponseId::OK)?;
            Ok(())
        };
        accept(&rgb, GdkRgba::new(1.0, 0.5, 0.0, 1.0))?;
        assert_eq!(panel.get_text()?, "#FF8000");
        panel.set_text("#00FF00")?;
        assert_eq!(rgb.get_rgba().green, 1.0);
        let text = draft("[0.1, 0.3, 0.5, 0.7]")?;
        let rgba = color(&text, "desktop", "RGBA", true)?;
        rgba.widget().show()?;
        assert_eq!(rgba.get_rgba().alpha, 0.7);
        let chosen = GdkRgba::new(0.125, 0.25, 0.5, 0.875);
        accept(&rgba, chosen)?;
        let saved = text.get_text()?;
        assert_eq!(swatch(&saved, true), Some(chosen));
        text.widget().set_sensitive(false)?;
        accept(&rgba, GdkRgba::new(0.0, 0.0, 0.0, 1.0))?;
        assert_eq!(text.get_text()?, saved);
        assert!(swatch("[1,2,3,4]", true).is_none());
        assert!(swatch("#nothex", false).is_none());
        Ok(())
    }

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(name: &str) -> Result<Self> {
            let dir =
                std::env::temp_dir().join(format!("hexface {name} seleção {}", std::process::id()));
            std::fs::create_dir(&dir)?;
            Ok(Self(dir))
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn wait(runtime: &ApplicationRuntime, ready: impl Fn() -> bool) -> Result<()> {
        let start = Instant::now();
        while !ready() {
            if start.elapsed() > Duration::from_secs(5) {
                return Err("chooser timed out".into());
            }
            runtime.context().iteration()?;
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    #[test]
    fn folder_selection_is_local_and_cancel_preserves_draft() -> Result<()> {
        let runtime = ApplicationRuntime::default();
        let root = Scratch::new("folder")?;
        let child = root.0.join("Imagens de verão");
        std::fs::create_dir(&child)?;
        let entry = draft(root.0.to_str().unwrap())?;
        let picker = path_button(
            &runtime,
            &entry,
            "folder",
            "Folder",
            FileChooserAction::SelectFolder,
        )?;
        let dialog = picker.dialog();
        let files = dialog.chooser();
        wait(&runtime, || {
            files.get_current_folder().as_ref() == Some(&root.0)
        })?;
        picker.open()?;
        files.set_current_folder(&child)?;
        wait(&runtime, || {
            files.get_current_folder().as_ref() == Some(&child)
        })?;
        dialog.dialog().response(ResponseId::CANCEL)?;
        assert_eq!(directory(&entry)?, root.0);
        picker.open()?;
        dialog.dialog().response(ResponseId::ACCEPT)?;
        assert_eq!(directory(&entry)?, child);
        let regular = root.0.join("file");
        std::fs::write(&regular, b"")?;
        entry.set_text(regular.to_str().unwrap())?;
        assert!(directory(&entry).is_err());
        entry.set_text("relative")?;
        assert!(directory(&entry).is_err());
        Ok(())
    }

    #[test]
    fn png_and_icc_selections_only_stage_local_paths() -> Result<()> {
        let runtime = ApplicationRuntime::default();
        let root = Scratch::new("files")?;
        let png = root.0.join("panel image.PNG");
        let icc = root.0.join("profile.ICM");
        for file in [&png, &icc] {
            std::fs::write(file, b"invalid data")?;
        }
        let image = draft(root.0.join("missing.png").to_str().unwrap())?;
        let picker = path_button(&runtime, &image, "image", "PNG", FileChooserAction::Open)?;
        let dialog = picker.dialog();
        let files = dialog.chooser();
        assert_eq!(
            files.get_filter().unwrap().get_name().as_deref(),
            Some("PNG images")
        );
        wait(&runtime, || {
            files.get_current_folder().as_ref() == Some(&root.0)
        })?;
        picker.open()?;
        files.set_filename(&png)?;
        wait(&runtime, || {
            files.get_filename().ok().flatten().as_ref() == Some(&png)
        })?;
        dialog.dialog().response(ResponseId::ACCEPT)?;
        assert_eq!(PathBuf::from(image.get_text()?), png);
        let entry = draft("old")?;
        let parent = Window::new();
        let native = profile(runtime.context(), &parent, &entry)?;
        assert_eq!(
            native.chooser().get_filter().unwrap().get_name().as_deref(),
            Some("Color profiles")
        );
        native.show()?;
        native
            .fallback_dialog()
            .dialog()
            .response(ResponseId::CANCEL)?;
        assert_eq!(entry.get_text()?, "old");
        native.show()?;
        native.chooser().set_filename(&icc)?;
        wait(&runtime, || {
            native.chooser().get_filename().ok().flatten().as_ref() == Some(&icc)
        })?;
        native
            .fallback_dialog()
            .dialog()
            .response(ResponseId::ACCEPT)?;
        assert_eq!(PathBuf::from(entry.get_text()?), icc);
        assert_eq!(PathBuf::from(image.get_text()?), png);
        Ok(())
    }
}
