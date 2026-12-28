mod buildx;
mod docker;
mod memory;
mod releases;
#[cfg(test)]
mod tests;
mod tree;
mod usage;

use std::{
    ffi::{CString, c_char},
    path::{Path, PathBuf},
};
use tree::{Report, Root};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Safe,
    Aggressive,
}

impl Mode {
    fn from_aggressive(aggressive: bool) -> Self {
        if aggressive {
            Self::Aggressive
        } else {
            Self::Safe
        }
    }
}

struct Group {
    minimum_mode: Mode,
    title: &'static str,
    detail: &'static str,
    symbol: &'static str,
    guard: &'static str,
    releases: bool,
    docker: Option<docker::Batch>,
    exports: Vec<buildx::Export>,
    incremental: bool,
    roots: Vec<Root>,
    bytes: u64,
}

#[derive(Default)]
struct Scan {
    groups: Vec<Group>,
    warnings: u64,
    docker_unavailable: bool,
}

impl Scan {
    fn add(
        &mut self,
        minimum_mode: Mode,
        title: &'static str,
        detail: &'static str,
        symbol: &'static str,
        guard: &'static str,
        paths: Vec<PathBuf>,
    ) {
        let roots: Vec<_> = paths
            .into_iter()
            .filter_map(|path| Root::scan(path, &mut self.warnings))
            .collect();
        self.add_roots(minimum_mode, title, detail, symbol, guard, roots);
    }

    fn add_roots(
        &mut self,
        minimum_mode: Mode,
        title: &'static str,
        detail: &'static str,
        symbol: &'static str,
        guard: &'static str,
        roots: Vec<Root>,
    ) {
        let bytes = roots.iter().map(|r| r.bytes).sum();
        if bytes > 0 {
            self.groups.push(Group {
                minimum_mode,
                releases: false,
                docker: None,
                exports: vec![],
                incremental: false,
                title,
                detail,
                symbol,
                guard,
                roots,
                bytes,
            });
        }
    }

    fn run(home: &Path) -> Self {
        let mut scan = Self::default();
        let paths = |names: &[&str]| names.iter().map(|p| home.join(p)).collect::<Vec<_>>();
        let caches = |names: &[&str]| {
            names
                .iter()
                .map(|p| home.join("Library/Caches").join(p))
                .collect::<Vec<_>>()
        };
        let dd = home.join("Library/Developer/Xcode/DerivedData");
        let mut indexes = [
            "ModuleCache.noindex",
            "CompilationCache.noindex",
            "SDKStatCaches.noindex",
            "SymbolCache.noindex",
        ]
        .map(|name| dd.join(name))
        .to_vec();
        let mut binaries = vec![];
        let mut builds = vec![];
        for project in tree::subdirs(&dd, &mut scan.warnings) {
            let name = project.file_name().unwrap_or_default().to_string_lossy();
            if name.starts_with("Unsaved_")
                || !name.rsplit_once('-').is_some_and(|(_, hash)| {
                    hash.len() == 28 && hash.bytes().all(|b| b.is_ascii_lowercase())
                })
            {
                continue;
            }
            builds.push(project.join("Build"));
            for sub in ["Index.noindex", "TextIndex", "SymbolCache"] {
                indexes.push(project.join(sub));
            }
            binaries.push(project.join("SourcePackages/artifacts"));
        }
        let projects = tree::subdirs(&home.join("workspace"), &mut scan.warnings);
        let mut rust = vec![];
        let mut exports = vec![];
        let mut project_indexes = vec![];
        for project in &projects {
            for profile in ["debug", "release"] {
                if let Some(root) =
                    Root::incremental(project.join("target").join(profile).join("incremental"))
                {
                    rust.push(root);
                }
            }
            for dir in tree::subdirs(&project.join(".cache/buildx"), &mut scan.warnings) {
                if let Some(export) = buildx::Export::scan(&dir) {
                    exports.push(export);
                }
            }
            for dir in tree::subdirs(&project.join("web/ios/DerivedData"), &mut scan.warnings) {
                if dir.file_name().and_then(|n| n.to_str()).is_some_and(|s| {
                    s.len() == 36
                        && s.bytes().enumerate().all(|(i, b)| {
                            if matches!(i, 8 | 13 | 18 | 23) {
                                b == b'-'
                            } else {
                                b.is_ascii_hexdigit()
                            }
                        })
                }) && tree::regular(&dir.join("info.plist")).is_some()
                {
                    project_indexes.extend(
                        [
                            "Index.noindex",
                            "ModuleCache.noindex",
                            "SDKStatCaches.noindex",
                            "CompilationCache.noindex",
                            "SymbolCache.noindex",
                        ]
                        .map(|name| dir.join(name)),
                    );
                }
            }
        }
        if !rust.is_empty() {
            scan.groups.push(Group {
                minimum_mode: Mode::Safe,
                title: "Rust · компиляция",
                detail: "Промежуточный кэш Cargo в проектах",
                symbol: "hammer.fill",
                guard: "",
                releases: false,
                docker: None,
                exports: vec![],
                incremental: true,
                bytes: rust.iter().map(|r| r.bytes).sum(),
                roots: rust,
            });
        }
        if !exports.is_empty() {
            scan.groups.push(Group {
                minimum_mode: Mode::Safe,
                title: "Buildx · старые слои",
                detail: "Локальный кэш прошлых сборок",
                symbol: "shippingbox.fill",
                guard: "",
                releases: false,
                docker: None,
                incremental: false,
                bytes: exports.iter().map(buildx::Export::bytes).sum(),
                exports,
                roots: vec![],
            });
        }
        let xcode = "com.apple.dt.Xcode";
        scan.add(
            Mode::Safe,
            "Xcode · проекты",
            "Индексы в папках проектов iOS",
            "hammer.fill",
            xcode,
            project_indexes,
        );
        scan.add(
            Mode::Safe,
            "Xcode · индексы",
            "Локальные индексы и кэш компиляции",
            "hammer.fill",
            xcode,
            indexes,
        );
        scan.add(
            Mode::Aggressive,
            "Xcode · пакеты",
            "Возможна повторная загрузка и настройка пакетов",
            "shippingbox.fill",
            xcode,
            binaries,
        );
        scan.add(
            Mode::Aggressive,
            "Xcode · сборки",
            "Продукты сборок и промежуточные файлы",
            "hammer.fill",
            xcode,
            builds,
        );
        scan.add(
            Mode::Aggressive,
            "SwiftPM",
            "Архивы бинарных зависимостей",
            "swift",
            xcode,
            caches(&["org.swift.swiftpm/artifacts"]),
        );
        scan.add(
            Mode::Safe,
            "Go",
            "Кэш компиляции и goimports",
            "chevron.left.forwardslash.chevron.right",
            "",
            caches(&["go-build", "goimports"]),
        );
        let codex_go = tree::codex::go_caches(home, &mut scan.warnings);
        scan.add_roots(
            Mode::Safe,
            "Codex · кэш Go",
            "Только кэш компиляции в задачах",
            "chevron.left.forwardslash.chevron.right",
            "",
            codex_go,
        );
        scan.add(
            Mode::Aggressive,
            "npm",
            "Кэш загрузки пакетов",
            "cube.box.fill",
            "",
            paths(&[".npm/_cacache/content-v2", ".npm/_cacache/index-v5"]),
        );
        scan.add(
            Mode::Aggressive,
            "Cargo",
            "Архивы загруженных крейтов",
            "shippingbox.fill",
            "",
            paths(&[".cargo/registry/cache"]),
        );
        scan.add(
            Mode::Aggressive,
            "Homebrew",
            "Загруженные установщики",
            "arrow.down.circle.fill",
            "",
            caches(&["Homebrew/downloads"]),
        );
        scan.add(
            Mode::Aggressive,
            "Electron",
            "Дистрибутивы и сборочные инструменты",
            "atom",
            "",
            caches(&["electron", "electron-builder"]),
        );
        scan.add(
            Mode::Aggressive,
            "Node.js",
            "Заголовки node-gyp и кэш TypeScript",
            "hexagon.fill",
            "",
            caches(&["node-gyp", "typescript"]),
        );
        scan.add(
            Mode::Aggressive,
            "Yarn",
            "Кэш загруженных пакетов",
            "cube.fill",
            "",
            caches(&["Yarn/v6"]),
        );
        scan.add(
            Mode::Aggressive,
            "Python",
            "Загрузки pip и Poetry",
            "tray.full.fill",
            "",
            caches(&[
                "pip/http",
                "pip/http-v2",
                "pip/wheels",
                "pypoetry/artifacts",
                "pypoetry/cache",
            ]),
        );
        scan.add(
            Mode::Aggressive,
            "Gradle",
            "Локальный кэш сборок",
            "wrench.and.screwdriver.fill",
            "",
            paths(&[".gradle/caches/build-cache-1"]),
        );
        for (title, folder, guard) in [
            ("VS Code", "Code", "com.microsoft.VSCode"),
            ("Cursor", "Cursor", "com.todesktop.230313mzl4w4u92"),
        ] {
            let base = home.join("Library/Application Support").join(folder);
            if folder == "Cursor" {
                let partitions = tree::subdirs(&base.join("Partitions"), &mut scan.warnings);
                scan.add(
                    Mode::Safe,
                    "Cursor · разделы",
                    "Кэш кода и GPU встроенного браузера",
                    "macwindow",
                    guard,
                    partitions
                        .iter()
                        .flat_map(|d| ["Code Cache", "GPUCache"].map(|n| d.join(n)))
                        .collect(),
                );
            }
            scan.add(
                Mode::Safe,
                title,
                "Скомпилированный код и кэш GPU",
                "macwindow",
                guard,
                ["Code Cache", "GPUCache", "CachedData"]
                    .map(|p| base.join(p))
                    .to_vec(),
            );
            scan.add(
                Mode::Aggressive,
                if folder == "Code" {
                    "VS Code · сеть"
                } else {
                    "Cursor · сеть"
                },
                "Кэш загруженных ресурсов",
                "network",
                guard,
                vec![base.join("Cache")],
            );
        }
        let mut chrome = vec![];
        for path in tree::subdirs(
            &home.join("Library/Caches/Google/Chrome"),
            &mut scan.warnings,
        ) {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if name == "Default"
                || name
                    .strip_prefix("Profile ")
                    .is_some_and(|n| n.parse::<u32>().is_ok())
            {
                chrome.extend([path.join("Cache"), path.join("Code Cache")]);
            }
        }
        scan.add(
            Mode::Safe,
            "Google Chrome",
            "Кэш страниц и скриптов",
            "globe",
            "com.google.Chrome",
            chrome,
        );
        let roots = releases::DIR
            .map(|dir| releases::old(&home.join(dir), &mut scan.warnings))
            .unwrap_or_default();
        let bytes = roots.iter().map(|r| r.bytes).sum();
        if bytes > 0 {
            scan.groups.push(Group {
                title: option_env!("CACHE_RELEASE_TITLE").unwrap_or("Старые релизы"),
                detail: "Останутся по 2 последних каждого типа",
                symbol: "archivebox.fill",
                guard: "",
                minimum_mode: Mode::Safe,
                releases: true,
                docker: None,
                exports: vec![],
                incremental: false,
                roots,
                bytes,
            });
        }
        scan.docker_unavailable = docker::scan(home, &mut scan.groups);
        scan.groups.sort_by_key(|g| std::cmp::Reverse(g.bytes));
        scan
    }

    // Keep the checkbox indices and the cleanup mask in the same filtered order.
    fn groups_for(&self, mode: Mode) -> impl Iterator<Item = &Group> {
        self.groups
            .iter()
            .filter(move |g| mode == Mode::Aggressive || g.minimum_mode == Mode::Safe)
    }

    fn clean(&self, mode: Mode, mask: u64, mut progress: impl FnMut(usize) -> bool) -> Report {
        let mut report = Report::default();
        for (i, g) in self.groups_for(mode).enumerate() {
            if mask & (1 << i) != 0 {
                if !progress(i) {
                    report.skipped += 1;
                    continue;
                }
                if let Some(batch) = &g.docker {
                    batch.clean(&mut report);
                } else if !g.exports.is_empty() {
                    for export in &g.exports {
                        export.clean(&mut report);
                    }
                } else if g.incremental {
                    for root in &g.roots {
                        root.clean_incremental(&mut report);
                    }
                } else if g.releases {
                    let still_old =
                        releases::old(g.roots[0].path.parent().unwrap(), &mut report.skipped);
                    for root in &g.roots {
                        if still_old.iter().any(|r| r.path == root.path) {
                            root.clean_release(&mut report);
                        } else {
                            report.skipped += 1;
                        }
                    }
                } else {
                    for root in &g.roots {
                        root.clean(&mut report);
                    }
                }
            }
        }
        report
    }
}

unsafe extern "C" {
    fn menu_run();
}

fn home() -> PathBuf {
    std::env::home_dir().expect("Не удалось найти домашний каталог")
}

fn main() {
    let arg = std::env::args_os().nth(1);
    if arg.as_deref() == Some(std::ffi::OsStr::new("--usage")) {
        usage::print(&home());
        return;
    }
    if matches!(
        arg.as_deref().and_then(|a| a.to_str()),
        Some("--memory" | "--ram-trial")
    ) {
        if let Err(message) = memory::probe::cli(arg.unwrap() == "--ram-trial") {
            eprintln!("{message}");
            std::process::exit(1);
        }
        return;
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--scan")) {
        let scan = Scan::run(&home());
        for g in scan.groups {
            println!(
                "{:8.1} MiB   {}  [{}]",
                g.bytes as f64 / 1048576.,
                g.title,
                if g.minimum_mode == Mode::Safe {
                    "оба режима"
                } else {
                    "только агрессивный"
                }
            );
            for e in g.exports {
                println!("             {}", e.dir.display());
            }
            for root in g.roots {
                println!("             {}", root.path.display());
            }
        }
        println!("Пропущено: {}", scan.warnings);
    } else {
        unsafe { menu_run() }
    }
}

// AppKit owns one opaque snapshot at a time. The UI copies strings during
// each callback and never mutates or frees a snapshot used by a worker.
type Row = extern "C" fn(
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    u64,
    bool,
    bool,
    bool,
);

#[unsafe(no_mangle)]
extern "C" fn scan_new() -> *mut Scan {
    Box::into_raw(Box::new(Scan::run(&home())))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn docker_unavailable(scan: *const Scan) -> bool {
    unsafe { &*scan }.docker_unavailable
}

#[unsafe(no_mangle)]
unsafe extern "C" fn scan_list(scan: *const Scan, aggressive: bool, row: Row) -> u64 {
    let scan = unsafe { &*scan };
    for g in scan.groups_for(Mode::from_aggressive(aggressive)) {
        let mut paths = g
            .roots
            .iter()
            .map(|r| r.path.to_string_lossy())
            .chain(g.exports.iter().map(|e| e.dir.to_string_lossy()))
            .collect::<Vec<_>>()
            .join("\n");
        let images = match &g.docker {
            Some(docker::Batch::Images(images)) => {
                paths = images.preview();
                true
            }
            Some(docker::Batch::Cache { .. }) => {
                paths = "Docker Desktop · BuildKit\nКонтейнеры и тома сохранятся".to_string();
                false
            }
            None => false,
        };
        let [title, detail, symbol, guard, paths] =
            [g.title, g.detail, g.symbol, g.guard, &paths].map(|s| CString::new(s).unwrap());
        row(
            title.as_ptr(),
            detail.as_ptr(),
            symbol.as_ptr(),
            guard.as_ptr(),
            paths.as_ptr(),
            g.bytes,
            g.releases,
            images,
            g.docker.is_some(),
        );
    }
    scan.warnings
}

#[unsafe(no_mangle)]
unsafe extern "C" fn scan_clean(
    scan: *const Scan,
    aggressive: bool,
    mask: u64,
    progress: extern "C" fn(usize) -> bool,
    skipped: *mut u64,
) -> u64 {
    let result = unsafe { &*scan }.clean(Mode::from_aggressive(aggressive), mask, |i| progress(i));
    unsafe {
        *skipped = result.skipped;
    }
    result.bytes
}

#[unsafe(no_mangle)]
unsafe extern "C" fn scan_free(scan: *mut Scan) {
    if !scan.is_null() {
        drop(unsafe { Box::from_raw(scan) })
    }
}
