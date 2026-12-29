//! Module: hexface.mixer.server
//! Purpose: Read the outputs and playing streams of a PulseAudio or PipeWire sound server.
//! Created: 2026-12-22
//! Architecture: Replies of the native protocol keep the field order of version 16. They become
//! plain records here, and the records become one strip for the output, each program and the
//! sounds of the system. Nothing in this file talks to the server.
use hex_toolkit::pulse_native::{PulseNativeTagReader, PulseNativeValue as Value};
use std::collections::BTreeMap;

/// The raw volume that programs call 100 percent.
const FULL: u32 = 65_536;
const PERCENT: u32 = 100;
const NO_INDEX: u32 = u32::MAX;
/// The saved volume of short sounds, which also exists while none of them plays.
const SYSTEM_SOUNDS: &str = "sink-input-by-media-role:event";
const EVENT_ROLE: &str = "event";
/// Some programs, such as virtual machines, use an identifier of this length as their name.
const UUID_LENGTH: usize = 36;

/// What a strip controls.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Target {
    Output,
    Application(String),
    System,
}

/// One column of the mixer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Strip {
    pub target: Target,
    pub name: String,
    /// The full name of an output.
    pub detail: String,
    /// Window classes or icon names that may identify the program, the best one first.
    pub classes: Vec<String>,
    pub headphones: bool,
    pub percent: u32,
    pub muted: bool,
}

/// An output that programs can use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// What the server calls it.
    pub id: String,
    pub name: String,
    pub detail: String,
    pub chosen: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sink {
    pub index: u32,
    pub name: String,
    pub monitor: String,
    pub volume: Vec<u32>,
    pub muted: bool,
    description: String,
    port: Option<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Input {
    pub index: u32,
    pub sink: u32,
    pub volume: Vec<u32>,
    pub muted: bool,
    pub process: Option<u32>,
    /// The class of the windows of a game, found from its process.
    pub game: Option<String>,
    media: String,
    properties: BTreeMap<String, String>,
}

/// A volume that the server keeps for later streams.
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub name: String,
    pub positions: Vec<u8>,
    pub volume: Vec<u32>,
    pub muted: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Server {
    pub default: String,
    pub sinks: Vec<Sink>,
    pub inputs: Vec<Input>,
    pub saved: Option<Saved>,
}

struct Fields<'a>(PulseNativeTagReader<'a>);

impl<'a> Fields<'a> {
    fn new(bytes: &'a [u8]) -> Option<Self> {
        PulseNativeTagReader::new(bytes).ok().map(Self)
    }

    fn more(&self) -> bool {
        !self.0.remaining().is_empty()
    }

    fn value(&mut self) -> Option<Value<'a>> {
        self.0.next_value().ok()?
    }

    fn skip(&mut self, count: usize) -> Option<()> {
        for _ in 0..count {
            self.value()?;
        }
        Some(())
    }

    fn number(&mut self) -> Option<u32> {
        match self.value()? {
            Value::Unsigned32(number) => Some(number),
            _ => None,
        }
    }

    fn flag(&mut self) -> Option<bool> {
        match self.value()? {
            Value::Boolean(flag) => Some(flag),
            _ => None,
        }
    }

    fn text(&mut self) -> Option<String> {
        match self.value()? {
            Value::String(text) => Some(text.unwrap_or_default().to_owned()),
            _ => None,
        }
    }

    fn volume(&mut self) -> Option<Vec<u32>> {
        match self.value()? {
            Value::ChannelVolumes(volume) => Some(volume),
            _ => None,
        }
    }

    fn positions(&mut self) -> Option<Vec<u8>> {
        match self.value()? {
            Value::ChannelMap(positions) => Some(positions.to_vec()),
            _ => None,
        }
    }

    fn properties(&mut self) -> Option<BTreeMap<String, String>> {
        let Value::Properties(fields) = self.value()? else {
            return None;
        };
        let text = |bytes: &[u8]| {
            let text = String::from_utf8_lossy(bytes);
            text.trim_end_matches('\0').to_owned()
        };
        let fields = fields.into_iter();
        Some(
            fields
                .map(|(key, value)| (key.into(), text(value)))
                .collect(),
        )
    }
}

/// The name of the default output.
pub fn default_sink(reply: &[u8]) -> Option<String> {
    let mut fields = Fields::new(reply)?;
    // Program, version, user, host and sample format come first.
    fields.skip(5)?;
    fields.text()
}

pub fn sinks(reply: &[u8]) -> Option<Vec<Sink>> {
    let mut fields = Fields::new(reply)?;
    let mut sinks = Vec::new();
    while fields.more() {
        let index = fields.number()?;
        let name = fields.text()?;
        let description = fields.text()?;
        // Sample format, channel map and module.
        fields.skip(3)?;
        let volume = fields.volume()?;
        let muted = fields.flag()?;
        fields.skip(1)?;
        let monitor = fields.text()?;
        // Latency, driver, flags, properties, configured latency, base volume, state, steps
        // and card.
        fields.skip(9)?;
        let mut ports = BTreeMap::new();
        for _ in 0..fields.number()? {
            let port = fields.text()?;
            ports.insert(port, fields.text()?);
            fields.skip(1)?;
        }
        let active = fields.text()?;
        sinks.push(Sink {
            index,
            name,
            monitor,
            volume,
            muted,
            description,
            port: ports.remove_entry(&active),
        });
    }
    Some(sinks)
}

pub fn inputs(reply: &[u8]) -> Option<Vec<Input>> {
    let mut fields = Fields::new(reply)?;
    let mut inputs = Vec::new();
    while fields.more() {
        let index = fields.number()?;
        let media = fields.text()?;
        fields.skip(1)?;
        let client = fields.number()?;
        let sink = fields.number()?;
        // Sample format and channel map.
        fields.skip(2)?;
        let volume = fields.volume()?;
        // Two latencies, resampler and driver.
        fields.skip(4)?;
        let muted = fields.flag()?;
        let properties = fields.properties()?;
        // The server itself has no client. Its loops are not programs.
        if client != NO_INDEX {
            let process = properties.get("application.process.id");
            inputs.push(Input {
                index,
                sink,
                volume,
                muted,
                process: process.and_then(|process| process.parse().ok()),
                game: None,
                media,
                properties,
            });
        }
    }
    Some(inputs)
}

/// The saved volume of the sounds of the system.
pub fn saved(reply: &[u8]) -> Option<Saved> {
    let mut fields = Fields::new(reply)?;
    while fields.more() {
        let name = fields.text()?;
        let positions = fields.positions()?;
        let volume = fields.volume()?;
        fields.skip(1)?;
        let muted = fields.flag()?;
        if name == SYSTEM_SOUNDS && !volume.is_empty() {
            return Some(Saved {
                name,
                positions,
                volume,
                muted,
            });
        }
    }
    None
}

/// The loudest channel in percent.
fn percent(volume: &[u32]) -> u32 {
    let most = u64::from(volume.iter().copied().max().unwrap_or(0));
    let [full, percent] = [FULL, PERCENT].map(u64::from);
    ((most * percent + full / 2) / full) as u32
}

/// The volume with its loudest channel at a percentage. The balance between channels stays.
pub fn scaled(volume: &[u32], percent: u32) -> Vec<u32> {
    let wanted = u64::from(percent) * u64::from(FULL) / u64::from(PERCENT);
    let most = u64::from(volume.iter().copied().max().unwrap_or(0));
    let scale = |channel: &u32| match most {
        0 => wanted as u32,
        most => (u64::from(*channel) * wanted / most) as u32,
    };
    volume.iter().map(scale).collect()
}

impl Input {
    fn property(&self, key: &str) -> Option<&str> {
        let value = self.properties.get(key)?;
        (!value.is_empty()).then_some(value)
    }

    fn program(&self) -> Option<&str> {
        self.property("application.process.binary")
    }

    pub fn target(&self) -> Target {
        if self.property("media.role") == Some(EVENT_ROLE) {
            return Target::System;
        }
        let name = self.property("application.name").unwrap_or(&self.media);
        Target::Application(format!("{} {name}", self.program().unwrap_or_default()))
    }

    fn name(&self) -> &str {
        let readable = |name: &&str| {
            let hex = |c: char| c == '-' || c.is_ascii_hexdigit();
            !(name.len() == UUID_LENGTH && name.chars().all(hex))
        };
        let name = self.property("application.name").filter(readable);
        name.or(self.program()).unwrap_or(&self.media)
    }

    fn classes(&self) -> Vec<String> {
        let keys = [
            "pipewire.access.portal.app_id",
            "application.id",
            "application.icon_name",
            "application.process.binary",
            "application.name",
        ];
        let found = keys.iter().filter_map(|key| self.property(key));
        let game = self.game.as_deref().into_iter();
        game.chain(found).map(str::to_owned).collect()
    }
}

impl Sink {
    /// The identifier and the readable name of what is connected.
    fn plug(&self) -> (&str, &str) {
        match &self.port {
            Some((port, name)) if !name.is_empty() => (port, name),
            _ => ("", &self.description),
        }
    }
}

impl Server {
    pub fn devices(&self) -> Vec<Device> {
        let chosen = self.output().map(|sink| sink.index);
        let device = |sink: &Sink| Device {
            id: sink.name.clone(),
            name: sink.plug().1.to_owned(),
            detail: sink.description.clone(),
            chosen: Some(sink.index) == chosen,
        };
        self.sinks.iter().map(device).collect()
    }

    /// The output that programs use by default.
    pub fn output(&self) -> Option<&Sink> {
        let chosen = self.sinks.iter().find(|sink| sink.name == self.default);
        chosen.or(self.sinks.first())
    }

    /// The output, the programs in the order in which they began, then the system.
    pub fn strips(&self) -> Vec<Strip> {
        let output = self.output().map(|sink| {
            let (port, name) = sink.plug();
            Strip {
                target: Target::Output,
                name: name.to_owned(),
                detail: sink.description.clone(),
                classes: Vec::new(),
                headphones: port.contains("headphone") || port.contains("headset"),
                percent: percent(&sink.volume),
                muted: sink.muted,
            }
        });
        let mut strips: Vec<Strip> = output.into_iter().collect();
        let mut system = self.saved.as_ref().map(|saved| Strip {
            target: Target::System,
            name: String::new(),
            detail: String::new(),
            classes: Vec::new(),
            headphones: false,
            percent: percent(&saved.volume),
            muted: saved.muted,
        });
        let mut inputs: Vec<_> = self.inputs.iter().collect();
        inputs.sort_by_key(|input| input.index);
        for input in inputs {
            let target = input.target();
            // The saved volume stands for all sounds of the system.
            if target == Target::System && self.saved.is_some() {
                continue;
            }
            let loudness = percent(&input.volume);
            let known = strips.iter_mut().chain(system.iter_mut());
            if let Some(strip) = known.into_iter().find(|strip| strip.target == target) {
                strip.percent = strip.percent.max(loudness);
                strip.muted &= input.muted;
                continue;
            }
            let strip = Strip {
                name: input.name().to_owned(),
                detail: String::new(),
                classes: input.classes(),
                headphones: false,
                percent: loudness,
                muted: input.muted,
                target,
            };
            match strip.target {
                Target::System => system = Some(strip),
                _ => strips.push(strip),
            }
        }
        strips.extend(system);
        strips
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(index: u32, volume: u32, properties: &[(&str, &str)]) -> Input {
        let own = |(key, value): &(&str, &str)| (key.to_string(), value.to_string());
        Input {
            index,
            sink: 1,
            volume: vec![volume; 2],
            muted: false,
            process: None,
            game: None,
            media: "Playback".into(),
            properties: properties.iter().map(own).collect(),
        }
    }

    #[test]
    fn a_volume_keeps_its_balance_and_returns_from_silence() {
        assert_eq!(scaled(&[FULL, FULL / 2], 50), [FULL / 2, FULL / 4]);
        assert_eq!(scaled(&[0, 0], 100), [FULL, FULL]);
        for wanted in 0..=PERCENT {
            assert_eq!(percent(&scaled(&[FULL, FULL / 3], wanted)), wanted);
        }
    }

    #[test]
    fn streams_of_one_program_share_a_strip_and_events_belong_to_the_system() {
        let browser = [
            ("application.name", "Browser"),
            ("application.process.binary", "browser"),
        ];
        let machine = [
            ("application.name", "f02ed257-dde1-4da5-ba6f-705d4cc9dbf0"),
            ("application.process.binary", "machine"),
        ];
        let mut server = Server {
            inputs: vec![
                input(9, FULL / 2, &browser),
                input(4, FULL, &machine),
                input(7, FULL / 4, &[("media.role", "event")]),
                input(12, FULL, &browser),
            ],
            ..Default::default()
        };
        server.inputs[0].muted = true;
        let strips = server.strips();
        let names: Vec<_> = strips.iter().map(|strip| strip.name.as_str()).collect();
        assert_eq!(names, ["machine", "Browser", "Playback"]);
        assert_eq!((strips[1].percent, strips[1].muted), (100, false));
        assert_eq!(strips[2].target, Target::System);
        server.saved = Some(Saved {
            name: SYSTEM_SOUNDS.into(),
            positions: vec![0],
            volume: vec![FULL],
            muted: true,
        });
        let strips = server.strips();
        assert_eq!(strips.len(), 3);
        assert_eq!((strips[2].percent, strips[2].muted), (100, true));
    }

    #[test]
    fn a_broken_reply_is_refused() {
        assert_eq!(sinks(&[]), Some(Vec::new()));
        assert_eq!(inputs(b"L\0\0"), None);
        assert_eq!(saved(b"1"), None);
    }
}
