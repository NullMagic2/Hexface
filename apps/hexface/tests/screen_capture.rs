//! Module: hexface.tests.screen_capture
//! Purpose: Verify capture geometry, and read a real off-screen display when one is offered.
//! Created: 2026-12-22
//! Architecture: Geometry runs everywhere. The live check needs HEXFACE_CAPTURE_DIR and an
//! isolated display with PipeWire; it stores pictures there and names its stream for a reader.
use hexface::capture::{Area, Layout, Order, Picture, Screen, stream::Stream};
use std::io::Write;
use std::path::Path;
use std::time::Duration;

const LIVE_SECONDS: u64 = 12;

fn numbered(width: u32, height: u32) -> Picture {
    Picture {
        width,
        height,
        rgba: (0..width * height)
            .flat_map(|n| [n as u8, 0, 0, 255])
            .collect(),
    }
}

#[test]
fn an_area_is_cut_to_the_picture_and_vanishes_outside_it() {
    let area = |x, y, width, height| Area {
        x,
        y,
        width,
        height,
    };
    assert_eq!(area(-5, 2, 10, 4).clipped(8, 5), Some(area(0, 2, 5, 3)));
    assert_eq!(area(8, 0, 4, 4).clipped(8, 8), None);
    assert_eq!(area(i32::MAX, 0, i32::MAX, 1).clipped(8, 8), None);
    assert!(area(1, 1, 2, 2).contains(2, 2));
    assert!(!area(1, 1, 2, 2).contains(3, 2));
}

#[test]
fn cropping_keeps_whole_pixels_in_order() {
    let cut = numbered(4, 3)
        .crop(Area {
            x: 1,
            y: 1,
            width: 2,
            height: 9,
        })
        .unwrap();
    assert_eq!((cut.width, cut.height), (2, 2));
    let red: Vec<u8> = cut.rgba.chunks_exact(4).map(|pixel| pixel[0]).collect();
    assert_eq!(red, [5, 6, 9, 10]);
}

#[test]
fn a_layout_counts_its_padding() {
    let layout = Layout {
        width: 3,
        height: 2,
        stride: 16,
        order: Order::Bgrx,
    };
    assert_eq!(layout.bytes(), 32);
}

#[test]
fn a_live_display_gives_pictures_and_a_stream() {
    let Some(folder) = std::env::var_os("HEXFACE_CAPTURE_DIR") else {
        return;
    };
    let folder = Path::new(&folder);
    let mut screen = Screen::connect().unwrap();
    let outputs = screen.outputs().unwrap();
    println!("wayland {} outputs {outputs:?}", screen.is_wayland());
    for output in &outputs {
        let start = std::time::Instant::now();
        let picture = screen.picture(&output.name, true).unwrap();
        println!("{} read in {:?}", output.name, start.elapsed());
        assert_eq!([picture.width, picture.height], output.pixels);
        assert!(picture.rgba.chunks_exact(4).all(|pixel| pixel[3] == 255));
        let mut file = std::fs::File::create(folder.join(format!("{}.ppm", output.name))).unwrap();
        write!(file, "P6 {} {} 255\n", picture.width, picture.height).unwrap();
        let rgb: Vec<u8> = picture
            .rgba
            .chunks_exact(4)
            .flat_map(|pixel| [pixel[0], pixel[1], pixel[2]])
            .collect();
        file.write_all(&rgb).unwrap();
    }
    let stream = Stream::open(&outputs[0].name, true, 60, false).unwrap();
    assert_eq!(stream.size, outputs[0].pixels);
    std::fs::write(folder.join("node"), stream.node.to_string()).unwrap();
    std::thread::sleep(Duration::from_secs(LIVE_SECONDS));
    assert_eq!(stream.failure(), None);
}
