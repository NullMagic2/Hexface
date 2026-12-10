//! Small Linux file-runtime boundary: effective access, checked close and fd-pinned publication.
//! No GUI or legacy toolkit ABI is used here.
#![allow(unsafe_code)]
use std::{
    fs::File,
    io,
    os::{
        fd::{AsRawFd, IntoRawFd},
        unix::ffi::OsStrExt,
    },
    path::Path,
};
unsafe extern "C" {
    fn faccessat(fd: i32, path: *const std::ffi::c_char, mode: i32, flags: i32) -> i32;
    fn close(fd: i32) -> i32;
    fn linkat(
        oldfd: i32,
        old: *const std::ffi::c_char,
        newfd: i32,
        new: *const std::ffi::c_char,
        flags: i32,
    ) -> i32;
}
pub fn writable(path: &Path) -> bool {
    let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: a live NUL-terminated path and Linux AT_EACCESS/permission constants.
    unsafe { faccessat(-100, c.as_ptr(), 3, 0x200) == 0 }
}
pub fn close_checked(file: File) -> io::Result<()> {
    let fd = file.into_raw_fd();
    // SAFETY: consume the unique owned descriptor exactly once; never retry close after EINTR.
    if unsafe { close(fd) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
pub fn publish(file: &File, parent: &File, name: &str) -> io::Result<()> {
    let source = std::ffi::CString::new(format!("/proc/self/fd/{}", file.as_raw_fd())).unwrap();
    let name = std::ffi::CString::new(name).map_err(io::Error::other)?;
    // SAFETY: both descriptors stay borrowed/live; follow only our proc fd, and create the validated basename without replacement.
    if unsafe {
        linkat(
            -100,
            source.as_ptr(),
            parent.as_raw_fd(),
            name.as_ptr(),
            0x400,
        )
    } == 0
    {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
