//! Module: hexface.tests.color_fixture
//! Purpose: Build independent small RGB display profiles and checksum-valid monitor identities.
//! Created: 2026-12-08
//! Architecture: Fixed D50 XYZ primaries and curve records are test data, not product parsing.
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
static NEXT: AtomicUsize = AtomicUsize::new(0);
pub struct Directory(pub PathBuf);
impl Directory {
    pub fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "hexface-color-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
pub fn fixed(n: f64) -> [u8; 4] {
    ((n * 65536.0).round() as i32).to_be_bytes()
}
pub fn profile(gamma: Option<u16>, padding: usize) -> Vec<u8> {
    let xyz = |values: [f64; 3]| {
        let mut b = b"XYZ \0\0\0\0".to_vec();
        for v in values {
            b.extend(fixed(v));
        }
        b
    };
    let mut tags = vec![
        (*b"rXYZ", xyz([0.4361, 0.2225, 0.0139])),
        (*b"gXYZ", xyz([0.3851, 0.7169, 0.0971])),
        (*b"bXYZ", xyz([0.1431, 0.0606, 0.7141])),
        (*b"wtpt", xyz([0.9642, 1.0, 0.8249])),
    ];
    for key in [*b"rTRC", *b"gTRC", *b"bTRC"] {
        let mut curve = b"curv\0\0\0\0".to_vec();
        curve.extend(u32::from(gamma.is_some()).to_be_bytes());
        if let Some(gamma) = gamma {
            curve.extend(gamma.to_be_bytes());
        }
        tags.push((key, curve));
    }
    let mut b = vec![0; 128 + 4 + tags.len() * 12];
    b[8] = 2;
    b[12..16].copy_from_slice(b"mntr");
    b[16..20].copy_from_slice(b"RGB ");
    b[20..24].copy_from_slice(b"XYZ ");
    b[36..40].copy_from_slice(b"acsp");
    for (i, n) in [0.9642, 1.0, 0.8249].into_iter().enumerate() {
        b[68 + i * 4..72 + i * 4].copy_from_slice(&fixed(n));
    }
    b[128..132].copy_from_slice(&(tags.len() as u32).to_be_bytes());
    for (i, (name, payload)) in tags.into_iter().enumerate() {
        let at = 132 + i * 12;
        let offset = b.len();
        b[at..at + 4].copy_from_slice(&name);
        b[at + 4..at + 8].copy_from_slice(&(offset as u32).to_be_bytes());
        b[at + 8..at + 12].copy_from_slice(&(payload.len() as u32).to_be_bytes());
        b.extend(payload);
        while b.len() % 4 != 0 {
            b.push(0);
        }
    }
    b.resize(b.len() + padding, 0);
    let size = b.len() as u32;
    b[..4].copy_from_slice(&size.to_be_bytes());
    b
}
pub fn edid(serial: u8) -> Vec<u8> {
    let mut b = vec![0; 128];
    b[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
    b[12] = serial;
    b[127] = 0u8.wrapping_sub(b[..127].iter().fold(0u8, |a, n| a.wrapping_add(*n)));
    b
}
pub fn output(id: u32, name: &str, edid: Option<&[u8]>) -> hexface::color_policy::LiveOutput {
    hexface::color_policy::LiveOutput {
        id,
        name: name.into(),
        identity: hexface::color_policy::DeviceIdentity::capture(name, edid).unwrap(),
        bounds: hexface::PixelRect::new(i64::from(id) * 640, 0, 640, 480).unwrap(),
        scale: hexface::ScaleFactor::default(),
    }
}

pub fn calibration_table(samples: &[u16]) -> Vec<u8> {
    let mut b = b"vcgt\0\0\0\0".to_vec();
    b.extend(0u32.to_be_bytes());
    b.extend(1u16.to_be_bytes());
    b.extend((samples.len() as u16).to_be_bytes());
    b.extend(2u16.to_be_bytes());
    for sample in samples {
        b.extend(sample.to_be_bytes());
    }
    b
}
pub fn with_calibration(mut b: Vec<u8>, tag: Vec<u8>) -> Vec<u8> {
    let n = u32::from_be_bytes(b[128..132].try_into().unwrap()) as usize;
    let end = 132 + n * 12;
    for i in 0..n {
        let at = 132 + i * 12 + 4;
        let old = u32::from_be_bytes(b[at..at + 4].try_into().unwrap());
        b[at..at + 4].copy_from_slice(&(old + 12).to_be_bytes());
    }
    b.splice(end..end, vec![0; 12]);
    let offset = b.len();
    b[end..end + 4].copy_from_slice(b"vcgt");
    b[end + 4..end + 8].copy_from_slice(&(offset as u32).to_be_bytes());
    b[end + 8..end + 12].copy_from_slice(&(tag.len() as u32).to_be_bytes());
    b.extend(tag);
    b[128..132].copy_from_slice(&((n + 1) as u32).to_be_bytes());
    let len = b.len() as u32;
    b[..4].copy_from_slice(&len.to_be_bytes());
    b
}
