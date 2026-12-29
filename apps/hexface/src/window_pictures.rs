//! Module: hexface.window_pictures
//! Purpose: Give the taskbar the small pictures of windows that the window switcher takes.
//! Created: 2026-12-23
//! Architecture: The switcher of the session keeps the pictures, also of minimized windows. The
//! taskbar runs in another process, so it names the windows and a private folder in a request:
//! on Wayland to the session's socket, on X11 in a property of the switcher's window. The
//! switcher writes one file for each picture and then sends a word to the socket in the folder.
use crate::{
    geometry::PixelDimensions,
    surface::{CpuSurface, RgbaPixel},
    switcher_card::reduced,
    window_requests,
};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::{fs::DirBuilderExt, net::UnixDatagram},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};
use x11rb::{
    connection::Connection,
    protocol::xproto::{AtomEnum, ConnectionExt as _, PropMode},
    wrapper::ConnectionExt as _,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// The verb of the request on Wayland.
pub const REQUEST: &str = "pictures";
/// On the X11 root the switcher's window, and on that window the request.
pub const PROPERTY: &str = "_HEXFACE_PICTURES";
/// How long the taskbar waits. Without an answer it shows icons.
const PATIENCE: Duration = Duration::from_millis(400);
const DONE: &str = "done";
const PIXEL: usize = 4;
/// Width and height come before the pixels in a file.
const HEADER: usize = 8;
/// More windows than this do not fit in a popup.
const MOST_WINDOWS: usize = 64;
const PRIVATE: u32 = 0o700;

/// What the taskbar asks for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    folder: PathBuf,
    /// The largest size of a picture in pixels.
    most: [u32; 2],
    windows: Vec<u32>,
}

impl Request {
    /// The fields of a request in the order of `parse`.
    fn fields(&self) -> Option<Vec<String>> {
        let numbers = self.most.iter().chain(&self.windows);
        let folder = self.folder.to_str()?.to_owned();
        let numbers = numbers.map(ToString::to_string);
        Some([folder].into_iter().chain(numbers).collect())
    }

    pub fn parse(fields: &[&str]) -> Option<Self> {
        let (folder, numbers) = fields.split_first()?;
        let numbers = numbers.iter().map(|number| number.parse().ok());
        let numbers: Vec<u32> = numbers.collect::<Option<_>>()?;
        let (most, windows) = numbers.split_first_chunk()?;
        (windows.len() <= MOST_WINDOWS).then(|| Self {
            folder: PathBuf::from(folder),
            most: *most,
            windows: windows.to_vec(),
        })
    }

    /// Writes the pictures that `picture` has and tells the taskbar.
    pub fn answer(&self, mut picture: impl FnMut(u32) -> Option<CpuSurface>) {
        for window in &self.windows {
            let small = picture(*window)
                .and_then(|image| reduced(&image, image.dimensions().bounds(), self.most).ok());
            if let Some(image) = small {
                // The taskbar may have stopped waiting and removed the folder.
                let _ = fs::write(self.folder.join(window.to_string()), encoded(&image));
            }
        }
        if let Ok(socket) = UnixDatagram::unbound() {
            let _ = socket.send_to(&[1], self.folder.join(DONE));
        }
    }
}

fn encoded(image: &CpuSurface) -> Vec<u8> {
    let size = image.dimensions();
    let mut bytes = Vec::with_capacity(HEADER + image.pixels().len() * PIXEL);
    bytes.extend(size.width().to_le_bytes());
    bytes.extend(size.height().to_le_bytes());
    for pixel in image.pixels() {
        bytes.extend([pixel.red, pixel.green, pixel.blue, pixel.alpha]);
    }
    bytes
}

fn decoded(bytes: &[u8]) -> Option<CpuSurface> {
    let (header, pixels) = bytes.split_at_checked(HEADER)?;
    let edge = |at: usize| Some(u32::from_le_bytes(header[at..at + 4].try_into().ok()?));
    let size = PixelDimensions::new(edge(0)?, edge(4)?).ok()?;
    let mut image = CpuSurface::new(size, RgbaPixel::TRANSPARENT).ok()?;
    if pixels.len() != image.pixels().len() * PIXEL {
        return None;
    }
    for (index, pixel) in (0..).zip(pixels.chunks_exact(PIXEL)) {
        let color = RgbaPixel::new(pixel[0], pixel[1], pixel[2], pixel[3]);
        let place = (index % size.width(), index / size.width());
        image.set_pixel(place.0, place.1, color).ok()?;
    }
    Some(image)
}

/// The pictures that the session has of these windows, none of them larger than `most` pixels.
pub fn take(windows: &[u32], most: [u32; 2], wayland: bool) -> Result<BTreeMap<u32, CpuSurface>> {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or("No runtime directory")?;
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    let name = format!("hexface-pictures-{}-{number}", std::process::id());
    let folder = Path::new(&runtime).join(name);
    fs::DirBuilder::new().mode(PRIVATE).create(&folder)?;
    let request = Request {
        folder: folder.clone(),
        most,
        windows: windows.iter().copied().take(MOST_WINDOWS).collect(),
    };
    let result = exchange(&request, wayland);
    let removed = fs::remove_dir_all(&folder);
    let pictures = result?;
    removed?;
    Ok(pictures)
}

fn exchange(request: &Request, wayland: bool) -> Result<BTreeMap<u32, CpuSurface>> {
    let socket = UnixDatagram::bind(request.folder.join(DONE))?;
    socket.set_read_timeout(Some(PATIENCE))?;
    let fields = request.fields().ok_or("Unusable runtime directory")?;
    let fields: Vec<_> = fields.iter().map(String::as_str).collect();
    if wayland {
        let session = std::env::var_os(window_requests::SOCKET).ok_or("No window service")?;
        let request: Vec<_> = [REQUEST].into_iter().chain(fields).collect();
        window_requests::send(Path::new(&session), &request)?;
    } else {
        ask_x11(&window_requests::request_text(&fields))?;
    }
    socket.recv(&mut [0])?;
    let read = |window: &u32| {
        let bytes = fs::read(request.folder.join(window.to_string())).ok()?;
        Some((*window, decoded(&bytes)?))
    };
    Ok(request.windows.iter().filter_map(read).collect())
}

fn ask_x11(request: &str) -> Result<()> {
    let (connection, screen) = x11rb::connect(None)?;
    let root = connection.setup().roots[screen].root;
    let atom = connection.intern_atom(false, PROPERTY.as_bytes())?;
    let atom = atom.reply()?.atom;
    let found = connection.get_property(false, root, atom, AtomEnum::WINDOW, 0, 1)?;
    let found = found.reply()?;
    let service = found.value32().and_then(|mut windows| windows.next());
    let service = service.ok_or("No window switcher")?;
    connection
        .change_property8(
            PropMode::REPLACE,
            service,
            atom,
            AtomEnum::STRING,
            request.as_bytes(),
        )?
        .check()?;
    Ok(())
}

#[cfg(test)]
#[test]
fn a_request_and_its_pictures_arrive_as_they_were_sent() {
    let folder = std::env::temp_dir().join(format!("hexface-pictures-{}", std::process::id()));
    fs::create_dir_all(&folder).unwrap();
    let request = Request {
        folder: folder.clone(),
        most: [4, 3],
        windows: vec![7, 9],
    };
    let fields = request.fields().unwrap();
    let fields: Vec<_> = fields.iter().map(String::as_str).collect();
    assert_eq!(Request::parse(&fields), Some(request.clone()));
    assert_eq!(Request::parse(&fields[..2]), None);

    let socket = UnixDatagram::bind(folder.join(DONE)).unwrap();
    let blue = RgbaPixel::new(1, 2, 200, 255);
    let large = CpuSurface::new(PixelDimensions::new(8, 6).unwrap(), blue).unwrap();
    request.answer(|window| (window == 9).then(|| large.clone()));
    assert_eq!(socket.recv(&mut [0]).unwrap(), 1);
    assert!(!folder.join("7").exists());
    let small = decoded(&fs::read(folder.join("9")).unwrap()).unwrap();
    assert_eq!(small.dimensions(), PixelDimensions::new(4, 3).unwrap());
    assert_eq!(small.pixel(3, 2).unwrap(), blue);
    assert!(decoded(&[1, 0, 0, 0, 1, 0, 0, 0, 5]).is_none());
    fs::remove_dir_all(&folder).unwrap();
}
