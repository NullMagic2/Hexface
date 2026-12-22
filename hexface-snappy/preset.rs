//! Module: hexface.snappy.preset
//! Purpose: Offer the recording qualities and say honestly how large each one gets.
//! Created: 2026-12-22
//! Architecture: The settings window and the recorder share this one policy, taken from Snappy.
use super::i18n::tr;

/// Containers add about two percent to the sound and picture.
const CONTAINER: f64 = 1.02;
/// Lossless size depends on the content, from a still desktop to moving video.
const LOSSLESS_RANGE: [f64; 2] = [0.03, 0.65];
const BYTES_PER_PIXEL: f64 = 3.;
const MINUTE: f64 = 60.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Discord,
    Small,
    High,
    Lossless,
}

impl Preset {
    pub const ALL: [Self; 4] = [Self::Discord, Self::Small, Self::High, Self::Lossless];

    pub fn label(self) -> &'static str {
        match self {
            Self::Discord => "Discord-friendly · MP4 · balanced",
            Self::Small => "Small file · MP4 · compact",
            Self::High => "High quality · MP4 · sharp",
            Self::Lossless => "Full quality · MKV · lossless",
        }
    }

    /// The name in the preferences file.
    pub fn key(self) -> &'static str {
        match self {
            Self::Discord => "discord",
            Self::Small => "small",
            Self::High => "high",
            Self::Lossless => "lossless",
        }
    }

    pub fn extension(self) -> &'static str {
        if self == Self::Lossless { "mkv" } else { "mp4" }
    }

    /// Kilobits per second for the picture and the sound, and the greatest height.
    pub fn encoding(self) -> (u32, u32, i32) {
        match self {
            Self::Discord => (1500, 96, 720),
            Self::Small => (650, 64, 480),
            Self::High => (6000, 192, 1080),
            Self::Lossless => (0, 0, 0),
        }
    }

    /// The recorded size. It keeps the shape, is never enlarged, and is even because H.264
    /// needs that. Full quality keeps every pixel.
    pub fn output_size(self, [width, height]: [i32; 2]) -> [i32; 2] {
        let (_, _, limit) = self.encoding();
        if self == Self::Lossless || width < 2 || height < 2 {
            return [width, height];
        }
        let short = height.min(limit);
        let long = f64::from(width) * f64::from(short) / f64::from(height);
        [even(long.round() as i32), even(short)]
    }

    /// The approximate size of one minute, in words.
    pub fn per_minute(self, sound: bool, [width, height]: [i32; 2], rate: u32) -> String {
        let minute = tr("per minute");
        if self == Self::Lossless {
            let raw = f64::from(width) * f64::from(height) * BYTES_PER_PIXEL;
            let [least, most] = LOSSLESS_RANGE.map(|r| size(raw * r * f64::from(rate) * MINUTE));
            return format!("{least}–{most} {minute}");
        }
        let (video, audio, _) = self.encoding();
        let kilobits = f64::from(video + if sound { audio } else { 0 });
        let bytes = kilobits * 1000. / 8. * MINUTE * CONTAINER;
        format!("≈ {} {minute}", size(bytes))
    }
}

fn even(value: i32) -> i32 {
    ((value + 1) / 2 * 2).max(2)
}

pub fn size(bytes: f64) -> String {
    match bytes {
        b if b >= 1e9 => format!("{:.2} GB", b / 1e9),
        b if b >= 1e6 => format!("{:.1} MB", b / 1e6),
        b if b >= 1e3 => format!("{:.1} KB", b / 1e3),
        b => format!("{b:.0} bytes"),
    }
}
