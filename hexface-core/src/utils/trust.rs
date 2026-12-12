//! Content approval for local launchers. No executable bit, xattr, or
//! fallback database can substitute for the user's GVFS metadata.
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    fs::{self, Metadata, OpenOptions},
    io::{self, Read},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::Path,
    ptr,
};
type Handle = *mut c_void;
#[link(name = "glib-2.0")]
unsafe extern "C" {
    fn g_checksum_new(kind: c_int) -> Handle;
    fn g_checksum_update(checksum: Handle, data: *const u8, length: isize);
    fn g_checksum_get_string(checksum: Handle) -> *const c_char;
    fn g_checksum_free(checksum: Handle);
}
#[link(name = "gobject-2.0")]
unsafe extern "C" {
    fn g_object_unref(object: Handle);
}
#[link(name = "gio-2.0")]
unsafe extern "C" {
    fn g_file_new_for_path(path: *const c_char) -> Handle;
    fn g_file_query_writable_namespaces(file: Handle, cancel: Handle, error: *mut Handle)
    -> Handle;
    fn g_file_attribute_info_list_lookup(list: Handle, name: *const c_char) -> Handle;
    fn g_file_attribute_info_list_unref(list: Handle);
    fn g_file_query_info(
        file: Handle,
        attrs: *const c_char,
        flags: c_int,
        cancel: Handle,
        error: *mut Handle,
    ) -> Handle;
    fn g_file_info_get_attribute_string(info: Handle, key: *const c_char) -> *const c_char;
    fn g_file_set_attribute(
        file: Handle,
        key: *const c_char,
        kind: c_int,
        data: Handle,
        flags: c_int,
        cancel: Handle,
        error: *mut Handle,
    ) -> c_int;
}
const KEY: &CStr = c"metadata::xfce-exe-checksum";
const NOFOLLOW: c_int = 1;
const SHA256: c_int = 2;
struct Checksum(Handle);
impl Drop for Checksum {
    fn drop(&mut self) {
        // SAFETY: owns one non-null GChecksum from g_checksum_new.
        unsafe { g_checksum_free(self.0) }
    }
}
fn same(a: &Metadata, b: &Metadata) -> bool {
    a.is_file()
        && b.is_file()
        && a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.len() == b.len()
        && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
}
fn unchanged(path: &Path, before: &Metadata) -> io::Result<()> {
    if !same(before, &fs::symlink_metadata(path)?) {
        return Err(io::Error::other("launcher changed during observation"));
    }
    Ok(())
}
fn snapshot(path: &Path) -> io::Result<(Metadata, String)> {
    // Linux O_NOFOLLOW | O_NONBLOCK also avoids blocking on a swapped FIFO.
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(0o400000 | 0o4000)
        .open(path)?;
    let before = file.metadata()?;
    if !before.is_file() {
        return Err(io::Error::other("launcher must be a regular file"));
    }
    // SAFETY: SHA256 is a valid GChecksumType. The guard frees the checksum
    // after its borrowed hex string is copied, including on read failure.
    let sum = unsafe { g_checksum_new(SHA256) };
    if sum.is_null() {
        return Err(io::Error::other("SHA-256 unavailable"));
    }
    let sum = Checksum(sum);
    let mut buf = [0u8; 32768];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        // SAFETY: n bytes initialized by read, checksum is still open.
        unsafe { g_checksum_update(sum.0, buf.as_ptr(), n as isize) };
    }
    unchanged(path, &before)?;
    // SAFETY: GLib returns a terminated string valid while sum is alive.
    let digest = unsafe { CStr::from_ptr(g_checksum_get_string(sum.0)) }
        .to_str()
        .map_err(io::Error::other)?
        .to_owned();
    Ok((before, digest))
}

pub fn checksum(path: &Path) -> io::Result<String> {
    snapshot(path).map(|(_, hash)| hash)
}

struct Object(Handle);
impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: each Object owns one non-null GFile or GFileInfo reference.
        unsafe { g_object_unref(self.0) }
    }
}
impl Object {
    fn new(raw: Handle) -> io::Result<Self> {
        if raw.is_null() {
            Err(io::Error::other("GVFS metadata query failed"))
        } else {
            Ok(Self(raw))
        }
    }
}
/// Separate storage from hashing so unsupported backends cannot imply approval.
pub trait MetadataStore {
    fn read(&self, path: &Path) -> io::Result<Option<String>>;
    fn write(&self, path: &Path, digest: Option<&str>) -> io::Result<()>;
}
pub struct Gvfs;
impl Gvfs {
    fn file(path: &Path) -> io::Result<Object> {
        let name = CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: the GFile takes a copy. The list owns the lookup result,
        // used only while the list is live. NULL cancellation/error is allowed.
        unsafe {
            let file = Object::new(g_file_new_for_path(name.as_ptr()))?;
            let list = g_file_query_writable_namespaces(file.0, ptr::null_mut(), ptr::null_mut());
            let supported = if list.is_null() {
                false
            } else {
                let found =
                    !g_file_attribute_info_list_lookup(list, c"metadata".as_ptr()).is_null();
                g_file_attribute_info_list_unref(list);
                found
            };
            if !supported {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "GVFS metadata unavailable",
                ));
            }
            Ok(file)
        }
    }
}
impl MetadataStore for Gvfs {
    fn read(&self, path: &Path) -> io::Result<Option<String>> {
        let file = Self::file(path)?;
        // SAFETY: read the borrowed attribute before the owning info drops.
        unsafe {
            let info = Object::new(g_file_query_info(
                file.0,
                KEY.as_ptr(),
                NOFOLLOW,
                ptr::null_mut(),
                ptr::null_mut(),
            ))?;
            let raw = g_file_info_get_attribute_string(info.0, KEY.as_ptr());
            if raw.is_null() {
                return Ok(None);
            }
            Ok(Some(
                CStr::from_ptr(raw)
                    .to_str()
                    .map_err(io::Error::other)?
                    .to_owned(),
            ))
        }
    }
    fn write(&self, path: &Path, digest: Option<&str>) -> io::Result<()> {
        let file = Self::file(path)?;
        let value = digest.map(CString::new).transpose()?;
        // G_FILE_ATTRIBUTE_TYPE_STRING = 1, INVALID = 0 clears the attribute.
        let data = value
            .as_ref()
            .map_or(ptr::null_mut(), |v| v.as_ptr().cast_mut().cast());
        // SAFETY: the string and GFile remain live through this synchronous call.
        let ok = unsafe {
            g_file_set_attribute(
                file.0,
                KEY.as_ptr(),
                i32::from(value.is_some()),
                data,
                NOFOLLOW,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::other("cannot update GVFS launcher approval"));
        }
        Ok(())
    }
}

/// Pass the digest of the content actually reviewed. None revokes approval.
pub fn set_trusted(
    store: &impl MetadataStore,
    path: &Path,
    reviewed: Option<&str>,
) -> io::Result<()> {
    let before = if let Some(expected) = reviewed {
        let (before, actual) = snapshot(path)?;
        if expected != actual {
            return Err(io::Error::other("launcher differs from reviewed content"));
        }
        before
    } else {
        fs::symlink_metadata(path)?
    };
    unchanged(path, &before)?;
    store.write(path, reviewed)?;
    unchanged(path, &before)
}
pub fn is_trusted(store: &impl MetadataStore, path: &Path) -> io::Result<bool> {
    let before = fs::symlink_metadata(path)?;
    if !before.is_file() {
        return Ok(false);
    }
    let Some(expected) = store.read(path)? else {
        return Ok(false);
    };
    let actual = checksum(path)?;
    unchanged(path, &before)?;
    Ok(expected == actual)
}
