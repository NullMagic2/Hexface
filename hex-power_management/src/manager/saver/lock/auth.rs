//! The credential crosses a private pipe once. Only the short-lived child
//! loads a PAM stack. No password or username is taken from argv or the bus.
use super::*;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    process::{Child, Command, Stdio},
    ptr::{self, null_mut},
};

const SERVICE: &CStr = c"hexface-screensaver";
const LIMIT: usize = 512;
const TIMEOUT: Duration = Duration::from_secs(30);

pub(super) struct Secret {
    data: [u8; LIMIT],
    len: usize,
}
impl Default for Secret {
    fn default() -> Self {
        Self {
            data: [0; LIMIT],
            len: 0,
        }
    }
}
impl Secret {
    pub fn push(&mut self, c: char) {
        if !c.is_control() && self.len + c.len_utf8() < LIMIT {
            self.len += c.encode_utf8(&mut self.data[self.len..]).len()
        }
    }
    pub fn pop(&mut self) {
        if let Ok(s) = std::str::from_utf8(&self.data[..self.len]) {
            if let Some(c) = s.chars().next_back() {
                let old = self.len;
                self.len -= c.len_utf8();
                wipe(&mut self.data[self.len..old])
            }
        }
    }
    pub fn count(&self) -> usize {
        self.data[..self.len]
            .iter()
            .filter(|&&v| v & 0xc0 != 0x80)
            .count()
    }
    pub fn clear(&mut self) {
        wipe(&mut self.data);
        self.len = 0;
    }
}
fn wipe(bytes: &mut [u8]) {
    for b in bytes {
        unsafe { ptr::write_volatile(b, 0) }
    }
}
impl Drop for Secret {
    fn drop(&mut self) {
        self.clear()
    }
}

#[repr(C)]
struct Message {
    style: c_int,
    text: *const c_char,
}
#[repr(C)]
struct Response {
    value: *mut c_char,
    code: c_int,
}
#[repr(C)]
struct Conversation {
    callback: unsafe extern "C" fn(
        c_int,
        *const *const Message,
        *mut *mut Response,
        *mut c_void,
    ) -> c_int,
    context: *mut c_void,
}
#[repr(C)]
struct Passwd {
    name: *const c_char,
    password: *const c_char,
    uid: u32,
    gid: u32,
    gecos: *const c_char,
    home: *const c_char,
    shell: *const c_char,
}
unsafe extern "C" {
    fn getuid() -> u32;
    fn getpwuid_r(
        uid: u32,
        pwd: *mut Passwd,
        buf: *mut c_char,
        size: usize,
        result: *mut *mut Passwd,
    ) -> c_int;
    fn calloc(count: usize, size: usize) -> *mut c_void;
    fn strdup(s: *const c_char) -> *mut c_char;
    fn free(p: *mut c_void);
    fn prctl(option: c_int, ...) -> c_int;
}
#[link(name = "libpam.so.0", kind = "dylib", modifiers = "+verbatim")]
unsafe extern "C" {
    fn pam_start_confdir(
        service: *const c_char,
        user: *const c_char,
        conversation: *const Conversation,
        conf: *const c_char,
        handle: *mut *mut c_void,
    ) -> c_int;
    fn pam_authenticate(handle: *mut c_void, flags: c_int) -> c_int;
    fn pam_acct_mgmt(handle: *mut c_void, flags: c_int) -> c_int;
    fn pam_get_item(handle: *mut c_void, item: c_int, value: *mut *const c_void) -> c_int;
    fn pam_end(handle: *mut c_void, status: c_int) -> c_int;
}
pub(super) fn protect() -> io::Result<()> {
    // PR_SET_DUMPABLE. Keep secrets out of ordinary crash dumps.
    if unsafe { prctl(4, 0usize, 0usize, 0usize, 0usize) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
pub(super) fn username() -> io::Result<CString> {
    let mut scratch = vec![0u8; 65536];
    let mut pw = std::mem::MaybeUninit::uninit();
    let mut result = null_mut();
    // SAFETY: the returned fields point into scratch until copied.
    unsafe {
        if getpwuid_r(
            getuid(),
            pw.as_mut_ptr(),
            scratch.as_mut_ptr().cast(),
            scratch.len(),
            &mut result,
        ) != 0
            || result.is_null()
            || (*result).name.is_null()
        {
            return Err(other("session account unavailable"));
        }
        Ok(CStr::from_ptr((*result).name).to_owned())
    }
}
pub fn installed() -> bool {
    std::fs::symlink_metadata("/etc/pam.d/hexface-screensaver")
        .is_ok_and(|m| m.is_file() && m.uid() == 0 && m.mode() & 0o022 == 0 && m.len() > 0)
}
struct Answers<'a> {
    user: &'a CStr,
    password: &'a CStr,
    used: bool,
}
unsafe extern "C" fn converse(
    count: c_int,
    msgs: *const *const Message,
    out: *mut *mut Response,
    ctx: *mut c_void,
) -> c_int {
    const ERROR: i32 = 19;
    if !(1..=32).contains(&count) || msgs.is_null() || out.is_null() || ctx.is_null() {
        return ERROR;
    }
    // SAFETY: Linux PAM gives count pointers, and takes ownership of
    // calloc/strdup allocations only when the conversation succeeds.
    unsafe {
        let a = &mut *ctx.cast::<Answers>();
        let responses = calloc(count as usize, size_of::<Response>()).cast::<Response>();
        if responses.is_null() {
            return ERROR;
        }
        for i in 0..count as usize {
            let msg = *msgs.add(i);
            let style = if msg.is_null() { 0 } else { (*msg).style };
            let reply = match style {
                1 if !a.used => {
                    a.used = true;
                    strdup(a.password.as_ptr())
                }
                2 => strdup(a.user.as_ptr()),
                3 | 4 => continue,
                _ => null_mut(),
            };
            if reply.is_null() {
                for j in 0..i {
                    let p = (*responses.add(j)).value;
                    if !p.is_null() {
                        wipe(std::slice::from_raw_parts_mut(
                            p.cast(),
                            CStr::from_ptr(p).to_bytes().len(),
                        ));
                        free(p.cast())
                    }
                }
                free(responses.cast());
                return ERROR;
            }
            (*responses.add(i)).value = reply;
        }
        *out = responses;
    }
    0
}
fn verify(dir: &CStr, password: &CStr) -> io::Result<bool> {
    let user = username()?;
    let mut answers = Answers {
        user: &user,
        password,
        used: false,
    };
    let conv = Conversation {
        callback: converse,
        context: ptr::from_mut(&mut answers).cast(),
    };
    let mut handle = null_mut();
    // SAFETY: PAM calls are synchronous, with all conversation data kept
    // alive through pam_end. Only the fixed session account may succeed.
    unsafe {
        let mut rc = pam_start_confdir(
            SERVICE.as_ptr(),
            user.as_ptr(),
            &conv,
            dir.as_ptr(),
            &mut handle,
        );
        if rc != 0 || handle.is_null() {
            return Ok(false);
        }
        rc = pam_authenticate(handle, 1); // PAM_DISALLOW_NULL_AUTHTOK
        if rc == 0 {
            rc = pam_acct_mgmt(handle, 0)
        }
        let mut identity = ptr::null();
        let verified = rc == 0
            && pam_get_item(handle, 2, &mut identity) == 0
            && !identity.is_null()
            && CStr::from_ptr(identity.cast()) == user.as_c_str();
        Ok(pam_end(handle, rc) == 0 && verified)
    }
}
pub fn helper() -> io::Result<()> {
    protect()?;
    if !installed() {
        return Err(other("no installed PAM policy"));
    }
    // Read unbuffered so stdin does not keep another copy of the secret.
    use std::os::fd::AsFd;
    let input = std::fs::File::from(io::stdin().as_fd().try_clone_to_owned()?);
    respond(c"/etc/pam.d", input, io::stdout())
}
fn respond(directory: &CStr, mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    let mut password = Secret::default();
    let mut header = [0; 2];
    input.read_exact(&mut header)?;
    let len = u16::from_le_bytes(header) as usize;
    if len == 0 || len >= LIMIT {
        return Err(invalid("credential length"));
    }
    input.read_exact(&mut password.data[..len])?;
    let secret = CStr::from_bytes_with_nul(&password.data[..=len]).map_err(other)?;
    if !verify(directory, secret)? {
        return Err(other("authentication denied"));
    }
    password.clear();
    output.write_all(b"verified\n")
}

pub(super) struct Attempt {
    child: Child,
    until: Instant,
    reply: UnixStream,
}
impl Attempt {
    pub fn start(secret: &mut Secret) -> io::Result<Self> {
        let mut cmd = Command::new("/proc/self/exe");
        cmd.arg("--authenticate")
            .env_clear()
            .env("PATH", "/usr/bin:/bin");
        let result = Self::launch(&mut cmd, secret);
        secret.clear();
        result
    }
    pub(super) fn launch(cmd: &mut Command, secret: &Secret) -> io::Result<Self> {
        let (reply, output) = UnixStream::pair()?;
        reply.set_nonblocking(true)?;
        let child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::from(OwnedFd::from(output)))
            .stderr(Stdio::null())
            .spawn()?;
        let mut attempt = Self {
            child,
            reply,
            until: Instant::now() + TIMEOUT,
        };
        let mut input = attempt
            .child
            .stdin
            .take()
            .ok_or_else(|| other("authentication pipe"))?;
        input.write_all(&(secret.len as u16).to_le_bytes())?;
        input.write_all(&secret.data[..secret.len])?;
        Ok(attempt)
    }
    pub fn result(&mut self) -> Option<bool> {
        if Instant::now() >= self.until {
            return Some(false);
        }
        match self.child.try_wait() {
            Ok(None) => None,
            Ok(Some(status)) if status.success() => {
                let mut reply = [0; 9];
                Some(self.reply.read_exact(&mut reply).is_ok() && reply == *b"verified\n")
            }
            _ => Some(false),
        }
    }
}
impl Drop for Attempt {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_pam_account_and_authentication() {
        let root = std::env::temp_dir().join(format!("hexface-private-pam-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let dir = CString::new(root.as_os_str().as_encoded_bytes()).unwrap();
        for (auth, account, want) in [
            ("deny", "permit", false),
            ("permit", "deny", false),
            ("permit", "permit", true),
        ] {
            std::fs::write(
                root.join("hexface-screensaver"),
                format!("auth required pam_{auth}.so\naccount required pam_{account}.so\n"),
            )
            .unwrap();
            let mut reply = Vec::new();
            assert_eq!(
                respond(&dir, &b"\x07\0fixture"[..], &mut reply).is_ok(),
                want
            );
            assert_eq!(reply == b"verified\n", want);
            for bad in [b"\0\0".as_slice(), b"\x03\0x", b"\x02\0x\0"] {
                assert!(respond(&dir, bad, Vec::new()).is_err());
            }
        }
        std::fs::remove_dir_all(root).unwrap()
    }
    #[test]
    fn helper_requires_both_reply_and_exit() {
        for (script, want) in [
            ("cat >/dev/null; exit 0", false),
            ("cat >/dev/null; printf 'verified\\n'; exit 2", false),
            ("cat >/dev/null; printf 'verified\\n'", true),
        ] {
            let mut a =
                Attempt::launch(Command::new("sh").args(["-c", script]), &Secret::default())
                    .unwrap();
            loop {
                if let Some(v) = a.result() {
                    assert_eq!(v, want);
                    break;
                }
                std::thread::sleep(Duration::from_millis(5))
            }
        }
        let mut a = Attempt::launch(Command::new("sleep").arg("5"), &Secret::default()).unwrap();
        a.until = Instant::now();
        assert_eq!(a.result(), Some(false));
    }
}
