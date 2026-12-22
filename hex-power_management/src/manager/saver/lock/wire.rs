//! Linux ancillary data for the lock connection. Only wl_shm pools are
//! sent. Incoming descriptors belong to wl_keyboard.keymap.
use super::*;
use std::{
    collections::VecDeque,
    ffi::{c_int, c_void},
    fs::File,
    io::Write,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::net::UnixStream,
    },
};
#[repr(C)]
struct IoVec {
    data: *mut c_void,
    len: usize,
}
#[repr(C)]
struct Msg {
    name: *mut c_void,
    namelen: u32,
    iov: *mut IoVec,
    count: usize,
    control: *mut c_void,
    length: usize,
    flags: c_int,
}
#[repr(C)]
struct Rights {
    len: usize,
    level: c_int,
    kind: c_int,
    fds: [c_int; 32],
}
unsafe extern "C" {
    fn sendmsg(fd: c_int, msg: *const Msg, flags: c_int) -> isize;
    fn recvmsg(fd: c_int, msg: *mut Msg, flags: c_int) -> isize;
    fn memfd_create(name: *const i8, flags: u32) -> c_int;
}
pub fn memfd(name: &std::ffi::CStr, bytes: &[u8]) -> io::Result<File> {
    use std::io::Seek;
    let fd = unsafe { memfd_create(name.as_ptr(), 1) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.write_all(bytes)?;
    file.rewind()?;
    Ok(file)
}
pub fn frame(pixels: &[u32]) -> io::Result<File> {
    let fd = unsafe { memfd_create(c"hexface-lock".as_ptr(), 1) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: memfd_create returned an owned descriptor and the initialized
    // pixel slice has no padding. wl_shm uses native-endian pixel words.
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.write_all(unsafe {
        std::slice::from_raw_parts(pixels.as_ptr().cast(), size_of_val(pixels))
    })?;
    Ok(file)
}
pub fn word(data: &[u8], i: usize) -> io::Result<u32> {
    Ok(u32::from_ne_bytes(
        data.get(4 * i..4 * i + 4)
            .ok_or_else(|| invalid("lock event truncated"))?
            .try_into()
            .map_err(other)?,
    ))
}
pub struct Wire {
    socket: UnixStream,
    bytes: Vec<u8>,
    pub files: VecDeque<File>,
    next: u32,
}
impl Wire {
    pub fn open(socket: UnixStream) -> io::Result<Self> {
        socket.set_write_timeout(Some(Duration::from_millis(500)))?;
        Ok(Self {
            socket,
            bytes: vec![],
            files: VecDeque::new(),
            next: 2,
        })
    }
    pub fn id(&mut self) -> io::Result<u32> {
        if self.next >= 0xfeffffff {
            return Err(other("lock ID limit"));
        }
        self.next += 1;
        Ok(self.next)
    }
    pub fn send(&mut self, id: u32, op: u32, args: &[u32]) -> io::Result<()> {
        self.packet(id, op, args, None)
    }
    pub fn packet(
        &mut self,
        id: u32,
        op: u32,
        args: &[u32],
        file: Option<&File>,
    ) -> io::Result<()> {
        let mut bytes = vec![];
        for w in [id, ((args.len() + 2) as u32 * 4) << 16 | op]
            .iter()
            .chain(args)
        {
            bytes.extend(w.to_ne_bytes())
        }
        let mut start = 0;
        if let Some(f) = file {
            let mut v = IoVec {
                data: bytes.as_mut_ptr().cast(),
                len: bytes.len(),
            };
            let mut rights = Rights {
                len: std::mem::offset_of!(Rights, fds) + 4,
                level: 1,
                kind: 1,
                fds: [-1; 32],
            };
            rights.fds[0] = f.as_raw_fd();
            let msg = Msg {
                name: std::ptr::null_mut(),
                namelen: 0,
                iov: &mut v,
                count: 1,
                control: std::ptr::from_mut(&mut rights).cast(),
                length: rights.len.next_multiple_of(size_of::<usize>()),
                flags: 0,
            };
            let n = unsafe { sendmsg(self.socket.as_raw_fd(), &msg, 0x4000) };
            if n <= 0 {
                return Err(io::Error::last_os_error());
            }
            start = n as usize;
        }
        self.socket.write_all(&bytes[start..])
    }
    pub fn read(&mut self) -> io::Result<Option<(u32, u32, Vec<u8>)>> {
        loop {
            if self.bytes.len() >= 8 {
                let id = word(&self.bytes, 0)?;
                let head = word(&self.bytes, 1)?;
                let len = (head >> 16) as usize;
                if len < 8 || len % 4 != 0 {
                    return Err(invalid("bad lock event"));
                }
                if self.bytes.len() >= len {
                    let data = self.bytes[8..len].to_vec();
                    self.bytes.drain(..len);
                    return Ok(Some((id, head & 65535, data)));
                }
            }
            let mut data = [0u8; 8192];
            let mut v = IoVec {
                data: data.as_mut_ptr().cast(),
                len: data.len(),
            };
            let mut rights = Rights {
                len: 0,
                level: 0,
                kind: 0,
                fds: [-1; 32],
            };
            let mut msg = Msg {
                name: std::ptr::null_mut(),
                namelen: 0,
                iov: &mut v,
                count: 1,
                control: std::ptr::from_mut(&mut rights).cast(),
                length: size_of::<Rights>(),
                flags: 0,
            };
            // MSG_CMSG_CLOEXEC | MSG_DONTWAIT. Take ownership before any
            // error return so truncated messages cannot leak descriptors.
            let n = unsafe { recvmsg(self.socket.as_raw_fd(), &mut msg, 0x40000040) };
            if n < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::WouldBlock {
                    return Ok(None);
                }
                return Err(e);
            }
            if n == 0 {
                return Err(other("compositor disconnected"));
            }
            if msg.length > 0 {
                if rights.level != 1 || rights.kind != 1 {
                    return Err(invalid("unexpected ancillary data"));
                }
                let count = rights.len.saturating_sub(std::mem::offset_of!(Rights, fds)) / 4;
                for &fd in rights.fds.iter().take(count) {
                    if fd >= 0 {
                        self.files.push_back(unsafe { File::from_raw_fd(fd) })
                    }
                }
                if msg.flags & 8 != 0 || self.files.len() > 32 {
                    return Err(invalid("keymap descriptor limit"));
                }
            }
            self.bytes.extend(&data[..n as usize]);
        }
    }
}
