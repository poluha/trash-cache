//! Only Docker Desktop's local socket. Containers and volumes are never removed.
mod images;
use super::{Group, Mode, Report};
use std::{
    collections::HashMap,
    os::unix::fs::FileTypeExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub(crate) const CLI: &str = "/Applications/Docker.app/Contents/Resources/bin/docker";
const FORMAT: &str = "{{.ID}}|{{.Type}}|{{.Reclaimable}}|{{.Shared}}|{{.Size}}|{{.UsageCount}}";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    id: String,
    kind: String,
    bytes: u64,
    uses: u64,
}

fn parse(line: &str) -> Option<Entry> {
    let parts: Vec<_> = line.split('|').collect();
    let [id, kind, "true", "false", size, uses] = parts.as_slice() else {
        return None;
    };
    if !matches!(*kind, "source.local" | "regular" | "exec.cachemount")
        || !(12..=64).contains(&id.len())
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return None;
    }
    let split = size.find(|c: char| c.is_ascii_alphabetic())?;
    let (value, unit) = size.split_at(split);
    let factor = match unit {
        "B" => 1.,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return None,
    };
    let bytes = (value.parse::<f64>().ok()? * factor).round() as u64;
    if bytes == 0 {
        return None;
    }
    Some(Entry {
        id: id.to_string(),
        kind: kind.to_string(),
        bytes,
        uses: uses.parse().ok()?,
    })
}

pub enum Batch {
    Images(images::Images),
    Cache { home: PathBuf, records: Vec<Entry> },
}

fn client(home: &Path) -> Command {
    #[cfg(not(test))]
    let mut cmd = Command::new(CLI);
    // Tests have no route to a real Docker daemon.
    #[cfg(test)]
    let mut cmd = Command::new(home.join("mock-docker"));
    cmd.env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin:/usr/local/bin")
        .env(
            "DOCKER_HOST",
            format!("unix://{}", home.join(".docker/run/docker.sock").display()),
        )
        .stdin(Stdio::null());
    cmd
}

fn command(home: &Path, op: &str) -> Command {
    let mut cmd = client(home);
    cmd.args(["buildx", op, "--builder", "default", "--timeout", "4s"]);
    cmd
}

fn read(home: &Path, filters: &[String]) -> Option<HashMap<String, Entry>> {
    let output = command(home, "du")
        .args(["--format", FORMAT])
        .args(filters)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = std::str::from_utf8(&output.stdout).ok()?;
    Some(
        text.lines()
            .filter_map(parse)
            .map(|r| (r.id.clone(), r))
            .collect(),
    )
}

pub fn scan(home: &Path, groups: &mut Vec<Group>) -> bool {
    if !Path::new(CLI).is_file() {
        return false;
    }
    if !home
        .join(".docker/run/docker.sock")
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_socket())
    {
        return true;
    }
    let images_missing = images::scan(home, groups).is_none();
    let Some(entries) = read(home, &[]) else {
        return true;
    };
    add_groups(home, groups, entries.into_values().collect());
    images_missing
}

fn add_groups(home: &Path, groups: &mut Vec<Group>, entries: Vec<Entry>) {
    let (local, extra): (Vec<_>, Vec<_>) =
        entries.into_iter().partition(|e| e.kind == "source.local");
    for (minimum_mode, title, detail, records) in [
        (
            Mode::Safe,
            "Docker · контексты",
            "Копии локальных файлов для сборки",
            local,
        ),
        (
            Mode::Safe,
            "Docker · кэш сборок",
            "Слои и кэш команд · возможны загрузки",
            extra,
        ),
    ] {
        if records.is_empty() {
            continue;
        }
        groups.push(Group {
            minimum_mode,
            title,
            detail,
            guard: "",
            symbol: "shippingbox.fill",
            releases: false,
            roots: vec![],
            bytes: records.iter().map(|r| r.bytes).sum(),
            exports: vec![],
            incremental: false,
            docker: Some(Batch::Cache {
                home: home.to_owned(),
                records,
            }),
        });
    }
}

// Both filters are required. IDs are restricted to lowercase alphanumerics by parse().
fn filters(kind: &str, records: &[&Entry]) -> Vec<String> {
    assert!(!records.is_empty());
    let ids = records
        .iter()
        .map(|r| r.id.as_str())
        .collect::<Vec<_>>()
        .join("|");
    vec![
        "--filter".into(),
        format!("type={kind}"),
        "--filter".into(),
        format!("id~=^({ids})$"),
    ]
}

impl Batch {
    pub fn clean(&self, report: &mut Report) {
        let (home, records) = match self {
            Batch::Images(images) => return images.clean(report),
            Batch::Cache { home, records } => (home, records),
        };
        for kind in ["source.local", "regular", "exec.cachemount"] {
            let matching: Vec<_> = records.iter().filter(|r| r.kind == kind).collect();
            for batch in matching.chunks(64) {
                let Some(now) = read(home, &filters(kind, batch)) else {
                    report.skipped += batch.len() as u64;
                    continue;
                };
                let selected: Vec<_> = batch
                    .iter()
                    .copied()
                    .filter(|r| now.get(&r.id) == Some(*r))
                    .collect();
                report.skipped += (batch.len() - selected.len()) as u64;
                if selected.is_empty() {
                    continue;
                }
                let args = filters(kind, &selected);
                // Verify that this version of Buildx honors the filters. Never
                // fall back to an unfiltered prune on an unsupported builder.
                if now.len() != selected.len() {
                    report.skipped += selected.len() as u64;
                    continue;
                }
                let pruned = command(home, "prune").arg("--force").args(&args).output();
                if !pruned.is_ok_and(|out| out.status.success()) {
                    report.skipped += selected.len() as u64;
                    continue;
                }
                let Some(left) = read(home, &args) else {
                    report.skipped += selected.len() as u64;
                    continue;
                };
                for r in selected {
                    if left.contains_key(&r.id) {
                        report.skipped += 1;
                    } else {
                        report.bytes += r.bytes;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_prunes_confirmed_unchanged_local_ids() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let home = std::env::temp_dir().join(format!("trash-cache-cli-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let executable = home.join("mock-docker");
        fs::write(
            &executable,
            r#"#!/bin/sh
set -eu
[ "$DOCKER_HOST" = "unix://$HOME/.docker/run/docker.sock" ] || exit 10
[ "$1 $3 $4 $5 $6" = "buildx --builder default --timeout 4s" ] || exit 11
case "$2" in
  du)
    if [ ! -e "$HOME/pruned" ]; then cat "$HOME/records"; fi ;;
  prune)
    echo "$*" >> "$HOME/pruned" ;;
  *) exit 12 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let row = "abc0123456789|source.local|true|false|1MB|3";
        let batch = Batch::Cache {
            home: home.clone(),
            records: vec![
                parse(row).unwrap(),
                parse("def0123456789|regular|true|false|1GB|1").unwrap(),
            ],
        };
        for data in [
            row.replace("|3", "|4"),
            row.replace("true", "false"),
            format!("{row}\n{}", row.replace("abc", "xyz")),
        ] {
            fs::write(home.join("records"), data).unwrap();
            let mut report = Report::default();
            batch.clean(&mut report);
            assert_eq!(report.bytes, 0);
            assert!(!home.join("pruned").exists());
        }
        fs::write(home.join("records"), row).unwrap();
        let mut report = Report::default();
        batch.clean(&mut report);
        assert_eq!(report.bytes, 1_000_000);
        assert_eq!(
            fs::read_to_string(home.join("pruned")).unwrap(),
            "buildx prune --builder default --timeout 4s --force --filter type=source.local --filter id~=^(abc0123456789)$\n"
        );
        // A safe-mode build-cache selection must reach the exact-ID prune too.
        fs::remove_file(home.join("pruned")).unwrap();
        fs::write(
            home.join("records"),
            "def0123456789|regular|true|false|1GB|1",
        )
        .unwrap();
        let mut snapshot = crate::Scan::default();
        add_groups(
            &home,
            &mut snapshot.groups,
            vec![parse("def0123456789|regular|true|false|1GB|1").unwrap()],
        );
        assert_eq!(snapshot.clean(Mode::Safe, 1, |_| true).bytes, 1_000_000_000);
        assert!(
            fs::read_to_string(home.join("pruned"))
                .unwrap()
                .contains("--filter type=regular --filter id~=^(def0123456789)$")
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn restricts_buildkit_by_type_status_and_exact_id() {
        let local = parse("abc0123456789|source.local|true|false|13.5MB|3").unwrap();
        assert_eq!(local.bytes, 13_500_000);
        assert_eq!(
            filters("source.local", &[&local]),
            [
                "--filter",
                "type=source.local",
                "--filter",
                "id~=^(abc0123456789)$"
            ]
        );
        for line in [
            "abc0123456789|regular|false|false|1GB|1",
            "abc0123456789|regular|true|true|1GB|1",
            "abc0123456789|internal|true|false|1GB|1",
            "abc0123456789|source.git.checkout|true|false|1GB|1",
            "abc01234567.*|source.local|true|false|1GB|1",
        ] {
            assert!(parse(line).is_none());
        }
        let layer = parse("def0123456789|regular|true|false|1.5GB|1").unwrap();
        let mount = parse("ghi0123456789|exec.cachemount|true|false|470kB|2").unwrap();
        let mut scan = super::super::Scan::default();
        add_groups(
            Path::new("/test"),
            &mut scan.groups,
            vec![local, layer, mount],
        );
        assert_eq!(
            scan.groups_for(Mode::Safe).map(|g| g.bytes).sum::<u64>(),
            1_513_970_000
        );
        assert_eq!(
            scan.groups_for(Mode::Aggressive)
                .map(|g| g.bytes)
                .sum::<u64>(),
            1_513_970_000
        );
    }
}
