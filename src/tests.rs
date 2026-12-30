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
    assert_eq!(scan.clean(Mode::Aggressive, 0, |_| true).bytes, 0);
    let select = 1 << scan.groups.iter().position(|g| g.title == "Go").unwrap();
    assert_eq!(scan.clean(Mode::Aggressive, select, |_| false).bytes, 0);
    let report = scan.clean(Mode::Aggressive, select, |_| true);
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
    let report = scan.clean(Mode::Aggressive, 1, |_| true);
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
    scan.clean(Mode::Aggressive, 1, |_| true);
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
    assert_eq!(scan.clean(Mode::Aggressive, 1, |_| true).skipped, 0);
    assert!(!old.parent().unwrap().exists() && !old2.parent().unwrap().exists());
    assert!(
        [mac, mixed, store, unknown, recent, newest]
            .iter()
            .all(|p| p.exists())
    );
}

#[test]
fn intel_dmg_is_retained_independently_of_arm_universal_and_windows() {
    let home = Sandbox::new();
    let old = "20260101-123456";
    for suffix in ["-x64.dmg", "-arm64.dmg", "-x64.exe", ".apk", ".apk.idsig"] {
        home.release(old, 100000001, suffix);
    }
    home.file(&format!("demo/releases/{old}/downloads.json"));
    let protected = home.release("100000002", 100000002, "-universal.dmg");
    home.release("100000002", 100000002, "-x64.dmg");
    let recent = home.release("100000003", 100000003, "-x64.dmg");
    let newest = home.release("20260102-123456", 100000004, "-x64.dmg");
    for id in [100000005, 100000006] {
        for suffix in ["-arm64.dmg", "-x64.exe", ".apk"] {
            home.release(&id.to_string(), id, suffix);
        }
    }
    let scan = Scan::run(&home.0);
    let group = scan.groups_for(Mode::Safe).find(|g| g.releases).unwrap();
    assert_eq!(group.roots.len(), 1);
    assert!(group.roots[0].path.ends_with(old));
    assert_eq!(scan.clean(Mode::Safe, 1, |_| true).skipped, 0);
    assert!(!home.0.join("demo/releases").join(old).exists());
    assert!(protected.exists() && recent.exists() && newest.exists());
}

#[test]
fn intel_dmg_keeps_two_per_product_and_skips_mixed_or_unknown_names() {
    let home = Sandbox::new();
    let legacy = [100000001, 100000002, 100000003].map(|id| {
        home.file(&format!(
            "demo/releases/{id}/Legacy-Demo-2026.1.1-{id}-x64.dmg"
        ))
    });
    let mixed = home.release("100000004", 100000004, "-x64.dmg");
    home.file("demo/releases/100000004/Legacy-Demo-2026.1.1-100000004-arm64.dmg");
    let other = home.file("demo/releases/100000005/Other-2026.1.1-100000005-x64.dmg");
    let demo =
        [100000006, 100000007, 100000008].map(|id| home.release(&id.to_string(), id, "-x64.dmg"));
    let scan = Scan::run(&home.0);
    assert_eq!(scan.groups[0].roots.len(), 2);
    assert_eq!(scan.clean(Mode::Safe, 1, |_| true).skipped, 0);
    for files in [legacy, demo] {
        assert!(!files[0].exists() && files[1].exists() && files[2].exists());
    }
    assert!(mixed.exists() && other.exists());
}

#[test]
fn reassesses_release_retention_and_skips_changed_releases() {
    let home = Sandbox::new();
    let files = [100000001, 100000002, 100000003, 100000004]
        .map(|id| home.release(&id.to_string(), id, ".apk"));
    let scan = Scan::run(&home.0);
    fs::remove_file(&files[3]).unwrap();
    fs::write(&files[0], "new").unwrap();
    assert_eq!(scan.clean(Mode::Aggressive, 1, |_| true).skipped, 2);
    assert!(files[..3].iter().all(|p| p.exists()));
}

#[test]
fn safe_select_all_keeps_downloads_products_and_two_latest_releases() {
    let home = Sandbox::new();
    let local = [
        "Library/Caches/Google/Chrome/Default/Cache/data",
        "Library/Caches/Google/Chrome/Default/Code Cache/js/script",
        "Library/Caches/go-build/00/object",
        "Library/Caches/goimports/index",
        "Library/Developer/Xcode/DerivedData/App-aaaaaaaaaaaaaaaaaaaaaaaaaaaa/Index.noindex/abc",
        "Library/Developer/Xcode/DerivedData/ModuleCache.noindex/abc",
        "Library/Application Support/Code/Code Cache/js/abc",
        "Library/Application Support/Cursor/GPUCache/data",
        "Library/Application Support/Cursor/CachedData/abc",
    ]
    .map(|p| home.file(p));
    let protected = [
        "Library/Developer/Xcode/DerivedData/App-aaaaaaaaaaaaaaaaaaaaaaaaaaaa/SourcePackages/artifacts/pkg/a",
        "Library/Developer/Xcode/DerivedData/App-aaaaaaaaaaaaaaaaaaaaaaaaaaaa/Build/Products/app",
        "Library/Caches/org.swift.swiftpm/artifacts/pkg.zip",
        "Library/Application Support/Cursor/Cache/data",
        "Library/Application Support/Code/Cache/data",
        "Library/Caches/electron/file.zip",
        "Library/Caches/node-gyp/file",
        "Library/Caches/Yarn/v6/package",
        "Library/Caches/pip/wheels/pkg.whl",
        "Library/Caches/Homebrew/downloads/installer",
        ".cargo/registry/cache/crate",
        ".npm/_cacache/content-v2/pkg",
        ".gradle/caches/build-cache-1/pkg",
    ].map(|p|home.file(p));
    let versions =
        [100000001, 100000002, 100000003].map(|id| home.release(&id.to_string(), id, ".apk"));
    let scan = Scan::run(&home.0);
    let safe: Vec<_> = scan.groups_for(Mode::Safe).collect();
    assert_eq!(safe.len(), 6);
    assert_eq!(safe.iter().filter(|g| g.releases).count(), 1);
    assert_eq!(
        scan.groups_for(Mode::Aggressive).count(),
        safe.len() + protected.len()
    );
    let report = scan.clean(Mode::Safe, u64::MAX, |_| true);
    assert_eq!(report.skipped, 0);
    assert!(local.iter().all(|p| !p.exists()));
    assert!(protected.iter().all(|p| p.exists()));
    assert!(!versions[0].exists() && versions[1].exists() && versions[2].exists());
    let scan = Scan::run(&home.0);
    assert_eq!(scan.groups_for(Mode::Safe).count(), 0);
    assert_eq!(scan.clean(Mode::Safe, u64::MAX, |_| true).bytes, 0);
    let report = scan.clean(Mode::Aggressive, u64::MAX, |_| true);
    assert_eq!(report.skipped, 0);
    assert!(protected.iter().all(|p| !p.exists()));
    assert!(!versions[0].exists() && versions[1].exists() && versions[2].exists());
}

#[test]
fn unchecking_releases_in_safe_mode_preserves_all_versions() {
    let home = Sandbox::new();
    let versions =
        [100000001, 100000002, 100000003].map(|id| home.release(&id.to_string(), id, ".apk"));
    let go = home.file("Library/Caches/go-build/object");
    let scan = Scan::run(&home.0);
    let release_index = scan
        .groups_for(Mode::Safe)
        .position(|g| g.releases)
        .unwrap();
    let report = scan.clean(Mode::Safe, !(1 << release_index), |_| true);
    assert_eq!(report.skipped, 0);
    assert!(!go.exists());
    assert!(versions.iter().all(|p| p.exists()));
}

#[test]
fn checkbox_indices_follow_the_filtered_view() {
    let home = Sandbox::new();
    let pkg = home.file(".cargo/registry/cache/one");
    home.file(".cargo/registry/cache/two");
    let go = home.file("Library/Caches/go-build/object");
    let scan = Scan::run(&home.0);
    assert_eq!(
        scan.groups_for(Mode::Aggressive).next().unwrap().title,
        "Cargo"
    );
    assert_eq!(scan.groups_for(Mode::Safe).next().unwrap().title, "Go");
    scan.clean(Mode::Safe, 1, |_| true);
    assert!(pkg.exists() && !go.exists());
}

#[test]
fn safe_chrome_cleanup_respects_guard_and_preserves_profile_data() {
    let home = Sandbox::new();
    let caches = [
        "Library/Caches/Google/Chrome/Default/Cache/data",
        "Library/Caches/Google/Chrome/Profile 2/Code Cache/js/script",
    ]
    .map(|p| home.file(p));
    let keep = [
        "Library/Application Support/Google/Chrome/Default/History",
        "Library/Application Support/Google/Chrome/Default/Bookmarks",
        "Library/Application Support/Google/Chrome/Profile 2/Login Data",
        "Library/Application Support/Google/Chrome/Profile 2/Network/Cookies",
        "Library/Caches/Google/Chrome/Default/Other/data",
        "Library/Caches/Google/Chrome/Profile backup/Cache/data",
    ]
    .map(|p| home.file(p));
    let scan = Scan::run(&home.0);
    for mode in [Mode::Safe, Mode::Aggressive] {
        let groups: Vec<_> = scan.groups_for(mode).collect();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].guard, "com.google.Chrome");
    }
    assert_eq!(scan.clean(Mode::Safe, 1, |_| false).bytes, 0);
    assert!(caches.iter().all(|p| p.exists()));
    assert_eq!(scan.clean(Mode::Safe, 1, |_| true).skipped, 0);
    assert!(caches.iter().all(|p| !p.exists()));
    assert!(keep.iter().all(|p| p.exists()));
}

#[test]
fn project_indexes_and_cursor_partitions_respect_guards() {
    let home = Sandbox::new();
    let dd = "workspace/demo/web/ios/DerivedData/01234567-1234-1234-1234-123456789abc";
    let cursor = "Library/Application Support/Cursor/Partitions/web";
    let keep = [
        home.file(&format!("{dd}/info.plist")),
        home.file(&format!("{dd}/SourcePackages/artifacts/download")),
        home.file(&format!("{dd}/Build/Products/demo")),
        home.file("workspace/demo/web/ios/DerivedData/scratch/Index.noindex/file"),
        home.file(&format!("{cursor}/IndexedDB/database")),
        home.file(&format!("{cursor}/Cache/network")),
        home.file("Library/Application Support/Cursor/User/globalStorage/state.vscdb"),
    ];
    let remove = [
        home.file(&format!("{dd}/Index.noindex/index")),
        home.file(&format!("{cursor}/Code Cache/code")),
        home.file(&format!("{cursor}/GPUCache/data")),
    ];
    let scan = Scan::run(&home.0);
    let groups: Vec<_> = scan.groups_for(Mode::Safe).collect();
    assert_eq!(groups.len(), 2);
    assert!(groups.iter().any(|g| g.guard == "com.apple.dt.Xcode"));
    assert!(
        groups
            .iter()
            .any(|g| g.guard == "com.todesktop.230313mzl4w4u92")
    );
    assert_eq!(scan.clean(Mode::Safe, u64::MAX, |_| false).bytes, 0);
    assert!(remove.iter().all(|p| p.exists()));
    assert_eq!(scan.clean(Mode::Safe, u64::MAX, |_| true).skipped, 0);
    assert!(keep.iter().all(|p| p.exists()));
    assert!(remove.iter().all(|p| !p.exists()));
}

#[test]
fn cargo_skips_locked_builds_hardlinks_and_unknown_files() {
    let home = Sandbox::new();
    let project = "workspace/demo";
    let profile = format!("{project}/target/debug");
    let dir = format!("{profile}/incremental/demo-0123456789abc/s-testing-session");
    let obj = home.file(&format!("{dir}/code.o"));
    assert!(!Scan::run(&home.0).groups.iter().any(|g| g.incremental));
    home.file(&format!("{project}/Cargo.toml"));
    home.file(&format!("{project}/target/.rustc_info.json"));
    let lock = home.file(&format!("{profile}/.cargo-lock"));
    let dep = home.file(&format!("{profile}/deps/linked.o"));
    let linked = obj.with_file_name("linked.o");
    fs::hard_link(&dep, &linked).unwrap();
    let keep = [
        linked,
        dep,
        home.file(&format!("{dir}/memo.txt")),
        home.file(&format!("{profile}/program")),
        home.file(&format!("{dir}-working/test.o")),
    ];
    let scan = Scan::run(&home.0);
    assert_eq!(scan.groups_for(Mode::Safe).count(), 1);
    let busy = std::fs::File::open(lock).unwrap();
    busy.try_lock().unwrap();
    assert_eq!(scan.clean(Mode::Safe, 1, |_| true).skipped, 1);
    assert!(obj.exists());
    drop(busy);
    assert_eq!(scan.clean(Mode::Safe, 1, |_| true).skipped, 0);
    assert!(!obj.exists());
    assert!(keep.iter().all(|p| p.exists()));
}

#[test]
fn local_exports_preserve_all_tags_and_skip_changes_or_busy_stores() {
    use serde_json::json;
    let home = Sandbox::new();
    let dir = home.0.join("workspace/demo/.cache/buildx/api");
    let blobs = dir.join("blobs/sha256");
    fs::create_dir_all(&blobs).unwrap();
    fs::create_dir(dir.join("ingest")).unwrap();
    fs::write(dir.join("cache.lock"), "").unwrap();
    fs::write(dir.join("oci-layout"), r#"{"imageLayoutVersion":"1.0.0"}"#).unwrap();
    let blob = |id: char, kind: &str, content: &str| {
        let name = id.to_string().repeat(64);
        fs::write(blobs.join(&name), content).unwrap();
        json!({"mediaType":kind,"digest":format!("sha256:{name}"),"size":content.len()})
    };
    let layer = |c| blob(c, "application/vnd.oci.image.layer.v1.tar+gzip", "layer");
    let shared = layer('a');
    let first = layer('b');
    let second = layer('c');
    let old = layer('d');
    let config = blob('e', "application/vnd.buildkit.cacheconfig.v0", "{}");
    let kind = "application/vnd.oci.image.manifest.v1+json";
    let manifest = |id, layers: serde_json::Value| {
        blob(
            id,
            kind,
            &json!({"schemaVersion":2,"mediaType":kind,"config":config,"layers":layers})
                .to_string(),
        )
    };
    let saved = manifest('1', json!([first, shared]));
    let extra = manifest('2', json!([second]));
    let stale = manifest('3', json!([shared, second, old]));
    let index = dir.join("index.json");
    let tags = |entries: serde_json::Value| {
        fs::write(&index,json!({"schemaVersion":2,"mediaType":"application/vnd.oci.image.index.v1+json","manifests":entries}).to_string()).unwrap()
    };
    let path = |c: char| blobs.join(c.to_string().repeat(64));
    let unknown = home.file("workspace/demo/.cache/buildx/api/blobs/sha256/unrelated");
    tags(json!([saved, extra]));
    let scan = Scan::run(&home.0);
    assert_eq!(scan.groups_for(Mode::Safe).count(), 1);
    assert_eq!(scan.clean(Mode::Safe, 0, |_| true).bytes, 0);
    let busy = fs::File::open(dir.join("cache.lock")).unwrap();
    busy.try_lock().unwrap();
    assert_eq!(scan.clean(Mode::Safe, 1, |_| true).skipped, 1);
    drop(busy);
    tags(json!([saved, extra, stale]));
    assert_eq!(scan.clean(Mode::Safe, 1, |_| true).skipped, 1);
    assert!(Scan::run(&home.0).groups.is_empty());
    assert!(path('d').exists());
    fs::write(&index, "broken").unwrap();
    assert!(Scan::run(&home.0).groups.is_empty());
    tags(json!([saved, extra]));
    let result = Scan::run(&home.0).clean(Mode::Safe, 1, |_| true);
    assert!(result.bytes > 0);
    assert_eq!(result.skipped, 0);
    assert!(!path('d').exists() && !path('3').exists());
    assert!(unknown.exists() && index.exists());
    assert!("abce12".chars().all(|c| path(c).exists()));
}

const GO_README: &str = "This directory holds cached build artifacts from the Go build system.\n";
const TASK: &str = "Documents/Codex/2026-01-02/demo";

#[test]
fn codex_only_cleans_selected_go_entries() {
    let home = Sandbox::new();
    let cache = format!("{TASK}/work/check/go-cache");
    let readme = home.file(&format!("{cache}/README"));
    fs::write(&readme, GO_README).unwrap();
    let hash = "ab".repeat(32);
    let data = home.file(&format!("{cache}/ab/{hash}-d"));
    let action = home.file(&format!("{cache}/ab/{hash}-a"));
    let unrelated = home.file(&format!("{cache}/ab/{hash}-other"));
    let keep = [
        format!("{TASK}/outputs/result.dmg"),
        format!("{TASK}/work/fix.patch"),
        format!("{TASK}/work/src/main.go"),
        format!("{cache}/ab/main.go"),
        format!("{cache}/ab/sub/{hash}-d"),
        format!("{cache}/cd/{hash}-a"),
        format!("{cache}/fuzz/ab/{hash}-d"),
        format!("{cache}/trim.txt"),
    ]
    .map(|p| home.file(&p));
    let link = home.0.join(format!("{cache}/ab/ab{}-a", "1".repeat(62)));
    symlink(&keep[0], &link).unwrap();
    let hard = home.0.join(format!("{cache}/ab/ab{}-d", "2".repeat(62)));
    fs::hard_link(&keep[1], &hard).unwrap();
    let scan = Scan::run(&home.0);
    assert_eq!(scan.groups.len(), 1);
    let group = scan.groups_for(Mode::Safe).next().unwrap();
    assert_eq!(group.title, "Codex · кэш Go");
    assert_eq!(group.roots.len(), 1);
    assert_eq!(scan.clean(Mode::Safe, 0, |_| true).bytes, 0);
    assert!(data.exists() && action.exists());

    let new = home.file(&format!("{cache}/ab/ab{}-d", "3".repeat(62)));
    let report = scan.clean(Mode::Safe, 1, |_| true);
    assert_eq!(report.skipped, 0);
    assert_eq!(report.bytes, group.bytes);
    assert!(!data.exists() && !action.exists());
    assert!(new.exists() && unrelated.exists() && link.is_symlink() && hard.exists());
    assert!(readme.exists() && keep.iter().all(|p| p.exists()));
}

#[test]
fn codex_rechecks_go_marker_and_preserves_changed_entries_and_unrelated_paths() {
    let home = Sandbox::new();
    let hash = "aa".repeat(32);
    let cache = format!("{TASK}/work/gocache");
    let entry = home.file(&format!("{cache}/aa/{hash}-a"));
    let readme = home.file(&format!("{cache}/README"));
    for dir in [
        format!("{TASK}/outputs/go-cache"),
        format!("{TASK}/work/src/deep/go-cache"),
        "Documents/Codex/archive/demo/work/go-cache".to_owned(),
    ] {
        fs::write(home.file(&format!("{dir}/README")), GO_README).unwrap();
        home.file(&format!("{dir}/aa/{hash}-d"));
    }
    symlink(
        home.0.join(format!("{TASK}/outputs/go-cache")),
        home.0.join(format!("{TASK}/work/go-build")),
    )
    .unwrap();
    assert!(Scan::run(&home.0).groups.is_empty());
    fs::write(&readme, GO_README).unwrap();
    let scan = Scan::run(&home.0);
    fs::write(&readme, "project README").unwrap();
    assert_eq!(scan.clean(Mode::Safe, 1, |_| true).skipped, 1);
    assert!(entry.exists());
    fs::write(&readme, GO_README).unwrap();
    let scan = Scan::run(&home.0);
    fs::write(&entry, "new build").unwrap();
    let report = scan.clean(Mode::Aggressive, 1, |_| true);
    assert_eq!((report.bytes, report.skipped), (0, 1));
    assert!(entry.exists());
}
