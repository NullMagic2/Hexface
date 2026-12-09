//! Module: hexface.tests.color_gamma
//! Purpose: Independently inspect and alter native gamma ramps in private display fixtures.
//! Created: 2026-12-08
//! Architecture: Installed SDK authenticates a cloned socket; the test alone frames RandR queries.
use hexface::x11::*;
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    time::Duration,
};
pub struct GammaProbe {
    stream: UnixStream,
    op: u8,
}
impl GammaProbe {
    pub fn new(display: &str) -> Self {
        let parsed = X11Display::parse(display).unwrap();
        let stream = UnixStream::connect(parsed.socket_path()).unwrap();
        let sdk = X11Connection::from_stream(
            stream.try_clone().unwrap(),
            parsed.screen,
            None,
            Duration::from_secs(3),
        )
        .unwrap();
        drop(sdk);
        let mut probe = Self { stream, op: 0 };
        let mut body = vec![5, 0, 0, 0];
        body.extend(b"RANDR");
        let r = probe.request(98, 0, body);
        assert_eq!(r[8], 1);
        probe.op = r[9];
        probe
    }
    fn send(&mut self, op: u8, minor: u8, mut body: Vec<u8>) {
        while body.len() % 4 != 0 {
            body.push(0);
        }
        let mut b = vec![op, minor];
        b.extend((((body.len() + 4) / 4) as u16).to_le_bytes());
        b.extend(body);
        self.stream.write_all(&b).unwrap();
    }
    fn request(&mut self, op: u8, minor: u8, body: Vec<u8>) -> Vec<u8> {
        self.send(op, minor, body);
        let mut header = [0; 32];
        self.stream.read_exact(&mut header).unwrap();
        assert_eq!(header[0], 1, "Gamma request failed {header:?}");
        let extra = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize * 4;
        assert!(extra <= 32 * 1024);
        let mut b = header.to_vec();
        b.resize(32 + extra, 0);
        self.stream.read_exact(&mut b[32..]).unwrap();
        b
    }
    pub fn read(&mut self, crtc: u32) -> [Vec<u16>; 3] {
        let r = self.request(self.op, 23, crtc.to_le_bytes().to_vec());
        let size = u16::from_le_bytes(r[8..10].try_into().unwrap()) as usize;
        std::array::from_fn(|c| {
            (0..size)
                .map(|n| {
                    u16::from_le_bytes(
                        r[32 + (c * size + n) * 2..34 + (c * size + n) * 2]
                            .try_into()
                            .unwrap(),
                    )
                })
                .collect()
        })
    }
    pub fn write(&mut self, crtc: u32, channels: &[Vec<u16>; 3]) {
        let mut b = crtc.to_le_bytes().to_vec();
        b.extend((channels[0].len() as u16).to_le_bytes());
        b.extend([0, 0]);
        for c in channels {
            for n in c {
                b.extend(n.to_le_bytes());
            }
        }
        self.send(self.op, 24, b);
        self.request(43, 0, vec![]);
    }
}

impl GammaProbe {
    pub fn output_icc(&mut self, output: u32, bytes: &[u8]) {
        let mut name = vec![12, 0, 0, 0];
        name.extend(b"_ICC_PROFILE");
        let atom = u32::from_le_bytes(self.request(16, 0, name)[8..12].try_into().unwrap());
        let mut body = Vec::new();
        for n in [output, atom, 6] {
            body.extend(n.to_le_bytes());
        }
        body.extend([8, 0, 0, 0]);
        body.extend((bytes.len() as u32).to_le_bytes());
        body.extend(bytes);
        self.send(self.op, 13, body);
        self.request(43, 0, vec![]);
    }
}
