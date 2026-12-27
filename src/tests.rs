use super::*;
use std::{
    fs,
    os::unix::fs::symlink,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "trash-cache-test-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn file(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, [17; 4096]).unwrap();
        path
    }
    fn release(&self, dir: &str, code: u64, ext: &str) -> PathBuf {
        self.file(&format!(
            "{}/{dir}/Demo-2026.1.1-{code}{ext}",
            releases::DIR.unwrap()
        ))
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn respects_selection_and_protects_sources() {
    let home = Sandbox::new();
    let go = home.file("Library/Caches/go-build/aa/module");
    let cargo = home.file(".cargo/registry/cache/crates/demo.crate");
    let keep = [
        ".cargo/registry/src/project/src/main.rs",
        "Library/Application Support/Cursor/User/History/abc",
        "Library/Caches/pypoetry/virtualenvs/test",
        "Library/Developer/Xcode/DerivedData/Example-aaaaaaaaaaaaaaaaaaaaaaaaaaaa/SourcePackages/checkouts/project",
        "workspace/project/target/app",
    ].map(|p|home.file(p));
    let scan = Scan::run(&home.0);
    assert_eq!(scan.groups.len(), 2);
    assert_eq!(scan.clean(0, |_| true).bytes, 0);
    let select = 1 << scan.groups.iter().position(|g| g.title == "Go").unwrap();
    assert_eq!(scan.clean(select, |_| false).bytes, 0);
    let report = scan.clean(select, |_| true);
    assert!(report.bytes > 0);
    assert_eq!(report.skipped, 0);
    assert!(!go.parent().unwrap().exists());
    assert!(cargo.exists() && keep.into_iter().all(|p| p.exists()));
}

#[test]
fn excludes_new_and_modified_files_and_swapped_directories() {
    let home = Sandbox::new();
    let old = home.file("Library/Caches/go-build/old");
    let changed = home.file("Library/Caches/go-build/changed");
    let sub = home.file("Library/Caches/go-build/sub/file");
    let outside = home.file("other/file");
    let scan = Scan::run(&home.0);
    let new = home.file("Library/Caches/go-build/new");
    fs::write(&changed, b"changed data").unwrap();
    fs::rename(sub.parent().unwrap(), home.0.join("moved")).unwrap();
    symlink(outside.parent().unwrap(), sub.parent().unwrap()).unwrap();
    let report = scan.clean(1, |_| true);
    assert_eq!(report.skipped, 2);
    assert!(!old.exists());
    assert!(
        new.exists() && changed.exists() && outside.exists() && home.0.join("moved/file").exists()
    );
}

#[test]
fn refuses_symlinked_ancestor_and_preserves_link_target() {
    let home = Sandbox::new();
    let outside = home.file("outside/Caches/go-build/blob");
    symlink(home.0.join("outside"), home.0.join("Library")).unwrap();
    let file = home.file(".cargo/registry/cache/cache.stamp");
    symlink(&outside, file.with_file_name("link")).unwrap();
    let scan = Scan::run(&home.0);
    assert_eq!(scan.groups.len(), 1);
    scan.clean(1, |_| true);
    assert!(outside.exists());
    assert!(!file.exists());
}

#[test]
fn preserves_two_versions_per_format_store_packages_and_unrecognized_files() {
    let home = Sandbox::new();
    let old = home.release("20260101-123456", 100000001, ".apk");
    let old2 = home.release("100000002", 100000002, ".apk");
    let mac = home.release("100000003", 100000003, "-universal.dmg");
    let mixed = home.release("100000003", 100000003, ".apk");
    let store = home.release("100000004", 100000004, ".apk");
    home.file("demo/releases/100000004/stores/googleplay/test.aab");
    let unknown = home.release("100000005", 100000005, ".apk");
    home.file("demo/releases/100000005/notes.txt");
    let recent = home.release("100000006", 100000006, ".apk");
    let newest = home.release("20260102-111111", 100000007, ".apk");
    let scan = Scan::run(&home.0);
    assert_eq!(scan.groups[0].roots.len(), 2);
    assert_eq!(scan.clean(1, |_| true).skipped, 0);
    assert!(!old.parent().unwrap().exists() && !old2.parent().unwrap().exists());
    assert!(
        [mac, mixed, store, unknown, recent, newest]
            .iter()
            .all(|p| p.exists())
    );
}

#[test]
fn reassesses_release_retention_and_skips_changed_releases() {
    let home = Sandbox::new();
    let files = [100000001, 100000002, 100000003, 100000004]
        .map(|id| home.release(&id.to_string(), id, ".apk"));
    let scan = Scan::run(&home.0);
    fs::remove_file(&files[3]).unwrap();
    fs::write(&files[0], "new").unwrap();
    assert_eq!(scan.clean(1, |_| true).skipped, 2);
    assert!(files[..3].iter().all(|p| p.exists()));
}
