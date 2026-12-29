use super::*;
const LENS: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="9.5" cy="9.5" r="7.6" fill="none" stroke="#647189" stroke-width="2"/><path d="M15 15L22 22" stroke="#647189" stroke-width="2.2" stroke-linecap="round"/></svg>"##;
const CLEAR: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="11" fill="#68758b"/><path d="M8.5 8.5L15.5 15.5M15.5 8.5L8.5 15.5" stroke="#ffffff" stroke-width="1.8" stroke-linecap="round"/></svg>"##;
pub fn build(pane: &Fixed) -> Result<SearchEntry> {
    let mut active = None;
    for (i, label) in ["Default", "Focused", "Disabled"].iter().enumerate() {
        let y = 19 + i as i32 * 94;
        let caption = kit::label(label)?;
        kit::class(&caption.widget(), "caption")?;
        put(pane, caption, 32, y, 490, 25)?;
        let start = std::time::Instant::now();
        let field = SearchEntry::new(move || start.elapsed().as_nanos() as u64)?;
        let e = field.entry();
        e.set_placeholder_text(Some("Search files and folders"))?;
        e.set_icon_from_pixbuf(EntryIconPosition::Primary, Some(pixels(LENS, 32)?));
        let weak = e.downgrade();
        let clear = pixels(CLEAR, 22)?;
        e.editable().connect_text_changed(move |_| {
            if let Some(e) = weak.upgrade() {
                if !e.editable().text().is_empty() {
                    e.set_icon_from_pixbuf(EntryIconPosition::Secondary, Some(clear.clone()));
                }
            }
        });
        if i == 1 {
            e.set_text("Meeting notes")?;
            active = Some(field.clone());
        }
        if i == 2 {
            field.widget().set_sensitive(false)?;
        }
        put(pane, field, 32, y + 31, 498, 46)?;
    }
    Ok(active.unwrap())
}
