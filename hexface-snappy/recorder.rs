//! Module: hexface.snappy.recorder
//! Purpose: Record a monitor, or part of it, with the desktop's sound into one video file.
//! Created: 2026-12-22
//! Architecture: FFmpeg grabs X11 directly; on Wayland GStreamer reads the live stream of the
//! capture module. With a working graphics-card encoder the final MP4 is written at once.
//! Otherwise a lossless copy is recorded first and compressed after Stop. The rules are Snappy's.
use super::{
    encoders::{self, LEAST_SIDE},
    files::{self, Result, Scratch},
    i18n::tr,
    preset::Preset,
    worker,
};
use crate::{
    capture::{Area, Output, stream::Stream},
    display_end::Hold,
};
use rustix::process::{Pid, Signal, kill_process};
use std::{
    fs::File,
    io::{BufRead, BufReader, ErrorKind, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

/// The sound that is playing, never the microphone.
const PLAYING: &str = "@DEFAULT_MONITOR@";
/// FFmpeg pauses the pictures while the sound is behind, so sound travels in pieces of 20 ms or
/// less: bytes of stereo as they arrive, and samples in a lossless block.
const SOUND_PIECE: &str = "3840";
const SOUND_BLOCK: &str = "480";
const FINISH: Duration = Duration::from_secs(20);
/// How long a graphics-card encoder may take to deliver a picture before the processor does it.
const FIRST_PICTURE: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(20);
/// Seconds between the counts FFmpeg writes.
const COUNT_PERIOD: &str = "0.1";
/// Finishing an MP4 rewrites it once, at no less than this many bytes per second.
const REWRITE_RATE: u64 = 50_000_000;
/// The exit code of a program that an interrupt ended.
const INTERRUPTED: i32 = 130;

/// What to record. The area is in pixels of the upright monitor picture.
#[derive(Clone, Debug)]
pub struct Request {
    pub output: Output,
    pub area: Area,
    pub sound: bool,
    pub pointer: bool,
    pub quality: Preset,
    pub folder: PathBuf,
    pub rate: u32,
}

/// Frames a recording should hold, and how many the recorder had to repeat to fill a gap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Frames {
    pub expected: u64,
    pub dropped: u64,
}

pub struct Saved {
    pub path: PathBuf,
    pub frames: Frames,
}

/// Counts a recorder prints about its own frames. Later lines replace earlier ones, and lines
/// of any other shape are ignored. FFmpeg says how many frames it encoded; GStreamer does not.
pub fn count(lines: impl BufRead, seconds: f64, rate: u32) -> Frames {
    let (mut encoded, mut repeated) = (None, 0u64);
    for line in lines.lines().map_while(std::result::Result::ok) {
        let line = line.trim();
        if let Some(value) = line.strip_prefix("frame=") {
            encoded = value.trim().parse().ok().or(encoded);
        } else if let Some(value) = line.strip_prefix("dup_frames=") {
            repeated = value.trim().parse().unwrap_or(repeated);
        } else if let Some((element, said)) = line.split_once(": ")
            && element.contains("GstVideoRate")
            && let Some(value) = said.strip_prefix("duplicate = ")
        {
            repeated = value.trim().parse().unwrap_or(repeated);
        }
    }
    let expected = (seconds * f64::from(rate)).round().max(0.) as u64;
    let captured = encoded.unwrap_or(expected).saturating_sub(repeated);
    Frames {
        expected,
        dropped: expected.saturating_sub(captured),
    }
}

/// The length of a finished file from its header, so a long recording is not decoded again.
fn seconds(path: &Path) -> Option<f64> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let length: f64 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .ok()?;
    (length.is_finite() && length >= 0.).then_some(length)
}

/// Quotes a value for a GStreamer pipeline description.
fn property(name: &str, value: &str) -> String {
    let value = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("{name}=\"{value}\"")
}

/// Everything the two recorder programs need to know, decided once.
struct Plan<'a> {
    request: &'a Request,
    size: [i32; 2],
    /// The graphics card encodes and the recorder writes the final file itself.
    direct: bool,
    raw: PathBuf,
    statistics: PathBuf,
    stage: &'a Path,
}

impl Plan<'_> {
    fn compressed(&self) -> bool {
        self.request.quality != Preset::Lossless
    }

    fn ffmpeg(&self) -> Result<Command> {
        let Request { output, area, .. } = self.request;
        let (video, audio, _) = self.request.quality.encoding();
        let display = std::env::var("DISPLAY").map_err(|_| "No X11 display")?;
        let mut command = Command::new("ffmpeg");
        command
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(["-stats_period", COUNT_PERIOD, "-progress"])
            .arg(&self.statistics);
        if self.direct {
            let node = encoders::hardware().ffmpeg.as_ref();
            command
                .arg("-vaapi_device")
                .arg(node.ok_or("No video encoder")?);
        }
        command
            .args(["-thread_queue_size", "512", "-f", "x11grab", "-framerate"])
            .arg(self.request.rate.to_string())
            .args(["-draw_mouse", if self.request.pointer { "1" } else { "0" }])
            .arg("-video_size")
            .arg(format!("{}x{}", area.width, area.height))
            .arg("-i")
            .arg(format!(
                "{display}+{},{}",
                output.logical.x + area.x,
                output.logical.y + area.y
            ));
        if self.request.sound {
            // A deep queue keeps the sound flowing while pictures are encoded.
            command.args(["-thread_queue_size", "4096", "-fragment_size", SOUND_PIECE]);
            command.args(["-f", "pulse", "-i", PLAYING]);
        }
        if self.direct {
            command
                .args(["-vf", &encoders::ffmpeg_filter(self.size)])
                .args(encoders::ffmpeg_h264(video, true))
                .args(encoders::ffmpeg_aac(audio));
        } else {
            if self.compressed() {
                command.args(["-vf", &format!("scale={}:{}", self.size[0], self.size[1])]);
            }
            command.args([
                "-c:v", "ffv1", "-level", "3", "-pix_fmt", "bgr0", "-c:a", "flac",
            ]);
            if self.request.sound {
                command.args(["-frame_size", SOUND_BLOCK]);
            }
        }
        command.arg(&self.raw);
        Ok(command)
    }

    fn gstreamer(&self, stream: &Stream) -> Command {
        let Request { area, rate, .. } = self.request;
        let (video, audio, _) = self.request.quality.encoding();
        let [width, height] = stream.size.map(|side| side as i32);
        let whole = [area.x, area.y, area.width, area.height] == [0, 0, width, height];
        let mut command = Command::new("gst-launch-1.0");
        command
            .args(["-v", "-e", "pipewiresrc", "do-timestamp=true"])
            .arg(format!("path={}", stream.node))
            // The screen only sends a frame when it changes; the last one is repeated between.
            .arg(format!("keepalive-time={}", (500 / rate).max(1)))
            .arg("!");
        // The graphics card needs neither a conversion nor a crop for the whole screen.
        let paced = !(self.direct && whole);
        if paced {
            command
                .args(["videoconvert", "!", "videocrop"])
                .arg(format!("left={}", area.x))
                .arg(format!("top={}", area.y))
                .arg(format!("right={}", width - area.x - area.width))
                .arg(format!("bottom={}", height - area.y - area.height))
                .args(["!", "queue", "max-size-buffers=8", "max-size-bytes=0"])
                .args(["max-size-time=0", "!", "videorate", "silent=false", "!"])
                .arg(format!("video/x-raw,format=BGRx,framerate={rate}/1"))
                .arg("!");
        }
        if self.direct {
            command.args(encoders::gst_video(
                video,
                self.size,
                (!paced).then_some(*rate),
            ));
        } else {
            if self.compressed() {
                command
                    .args(["videoscale", "n-threads=0", "!"])
                    .arg(format!(
                        "video/x-raw,width={},height={}",
                        self.size[0], self.size[1]
                    ))
                    .arg("!");
            }
            // All three options are needed before this encoder uses more than one processor.
            command.args([
                "avenc_ffv1",
                "slices=16",
                "thread-type=slice",
                "threads=auto",
            ]);
        }
        command.args(["!", "queue", "!", "mux."]);
        if self.direct {
            // The rewritten copy stays beside the recording, never in memory-backed storage.
            let copy = self.stage.join("faststart.tmp");
            command
                .args(["mp4mux", "name=mux", "faststart=true"])
                .arg(property("faststart-file", &copy.to_string_lossy()));
        } else {
            command.args(["matroskamux", "name=mux"]);
        }
        command
            .args(["!", "filesink"])
            .arg(property("location", &self.raw.to_string_lossy()));
        if self.request.sound {
            // The queue has no limit, so slower pictures can never make the sound drop.
            command
                .arg("pulsesrc")
                .arg(property("device", PLAYING))
                .args([
                    "do-timestamp=true",
                    "!",
                    "audio/x-raw,rate=48000,channels=2",
                ])
                .args(["!", "queue", "max-size-time=0", "max-size-buffers=0"])
                .args([
                    "max-size-bytes=0",
                    "!",
                    "audioconvert",
                    "!",
                    "audioresample",
                    "!",
                ]);
            if self.direct {
                command.args(encoders::gst_aac(audio));
            } else {
                command.arg("flacenc");
            }
            command.args(["!", "queue", "!", "mux."]);
        }
        command
    }
}

pub struct Recording {
    child: Child,
    /// Present on Wayland. It must outlive the program that reads it.
    stream: Option<Stream>,
    stage: Option<Scratch>,
    raw: PathBuf,
    log: PathBuf,
    statistics: PathBuf,
    destination: PathBuf,
    request: Request,
    size: [i32; 2],
    direct: bool,
    finished: bool,
    started: Instant,
    /// A logout does not cut off the file.
    _hold: Hold,
}

impl Recording {
    /// Starts at the monitor's own refresh rate, so motion looks as it did on the screen.
    /// An encoder that hangs in its driver is replaced before the recording counts as started.
    pub fn start(request: Request, wayland: bool, stamp: &str) -> Result<Self> {
        let mut recording = Self::launch(request.clone(), wayland, stamp, true)?;
        if wayland || !recording.direct || recording.delivers() {
            return Ok(recording);
        }
        eprintln!("Snappy: The graphics card's video encoder does not respond.");
        drop(recording);
        Self::launch(request, wayland, stamp, false)
    }

    /// Whether pictures arrive. A recorder that ended has an error of its own to report.
    fn delivers(&mut self) -> bool {
        while self.started.elapsed() < FIRST_PICTURE {
            let counts = std::fs::read_to_string(&self.statistics).unwrap_or_default();
            let pictures = counts
                .lines()
                .filter_map(|line| line.strip_prefix("frame="));
            let count = pictures.last().and_then(|count| count.trim().parse().ok());
            if count.is_some_and(|count: u64| count > 0) || self.ended() {
                return true;
            }
            std::thread::sleep(POLL);
        }
        false
    }

    fn launch(request: Request, wayland: bool, stamp: &str, card: bool) -> Result<Self> {
        let stage = files::private_folder(&request.folder, ".snappy-")?;
        let size = request
            .quality
            .output_size([request.area.width, request.area.height]);
        let hardware = encoders::hardware();
        let encoder = if wayland {
            hardware.gstreamer
        } else {
            hardware.ffmpeg.is_some()
        };
        let direct = card
            && encoder
            && request.quality != Preset::Lossless
            && size.into_iter().all(|side| side >= LEAST_SIDE);
        let extension = if direct { "mp4" } else { "mkv" };
        let raw = stage.path().join(format!("recording.{extension}"));
        let statistics = stage.path().join("frames.log");
        let log = stage.path().join("capture.log");
        let plan = Plan {
            request: &request,
            size,
            direct,
            raw: raw.clone(),
            statistics: statistics.clone(),
            stage: stage.path(),
        };
        let stream = if wayland {
            let name = &request.output.name;
            Some(Stream::open(name, request.pointer, request.rate, true)?)
        } else {
            None
        };
        let mut command = match &stream {
            Some(stream) => plan.gstreamer(stream),
            None => plan.ffmpeg()?,
        };
        let create = |path: &Path| File::create(path).map_err(|e| e.to_string());
        let (output, errors) = (create(&statistics)?, create(&log)?);
        let destination = files::reserve(&request.folder, stamp, request.quality.extension())?;
        let child = command
            .stdin(Stdio::piped())
            .stdout(output)
            .stderr(errors)
            .spawn()
            .map_err(|e| {
                let _ = std::fs::remove_file(&destination);
                format!("Cannot start recorder: {e}")
            })?;
        Ok(Self {
            child,
            stream,
            stage: Some(stage),
            raw,
            log,
            statistics,
            destination,
            request,
            size,
            direct,
            finished: false,
            started: Instant::now(),
            _hold: Hold::new(),
        })
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// Whether the recorder ended by itself, after an error or because the monitor went away.
    pub fn ended(&mut self) -> bool {
        let gone = self.stream.as_ref().is_some_and(|s| s.failure().is_some());
        gone || !matches!(self.child.try_wait(), Ok(None))
    }

    /// Completes the file. This can take a while, so it runs on a background thread.
    pub fn finish(mut self) -> Result<Saved> {
        if matches!(self.child.try_wait(), Ok(None)) {
            if self.stream.is_some() {
                // The -e option turns an interrupt into a proper end of the file.
                let child = Pid::from_raw(self.child.id() as i32).ok_or("Invalid recorder")?;
                let _ = kill_process(child, Signal::INT);
            } else if let Some(input) = self.child.stdin.as_mut() {
                let _ = input.write_all(b"q\n");
            }
        }
        let patience = self.patience();
        let status = worker::wait(&mut self.child, patience, || false);
        self.stream = None;
        let good = |s: &ExitStatus| s.success() || s.code() == Some(INTERRUPTED);
        if !status.as_ref().is_ok_and(good) {
            let details = match status {
                Err(error) if error.kind() == ErrorKind::TimedOut => {
                    tr("Capture backend did not finish in time").to_owned()
                }
                _ => files::log_tail(&self.log),
            };
            return Err(self.keep(format!("Recording failed: {details}")));
        }
        let frames = self.frames();
        let result = if self.direct || self.request.quality == Preset::Lossless {
            self.publish()
        } else {
            self.compress()
        };
        result.map_err(|error| self.keep(error))?;
        self.finished = true;
        Ok(Saved {
            path: self.destination.clone(),
            frames,
        })
    }

    fn patience(&self) -> Duration {
        let folder = self.stage.as_ref().map(|stage| stage.path());
        let entries = folder.and_then(|folder| std::fs::read_dir(folder).ok());
        let sizes = entries.into_iter().flatten().flatten();
        let bytes: u64 = sizes
            .filter_map(|e| e.metadata().ok())
            .map(|m| m.len())
            .sum();
        FINISH + Duration::from_secs(bytes / REWRITE_RATE)
    }

    /// Read before compression, so the numbers describe what was captured. Without them the
    /// recording counts as complete, since inventing a gap would be worse.
    fn frames(&self) -> Frames {
        let counted = || {
            let lines = BufReader::new(File::open(&self.statistics).ok()?);
            Some(count(lines, seconds(&self.raw)?, self.request.rate))
        };
        counted().unwrap_or_default()
    }

    fn publish(&self) -> Result<()> {
        if std::fs::rename(&self.raw, &self.destination).is_ok() {
            return Ok(());
        }
        std::fs::copy(&self.raw, &self.destination)
            .map(drop)
            .map_err(|e| format!("Cannot save recording: {e}"))
    }

    fn compress(&mut self) -> Result<()> {
        let (video, audio, _) = self.request.quality.encoding();
        let log = File::create(&self.log).map_err(|e| e.to_string())?;
        self.child = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(&self.raw)
            .args(["-map", "0:v:0", "-map", "0:a?", "-vf"])
            .arg(format!("scale={}:{}", self.size[0], self.size[1]))
            .args(encoders::ffmpeg_h264(video, false))
            .args(encoders::ffmpeg_aac(audio))
            .arg(&self.destination)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .map_err(|e| format!("Cannot export: {e}"))?;
        let status = self.child.wait().map_err(|e| e.to_string())?;
        if status.success() {
            return Ok(());
        }
        Err(format!("Export failed: {}", files::log_tail(&self.log)))
    }

    /// Leaves what was recorded where the user can find it, and says where.
    fn keep(&mut self, error: String) -> String {
        let folder = self.stage.take().map(Scratch::keep).unwrap_or_default();
        format!(
            "{error}\n{} {}",
            tr("Original recording kept in"),
            folder.display()
        )
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        if !self.finished {
            let _ = std::fs::remove_file(&self.destination);
        }
    }
}
