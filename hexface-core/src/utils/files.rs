//! Directory creation and the two distinct freedesktop thumbnail identities.
use hextk::uri_launcher::file_uri_path;
use std::{
    fs, io,
    os::unix::{ffi::OsStrExt, fs::DirBuilderExt},
    path::{Path, PathBuf},
};

/// Percent-encode raw path bytes as a `file://` URI without involving a shell.
pub fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

pub fn mkdir_hierarchy(path: &Path, mode: u32) -> io::Result<()> {
    if path.as_os_str().is_empty() || mode & !0o7777 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "directory path or mode",
        ));
    }
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    match fs::DirBuilder::new().mode(mode).create(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            if path.is_dir() {
                Ok(())
            } else {
                Err(io::ErrorKind::NotADirectory.into())
            }
        }
        r => r,
    }
}
fn flavor(size: &str) -> io::Result<()> {
    if matches!(size, "" | "." | "..") || size.contains(['/', '\0']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "thumbnail size",
        ));
    }
    Ok(())
}

/// Shared thumbnails use the escaped relative URI, not the decoded filename.
pub fn shared_thumbnail_path(uri: &str, size: &str) -> io::Result<Option<PathBuf>> {
    flavor(size)?;
    let Some(path) = file_uri_path(uri) else {
        return Ok(None);
    };
    let Some(dir) = path.parent() else {
        return Ok(None);
    };
    let Some((_, name)) = uri.trim_end_matches('/').rsplit_once('/') else {
        return Ok(None);
    };
    let hash = md5(format!("./{name}").as_bytes());
    Ok(Some(
        dir.join(".sh_thumbnails")
            .join(size)
            .join(format!("{hash}.png")),
    ))
}

/// The personal cache instead keys on the entire URI, including remote hosts.
pub fn cache_paths(home: &Path, cache: &Path, size: &str, uri: &str) -> io::Result<[PathBuf; 2]> {
    if !["normal", "large", "x-large", "xx-large"].contains(&size)
        || !home.is_absolute()
        || !cache.is_absolute()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "thumbnail cache roots or flavor",
        ));
    }
    let name = format!("{}.png", md5(uri.as_bytes()));
    Ok([
        cache.join("thumbnails").join(size).join(&name),
        home.join(".thumbnails").join(size).join(name),
    ])
}
/// RFC 1321 MD5 identifies thumbnail filenames; it is not used as an integrity primitive.
pub fn md5(input: &[u8]) -> String {
    let mut bytes = input.to_vec();
    let bits = (bytes.len() as u64).wrapping_mul(8);
    bytes.push(128);
    while bytes.len() % 64 != 56 {
        bytes.push(0);
    }
    bytes.extend(bits.to_le_bytes());
    let mut h = [0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476];
    let shifts = [
        [7, 12, 17, 22],
        [5, 9, 14, 20],
        [4, 11, 16, 23],
        [6, 10, 15, 21],
    ];
    for block in bytes.chunks_exact(64) {
        let mut words = [0u32; 16];
        for (i, w) in words.iter_mut().enumerate() {
            *w = u32::from_le_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        let [mut a, mut b, mut c, mut d] = h;
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let k = (((i + 1) as f64).sin().abs() * 4294967296.0).floor() as u32;
            let n = b.wrapping_add(
                a.wrapping_add(f)
                    .wrapping_add(k)
                    .wrapping_add(words[g])
                    .rotate_left(shifts[i / 16][i % 4]),
            );
            a = d;
            d = c;
            c = b;
            b = n;
        }
        for (i, v) in [a, b, c, d].into_iter().enumerate() {
            h[i] = h[i].wrapping_add(v);
        }
    }
    h.into_iter()
        .flat_map(u32::to_le_bytes)
        .map(|b| format!("{b:02x}"))
        .collect()
}
