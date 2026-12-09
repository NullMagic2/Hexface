//! Module: hex_toolkit.tests.hidpi_bridge.cursor_probe
//! Purpose: Read the actual X server cursor independently of HexTk's upload/cache code.
//! Created: 2026-11-26
//! Architecture: A bounded unauthenticated client connects only to the private test X socket.
//! X11 and XFixes wire layouts follow the installed Xproto.h and xfixesproto.h definitions.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

const WIRE_WORD: usize = 4;
const HALFWORD: usize = 2;
const REPLY_BYTES: usize = 32;
const REPLY_LENGTH_OFFSET: usize = 4;
const SETUP_PREFIX_BYTES: usize = 8;
const SETUP_REQUEST_BYTES: usize = 12;
const SETUP_VERSION_OFFSET: usize = 2;
const SETUP_LENGTH_OFFSET: usize = 6;
const QUERY_EXTENSION_WORDS: u8 = 4;
const XFIXES_NAME_BYTES: u8 = 6;
const EXTENSION_PRESENT_OFFSET: usize = 8;
const EXTENSION_OPCODE_OFFSET: usize = 9;
const XFIXES_VERSION_WORDS: u8 = 3;
const CURSOR_DIMENSIONS_OFFSET: usize = 12;
const CURSOR_HOTSPOT_OFFSET: usize = 16;
const MAX_REPLY_BYTES: usize = 16 * 1024 * 1024;
const X11_MAJOR: u8 = 11;
const QUERY_EXTENSION: u8 = 98;
const XFIXES_QUERY_VERSION: u8 = 0;
const XFIXES_GET_CURSOR_IMAGE: u8 = 4;
const XFIXES_MAJOR: u32 = 2;
const READ_TIMEOUT: Duration = Duration::from_secs(3);
const XCURSOR_MAGIC: u32 = 0x7275_6358;
const XCURSOR_VERSION: u32 = 0x0001_0000;
const IMAGE_TYPE: u32 = 0xfffd_0002;
const CURSOR_HEADER: u32 = 16;
const TOC_BYTES: u32 = 12;
const IMAGE_HEADER: u32 = 36;
const SIZES: [u32; 4] = [24, 32, 48, 64];

#[derive(Debug, Eq, PartialEq)]
pub struct CursorCapture {
    pub dimensions: [u16; 2],
    pub hotspot: [u16; 2],
    pub first_argb: u32,
}

fn response_data(stream: &mut UnixStream) -> ([u8; REPLY_BYTES], Vec<u8>) {
    let mut header = [0; REPLY_BYTES];
    stream.read_exact(&mut header).unwrap();
    assert_eq!(header[0], 1, "X11 request failed: {header:?}");
    let length = u32::from_le_bytes(
        header[REPLY_LENGTH_OFFSET..REPLY_LENGTH_OFFSET + WIRE_WORD]
            .try_into()
            .unwrap(),
    ) as usize
        * WIRE_WORD;
    assert!(length <= MAX_REPLY_BYTES);
    let mut body = vec![0; length];
    stream.read_exact(&mut body).unwrap();
    (header, body)
}

fn response(stream: &mut UnixStream) -> [u8; REPLY_BYTES] {
    response_data(stream).0
}

pub fn capture(display: &str) -> CursorCapture {
    let number = display.trim_start_matches(':').split('.').next().unwrap();
    let mut stream = UnixStream::connect(format!("/tmp/.X11-unix/X{number}")).unwrap();
    stream.set_read_timeout(Some(READ_TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(READ_TIMEOUT)).unwrap();
    let mut request = [0; SETUP_REQUEST_BYTES];
    request[0] = b'l';
    request[SETUP_VERSION_OFFSET] = X11_MAJOR;
    stream.write_all(&request).unwrap();
    let mut setup = [0; SETUP_PREFIX_BYTES];
    stream.read_exact(&mut setup).unwrap();
    assert_eq!(setup[0], 1, "private server must allow test clients");
    let length = usize::from(u16::from_le_bytes(
        setup[SETUP_LENGTH_OFFSET..SETUP_LENGTH_OFFSET + HALFWORD]
            .try_into()
            .unwrap(),
    )) * WIRE_WORD;
    let mut body = vec![0; length];
    stream.read_exact(&mut body).unwrap();
    stream
        .write_all(&[
            QUERY_EXTENSION,
            0,
            QUERY_EXTENSION_WORDS,
            0,
            XFIXES_NAME_BYTES,
            0,
            0,
            0,
            b'X',
            b'F',
            b'I',
            b'X',
            b'E',
            b'S',
            0,
            0,
        ])
        .unwrap();
    let reply = response(&mut stream);
    assert_eq!(
        reply[EXTENSION_PRESENT_OFFSET], 1,
        "private server needs XFixes"
    );
    let opcode = reply[EXTENSION_OPCODE_OFFSET];
    let mut version = vec![opcode, XFIXES_QUERY_VERSION, XFIXES_VERSION_WORDS, 0];
    version.extend_from_slice(&XFIXES_MAJOR.to_le_bytes());
    version.extend_from_slice(&0u32.to_le_bytes());
    stream.write_all(&version).unwrap();
    response(&mut stream);
    stream
        .write_all(&[opcode, XFIXES_GET_CURSOR_IMAGE, 1, 0])
        .unwrap();
    let (reply, pixels) = response_data(&mut stream);
    let word = |offset| u16::from_le_bytes([reply[offset], reply[offset + 1]]);
    CursorCapture {
        first_argb: u32::from_le_bytes(pixels[..WIRE_WORD].try_into().unwrap()),
        dimensions: [
            word(CURSOR_DIMENSIONS_OFFSET),
            word(CURSOR_DIMENSIONS_OFFSET + HALFWORD),
        ],
        hotspot: [
            word(CURSOR_HOTSPOT_OFFSET),
            word(CURSOR_HOTSPOT_OFFSET + HALFWORD),
        ],
    }
}

/// Distinct native-size fixtures remove system-theme variability. Their nominal canvas and
/// simple hotspots make the expected physical sizes independent of HexTk's image conversion.
pub fn install_theme(root: &Path) {
    let theme = root.join("hextk-d03/cursors");
    std::fs::create_dir_all(&theme).unwrap();
    std::fs::write(
        root.join("hextk-d03/index.theme"),
        "[Icon Theme]\nName=HexTk bridge fixture\nInherits=Adwaita\n",
    )
    .unwrap();
    let mut words = vec![
        XCURSOR_MAGIC,
        CURSOR_HEADER,
        XCURSOR_VERSION,
        SIZES.len() as u32,
    ];
    let mut offset = CURSOR_HEADER + TOC_BYTES * SIZES.len() as u32;
    for size in SIZES {
        words.extend([IMAGE_TYPE, size, offset]);
        offset += IMAGE_HEADER + size * size * WIRE_WORD as u32;
    }
    for size in SIZES {
        words.extend([
            IMAGE_HEADER,
            IMAGE_TYPE,
            size,
            1,
            size,
            size,
            (size + 3) / 6,
            (size + 6) / 12,
            0,
        ]);
        words.extend(std::iter::repeat_n(
            0xff00_ff00 | (size << 16),
            (size * size) as usize,
        ));
    }
    let bytes: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    std::fs::write(theme.join("left_ptr"), bytes).unwrap();
}
