//! Module: hexface.notifications.content
//! Purpose: Turn the body of a notification into plain text.
//! Created: 2026-12-22
//! Architecture: Applications may send a small markup. The list and screen readers show its text,
//! with the alternative text of images. What is not markup stays as it was sent.
use hex_toolkit::text_markup::TextMarkup;

const MAX_TAGS: usize = 256;

fn decoded(raw: &str) -> String {
    let text = raw.replace('<', "&lt;").replace('>', "&gt;");
    TextMarkup::parse(&text)
        .map(|parsed| parsed.into_text())
        .unwrap_or_else(|_| raw.into())
}

/// The value of an attribute between quotes.
fn attribute<'a>(mut attributes: &'a str, wanted: &str) -> Option<&'a str> {
    while let Some((key, tail)) = attributes.trim_start().split_once('=') {
        let tail = tail.trim_start();
        let quote = tail.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
        let (value, rest) = tail[1..].split_once(quote)?;
        if key.trim() == wanted {
            return Some(value);
        }
        attributes = rest;
    }
    None
}

pub(in crate::session_host) fn plain_text(mut body: &str) -> String {
    let mut plain = String::new();
    for _ in 0..MAX_TAGS {
        let (text, tag) = body
            .split_once('<')
            .map_or((body, None), |(a, b)| (a, Some(b)));
        plain.push_str(&decoded(text));
        let Some(tag) = tag else { return plain };
        body = &body[text.len()..];
        let Some((tag, rest)) = tag.split_once('>') else {
            break;
        };
        let name = tag.trim_start_matches('/').trim_end_matches('/');
        let (key, attributes) = name.split_once(char::is_whitespace).unwrap_or((name, ""));
        match key {
            "br" => plain.push('\n'),
            "img" => plain.push_str(&decoded(attribute(attributes, "alt").unwrap_or_default())),
            _ if key.starts_with(char::is_alphabetic) => (),
            _ => plain.push_str(&format!("<{tag}>")),
        }
        body = rest;
    }
    plain + body
}
