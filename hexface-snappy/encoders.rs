//! Module: hexface.snappy.encoders
//! Purpose: Find working graphics-card video encoders and describe each encoder's settings.
//! Created: 2026-12-22
//! Architecture: A probe encodes two tiny frames through the very chain a recording uses, so a
//! missing plugin, driver or device falls back to the processor. The rules come from Snappy.
use super::{files, preset::Preset, worker};
use std::{path::PathBuf, process::Command, sync::OnceLock, time::Duration};

/// VA-API refuses smaller pictures.
pub const LEAST_SIDE: i32 = 128;
const PROBE_LIMIT: Duration = Duration::from_secs(15);
const PROBE_RATE: u32 = 60;
const SOFTWARE: &str = "SNAPPY_SOFTWARE_ENCODING";

/// Limited range, BT.709 matrix and primaries, and the desktop's own sRGB transfer. Left open,
/// the driver curves every pixel again and the video looks different from the screen.
const GST_COLOR: &str = "2:3:7:1";

pub struct Hardware {
    pub gstreamer: bool,
    /// The render node FFmpeg can encode on.
    pub ffmpeg: Option<PathBuf>,
}

/// The encoders that work here. The first call takes a moment; later ones reuse its answer.
pub fn hardware() -> &'static Hardware {
    static FOUND: OnceLock<Hardware> = OnceLock::new();
    FOUND.get_or_init(|| {
        let software = std::env::var_os(SOFTWARE).is_some_and(|value| value == "1");
        if software {
            return Hardware {
                gstreamer: false,
                ffmpeg: None,
            };
        }
        probe()
    })
}

fn probe() -> Hardware {
    let (video, audio, _) = Preset::Discord.encoding();
    let size = [2 * LEAST_SIDE, LEAST_SIDE];
    let works = |command: Command| {
        let scratch = files::private_folder(&std::env::temp_dir(), "hexface-probe-")?;
        worker::run(command, scratch.path(), PROBE_LIMIT, || false).map_err(|e| e.to_string())
    };
    let gstreamer = std::thread::spawn(move || {
        let mut command = Command::new("gst-launch-1.0");
        command
            .args(["-q", "videotestsrc", "num-buffers=2", "!"])
            .arg(format!(
                "video/x-raw,format=BGRx,width={},height={},framerate={PROBE_RATE}/1",
                size[0], size[1]
            ))
            .arg("!")
            .args(gst_video(video, size, Some(PROBE_RATE)))
            .args(["!", "queue", "!", "mux."])
            .args(["audiotestsrc", "num-buffers=2", "!"])
            .args([
                "audio/x-raw,rate=48000,channels=2",
                "!",
                "audioconvert",
                "!",
            ])
            .args(gst_aac(audio))
            .args([
                "!", "queue", "!", "mux.", "mp4mux", "name=mux", "!", "fakesink",
            ]);
        works(command).is_ok()
    });
    let ffmpeg = render_nodes().into_iter().find(|node| {
        let mut command = Command::new("ffmpeg");
        command
            .args(["-hide_banner", "-loglevel", "error", "-vaapi_device"])
            .arg(node)
            .args(["-f", "lavfi", "-i"])
            .arg(format!(
                "testsrc2=size={}x{}:rate={PROBE_RATE},format=bgr0",
                size[0], size[1]
            ))
            .args(["-frames:v", "2", "-vf", &ffmpeg_filter(size)])
            .args(ffmpeg_h264(video, true))
            .args(["-f", "null", "-"]);
        works(command).is_ok()
    });
    Hardware {
        gstreamer: gstreamer.join().unwrap_or(false),
        ffmpeg,
    }
}

fn render_nodes() -> Vec<PathBuf> {
    let entries = std::fs::read_dir("/dev/dri")
        .into_iter()
        .flatten()
        .flatten();
    let mut nodes: Vec<PathBuf> = entries
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("renderD"))
        .map(|entry| entry.path())
        .collect();
    nodes.sort();
    nodes
}

/// Target, ceiling and decoder buffer in kilobits, the same for every encoder.
fn rates(video: u32) -> [u32; 3] {
    [video, video * 2, video * 4]
}

/// GStreamer elements that scale, convert and encode on the graphics card. A rate is given when
/// the frames reach them at their own pace; it is then evened out on the smaller pictures.
pub fn gst_video(video: u32, [width, height]: [i32; 2], rate: Option<u32>) -> Vec<String> {
    let [target, most, buffer] = rates(video);
    let mut chain = vec![
        "vapostproc".into(),
        "!".into(),
        format!(
            "video/x-raw(memory:VAMemory),format=NV12,width={width},height={height},colorimetry={GST_COLOR}"
        ),
        "!".into(),
    ];
    if let Some(rate) = rate {
        chain.extend(["queue", "!", "videorate", "silent=false", "!"].map(Into::into));
        chain.push(format!("video/x-raw(memory:VAMemory),framerate={rate}/1"));
        chain.push("!".into());
    }
    chain.extend(["vah264enc", "rate-control=vbr"].map(Into::into));
    chain.push(format!("bitrate={most}"));
    chain.push(format!("target-percentage={}", target * 100 / most));
    chain.push(format!("cpb-size={buffer}"));
    chain.extend(["!", "h264parse"].map(Into::into));
    chain
}

pub fn gst_aac(audio: u32) -> [String; 2] {
    ["avenc_aac".into(), format!("bitrate={}", audio * 1000)]
}

/// Uploads the grabbed picture as it is, then scales and converts it on the graphics card. The
/// colours are declared first, for the same reason as GST_COLOR.
pub fn ffmpeg_filter([width, height]: [i32; 2]) -> String {
    format!(
        "setparams=range=pc:color_trc=iec61966-2-1:color_primaries=bt709,hwupload,scale_vaapi=w={width}:h={height}:format=nv12:out_range=limited:out_color_matrix=bt709"
    )
}

pub fn ffmpeg_h264(video: u32, hardware: bool) -> Vec<String> {
    // Without the access unit marker, some Mesa drivers loop forever over the headers of a
    // picture whose height is not a multiple of 16.
    let encoder: &[&str] = if hardware {
        &["-c:v", "h264_vaapi", "-rc_mode", "VBR", "-aud", "1"]
    } else {
        &[
            "-c:v", "libx264", "-preset", "medium", "-pix_fmt", "yuv420p",
        ]
    };
    let limits = ["-b:v", "-maxrate", "-bufsize"]
        .into_iter()
        .zip(rates(video));
    let limits = limits.flat_map(|(name, rate)| [name.into(), format!("{rate}k")]);
    encoder
        .iter()
        .map(|&text| text.into())
        .chain(limits)
        .collect()
}

/// Sound for MP4, and a layout that starts playing before a download ends.
pub fn ffmpeg_aac(audio: u32) -> [String; 6] {
    let rate = format!("{audio}k");
    ["-c:a", "aac", "-b:a", &rate, "-movflags", "+faststart"].map(Into::into)
}
