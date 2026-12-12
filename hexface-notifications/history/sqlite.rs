//! Minimal single-threaded SQLite boundary for notification history.
//! All SQL comes from this module's caller. Values are bound, never interpolated.
#![allow(unsafe_code)]
use super::Result;
use std::{
    ffi::{CString, c_char, c_int, c_void},
    marker::PhantomData,
    path::Path,
    ptr,
};

type Handle = *mut c_void;
#[link(name = "sqlite3")]
unsafe extern "C" {
    fn sqlite3_open_v2(
        file: *const c_char,
        db: *mut Handle,
        flags: c_int,
        vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close(db: Handle) -> c_int;
    fn sqlite3_busy_timeout(db: Handle, ms: c_int) -> c_int;
    fn sqlite3_limit(db: Handle, category: c_int, limit: c_int) -> c_int;
    fn sqlite3_prepare_v2(
        db: Handle,
        sql: *const c_char,
        len: c_int,
        stmt: *mut Handle,
        tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_finalize(stmt: Handle) -> c_int;
    fn sqlite3_bind_int64(stmt: Handle, n: c_int, value: i64) -> c_int;
    fn sqlite3_bind_text(
        stmt: Handle,
        n: c_int,
        value: *const c_char,
        len: c_int,
        destructor: Option<unsafe extern "C" fn(Handle)>,
    ) -> c_int;
    fn sqlite3_bind_blob(
        stmt: Handle,
        n: c_int,
        value: *const c_void,
        len: c_int,
        destructor: Option<unsafe extern "C" fn(Handle)>,
    ) -> c_int;
    fn sqlite3_step(stmt: Handle) -> c_int;
    fn sqlite3_changes(db: Handle) -> c_int;
    fn sqlite3_column_count(stmt: Handle) -> c_int;
    fn sqlite3_column_int64(stmt: Handle, n: c_int) -> i64;
    fn sqlite3_column_bytes(stmt: Handle, n: c_int) -> c_int;
    fn sqlite3_column_blob(stmt: Handle, n: c_int) -> *const u8;
}

pub struct Db(Handle);
pub enum Bind<'a> {
    Text(&'a str),
    Blob(&'a [u8]),
    Int(i64),
}
pub struct Statement<'a> {
    handle: Handle,
    _db: &'a Db,
    _values: PhantomData<&'a [u8]>,
    row: bool,
}

fn check(status: c_int) -> Result<()> {
    match status {
        0 => Ok(()),
        5 | 6 => Err("notification history busy".into()),
        _ => Err(format!("SQLite notification history error {status}").into()),
    }
}
impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let file = CString::new(path.as_os_str().as_encoded_bytes())?;
        let mut raw = ptr::null_mut();
        // SAFETY: live C string, writable handle slot and default VFS.
        // Read-write only. The caller creates a private regular file first.
        let rc = unsafe { sqlite3_open_v2(file.as_ptr(), &mut raw, 2 | 0x01000000, ptr::null()) };
        if raw.is_null() {
            return Err("notification history unavailable".into());
        }
        let db = Self(raw);
        check(rc)?;
        // SAFETY: open, thread-local connection. SQLITE_LIMIT_LENGTH bounds
        // individual rows even when the user cache already contains large data.
        unsafe {
            check(sqlite3_busy_timeout(raw, 1250))?;
            sqlite3_limit(raw, 0, 4 * 1024 * 1024);
        }
        db.run("PRAGMA trusted_schema=OFF", &[])?;
        Ok(db)
    }

    pub fn prepare<'a>(&'a self, sql: &str, values: &[Bind<'a>]) -> Result<Statement<'a>> {
        let sql = CString::new(sql)?;
        let mut handle = ptr::null_mut();
        // SAFETY: sqlite copies its SQL. The lifetime of the returned statement
        // keeps both the connection and all bound text/blob buffers live until finalize.
        unsafe {
            check(sqlite3_prepare_v2(
                self.0,
                sql.as_ptr(),
                -1,
                &mut handle,
                ptr::null_mut(),
            ))?;
            if handle.is_null() {
                return Err("empty notification query".into());
            }
            let stmt = Statement {
                handle,
                _db: self,
                _values: PhantomData,
                row: false,
            };
            for (index, value) in values.iter().enumerate() {
                let i = c_int::try_from(index + 1)?;
                check(match value {
                    Bind::Text(s) => {
                        sqlite3_bind_text(handle, i, s.as_ptr().cast(), s.len().try_into()?, None)
                    }
                    Bind::Blob(b) => {
                        sqlite3_bind_blob(handle, i, b.as_ptr().cast(), b.len().try_into()?, None)
                    }
                    Bind::Int(n) => sqlite3_bind_int64(handle, i, *n),
                })?;
            }
            Ok(stmt)
        }
    }
    pub fn run(&self, sql: &str, values: &[Bind]) -> Result<bool> {
        let mut stmt = self.prepare(sql, values)?;
        while stmt.next()? {}
        // SAFETY: the statement holds this open handle and no other thread uses it.
        Ok(unsafe { sqlite3_changes(self.0) } > 0)
    }
    pub fn atomic<T>(&self, operation: impl FnOnce() -> Result<T>) -> Result<T> {
        self.run("BEGIN IMMEDIATE", &[])?;
        let result = operation().and_then(|v| {
            self.run("COMMIT", &[])?;
            Ok(v)
        });
        if result.is_err() {
            let _ = self.run("ROLLBACK", &[]);
        }
        result
    }
}
impl Statement<'_> {
    pub fn next(&mut self) -> Result<bool> {
        self.row = false;
        // SAFETY: live statement. No column pointers escape a read.
        match unsafe { sqlite3_step(self.handle) } {
            100 => {
                self.row = true;
                Ok(true)
            }
            101 => Ok(false),
            n => {
                check(n)?;
                Ok(false)
            }
        }
    }
    fn column(&self, n: c_int) -> Result<()> {
        // SAFETY: live prepared statement, no column reads before the first row.
        if self.row && n >= 0 && n < unsafe { sqlite3_column_count(self.handle) } {
            Ok(())
        } else {
            Err("notification row missing".into())
        }
    }
    pub fn int(&self, n: c_int) -> Result<i64> {
        self.column(n)?;
        // SAFETY: validated result and index.
        Ok(unsafe { sqlite3_column_int64(self.handle, n) })
    }
    pub fn bytes(&self, n: c_int) -> Result<Vec<u8>> {
        self.column(n)?;
        // SAFETY: SQLite owns these bytes until the next step, reset, conversion
        // or finalize. Read the blob and its size together and copy immediately.
        unsafe {
            let p = sqlite3_column_blob(self.handle, n);
            let len = usize::try_from(sqlite3_column_bytes(self.handle, n))?;
            if len == 0 {
                return Ok(Vec::new());
            }
            if p.is_null() {
                return Err("unavailable notification data".into());
            }
            Ok(std::slice::from_raw_parts(p, len).to_vec())
        }
    }
    pub fn text(&self, n: c_int) -> Result<String> {
        let s = String::from_utf8(self.bytes(n)?)?;
        if s.contains('\0') {
            return Err("invalid history string".into());
        }
        Ok(s)
    }
}
impl Drop for Statement<'_> {
    fn drop(&mut self) {
        // SAFETY: unique owning wrapper, finalized exactly once.
        unsafe {
            sqlite3_finalize(self.handle);
        }
    }
}
impl Drop for Db {
    fn drop(&mut self) {
        // SAFETY: lifetime checks ensure all statements have already been dropped.
        unsafe {
            sqlite3_close(self.0);
        }
    }
}
