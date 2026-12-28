//! Only Docker Desktop's local socket. Containers and volumes are never removed.
mod images;
use super::{Group, Mode, Report};
use std::{
    collections::{HashMap, VecDeque},
    os::unix::fs::FileTypeExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub(crate) const CLI: &str = "/Applications/Docker.app/Contents/Resources/bin/docker";
const FORMAT: &str = r#"{{.ID}}|{{.Type}}|{{.Reclaimable}}|{{.Shared}}|{{.Size}}|{{.UsageCount}}|{{join .Parents ","}}"#;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    id: String,
    kind: String,
    bytes: u64,
    uses: u64,
    parents: Vec<String>,
    eligible: bool,
}

fn valid_id(id: &str) -> bool {
    (12..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

// Keep ineligible and zero-byte records in the graph. They can still pin
// parents, and changing to shared/in-use is not evidence of deletion.
fn parse(line: &str) -> Option<Entry> {
    let parts: Vec<_> = line.split('|').collect();
    let [id, kind, reclaimable, shared, size, uses, parents] = parts.as_slice() else {
        return None;
    };
    if !valid_id(id) {
        return None;
    }
    let parents = parents
        .split(',')
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect::<Vec<_>>();
    if parents.iter().any(|id| !valid_id(id)) {
        return None;
    }
    let eligible = matches!(*kind, "source.local" | "regular" | "exec.cachemount")
        && reclaimable.parse::<bool>().ok()?
        && !shared.parse::<bool>().ok()?;
    Some(Entry {
        id: id.to_string(),
        kind: kind.to_string(),
        bytes: crate::usage::docker_size(size)?,
        uses: uses.parse().ok()?,
        parents,
        eligible,
    })
}

// Release children before their parents, even across filter batches. A
// reference from a retained or unknown record blocks its entire ancestry.
fn ordered(entries: Vec<Entry>) -> Vec<Entry> {
    let mut children = HashMap::<String, usize>::new();
    for entry in &entries {
        for parent in &entry.parents {
            *children.entry(parent.clone()).or_default() += 1;
        }
    }
    let mut pending: HashMap<_, _> = entries
        .into_iter()
        .filter(|e| e.eligible)
        .map(|e| (e.id.clone(), e))
        .collect();
    let mut ready: VecDeque<_> = pending
        .keys()
        .filter(|id| !children.contains_key(*id))
        .cloned()
        .collect();
    let mut result = Vec::new();
    while let Some(id) = ready.pop_front() {
        let Some(record) = pending.remove(&id) else {
            continue;
        };
        for parent in &record.parents {
            let count = children.get_mut(parent).unwrap();
            *count -= 1;
            if *count == 0 {
                ready.push_back(parent.clone());
            }
        }
        result.push(record);
    }
    result
}

fn reclaimed(stdout: &[u8]) -> Option<u64> {
    std::str::from_utf8(stdout)
        .ok()?
        .lines()
        .rev()
        .find_map(|line| {
            let size = line
                .strip_prefix("Total:")
                .or_else(|| line.strip_prefix("Total reclaimed space:"))?;
            crate::usage::docker_size(size.trim())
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
    let mut entries = HashMap::new();
    for line in text.lines().filter(|line| !line.is_empty()) {
        let record = parse(line)?;
        if entries.insert(record.id.clone(), record).is_some() {
            return None;
        }
    }
    Some(entries)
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
    let (local, extra): (Vec<_>, Vec<_>) = ordered(entries)
        .into_iter()
        .partition(|e| e.kind == "source.local");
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
            "Оценка Docker · возможны загрузки",
            extra,
        ),
    ] {
        if records.iter().all(|r| r.bytes == 0) {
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
        let mut pending: Vec<&Entry> = records.iter().collect();
        // Keep the original allowlist throughout. A new pass is useful only
        // after confirmed progress, e.g. when a child of another type went away.
        for _ in 0..8 {
            let mut retry = Vec::new();
            let mut progress = false;
            for kind in ["regular", "exec.cachemount", "source.local"] {
                let matching: Vec<_> = pending.iter().copied().filter(|r| r.kind == kind).collect();
                for batch in matching.chunks(128) {
                    let Some(now) = read(home, &filters(kind, batch)) else {
                        report.skipped += batch.len() as u64;
                        continue;
                    };
                    let selected: Vec<_> = batch
                        .iter()
                        .copied()
                        .filter(|r| now.get(&r.id) == Some(*r))
                        .collect();
                    // Fail closed if Buildx returned IDs outside the requested
                    // filter. Skip changed entries without losing the whole batch.
                    if selected.is_empty()
                        || now.keys().any(|id| !batch.iter().any(|r| &r.id == id))
                    {
                        report.skipped += batch.len() as u64;
                        continue;
                    }
                    report.skipped += (batch.len() - selected.len()) as u64;
                    let args = filters(kind, &selected);
                    let result = command(home, "prune").arg("--force").args(&args).output();
                    let Some(total) = result
                        .ok()
                        .filter(|out| out.status.success())
                        .and_then(|out| reclaimed(&out.stdout))
                    else {
                        report.skipped += selected.len() as u64;
                        continue;
                    };
                    // A filtered listing can hide changed records. Verify against
                    // the full inventory and cap credit at Buildx's own total.
                    let Some(left) = read(home, &[]) else {
                        report.skipped += selected.len() as u64;
                        continue;
                    };
                    let mut gone = 0;
                    for record in selected {
                        match left.get(&record.id) {
                            None => {
                                gone += record.bytes;
                                progress = true;
                            }
                            Some(entry) if entry == record => retry.push(record),
                            Some(_) => report.skipped += 1,
                        }
                    }
                    report.bytes += gone.min(total);
                }
            }
            pending = retry;
            if pending.is_empty() || !progress {
                break;
            }
        }
        report.skipped += pending.len() as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Option<Entry> {
        super::parse(&format!("{line}|")).filter(|e| e.eligible)
    }

    #[test]
    fn orders_across_batches_including_zero_byte_children_and_excludes_pinned_ancestors() {
        let mut chain = Vec::new();
        for n in 0..150 {
            let parent = if n == 0 {
                String::new()
            } else {
                format!("{:012}", n - 1)
            };
            let size = if n == 149 { "0B" } else { "1MB" };
            chain.push(
                super::parse(&format!("{n:012}|regular|true|false|{size}|1|{parent}")).unwrap(),
            );
        }
        let sorted = ordered(chain.clone());
        assert_eq!(sorted.len(), 150);
        assert!(sorted.iter().eq(chain.iter().rev()));
        for state in ["true|true", "false|false"] {
            let mut pinned = chain.clone();
            pinned.push(
                super::parse(&format!("shared123456|regular|{state}|1GB|1|000000000148")).unwrap(),
            );
            assert_eq!(ordered(pinned), vec![chain[149].clone()]);
        }
    }

    #[test]
    fn verifies_partial_prunes_and_retries_only_unchanged_remaining_ids() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let home = std::env::temp_dir().join(format!("trash-cache-partial-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let executable = home.join("mock-docker");
        fs::write(
            &executable,
            r#"#!/bin/sh
set -eu
cd "$HOME"
mode=$(cat scenario)
case "$2" in
  du)
    if [ ! -e first ]; then
        echo 'parent123456|regular|true|false|6.5GB|1|'
        echo 'child1234567|regular|true|false|800MB|1|parent123456'
    elif [ "$mode" = shared ]; then
        echo 'parent123456|regular|true|true|6.5GB|1|'
    elif [ "$mode" = stalled ] || { [ "$mode" = retry ] && [ ! -e second ]; }; then
        echo 'parent123456|regular|true|false|6.5GB|1|'
    fi ;;
  prune)
    echo "$*" >> calls
    if [ ! -e first ]; then
        touch first
        printf 'Total:\t800MB\n'
    elif [ "$mode" = retry ]; then
        touch second
        echo 'Total reclaimed space: 6.5GB'
    else
        echo 'Total: 0B'
    fi ;;
  *) exit 12 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        for (scenario, bytes, skipped, attempts) in [
            ("stalled", 800_000_000, 1, 2),
            ("shared", 800_000_000, 1, 1),
            ("capped", 800_000_000, 0, 1),
            ("retry", 7_300_000_000, 0, 2),
        ] {
            fs::write(home.join("scenario"), scenario).unwrap();
            let batch = Batch::Cache {
                home: home.clone(),
                records: ordered(read(&home, &[]).unwrap().into_values().collect()),
            };
            let mut report = Report::default();
            batch.clean(&mut report);
            assert_eq!(
                (report.bytes, report.skipped),
                (bytes, skipped),
                "{scenario}"
            );
            let calls = fs::read_to_string(home.join("calls")).unwrap();
            assert_eq!(calls.lines().count(), attempts);
            if attempts == 2 {
                assert!(
                    calls
                        .lines()
                        .last()
                        .unwrap()
                        .ends_with("id~=^(parent123456)$")
                );
            }
            fs::remove_file(home.join("calls")).unwrap();
            fs::remove_file(home.join("first")).unwrap();
        }
        fs::remove_dir_all(home).unwrap();
    }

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
    if [ ! -e "$HOME/pruned" ]; then sed 's/$/|/' "$HOME/records"; fi ;;
  prune)
    echo "$*" >> "$HOME/pruned"; echo "Total: 1GB" ;;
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
