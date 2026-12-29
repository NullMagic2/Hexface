//! Module: hexface.notifications.notice
//! Purpose: Check the arguments of Notify and keep the parts that the service uses.
//! Created: 2026-12-22
//! Architecture: A notice is plain data. The service sends it to the history, or to the screen if
//! it is a gauge. Nothing here uses the bus or a widget.
use super::*;
use hex_toolkit::desktop_notifications::NotificationImageData;

pub(super) const NORMAL: u8 = 1;
pub(super) const CRITICAL: u8 = 2;
pub(super) const MAX_TEXT: usize = 8192;
pub(super) const MAX_ACTION_WORDS: usize = 32;
const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Hints {
    pub desktop: Option<String>,
    pub urgency: u8,
    pub transient: bool,
    pub value: Option<i32>,
    pub image_path: Option<String>,
    pub icon_data: Option<NotificationImageData>,
    pub sound_file: Option<String>,
    pub sound_name: Option<String>,
    pub suppress: bool,
}

pub(super) struct Notice {
    pub id: u32,
    pub app: String,
    pub icon: String,
    pub summary: String,
    pub body: String,
    pub actions: Vec<(String, String)>,
    pub image: Option<NotificationImageData>,
    pub timeout: i32,
    pub hints: Hints,
}

impl Notice {
    /// The level of a gauge, such as the brightness. It is worth nothing a moment later, so it
    /// is shown on the screen instead of the list.
    pub fn level(&self) -> Option<i32> {
        self.hints.value.filter(|_| self.hints.transient)
    }
}

pub(super) fn parse(body: &[BusValue]) -> Result<Notice> {
    let [
        BusValue::String(app),
        BusValue::U32(id),
        BusValue::String(icon),
        BusValue::String(summary),
        BusValue::String(body),
        BusValue::Array {
            element_signature: action_kind,
            values: actions,
        },
        BusValue::Array {
            element_signature: hint_kind,
            values: hints,
        },
        BusValue::I32(timeout),
    ] = body
    else {
        return Err("invalid Notify arguments".into());
    };
    if action_kind != "s"
        || hint_kind != "{sv}"
        || hints.len() > 64
        || actions.len() > MAX_ACTION_WORDS
        || actions.len() % 2 != 0
        || [app, icon, summary, body]
            .iter()
            .any(|text| text.len() > MAX_TEXT)
        || *timeout < -1
    {
        return Err("invalid notification fields".into());
    }
    let mut parsed_actions = Vec::new();
    for pair in actions.chunks_exact(2) {
        let [BusValue::String(id), BusValue::String(label)] = pair else {
            return Err("invalid notification action".into());
        };
        if id.len() > MAX_TEXT || label.len() > MAX_TEXT {
            return Err("notification action too long".into());
        }
        parsed_actions.push((id.clone(), label.clone()));
    }
    let mut image = None;
    let mut known = Hints {
        urgency: NORMAL,
        ..Default::default()
    };
    for hint in hints {
        let BusValue::DictEntry(key, value) = hint else {
            return Err("invalid notification hint".into());
        };
        let (BusValue::String(key), BusValue::Variant(value)) = (key.as_ref(), value.as_ref())
        else {
            return Err("invalid notification hint type".into());
        };
        if key.len() > 255 || matches!(value.as_ref(), BusValue::String(s) if s.len() > MAX_TEXT) {
            return Err("notification hint too long".into());
        }
        match (key.as_str(), value.as_ref()) {
            // There is no bubble to place, and an action always removes its notice.
            ("x" | "y", BusValue::I32(_)) | ("resident" | "action-icons", BusValue::Bool(_)) => (),
            ("urgency", BusValue::Byte(v @ 0..=CRITICAL)) => known.urgency = *v,
            ("desktop-entry" | "desktop_entry", BusValue::String(v)) => {
                known.desktop = Some(v.clone())
            }
            ("image-path" | "image_path", BusValue::String(v)) => {
                known.image_path = Some(v.clone())
            }
            ("value", BusValue::I32(v)) => known.value = Some(*v),
            ("transient", _) => known.transient = true,
            ("sound-file", BusValue::String(v)) => known.sound_file = Some(v.clone()),
            ("sound-name", BusValue::String(v)) => known.sound_name = Some(v.clone()),
            ("suppress-sound", BusValue::Bool(v)) => known.suppress |= *v,
            ("image-data" | "image_data" | "icon-data" | "icon_data", BusValue::Struct(fields)) => {
                let [
                    BusValue::I32(w),
                    BusValue::I32(h),
                    BusValue::I32(stride),
                    BusValue::Bool(alpha),
                    BusValue::I32(bits),
                    BusValue::I32(channels),
                    BusValue::ByteArray(bytes),
                ] = fields.as_slice()
                else {
                    return Err("invalid notification image".into());
                };
                // Malformed image pixels do not invalidate the message. The SDK
                // checks row padding and the possibly short final scanline.
                let raw = if *bits == 8
                    && *channels == if *alpha { 4 } else { 3 }
                    && bytes.len() <= MAX_IMAGE_BYTES
                    && (1..=8192).contains(w)
                    && (1..=8192).contains(h)
                    && *stride > 0
                {
                    NotificationImageData::new(
                        *w as u32,
                        *h as u32,
                        *stride as u32,
                        *alpha,
                        bytes.clone(),
                    )
                    .ok()
                } else {
                    None
                };
                if key.starts_with("icon") {
                    known.icon_data = raw;
                } else {
                    image = raw;
                }
            }
            (
                "urgency" | "desktop-entry" | "desktop_entry" | "image-path" | "image_path"
                | "value" | "action-icons" | "sound-file" | "sound-name" | "suppress-sound"
                | "icon-data" | "icon_data" | "image-data" | "image_data" | "x" | "y" | "resident",
                _,
            ) => {
                return Err("incorrect notification hint type".into());
            }
            // Extension hints are optional. Do not retain unknown payloads.
            _ => (),
        }
    }
    Ok(Notice {
        id: *id,
        icon: icon.clone(),
        summary: summary.clone(),
        body: body.clone(),
        actions: parsed_actions,
        image,
        timeout: *timeout,
        app: known.desktop.clone().unwrap_or_else(|| app.clone()),
        hints: known,
    })
}
