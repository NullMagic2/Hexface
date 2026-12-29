//! Module: hexface.notifications.indicator.center.cards
//! Purpose: Show one notification with the answers that its sender offers.
//! Created: 2026-12-22
//! Architecture: A part of the popup in the center module, which owns the state and builds the
//! cards again after each change.
use super::*;

const DOT_TOP: i16 = 6;
/// Rows of text of a notification. The tooltip has the rest.
const SUMMARY_LINES: i32 = 3;
use crate::session_host::window_kit::KEY_DELETE;
const BODY_LINES: i32 = 5;
/// The width of the text between the dot and the button that dismisses it.
const MESSAGE_WIDTH: i32 = CARD_INNER - DOT - SYMBOL_BUTTON - 2 * GAP as i32;
const ANSWERS_IN_LINE: usize = 3;
const LONG_ANSWERS_IN_LINE: usize = 2;
/// A label with more characters than this gets more space.
const SHORT_ANSWER: usize = 10;
/// The space at the sides of an answer, as in its style.
const ANSWER_PAD: i32 = 11;
/// The action that belongs to the notification itself instead of a button.
const DEFAULT_ACTION: &str = "default";

/// Whether a text does not fit in the lines of its label.
fn cut(label: &WeakLabel) -> bool {
    let layout = label.upgrade().and_then(|label| label.get_layout().ok());
    // Plain text is always shaped as a whole.
    let Some(LabelLayout::Shaped(layout)) = layout else {
        return false;
    };
    layout.lines().iter().any(|line| line.ellipsis().is_some())
}

/// The text of a notification. The card shows it as a tooltip when it does not fit.
fn message(
    notice: &Row,
    summary: &str,
    time: Option<String>,
    card: &WidgetState,
) -> Result<WidgetBox> {
    let body = column(2);
    body.widget().set_size_request(MESSAGE_WIDTH, -1);
    let mut texts = vec![line(summary, "notification-summary", SUMMARY_LINES)?];
    if !notice.body.is_empty() {
        texts.push(line(&notice.body, "notification-body", BODY_LINES)?);
    }
    let labels: Vec<_> = texts.iter().map(Label::downgrade).collect();
    let full = format!("{summary}\n{}", notice.body);
    card.set_has_tooltip(true)?;
    card.connect_query_tooltip(move |query| {
        let shown = labels.iter().any(cut);
        shown && query.tooltip.set_text(Some(full.trim_end())).is_ok()
    })?;
    for text in texts {
        // The card decides the width, so that long text wraps instead of being cut.
        text.set_max_width_chars(1);
        pack(&body, text)?;
    }
    if let Some(time) = time {
        pack(&body, line(&time, "notification-dim", 1)?)?;
    }
    Ok(body)
}

impl Center {
    /// The card of a notification. Clicking it runs the default action or marks it as read.
    pub(super) fn notice(self: &Rc<Self>, notice: &Row, time: Option<String>) -> Result<WidgetBox> {
        let words = text();
        let summary = match notice.summary.as_str() {
            "" => &notice.app,
            summary => summary,
        };
        let opens = notice
            .actions
            .iter()
            .any(|(name, _)| name == DEFAULT_ACTION);
        let does = if opens { words.open } else { words.mark_read };
        let id = notice.id.clone();
        let name = format!("notification-open-{id}");
        let title = format!("{does} · {summary}");
        let whole = column(GAP);
        // The keyboard reaches the card before the buttons in it.
        let button = self.button(&name, &title, whole.clone(), move |this| {
            if opens {
                this.answer(&id, DEFAULT_ACTION);
            } else {
                this.mark_read(&id);
            }
        })?;
        let widget = button.widget();
        class(&widget, "notification-open")?;
        self.dismiss_with_key(&widget, &notice.id)?;
        let content = row();
        content.widget().set_size_request(CARD_INNER, -1);
        let style = if notice.unread {
            "notification-dot"
        } else {
            "notification-no-dot"
        };
        let dot = shape(style, DOT, DOT)?;
        dot.widget().set_margins(margins([0, DOT_TOP, 0, 0]));
        dot.widget()
            .set_alignment(WidgetLayoutAxis::Vertical, WidgetAlignment::Start);
        pack(&content, dot)?;
        fill(&content, message(notice, summary, time, &widget)?)?;
        let title = format!("{} {summary}", words.dismiss);
        let id = notice.id.clone();
        let name = format!("notification-dismiss-{id}");
        let dismiss =
            self.symbol_button(&name, &title, images::CROSS, move |this| this.dismiss(&id))?;
        let widget = dismiss.widget();
        widget.set_alignment(WidgetLayoutAxis::Vertical, WidgetAlignment::Start);
        self.dismiss_with_key(&widget, &notice.id)?;
        pack(&content, dismiss)?;
        pack(&whole, content)?;
        self.add_answers(&whole, notice)?;
        whole.widget().set_margins(margins([CARD_PAD as i16; 4]));
        self.behind.borrow_mut().push(button.clone());
        on_card(button)
    }

    fn dismiss_with_key(self: &Rc<Self>, widget: &WidgetState, id: &str) -> Result<()> {
        let (weak, id) = (Rc::downgrade(self), id.to_owned());
        widget.connect_specific_event(WidgetEventKind::KeyPress, move |key| {
            let delete = key.event.get_keyval() == Some(KEY_DELETE);
            if let Some(this) = weak.upgrade().filter(|_| delete) {
                this.dismiss(&id);
            }
            delete
        })?;
        Ok(())
    }

    /// The buttons of the sender below the text, a few in each line.
    fn add_answers(self: &Rc<Self>, whole: &WidgetBox, notice: &Row) -> Result<()> {
        let answers = notice.actions.iter().enumerate();
        let answers: Vec<_> = answers
            .filter(|(_, (name, _))| name != DEFAULT_ACTION)
            .collect();
        let long = answers
            .iter()
            .any(|(_, (_, label))| label.chars().count() > SHORT_ANSWER);
        let in_line = if long {
            LONG_ANSWERS_IN_LINE
        } else {
            ANSWERS_IN_LINE
        };
        for some in answers.chunks(in_line) {
            let bar = row();
            bar.widget().set_size_request(CARD_INNER, -1);
            let count = some.len() as i32;
            let width = (CARD_INNER - (count - 1) * GAP as i32) / count - 2 * ANSWER_PAD;
            for (index, (action, label)) in some {
                let label = match label.as_str() {
                    "" => format!("{} {}", text().action, index + 1),
                    label => label.to_owned(),
                };
                let shown = Label::new(&label);
                shown.set_ellipsize(TextEllipsizeMode::End)?;
                shown.set_max_width_chars(1);
                shown.widget().set_size_request(width, -1);
                let (id, action) = (notice.id.clone(), action.clone());
                let name = format!("notification-answer-{id}-{action}");
                let button =
                    self.button(&name, &label, shown, move |this| this.answer(&id, &action))?;
                class(&button.widget(), "notification-answer")?;
                fill(&bar, button)?;
            }
            pack(whole, bar)?;
        }
        Ok(())
    }
}
