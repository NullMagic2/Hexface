//! Selection dialogs. Only an explicit action submits a job or changes a default.
use super::*;

impl Files {
    pub(super) fn tabs(&self, labels: &[&str]) -> Vec<Control> {
        labels
            .iter()
            .enumerate()
            .map(|(i, text)| {
                let mut b = op(text, Op::Page(i));
                b.active = self.tab == i;
                b.toolbar = true;
                b
            })
            .collect()
    }
    pub(super) fn application_rows(&self, c: &Chooser, rows: &mut Vec<Vec<Control>>) {
        rows.push(vec![
            info(&format!("{} · {} selected", c.mime, c.items.len())),
            op("Command…", Op::Edit(Form::Command)),
        ]);
        rows.push(vec![op(
            if self.remember {
                "✓ Save as default on launch"
            } else {
                "□ Save as default on launch"
            },
            Op::Remember,
        )]);
        for (recommended, heading) in [(true, "Recommended"), (false, "Other applications")] {
            rows.push(vec![info(heading)]);
            let start = rows.len();
            for (i, h) in c
                .handlers
                .iter()
                .enumerate()
                .filter(|(_, h)| h.recommended == recommended)
            {
                let mut b = op(&h.name, Op::Launch(i));
                b.tip = Some(h.id.clone());
                rows.push(vec![
                    b,
                    if h.default {
                        info("Current default")
                    } else {
                        op("Set default", Op::DefaultApp(i))
                    },
                ]);
            }
            if rows.len() == start {
                rows.push(vec![info("No applications in this group")]);
            }
        }
    }
    pub(super) fn properties_rows(
        &self,
        d: &Properties,
        rows: &mut Vec<Vec<Control>>,
        lang: &locale::Locale,
        binary: bool,
    ) {
        rows.push(self.tabs(&["General", "Permissions", "Providers"]));
        let a = self.access;
        match self.tab {
            1 => {
                let owner = |n: Option<u32>| n.map_or("Mixed".into(), |v| v.to_string());
                rows.push(vec![
                    info(&format!("{} {}", lang.tr("Owner"), owner(d.owner))),
                    info(&format!(
                        "{} {}",
                        lang.tr("Group"),
                        owner(a.group.or(d.group))
                    )),
                ]);
                for (i, who) in ["Owner", "Group", "Others"].iter().enumerate() {
                    let mut line = vec![info(who)];
                    for (j, label) in ["Read", "Write", "Execute"].iter().enumerate() {
                        let bit = 1 << (8 - 3 * i - j);
                        let mut permission = op(label, Op::Permission(bit));
                        permission.kind = if d.mixed & !a.mask & bit != 0 {
                            native::Kind::Mixed
                        } else {
                            native::Kind::Toggle
                        };
                        permission.active = ((d.mode & !a.mask) | a.bits) & bit != 0;
                        line.push(permission);
                    }
                    rows.push(line);
                }
                rows.push(vec![
                    op("Edit mode", Op::Edit(Form::Mode)),
                    op("Set group", Op::Edit(Form::Group)),
                    button(
                        "file-Recursive",
                        "Include contents",
                        Cmd::File(Op::Recursive),
                        a.recursive,
                    ),
                ]);
            }
            2 => {
                if d.provider.is_empty() {
                    rows.push(vec![info("No additional properties for this selection")])
                }
                for line in &d.provider {
                    rows.push(vec![info(line)])
                }
            }
            _ => {
                if self.items.len() == 1 {
                    rows.push(vec![info(&display(self.items[0].path.as_os_str()))])
                }
                rows.push(vec![info(&format!(
                    "{} · {} · {} · {} {}",
                    lang.selected(self.items.len()),
                    lang.count(d.count, "item", "items"),
                    lang.size(d.bytes, binary, true),
                    d.skipped,
                    lang.tr("unreadable")
                ))]);
                for line in &d.lines {
                    if lang.pt && line.starts_with("Owner ") {
                        rows.push(vec![info(
                            &line
                                .replace("Owner ", "Proprietário ")
                                .replace("Group ", "Grupo ")
                                .replace("Mode ", "Modo "),
                        )])
                    } else {
                        rows.push(vec![info(line)])
                    }
                }
                for &(name, t) in &d.dates {
                    rows.push(vec![info(&format!("{} {}", lang.tr(name), lang.date(t)))])
                }
            }
        }
        let mut apply = op("Apply changes", Op::Apply);
        if a.group.is_none() && a.mask == 0 {
            apply.cmd = Cmd::None;
            apply.toolbar = true;
        }
        rows.push(vec![apply]);
    }
    pub(in super::super) fn cancel_form(&mut self, form: Form) {
        match form {
            Form::Command => {
                if let Some(c) = self.command.take() {
                    self.show(Sheet::Apps(c))
                }
            }
            Form::Name(_) | Form::Rule => self.show(Sheet::Batch),
            Form::Shortcut(_) => {
                self.show(Sheet::Preferences);
                self.tab = 4;
            }
            _ => (),
        }
    }
}
impl View {
    pub(super) fn rename_editor(&mut self) -> io::Result<()> {
        let target = self
            .files
            .items
            .first()
            .ok_or_else(|| err("Choose an item"))?;
        let path = &target.path;
        let text = path
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(|| err("Invalid file name"))?
            .to_owned();
        let end = if path.symlink_metadata()?.is_dir() {
            text.len()
        } else {
            path.file_stem().map_or(text.len(), OsStr::len)
        };
        self.edit_extra(Form::Rename, text);
        if let Some(ed) = self.editor.as_mut() {
            ed.caret = end;
        }
        Ok(())
    }
    pub(in super::super) fn name_error(&self, form: Form, text: &str) -> Option<String> {
        if form == Form::Command {
            return match hexface_core::shortcuts::command_argv(text) {
                Ok(args) if !args.is_empty() => None,
                _ => Some("Enter a command and optional arguments".into()),
            };
        }
        if !matches!(
            form,
            Form::File | Form::Folder | Form::Template | Form::Rename | Form::Link | Form::Name(_)
        ) {
            return None;
        }
        let original = self.files.items.first().map(|t| &t.path);
        let parent = if form == Form::Rename {
            original
                .and_then(|p| p.parent())
                .unwrap_or(&self.work.pane().path)
        } else {
            &self.work.pane().path
        };
        if text.len() > 255 {
            return Some("Name exceeds 255 bytes".into());
        }
        let dest = match jobs::child(parent, text.as_ref()) {
            Ok(path) => path,
            Err(e) => return Some(e.to_string()),
        };
        if matches!(form, Form::Name(_)) {
            return None;
        }
        if form == Form::Rename && original == Some(&dest) {
            return Some("Enter a different name".into());
        }
        match dest.symlink_metadata() {
            Ok(_) => Some("This name is already in use".into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => Some(e.to_string()),
        }
    }
    pub(in super::super) fn name_dialog(&self, w: u32, h: u32) -> Option<Vec<Control>> {
        let ed = self.editor.as_ref()?;
        let Edit::File(form) = ed.kind else {
            return None;
        };
        if matches!(form, Form::Network(_) | Form::Media(_)) {
            return None;
        }
        let mut out = vec![];
        let width = w.saturating_sub(32).clamp(1, 540);
        let x = w.saturating_sub(width) / 2;
        let y = h.saturating_sub(176) / 2;
        let rh = (h / 4).clamp(1, 42);
        let issue = self.name_error(form, &ed.text);
        let action = match form {
            Form::Rename | Form::Name(_) => "Rename",
            Form::Command => "Open once",
            Form::Folder | Form::File | Form::Template | Form::Link => "Create",
            _ => "Apply",
        };
        let mut title = button("editor-title", form.label(), Cmd::None, false);
        title.toolbar = true;
        row(&mut out, [x, y, width, rh], vec![title]);
        row(
            &mut out,
            [x, y + rh, width, rh],
            vec![button(
                "editor",
                &ed.display(width),
                Cmd::EditPoint,
                !ed.range().is_empty(),
            )],
        );
        let hint = issue.as_deref().unwrap_or(match form {
            Form::Shortcut(_) => "Use F2–F5, F7–F9, F11 or F12",
            Form::Command => "Selected paths are appended as separate arguments.",
            Form::Rename => "Edit the full name, including the extension.",
            _ => "Enter to confirm · Escape to cancel",
        });
        row(
            &mut out,
            [x, y + rh * 2, width, rh],
            vec![button("validation", hint, Cmd::None, false)],
        );
        let mut submit = button(
            "go",
            action,
            if issue.is_some() {
                Cmd::None
            } else {
                Cmd::Accept
            },
            issue.is_none(),
        );
        submit.toolbar = true;
        row(
            &mut out,
            [x, y + rh * 3, width, rh],
            vec![button("cancel", "Cancel", Cmd::Cancel, false), submit],
        );
        Some(out)
    }
}

impl Files {
    pub(in super::super) fn selection_menu(&self, more: bool) -> Vec<Control> {
        let items = &self.items;
        let one = items.len() == 1;
        let dir = one && items[0].path.is_dir();
        if more {
            let mut rows = vec![
                op("Copy into…", Op::Edit(Form::Copy)),
                op("Move into…", Op::Edit(Form::Move)),
            ];
            if one {
                rows.push(op("Create link…", Op::Edit(Form::Link)));
            }
            if one && !dir {
                rows.push(op("Use as template…", Op::Edit(Form::Template)))
            }
            for (i, v) in self.storage.volumes.iter().enumerate() {
                if v.removable && v.filesystem && !v.readonly {
                    rows.push(op(
                        &format!("Send to {}", v.label),
                        Op::Storage(storage::Action::Send(i)),
                    ))
                }
            }
            return rows;
        }
        let mut rows = vec![op("Open    Enter", Op::Open(false))];
        if items.iter().all(|t| t.path.is_file()) {
            rows.push(op("Open with…    Ctrl+Shift+O", Op::Open(true)))
        }
        rows.extend([
            op("Cut    Ctrl+X", Op::Copy(true)),
            op("Copy    Ctrl+C", Op::Copy(false)),
        ]);
        if dir {
            rows.push(op("Paste into folder    Ctrl+Shift+V", Op::Paste(true)))
        }
        rows.push(if one {
            op("Rename…    F2", Op::Edit(Form::Rename))
        } else {
            op("Bulk rename…    F2", Op::Bulk)
        });
        rows.extend([
            op("Move to Trash    Delete", Op::Trash),
            op("Delete permanently…    Shift+Del", Op::Erase),
            button(
                "selection-more",
                "More actions    ›",
                Cmd::Menu(Menu::Selection(true)),
                false,
            ),
            op("Properties    Alt+Enter", Op::Info),
        ]);
        for (i, a) in self.extra.actions.iter().enumerate() {
            rows.push(op(&a.name, Op::Action(i)))
        }
        for (i, n) in self.extra.outputs.iter().enumerate() {
            rows.push(op(
                &format!("Set wallpaper on {n} · workspace 1"),
                Op::Wallpaper(i),
            ))
        }
        rows
    }
}

impl Files {
    pub(super) fn preferences(
        &self,
        rows: &mut Vec<Vec<Control>>,
        settings: &preferences::Settings,
        options: hexface_thunar::view::Options,
        side: u8,
    ) {
        use hexface_thunar::chrome::COMMANDS;
        rows.push(self.tabs(&["Display", "Side pane", "Behavior", "Advanced", "Shortcuts"]));
        let guarded = |key: &str, mut cell: Control| {
            if settings.locked(key) {
                cell.label.push_str(" · Locked");
                cell.cmd = Cmd::None;
                cell.toolbar = true;
            }
            cell
        };
        use preferences::Section::*;
        let reset =
            |name: &str, label: &str, section| button(name, label, Cmd::Reset(section), false);
        let toggle = |name: &str, on: bool| format!("{} {name}", if on { "✓" } else { "□" });
        match self.tab {
            0 => {
                rows.push(vec![guarded(
                    "/compact-toolbar",
                    op(&toggle("Compact toolbar", settings.compact), Op::Compact),
                )]);
                rows.push(vec![guarded(
                    "/previews",
                    op(
                        &toggle("Thumbnail previews", settings.previews),
                        Op::Previews,
                    ),
                )]);
                rows.push(vec![guarded(
                    "/preview-pane",
                    button(
                        "pref-preview",
                        "Image preview pane",
                        Cmd::Preview,
                        options.preview,
                    ),
                )]);
                rows.push(vec![guarded(
                    "/misc-file-size-binary",
                    button(
                        "pref-binary",
                        &toggle("Use binary file sizes", options.binary),
                        Cmd::Binary,
                        false,
                    ),
                )]);
                rows.push(vec![
                    reset("reset-display", "Reset display", Display),
                    reset("reset-toolbar", "Reset toolbar", Toolbar),
                ]);
            }
            1 => {
                for (i, label) in ["Hidden", "Places and devices", "Folder tree"]
                    .iter()
                    .enumerate()
                {
                    let mut cell = op(label, Op::Side(i as u8));
                    cell.active = i as u8 == side;
                    rows.push(vec![guarded("/side-pane", cell)])
                }
                rows.push(vec![reset(
                    "reset-navigation",
                    "Reset navigation",
                    Navigation,
                )]);
            }
            2 => {
                rows.push(vec![guarded(
                    "/click-mode",
                    button("pref-click", options.caption(), Cmd::ClickMode, false),
                )]);
                rows.push(vec![guarded(
                    "/hover-select",
                    button(
                        "pref-hover",
                        &toggle("Select on hover", options.hover),
                        Cmd::Hover,
                        false,
                    ),
                )]);
                for (key, id, label, on, cmd) in [
                    (
                        "/misc-middle-click-in-tab",
                        "pref-middle",
                        "Middle-click opens folders in tabs",
                        options.middle_tab,
                        Cmd::MiddleTab,
                    ),
                    (
                        "/misc-tab-close-middle-click",
                        "pref-close",
                        "Middle-click closes tabs",
                        options.close_middle,
                        Cmd::CloseMiddle,
                    ),
                    (
                        "/misc-switch-to-new-tab",
                        "pref-activate",
                        "Switch to newly opened folders",
                        options.activate_tab,
                        Cmd::ActivateTab,
                    ),
                ] {
                    rows.push(vec![guarded(
                        key,
                        button(id, &toggle(label, on), cmd, false),
                    )]);
                }
                rows.push(vec![reset("reset-behavior", "Reset behavior", Behavior)]);
            }
            3 => {
                rows.push(vec![op(
                    "Removable media and volume actions…",
                    Op::Storage(storage::Action::Defaults),
                )]);
                rows.push(vec![op(
                    "Devices and network locations…",
                    Op::Storage(storage::Action::List),
                )]);
                for item in self
                    .extra
                    .providers
                    .preferences
                    .iter()
                    .chain(&self.extra.providers.issues)
                {
                    rows.push(vec![info(item)])
                }
            }
            _ => {
                if let Some((i, j, _)) = &settings.swap {
                    rows.push(vec![info(&format!(
                        "{} already uses {}. Swap with {}?",
                        COMMANDS[*j], settings.keys.0[*j], COMMANDS[*i]
                    ))]);
                    rows.push(vec![
                        guarded("/shortcuts/bindings", op("Swap shortcuts", Op::Swap(true))),
                        op("Keep current", Op::Swap(false)),
                    ]);
                } else {
                    for (i, name) in COMMANDS.iter().enumerate() {
                        rows.push(vec![
                            info(name),
                            guarded(
                                "/shortcuts/bindings",
                                op(&settings.keys.0[i], Op::Edit(Form::Shortcut(i))),
                            ),
                        ]);
                    }
                }
            }
        }
        if self.tab == 4 {
            rows.push(vec![guarded(
                "/shortcuts/bindings",
                reset("reset-shortcuts", "Reset shortcuts", Shortcuts),
            )]);
        }
        if !settings.notice.is_empty() {
            rows.push(vec![info(&settings.notice)])
        }
    }
}
