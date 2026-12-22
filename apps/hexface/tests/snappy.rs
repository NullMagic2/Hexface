//! Module: snappy test
//! Purpose: Check Snappy's rules in Hexface and, on a real display, a recording it makes.
//! Created: 2026-12-22
//! Architecture: The rules need no display. The recording test runs only when a folder for its
//! file is given in HEXFACE_SNAPPY_DIR, inside a session with a screen and sound of its own.
use hexface::{
    capture::{Area, Picture},
    snappy::{
        files,
        i18n::{self, Language, tr},
        image_export::{Format, encode},
        launch,
        monitor::Shot,
        ocr::{self, Model},
        ocr_catalog::PACKS,
        ocr_packs,
        preferences::{Preferences, Remembered},
        preset::Preset,
        recorder::{Frames, Recording, Request, count},
        selection::{Drag, View, beside},
    },
};
use std::{path::PathBuf, process::Command, time::Duration};

const LIVE: &str = "HEXFACE_SNAPPY_DIR";

fn folder(name: &str) -> files::Scratch {
    files::private_folder(&std::env::temp_dir(), &format!("hexface-test-{name}-")).unwrap()
}

fn area(x: i32, y: i32, width: i32, height: i32) -> Area {
    Area {
        x,
        y,
        width,
        height,
    }
}

#[test]
fn preferences_are_shared_with_snappy_and_keep_what_they_do_not_know() {
    let folder = folder("preferences");
    let path = folder.path().join("snappy/preferences.ini");
    assert_eq!(Preferences::load(&path), Preferences::default());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let text = "# note\n[folders]\nimages=/home/user/Área de trabalho\nvideos=relative\nnew=1\n\n\
        [interface]\nlanguage=pt-BR\n\n[capture]\nshow-pointer=true\n\n[selection]\nactive=true\n\
        x=100\ny=200\nwidth=400\nheight=300\nscreen-width=3840\nscreen-height=2160\n";
    std::fs::write(&path, text).unwrap();
    let mut loaded = Preferences::load(&path);
    assert_eq!(loaded.images, PathBuf::from("/home/user/Área de trabalho"));
    assert_eq!(loaded.videos, Preferences::default_videos());
    assert_eq!(loaded.language, Language::PortugueseBrazil);
    assert!(loaded.pointer && loaded.select && loaded.sound);
    let selection = Remembered::new(area(100, 200, 400, 300), [3840, 2160]);
    assert_eq!(loaded.selection, selection);
    loaded.images = " a\\b\tc".into();
    loaded.videos = "/videos".into();
    loaded.quality = Preset::High;
    loaded.sound = false;
    loaded.save(&path).unwrap();
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(
        saved.contains("# note") && saved.contains("new=1"),
        "{saved}"
    );
    assert!(saved.contains("images=\\sa\\\\b\\tc"), "{saved}");
    loaded.images = Preferences::default_images();
    assert_eq!(Preferences::load(&path), loaded);
}

#[test]
fn a_remembered_selection_follows_the_size_of_the_picture() {
    let saved = Remembered::new(area(100, 200, 400, 300), [1920, 1080]).unwrap();
    assert_eq!(saved.restore([1920, 1080]), Some(saved.area));
    assert_eq!(saved.restore([3840, 2160]), Some(area(200, 400, 800, 600)));
    assert_eq!(saved.restore([1, 1]), None);
    assert_eq!(Remembered::new(area(-1, 0, 10, 10), [100, 100]), None);
    assert_eq!(Remembered::new(area(95, 0, 10, 10), [100, 100]), None);
    assert_eq!(Remembered::new(area(0, 0, 1, 10), [100, 100]), None);
}

#[test]
fn recordings_are_never_enlarged_and_have_even_sides() {
    assert_eq!(Preset::High.output_size([3840, 2160]), [1920, 1080]);
    assert_eq!(Preset::Discord.output_size([3840, 2160]), [1280, 720]);
    assert_eq!(Preset::Small.output_size([2560, 1080]), [1138, 480]);
    assert_eq!(Preset::High.output_size([701, 401]), [702, 402]);
    assert_eq!(Preset::Lossless.output_size([701, 401]), [701, 401]);
    let discord = Preset::Discord.per_minute(true, [1920, 1080], 60);
    assert!(discord.contains("12.2 MB"), "{discord}");
    let rates = [30, 60].map(|rate| Preset::Lossless.per_minute(false, [1920, 1080], rate));
    assert_ne!(rates[0], rates[1]);
}

#[test]
fn frames_are_counted_from_either_recorder() {
    let ffmpeg = "frame=10\ndup_frames=1\nprogress=continue\nframe=119\ndup_frames=4\n";
    let expected = |dropped| Frames {
        expected: 120,
        dropped,
    };
    assert_eq!(count(ffmpeg.as_bytes(), 2., 60), expected(5));
    let gstreamer = "/GstPipeline:p/GstVideoRate:videorate0: duplicate = 7\n\
        /GstPipeline:p/GstQueue:q: duplicate = 90\n";
    assert_eq!(count(gstreamer.as_bytes(), 2., 60), expected(7));
    assert_eq!(count("".as_bytes(), 2., 60), expected(0));
}

#[test]
fn captures_never_replace_a_file() {
    let folder = folder("files");
    let first = files::reserve(folder.path(), "stamp", "png").unwrap();
    let second = files::reserve(folder.path(), "stamp", "png").unwrap();
    assert!(first.ends_with("Capture_stamp.png"));
    assert!(second.ends_with("Capture_stamp_1.png"));
    let private = folder.path().join("private");
    files::write_private(&private, b"1").unwrap();
    assert!(files::write_private(&private, b"2").is_err());
    assert_eq!(std::fs::read(&private).unwrap(), b"1");
}

#[test]
fn a_picture_is_placed_and_stretched_inside_another() {
    let mut whole = Picture::black(4, 2);
    let mut dot = Picture::black(1, 1);
    dot.rgba = vec![1, 2, 3, 255];
    whole.place(&dot, [2, 0, 4, 2]);
    let row = [0, 0, 0, 255, 0, 0, 0, 255, 1, 2, 3, 255, 1, 2, 3, 255];
    assert_eq!(whole.rgba, row.repeat(2));
}

#[test]
fn every_format_is_what_it_says() {
    let mut picture = Picture::black(33, 21);
    picture.rgba[0] = 200;
    for (format, start) in Format::ALL.into_iter().zip([
        &b"\x89PNG"[..],
        b"\xff\xd8\xff",
        b"\xff\xd8\xff",
        b"BM",
        b"GIF89a",
    ]) {
        let bytes = encode(&picture, format).unwrap();
        assert!(bytes.starts_with(start), "{format:?}");
    }
}

#[test]
fn languages_are_found_and_english_is_read_last() {
    assert!(ocr::valid_code("script/Latin") && ocr::valid_code("por"));
    assert!(!ocr::valid_code("../eng") && !ocr::valid_code("script/../eng"));
    let listing = "List of available languages in \"/a \"b\"/\" (1):\neng\n";
    assert_eq!(ocr::native_folder(listing), Some("/a \"b\"/".into()));
    let folder = folder("models");
    let model = |code: &str| Model {
        code: code.into(),
        file: format!("/models/{code}").into(),
    };
    let models = ["eng", "ell", "por", "script/Latin"].map(model);
    let codes = ocr::prepare(folder.path(), &models).unwrap();
    assert_eq!(codes, "por+script/Latin+ell+eng");
    let link = folder.path().join("script/Latin.traineddata");
    assert_eq!(
        std::fs::read_link(link).unwrap(),
        PathBuf::from("/models/script/Latin")
    );
    assert!(
        PACKS
            .iter()
            .all(|p| ocr::valid_code(p.code) && p.sha256.len() == 64)
    );
    assert!(ocr_packs::find("por").unwrap().matches("portug"));
}

#[test]
fn text_on_a_picture_is_read() {
    if !ocr::available() {
        return;
    }
    let output = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg("color=white:size=640x120,drawtext=text='Hello Hexface':fontsize=56:x=40:y=30")
        .args(["-frames:v", "1", "-pix_fmt", "rgba", "-f", "rawvideo", "-"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let picture = Picture {
        width: 640,
        height: 120,
        rgba: output.stdout,
    };
    let models = ocr::models(|| false).unwrap();
    let text = ocr::read(&picture, &models, || false).unwrap();
    assert!(text.contains("Hello Hexface"), "{text}");
    assert!(ocr::read(&picture, &models, || true).is_err());
}

#[test]
fn messages_are_translated_around_their_details() {
    i18n::set_language(Language::PortugueseBrazil);
    assert_eq!(tr("Save"), "Salvar");
    assert_ne!(
        i18n::error("Recording failed: x.mkv"),
        "Recording failed: x.mkv"
    );
    assert!(i18n::error("Recording failed: x.mkv").ends_with(": x.mkv"));
    assert_eq!(
        Language::from_locale("pt_PT.UTF-8"),
        Some(Language::PortuguesePortugal)
    );
    assert_eq!(Language::from_locale("de_DE"), None);
}

/// Records the screen in every way the settings and the selection allow.
#[test]
fn a_real_screen_is_recorded() {
    let Some(folder) = std::env::var_os(LIVE).map(PathBuf::from) else {
        return;
    };
    let shot = Shot::take().unwrap();
    let [width, height] = shot.size();
    let whole = area(0, 0, width, height);
    let part = area(101, 51, 641, 361);
    for (name, quality, area, sound) in [
        ("whole", Preset::Discord, whole, true),
        ("part", Preset::High, part, false),
        ("lossless", Preset::Lossless, part, true),
        ("tiny", Preset::Small, self::area(8, 8, 90, 70), false),
    ] {
        let request = Request {
            output: shot.output.clone(),
            area,
            sound,
            pointer: true,
            quality,
            folder: folder.clone(),
            rate: 60,
        };
        let mut recording = Recording::start(request, shot.wayland, name).unwrap();
        std::thread::sleep(Duration::from_secs(2));
        assert!(!recording.ended(), "{name}");
        let saved = recording.finish().unwrap();
        println!("{name}: {:?} {:?}", saved.path, saved.frames);
        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_name,width,height",
            ])
            .args(["-of", "csv=p=0"])
            .arg(&saved.path)
            .output()
            .unwrap();
        let streams = String::from_utf8_lossy(&probe.stdout).into_owned();
        let [w, h] = quality.output_size([area.width, area.height]);
        assert!(streams.contains(&format!("{w},{h}")), "{name}: {streams}");
        assert_eq!(
            streams.lines().count(),
            1 + usize::from(sound),
            "{name}: {streams}"
        );
        assert!(saved.frames.expected > 60, "{name}: {:?}", saved.frames);
        assert!(
            saved.frames.dropped * 10 < saved.frames.expected,
            "{name}: {:?}",
            saved.frames
        );
    }
}

#[test]
fn a_drag_selects_and_an_edge_resizes() {
    let size = [1000, 800];
    let (drag, resizing) = Drag::start(None, [100.4, 50.], 10.);
    assert!(!resizing);
    assert_eq!(drag.area([20., 90.6], size), Some(area(20, 50, 81, 41)));
    assert_eq!(drag.area([101., 51.], size), None);
    assert_eq!(drag.area([-50., 2000.], size), Some(area(0, 50, 101, 750)));
    let old = area(100, 100, 200, 100);
    let (drag, resizing) = Drag::start(Some(old), [305., 150.], 10.);
    assert!(resizing);
    assert_eq!(
        drag.area([400., 700.], size),
        Some(area(100, 100, 300, 100))
    );
    let (drag, _) = Drag::start(Some(old), [95., 205.], 10.);
    assert_eq!(drag.area([50., 300.], size), Some(area(50, 100, 250, 200)));
    assert!(!Drag::start(Some(old), [200., 150.], 10.).1);
    assert!(!Drag::start(Some(old), [320., 150.], 10.).1);
}

#[test]
fn window_positions_become_picture_pixels() {
    let view = View::new([1920, 1080], [3840, 2160]);
    assert_eq!(view.point([10., 20.]), [20., 40.]);
    assert_eq!(view.point([-5., 5000.]), [0., 2160.]);
    assert_eq!(view.bounds(area(20, 40, 100, 200)), [10., 20., 60., 120.]);
    let view = View::new([1000, 1000], [1000, 500]);
    assert_eq!(view.point([0., 250.]), [0., 0.]);
}

#[test]
fn the_recording_window_stays_out_of_the_video() {
    let own = area(0, 0, 1920, 1080);
    let next = area(1920, 0, 1280, 720);
    let pill = [200, 50];
    let place = |recorded, screens: &[Area]| beside(recorded, screens, pill, 10);
    assert_eq!(place(area(100, 100, 400, 300), &[own]), Some([200, 410]));
    assert_eq!(place(area(100, 700, 400, 380), &[own]), Some([200, 640]));
    assert_eq!(place(own, &[own]), None);
    assert_eq!(place(own, &[own, next]), Some([2460, 660]));
}

#[test]
fn only_plain_capture_commands_are_replaced() {
    let words = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();
    let same = |command: &str| launch::shortcut(words(command)) == words(command);
    for command in [
        "snappy --version",
        "xfce4-screenshooter -f",
        "flameshot gui",
        "/opt/snappy-x",
    ] {
        assert!(same(command), "{command}");
    }
    assert_eq!(
        launch::application(words("xfce4-screenshooter")),
        words("xfce4-screenshooter")
    );
}
