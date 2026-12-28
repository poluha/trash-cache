//! Only Go build cache entries in dated Codex work directories are disposable.
use super::{Root, Stamp, Tree, child, entries, open, regular, stat, subdirs};
use std::{
    io::Read,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
};

const HEADER: &[u8] = b"This directory holds cached build artifacts from the Go build system.\n";

pub(super) fn marker(path: &Path) -> Option<Stamp> {
    let dir = open(path).ok()?;
    let stamp = Stamp::from(&stat(&dir, c"README").ok()?);
    let mut file = regular(&path.join("README"))?;
    let mut header = [0; HEADER.len()];
    file.read_exact(&mut header).ok()?;
    (header == HEADER && file.metadata().ok()?.ino() == stamp.inode).then_some(stamp)
}

fn hex(name: &[u8]) -> bool {
    name.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn scan(path: PathBuf, warnings: &mut u64) -> Option<Root> {
    let marker = marker(&path)?;
    let dir = open(&path).ok()?;
    let meta = dir.metadata().ok()?;
    let dev = meta.dev();
    let mut tree = Tree {
        inode: meta.ino(),
        files: vec![],
        dirs: vec![],
    };
    let mut bytes = 0;
    // Never descend into fuzz corpora, projects or arbitrary nested directories.
    entries(&dir, |bucket| {
        let prefix = bucket.to_bytes();
        if prefix.len() != 2 || !hex(prefix) {
            return;
        }
        let Ok(sub) = child(&dir, bucket) else { return };
        let Ok(info) = sub.metadata() else { return };
        if info.dev() != dev {
            return;
        }
        let mut files = vec![];
        if entries(&sub, |name| {
            let n = name.to_bytes();
            if n.len() != 66
                || !n.starts_with(prefix)
                || !hex(&n[..64])
                || !matches!(&n[64..], b"-a" | b"-d")
            {
                return;
            }
            if let Ok(s) = stat(&sub, name)
                && s.st_dev as u64 == dev
                && s.st_nlink == 1
                && s.st_mode & libc::S_IFMT == libc::S_IFREG
            {
                let stamp = Stamp::from(&s);
                bytes += stamp.bytes();
                files.push((name.into(), stamp));
            }
        })
        .is_err()
        {
            *warnings += 1;
        }
        if !files.is_empty() {
            tree.dirs.push((
                bucket.into(),
                Tree {
                    inode: info.ino(),
                    files,
                    dirs: vec![],
                },
            ));
        }
    })
    .ok()?;
    (bytes > 0).then_some(Root {
        path,
        dev,
        tree,
        bytes,
        go_marker: Some(marker),
    })
}

pub fn go_caches(home: &Path, warnings: &mut u64) -> Vec<Root> {
    let mut roots = vec![];
    for day in subdirs(&home.join("Documents/Codex"), warnings) {
        let date = day.file_name().unwrap_or_default().as_bytes();
        if date.len() != 10
            || !date.iter().enumerate().all(|(i, b)| {
                if matches!(i, 4 | 7) {
                    *b == b'-'
                } else {
                    b.is_ascii_digit()
                }
            })
        {
            continue;
        }
        for task in subdirs(&day, warnings) {
            let work = task.join("work");
            let mut parents = subdirs(&work, warnings);
            parents.push(work);
            for parent in parents {
                for name in ["go-cache", "gocache", "go-build", "build-cache"] {
                    if let Some(root) = scan(parent.join(name), warnings) {
                        roots.push(root);
                    }
                }
            }
        }
    }
    roots
}
