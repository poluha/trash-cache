//! Read-only estimates. Never construct cleanup groups from these rows.
use std::{
    ffi::{CString, c_char, c_void},
    os::unix::{
        ffi::OsStrExt,
        fs::{FileTypeExt, MetadataExt},
    },
    path::Path,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

#[derive(Clone)]
struct Row {
    title: &'static str,
    note: String,
    path: String,
    bytes: u64,
}

pub(crate) fn docker_size(s: &str) -> Option<u64> {
    let i = s.find(|c: char| c.is_ascii_alphabetic())?;
    let unit = match &s[i..] {
        "B" => 1.,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return None,
    };
    let n = s[..i].parse::<f64>().ok()?;
    (n.is_finite() && n >= 0.).then_some((n * unit).round() as u64)
}

fn docker_rows(text: &str, rows: &mut Vec<Row>) {
    for line in text.lines() {
        let mut fields = line.split('|');
        let Some(title) = (match fields.next() {
            Some("Images") => Some("Docker · образы"),
            Some("Local Volumes") => Some("Docker · тома"),
            Some("Build Cache") => Some("Docker · кэш сборок"),
            Some("Containers") => Some("Docker · контейнеры"),
            _ => None,
        }) else {
            continue;
        };
        let Some(bytes) = fields.next().and_then(docker_size) else {
            continue;
        };
        let Some(space) = fields
            .next()
            .and_then(|s| s.split_whitespace().next())
            .and_then(docker_size)
        else {
            continue;
        };
        let note = if title == "Docker · тома" {
            "В томах могут храниться базы данных".to_string()
        } else if space >= 1_000_000 {
            format!("По оценке Docker, доступно {:.2} ГБ", space as f64 / 1e9).replace('.', ",")
        } else {
            "Внутри виртуального диска Docker".to_string()
        };
        if bytes > 0 {
            rows.push(Row {
                title,
                note,
                path: String::new(),
                bytes,
            });
        }
    }
}

static GENERATION: AtomicUsize = AtomicUsize::new(0);

#[unsafe(no_mangle)]
extern "C" fn usage_cancel(request: usize) {
    GENERATION.store(request, Ordering::Relaxed);
}

// Only fixed-size summaries go to the pipe. Drop stderr so a missing
// permission on a subtree cannot block a reader waiting for completion.
fn output(command: &mut Command, request: usize, seconds: u64) -> Option<Output> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while child.try_wait().ok()?.is_none() {
        if request != GENERATION.load(Ordering::Relaxed) || Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    child.wait_with_output().ok()
}

fn docker(home: &Path, request: usize, rows: &mut Vec<Row>) -> Option<()> {
    let socket = home.join(".docker/run/docker.sock");
    if !socket.symlink_metadata().ok()?.file_type().is_socket() {
        return None;
    }
    let out = output(
        Command::new(crate::docker::CLI)
            .env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin:/usr/local/bin")
            .env("DOCKER_HOST", format!("unix://{}", socket.display()))
            .args([
                "system",
                "df",
                "--format",
                "{{.Type}}|{{.Size}}|{{.Reclaimable}}",
            ]),
        request,
        12,
    )?;
    if !out.status.success() {
        return None;
    }
    let before = rows.len();
    docker_rows(std::str::from_utf8(&out.stdout).ok()?, rows);
    (rows.len() > before).then_some(())
}

fn read(
    home: &Path,
    request: usize,
    mut emit: impl FnMut(&Row),
    mut progress: impl FnMut(&str, usize, usize),
) -> bool {
    let mut rows = Vec::new();
    let mut incomplete = false;
    let folders = [
        (
            "Library/Application Support/Cursor/User/globalStorage/state.vscdb",
            "Cursor · база данных",
            "Настройки и состояние редактора",
        ),
        (
            "Library/Developer/CoreSimulator/Devices",
            "Симуляторы iOS",
            "Приложения и данные симуляторов",
        ),
        (
            "Library/Developer/Xcode/iOS DeviceSupport",
            "Xcode · устройства",
            "Данные для отладки на устройствах",
        ),
        (
            "Library/Developer/Xcode/DerivedData",
            "Xcode · DerivedData",
            "Сборки, индексы и пакеты",
        ),
        (
            "Library/Application Support/Cursor/Partitions",
            "Cursor · разделы",
            "Данные встроенного браузера",
        ),
        (
            "Library/Caches",
            "Кэши приложений",
            "Включая кэш Go и SwiftPM",
        ),
        (".gradle", "Gradle", "Пакеты, инструменты и сборки"),
        (
            "Documents/Codex",
            "Codex · задачи",
            "Вся папка, включая результаты и кэш Go",
        ),
        ("workspace", "Проекты", "Все папки в ~/workspace"),
    ];
    let include_docker = Path::new(crate::docker::CLI).is_file();
    let total = folders.len() + usize::from(include_docker);
    let mut stage = 0;
    for (name, title, note) in folders {
        if request != GENERATION.load(Ordering::Relaxed) {
            return true;
        }
        if name == "workspace" && include_docker {
            stage += 1;
            progress("Docker", stage, total);
            if docker(home, request, &mut rows).is_none() {
                incomplete = true;
            }
            for row in rows.drain(..) {
                emit(&row);
            }
        }
        stage += 1;
        progress(title, stage, total);
        let path = home.join(name);
        let meta = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(e) => {
                incomplete |= e.kind() != std::io::ErrorKind::NotFound;
                continue;
            }
        };
        if path.canonicalize().as_deref().ok() != Some(&path)
            || path.as_os_str().as_bytes().contains(&b'\n')
        {
            continue;
        }
        let mut partial = false;
        let bytes = if meta.is_file() {
            meta.blocks() * 512
        } else if meta.is_dir() {
            let Some(out) = output(
                Command::new("/usr/bin/du")
                    .env_clear()
                    .args(["-skx"])
                    .arg(&path),
                request,
                40,
            ) else {
                incomplete = true;
                continue;
            };
            if !out.status.success() {
                partial = true;
                incomplete = true;
            }
            let Some(kib) = String::from_utf8_lossy(&out.stdout)
                .split_whitespace()
                .next()
                .and_then(|n| n.parse::<u64>().ok())
            else {
                continue;
            };
            kib.saturating_mul(1024)
        } else {
            continue;
        };
        if bytes > 0 {
            emit(&Row {
                title,
                note: if partial {
                    format!("Частичный подсчёт · {note}")
                } else {
                    note.into()
                },
                path: path.display().to_string(),
                bytes,
            });
        }
    }
    incomplete
}

pub fn print(home: &Path) {
    let mut rows = Vec::new();
    let incomplete = read(home, 0, |r| rows.push(r.clone()), |_, _, _| {});
    rows.sort_by_key(|r| std::cmp::Reverse(r.bytes));
    for r in rows {
        println!("{:8.2} GB  {}  {}", r.bytes as f64 / 1e9, r.title, r.note);
    }
    if incomplete {
        println!("Часть данных недоступна");
    }
}

type Progress = extern "C" fn(usize, *const c_char, usize, usize);
type Callback = extern "C" fn(*mut c_void, *const c_char, *const c_char, *const c_char, u64);

#[unsafe(no_mangle)]
extern "C" fn usage_list(
    request: usize,
    context: *mut c_void,
    callback: Callback,
    progress: Progress,
) -> bool {
    read(
        &crate::home(),
        request,
        |r| {
            let [title, note, path] = [r.title, &r.note, &r.path].map(|s| CString::new(s).unwrap());
            callback(
                context,
                title.as_ptr(),
                note.as_ptr(),
                path.as_ptr(),
                r.bytes,
            );
        },
        |title, step, total| {
            let name = CString::new(title).unwrap();
            progress(request, name.as_ptr(), step, total);
        },
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn progress_includes_missing_folders_and_finishes_at_total() {
        let mut steps = Vec::new();
        let missing =
            std::env::temp_dir().join(format!("absent-trash-cache-home-{}", std::process::id()));
        assert!(!missing.exists());
        super::read(
            &missing,
            0,
            |_| panic!("missing home produced a usage row"),
            |title, i, n| steps.push((title.to_owned(), i, n)),
        );
        let total = steps.len();
        assert_eq!(steps.last().unwrap().0, "Проекты");
        for (index, (name, i, n)) in steps.iter().enumerate() {
            assert!(!name.is_empty());
            assert_eq!((*i, *n), (index + 1, total));
        }
    }

    #[test]
    fn codex_usage_counts_outputs_even_without_go_caches() {
        let home = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("trash-cache-usage-{}", std::process::id()));
        std::fs::create_dir(&home).unwrap();
        let folder = home.join("Documents/Codex");
        let outputs = folder.join("2026-01-02/demo/outputs");
        std::fs::create_dir_all(&outputs).unwrap();
        std::fs::write(outputs.join("result"), [17; 4096]).unwrap();
        let mut rows = vec![];
        super::read(&home, 0, |row| rows.push(row.clone()), |_, _, _| {});
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].path, folder.to_str().unwrap());
        assert_eq!(rows[0].title, "Codex · задачи");
        assert!(rows[0].bytes > 0);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn distinguishes_docker_size_from_reclaimable() {
        let mut rows = vec![];
        super::docker_rows(
            "Images|17.98GB|8.852GB (49%)\nLocal Volumes|20.6GB|859B (0%)\nBad|4GB|2GB\nBuild Cache|NaN|0B",
            &mut rows,
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].bytes, 17_980_000_000);
        assert!(rows[0].note.contains("8,85"));
        assert!(rows[1].note.contains("базы"));
    }
}
