//! Module: hexface.hex_desktop.transfer_completion
//! Purpose: Observe local file-operation completion without confusing backend admission with I/O.
//! Created: 2026-12-11
//! Architecture: Before dispatch, bounded descriptor-backed source trees capture regular files,
//! directories and literal symlinks. Read-only destination comparisons retain source descriptors
//! through moves; no source deletion, overwrites or operation retries are performed here.
use super::{dnd::Action, icon_metadata::Stamp, transfers::Plan};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom},
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::{Path, PathBuf},
};
const MAX_NODES: usize = 512;
const MAX_DEPTH: usize = 16;
const CHUNK: usize = 64 * 1024;
const NOFOLLOW: i32 = 0x20000;
const DIRECTORY: i32 = 0x10000;
const NONBLOCK: i32 = 0x800;
const MAX_OBSERVED_BYTES: u64 = 8 * 1024 * 1024 * 1024;

fn bad(message: impl ToString) -> io::Error {
    io::Error::other(message.to_string())
}

enum Contents {
    File(File, [u8; 32]),
    Directory(File, BTreeMap<OsString, Node>),
    Link(PathBuf),
}

struct Node {
    path: PathBuf,
    stamp: Stamp,
    contents: Contents,
}

pub struct Witness {
    plan: Plan,
    roots: Vec<(PathBuf, Node)>,
    destination: File,
    destination_stamp: Stamp,
}

impl Witness {
    pub fn capture(plan: Plan, current: impl Fn() -> bool) -> io::Result<Self> {
        plan.current()?;
        if !matches!(plan.action, Action::Copy | Action::Move) {
            return Err(bad("Completion observation supports local copy/move only"));
        }
        let destination = plan
            .destination
            .path
            .as_ref()
            .ok_or_else(|| bad("Missing completion destination"))?;
        let mut roots = vec![];
        let mut count = 0;
        let mut bytes = 0;
        let expected = Stamp::of(&fs::metadata(destination)?);
        let directory = open(&fs::canonicalize(destination)?, true)?;
        if Stamp::of(&directory.metadata()?) != expected {
            return Err(bad("Destination directory changed while pinning"));
        }
        let mut names = BTreeSet::new();
        for source in &plan.sources {
            let path = source
                .path
                .as_ref()
                .ok_or_else(|| bad("Completion observation requires literal local paths"))?;
            let name = path
                .file_name()
                .ok_or_else(|| bad("Missing source basename"))?;
            let target = destination.join(name);
            if !names.insert(name.to_os_string()) {
                return Err(bad("Different sources share a destination basename"));
            }
            match fs::symlink_metadata(&target) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                _ => {
                    return Err(bad(
                        "Destination collision requires file-manager confirmation; native completion cannot infer a renamed target",
                    ));
                }
            }
            roots.push((
                target,
                Node::capture(path, 0, &mut count, &mut bytes, &current)?,
            ));
        }
        let witness = Self {
            plan,
            roots,
            destination: directory,
            destination_stamp: expected,
        };
        witness.before_dispatch(&current)?;
        Ok(witness)
    }

    pub fn before_dispatch(&self, current: impl Fn() -> bool) -> io::Result<()> {
        self.plan.current()?;
        self.destination_current()?;
        for (path, node) in &self.roots {
            let name = path
                .file_name()
                .ok_or_else(|| bad("Missing destination basename"))?;
            match fs::symlink_metadata(pinned(&self.destination).join(name)) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                _ => return Err(bad("Destination collision appeared before dispatch")),
            }
            node.original(&current)?;
        }
        Ok(())
    }

    pub fn ready(&mut self, current: impl Fn() -> bool) -> io::Result<bool> {
        self.destination_current()?;
        let copy = self.plan.action == Action::Copy;
        let root = pinned(&self.destination);
        let mut destinations = BTreeSet::new();
        for (path, node) in &mut self.roots {
            if !current() {
                return Err(bad("Completion observation cancelled"));
            }
            if copy {
                node.original(&current)?;
            }
            let name = path
                .file_name()
                .ok_or_else(|| bad("Missing destination basename"))?;
            if let Ok(metadata) = fs::symlink_metadata(root.join(name)) {
                let stamp = Stamp::of(&metadata);
                if !destinations.insert((stamp.0, stamp.1)) {
                    return Err(bad(
                        "Multiple source roots resolve to one destination entry",
                    ));
                }
            }
            if !node.matches(&root.join(name), copy, &current)? {
                return Ok(false);
            }
            if copy {
                node.original(&current)?;
            }
            if self.plan.action == Action::Move {
                match fs::symlink_metadata(&node.path) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                    _ => return Ok(false),
                }
            }
        }
        self.destination_current()?;
        if !current() {
            return Err(bad("Completion observation cancelled or timed out"));
        }
        Ok(true)
    }

    fn destination_current(&self) -> io::Result<()> {
        self.plan.destination.current()?;
        let file = Stamp::of(&self.destination.metadata()?);
        let path = self
            .plan
            .destination
            .path
            .as_ref()
            .ok_or_else(|| bad("Missing destination directory"))?;
        let current = Stamp::of(&fs::metadata(path)?);
        if (file.0, file.1, file.3)
            != (
                self.destination_stamp.0,
                self.destination_stamp.1,
                self.destination_stamp.3,
            )
            || (current.0, current.1, current.3) != (file.0, file.1, file.3)
        {
            return Err(bad("Pinned destination directory was replaced"));
        }
        Ok(())
    }
}

fn open(path: &Path, directory: bool) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(NOFOLLOW | NONBLOCK | if directory { DIRECTORY } else { 0 })
        .open(path)
}

fn pinned(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

/// Fingerprint a regular descriptor from offset zero with finite byte/cancellation bounds.
/// The independent Rust SHA-256 follows FIPS 180-4 sections 4.2.2, 5.3.3 and 6.2;
/// this is a file-content receipt, with no authentication or certification claim.
pub fn content_digest(
    file: &mut File,
    limit: u64,
    current: impl Fn() -> bool,
) -> io::Result<[u8; 32]> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || limit > MAX_OBSERVED_BYTES || metadata.len() > limit {
        return Err(bad("File fingerprint exceeds its bounds"));
    }
    file.seek(SeekFrom::Start(0))?;
    let mut hash = Digest::new();
    let mut buffer = vec![0u8; CHUNK];
    let mut bytes = 0u64;
    loop {
        if !current() {
            return Err(bad("File fingerprint cancelled or timed out"));
        }
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        bytes = bytes
            .checked_add(count as u64)
            .ok_or_else(|| bad("Fingerprint byte overflow"))?;
        if bytes > limit {
            return Err(bad("File grew beyond fingerprint bounds"));
        }
        hash.update(&buffer[..count]);
    }
    Ok(hash.finish())
}

const HASH_BLOCK: usize = 64;
const HASH_WORD_BYTES: usize = 4;
const HASH_WORDS: usize = 8;
const HASH_LENGTH_AT: usize = 56;
const ROUND_CONSTANTS: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];
const INITIAL_HASH: [u32; HASH_WORDS] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];
const SMALL_SIGMA0: [u32; 3] = [7, 18, 3];
const SMALL_SIGMA1: [u32; 3] = [17, 19, 10];
const LARGE_SIGMA0: [u32; 3] = [2, 13, 22];
const LARGE_SIGMA1: [u32; 3] = [6, 11, 25];

struct Digest {
    state: [u32; HASH_WORDS],
    block: [u8; HASH_BLOCK],
    used: usize,
    bytes: u64,
}

impl Digest {
    fn new() -> Self {
        Self {
            state: INITIAL_HASH,
            block: [0; HASH_BLOCK],
            used: 0,
            bytes: 0,
        }
    }

    fn update(&mut self, mut bytes: &[u8]) {
        self.bytes += bytes.len() as u64;
        while !bytes.is_empty() {
            let count = bytes.len().min(HASH_BLOCK - self.used);
            self.block[self.used..self.used + count].copy_from_slice(&bytes[..count]);
            self.used += count;
            bytes = &bytes[count..];
            if self.used == HASH_BLOCK {
                self.compress();
                self.used = 0;
            }
        }
    }

    fn compress(&mut self) {
        let mut words = [0u32; ROUND_CONSTANTS.len()];
        for (i, b) in self.block.chunks_exact(HASH_WORD_BYTES).enumerate() {
            words[i] = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        }
        let initial_words = HASH_BLOCK / HASH_WORD_BYTES;
        for i in initial_words..words.len() {
            let x = words[i - 15];
            let y = words[i - 2];
            let a = x.rotate_right(SMALL_SIGMA0[0])
                ^ x.rotate_right(SMALL_SIGMA0[1])
                ^ (x >> SMALL_SIGMA0[2]);
            let b = y.rotate_right(SMALL_SIGMA1[0])
                ^ y.rotate_right(SMALL_SIGMA1[1])
                ^ (y >> SMALL_SIGMA1[2]);
            words[i] = words[i - initial_words]
                .wrapping_add(a)
                .wrapping_add(words[i - 7])
                .wrapping_add(b);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..words.len() {
            let s1 = e.rotate_right(LARGE_SIGMA1[0])
                ^ e.rotate_right(LARGE_SIGMA1[1])
                ^ e.rotate_right(LARGE_SIGMA1[2]);
            let choose = (e & f) ^ (!e & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(choose)
                .wrapping_add(ROUND_CONSTANTS[i])
                .wrapping_add(words[i]);
            let s0 = a.rotate_right(LARGE_SIGMA0[0])
                ^ a.rotate_right(LARGE_SIGMA0[1])
                ^ a.rotate_right(LARGE_SIGMA0[2]);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(majority);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (state, value) in self.state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *state = state.wrapping_add(value);
        }
    }

    fn finish(mut self) -> [u8; HASH_WORDS * HASH_WORD_BYTES] {
        let bits = self.bytes * 8;
        self.update(&[0x80]);
        while self.used != HASH_LENGTH_AT {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        let mut digest = [0u8; HASH_WORDS * HASH_WORD_BYTES];
        for (output, word) in digest.chunks_exact_mut(HASH_WORD_BYTES).zip(self.state) {
            output.copy_from_slice(&word.to_be_bytes());
        }
        digest
    }
}

impl Node {
    fn capture(
        path: &Path,
        depth: usize,
        count: &mut usize,
        bytes: &mut u64,
        current: &dyn Fn() -> bool,
    ) -> io::Result<Self> {
        *count += 1;
        if *count > MAX_NODES || depth > MAX_DEPTH || !current() {
            return Err(bad(
                "Native completion tree exceeds bounds or was cancelled",
            ));
        }
        let metadata = fs::symlink_metadata(path)?;
        let stamp = Stamp::of(&metadata);
        let contents = if metadata.file_type().is_symlink() {
            Contents::Link(fs::read_link(path)?)
        } else if metadata.is_file() {
            *bytes = bytes
                .checked_add(metadata.len())
                .ok_or_else(|| bad("Completion byte budget overflow"))?;
            if *bytes > MAX_OBSERVED_BYTES {
                return Err(bad("Completion observation byte budget exceeded"));
            }
            let mut file = open(path, false)?;
            if Stamp::of(&file.metadata()?) != stamp {
                return Err(bad("Source file changed during capture"));
            }
            let digest = content_digest(&mut file, metadata.len(), current)?;
            if Stamp::of(&file.metadata()?) != stamp {
                return Err(bad("Source changed while fingerprinting"));
            }
            Contents::File(file, digest)
        } else if metadata.is_dir() {
            let directory = open(path, true)?;
            if Stamp::of(&directory.metadata()?) != stamp {
                return Err(bad("Source directory changed during capture"));
            }
            let mut children = BTreeMap::new();
            for entry in fs::read_dir(pinned(&directory))? {
                let entry = entry?;
                let name = entry.file_name();
                let mut child = Self::capture(&entry.path(), depth + 1, count, bytes, current)?;
                child.path = path.join(&name);
                children.insert(name, child);
            }
            Contents::Directory(directory, children)
        } else {
            return Err(bad(
                "Special files do not have a native copy completion witness",
            ));
        };
        if Stamp::at(path).as_ref() != Some(&stamp) {
            return Err(bad("Source entry changed during capture"));
        }
        Ok(Self {
            path: path.into(),
            stamp,
            contents,
        })
    }

    fn original(&self, current: &dyn Fn() -> bool) -> io::Result<()> {
        if !current() || Stamp::at(&self.path).as_ref() != Some(&self.stamp) {
            return Err(bad("Source preimage changed before dispatch"));
        }
        match &self.contents {
            Contents::File(file, _) => {
                if Stamp::of(&file.metadata()?) != self.stamp {
                    return Err(bad("Pinned source changed before dispatch"));
                }
            }
            Contents::Directory(file, children) => {
                if Stamp::of(&file.metadata()?) != self.stamp {
                    return Err(bad("Pinned source directory changed"));
                }
                let names = fs::read_dir(pinned(file))?
                    .take(children.len() + 1)
                    .map(|e| e.map(|e| e.file_name()))
                    .collect::<io::Result<BTreeSet<_>>>()?;
                if names != children.keys().cloned().collect() {
                    return Err(bad("Source directory membership changed"));
                }
                for child in children.values() {
                    child.original(current)?;
                }
            }
            Contents::Link(target) => {
                if fs::read_link(&self.path)? != *target {
                    return Err(bad("Source link changed"));
                }
            }
        }
        Ok(())
    }

    fn matches(&mut self, path: &Path, copy: bool, current: &dyn Fn() -> bool) -> io::Result<bool> {
        if !current() {
            return Err(bad("Completion comparison cancelled"));
        }
        let metadata = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        let before = Stamp::of(&metadata);
        let same = match &mut self.contents {
            Contents::Link(target) => {
                metadata.file_type().is_symlink() && fs::read_link(path)? == *target
            }
            Contents::Directory(_, children) => {
                if !metadata.is_dir() {
                    return Ok(false);
                }
                let directory = open(path, true)?;
                if Stamp::of(&directory.metadata()?) != before {
                    return Ok(false);
                }
                let names = fs::read_dir(pinned(&directory))?
                    .take(children.len() + 1)
                    .map(|e| e.map(|e| e.file_name()))
                    .collect::<io::Result<std::collections::BTreeSet<_>>>()?;
                if names != children.keys().cloned().collect() {
                    return Ok(false);
                }
                for (name, child) in children {
                    if !child.matches(&pinned(&directory).join(name), copy, current)? {
                        return Ok(false);
                    }
                }
                Stamp::of(&directory.metadata()?) == before
            }
            Contents::File(original, digest) => {
                if !metadata.is_file() || metadata.len() != self.stamp.2 {
                    return Ok(false);
                }
                let source_before = Stamp::of(&original.metadata()?);
                if (source_before.2, source_before.4, source_before.5)
                    != (self.stamp.2, self.stamp.4, self.stamp.5)
                {
                    return Err(bad("Source contents changed during operation"));
                }
                let mut target = open(path, false)?;
                if Stamp::of(&target.metadata()?) != before {
                    return Ok(false);
                }
                if copy && (source_before.0, source_before.1) == (before.0, before.1) {
                    return Err(bad("A hard link is not an independent file copy"));
                }
                content_digest(&mut target, self.stamp.2, current)? == *digest
                    && Stamp::of(&original.metadata()?) == source_before
                    && Stamp::of(&target.metadata()?) == before
            }
        };
        Ok(same && Stamp::at(path).as_ref() == Some(&before))
    }
}
