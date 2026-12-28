//! A scan records a tree of names relative to directory descriptors. Cleaning
//! reopens the same directories and unlinks only unchanged entries in that tree.
pub mod codex;
use std::{
    ffi::{CStr, CString, OsStr},
    fs::{File, OpenOptions},
    io,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawFd, FromRawFd, IntoRawFd},
    },
    path::{Path, PathBuf},
};

const FLAGS: i32 = libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY | libc::O_CLOEXEC;

fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).custom_flags(FLAGS).open(path)
}

pub fn regular(path: &Path) -> Option<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    (meta.is_file() && meta.nlink() == 1).then_some(file)
}

fn child(parent: &File, name: &CStr) -> io::Result<File> {
    // All child names come from readdir, with "." and ".." excluded.
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), FLAGS | libc::O_RDONLY) };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

fn stat(parent: &File, name: &CStr) -> io::Result<libc::stat> {
    let mut s = std::mem::MaybeUninit::uninit();
    let rc = unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            name.as_ptr(),
            s.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc == 0 {
        Ok(unsafe { s.assume_init() })
    } else {
        Err(io::Error::last_os_error())
    }
}

struct Stream(*mut libc::DIR);
impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            libc::closedir(self.0);
        }
    }
}

fn entries(dir: &File, mut visit: impl FnMut(&CStr)) -> io::Result<()> {
    let fd = dir.try_clone()?.into_raw_fd();
    let stream = unsafe { libc::fdopendir(fd) };
    if stream.is_null() {
        let e = io::Error::last_os_error();
        unsafe {
            libc::close(fd);
        }
        return Err(e);
    }
    let stream = Stream(stream);
    loop {
        // readdir's name is borrowed until the next call on this stream.
        unsafe {
            *libc::__error() = 0;
        }
        let entry = unsafe { libc::readdir(stream.0) };
        if entry.is_null() {
            let e = io::Error::last_os_error();
            return if e.raw_os_error() == Some(0) {
                Ok(())
            } else {
                Err(e)
            };
        }
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        if !matches!(name.to_bytes(), b"." | b"..") {
            visit(name);
        }
    }
}

pub fn subdirs(path: &Path, warnings: &mut u64) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    match open(path) {
        Ok(dir) => {
            if entries(&dir, |n| {
                if stat(&dir, n).is_ok_and(|s| s.st_mode & libc::S_IFMT == libc::S_IFDIR) {
                    dirs.push(path.join(OsStr::from_bytes(n.to_bytes())));
                }
            })
            .is_err()
            {
                *warnings += 1;
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(_) => *warnings += 1,
    }
    dirs
}

#[derive(PartialEq, Eq)]
struct Stamp {
    inode: u64,
    changed: (i64, i64),
    size: i64,
    blocks: i64,
    regular: bool,
}
impl Stamp {
    fn from(s: &libc::stat) -> Self {
        Self {
            inode: s.st_ino,
            changed: (s.st_ctime, s.st_ctime_nsec),
            size: s.st_size,
            blocks: s.st_blocks,
            regular: s.st_mode & libc::S_IFMT == libc::S_IFREG,
        }
    }
    fn bytes(&self) -> u64 {
        self.blocks.max(0) as u64 * 512
    }
}

#[derive(PartialEq, Eq)]
struct Tree {
    inode: u64,
    files: Vec<(CString, Stamp)>,
    dirs: Vec<(CString, Tree)>,
}

#[derive(PartialEq, Eq)]
pub struct Root {
    pub path: PathBuf,
    dev: u64,
    tree: Tree,
    go_marker: Option<Stamp>,
    pub bytes: u64,
}

#[derive(Default)]
pub struct Report {
    pub bytes: u64,
    pub skipped: u64,
}

fn cargo_lock(path: &Path) -> Option<File> {
    let profile = path.parent()?;
    let target = profile.parent()?;
    regular(&target.parent()?.join("Cargo.toml"))?;
    regular(&target.join(".rustc_info.json"))?;
    let lock = regular(&profile.join(".cargo-lock"))?;
    lock.try_lock().ok()?;
    Some(lock)
}

impl Root {
    pub fn scan(path: PathBuf, warnings: &mut u64) -> Option<Self> {
        let dir = match open(&path) {
            Ok(dir) => dir,
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    *warnings += 1;
                }
                return None;
            }
        };
        let Ok(meta) = dir.metadata() else {
            *warnings += 1;
            return None;
        };
        let mut bytes = 0;
        let tree = Tree::scan(&dir, meta.dev(), meta.ino(), 0, warnings, &mut bytes);
        (bytes > 0).then_some(Self {
            path,
            dev: meta.dev(),
            tree,
            go_marker: None,
            bytes,
        })
    }

    pub fn retain_blobs(&mut self, keep: impl Fn(&str) -> bool) {
        self.tree
            .files
            .retain(|(n, s)| s.regular && n.to_str().is_ok_and(&keep));
        self.tree.files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        self.bytes = self.tree.files.iter().map(|(_, s)| s.bytes()).sum();
    }

    pub fn incremental(path: PathBuf) -> Option<Self> {
        let _lock = cargo_lock(&path)?;
        // Object files hard-linked to deps are deliberately excluded by scan.
        let mut root = Self::scan(path, &mut 0)?;
        root.tree.files.clear();
        root.bytes = 0;
        root.tree.dirs.retain_mut(|(name, krate)| {
            if !name.to_str().is_ok_and(|s| {
                s.rsplit_once('-').is_some_and(|(_, h)| {
                    h.len() == 13 && h.bytes().all(|b| b.is_ascii_alphanumeric())
                })
            }) {
                return false;
            }
            krate.files.clear();
            krate.dirs.retain_mut(|(name, session)| {
                if !name.to_bytes().starts_with(b"s-")
                    || name.to_bytes().ends_with(b"-working")
                    || !session.dirs.is_empty()
                {
                    return false;
                }
                session.files.retain(|(n, s)| {
                    s.regular
                        && n.to_str().is_ok_and(|n| {
                            n.ends_with(".o")
                                || n.ends_with(".rmeta")
                                || matches!(
                                    n,
                                    "dep-graph.bin" | "query-cache.bin" | "work-products.bin"
                                )
                        })
                });
                root.bytes += session.files.iter().map(|(_, s)| s.bytes()).sum::<u64>();
                !session.files.is_empty()
            });
            !krate.dirs.is_empty()
        });
        (root.bytes > 0).then_some(root)
    }

    pub fn clean_incremental(&self, result: &mut Report) {
        let Some(_lock) = cargo_lock(&self.path) else {
            result.skipped += 1;
            return;
        };
        if open(&self.path)
            .and_then(|dir| self.tree.clean(&dir, self.dev, result, false))
            .is_err()
        {
            result.skipped += 1;
        }
    }

    pub fn clean(&self, result: &mut Report) {
        if self.go_marker.is_some() && codex::marker(&self.path) != self.go_marker {
            result.skipped += 1;
            return;
        }
        // Keep Go's bucket directories and all non-cache content intact.
        if open(&self.path)
            .and_then(|dir| {
                self.tree
                    .clean(&dir, self.dev, result, self.go_marker.is_none())
            })
            .is_err()
        {
            result.skipped += 1;
        }
    }
}

impl Tree {
    fn scan(
        dir: &File,
        dev: u64,
        inode: u64,
        depth: u8,
        warnings: &mut u64,
        bytes: &mut u64,
    ) -> Self {
        let mut tree = Self {
            inode,
            files: vec![],
            dirs: vec![],
        };
        let read = entries(dir, |name| {
            let Ok(s) = stat(dir, name) else {
                *warnings += 1;
                return;
            };
            if s.st_dev as u64 != dev {
                *warnings += 1;
                return;
            }
            match s.st_mode & libc::S_IFMT {
                libc::S_IFDIR if depth < 96 => {
                    let Ok(sub) = child(dir, name) else {
                        *warnings += 1;
                        return;
                    };
                    if !sub
                        .metadata()
                        .is_ok_and(|m| m.dev() == dev && m.ino() == s.st_ino)
                    {
                        *warnings += 1;
                        return;
                    }
                    let subtree = Tree::scan(&sub, dev, s.st_ino, depth + 1, warnings, bytes);
                    tree.dirs.push((name.into(), subtree));
                }
                // A link itself can be part of an XCFramework. Never follow it.
                libc::S_IFREG | libc::S_IFLNK if s.st_nlink == 1 => {
                    let stamp = Stamp::from(&s);
                    *bytes += stamp.bytes();
                    tree.files.push((name.into(), stamp));
                }
                _ => *warnings += 1,
            }
        });
        if read.is_err() {
            *warnings += 1;
        }
        tree
    }

    fn clean(&self, dir: &File, dev: u64, report: &mut Report, prune: bool) -> io::Result<()> {
        let meta = dir.metadata()?;
        if meta.dev() != dev || meta.ino() != self.inode {
            return Err(io::Error::other("directory changed"));
        }
        for (name, stamp) in &self.files {
            let same = stat(dir, name).is_ok_and(|s| {
                s.st_dev as u64 == dev
                    && s.st_nlink == 1
                    && matches!(s.st_mode & libc::S_IFMT, libc::S_IFREG | libc::S_IFLNK)
                    && Stamp::from(&s) == *stamp
            });
            if same && unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) } == 0 {
                report.bytes += stamp.bytes();
            } else {
                report.skipped += 1;
            }
        }
        for (name, subtree) in &self.dirs {
            let ok = child(dir, name)
                .and_then(|sub| subtree.clean(&sub, dev, report, prune))
                .is_ok()
                && stat(dir, name)
                    .is_ok_and(|s| s.st_dev as u64 == dev && s.st_ino == subtree.inode);
            // AT_REMOVEDIR can never remove a nonempty directory.
            if !ok
                || prune
                    && unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) }
                        != 0
            {
                report.skipped += 1;
            }
        }
        Ok(())
    }
}

impl Root {
    pub fn flat_files(&self) -> Option<Vec<&str>> {
        if !self.tree.dirs.is_empty()
            || self
                .tree
                .files
                .iter()
                .any(|(_, s)| !s.regular || s.size == 0)
        {
            return None;
        }
        self.tree
            .files
            .iter()
            .map(|(name, _)| name.to_str().ok())
            .collect()
    }

    pub fn clean_release(&self, report: &mut Report) {
        let mut remove = || -> io::Result<()> {
            let parent = open(self.path.parent().unwrap())?;
            let name = CString::new(self.path.file_name().unwrap().as_bytes()).unwrap();
            let dir = child(&parent, &name)?;
            let mut count = 0;
            entries(&dir, |_| count += 1)?;
            if self.tree.files.len() != count
                || !self.tree.files.iter().all(|(n, stamp)| {
                    stat(&dir, n).is_ok_and(|s| {
                        s.st_mode & libc::S_IFMT == libc::S_IFREG
                            && s.st_nlink == 1
                            && Stamp::from(&s) == *stamp
                    })
                })
            {
                return Err(io::Error::other("release changed"));
            }
            self.tree.clean(&dir, self.dev, report, true)?;
            if stat(&parent, &name)?.st_ino != self.tree.inode
                || unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) }
                    != 0
            {
                return Err(io::Error::other("could not remove release directory"));
            }
            Ok(())
        };
        if remove().is_err() {
            report.skipped += 1;
        }
    }
}
