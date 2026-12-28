//! Docker Desktop image summaries, including references from stopped containers.
//! Never prune a whole repository. An image must match the user's preview by ID.
use super::{Batch, Group, Mode, Report, client};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Debug, PartialEq, Eq)]
struct Image {
    tag: Option<String>,
    digest: Option<String>,
    size: u64,
    unique: u64,
}

fn valid_id(id: &str) -> bool {
    id.strip_prefix("sha256:").is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn refs(v: &Value) -> Option<Vec<&str>> {
    if v.is_null() {
        return Some(vec![]);
    }
    v.as_array()?.iter().map(Value::as_str).collect()
}

fn candidate(row: &Value) -> Option<Image> {
    if row["Containers"].as_u64()? != 0 {
        return None;
    }
    let size = row["Size"].as_u64()?;
    let unique = size.checked_sub(row["SharedSize"].as_u64()?)?;
    if unique == 0 {
        return None;
    }
    let tags = refs(row.get("RepoTags")?)?;
    let digests = refs(row.get("RepoDigests")?)?;
    // Keep locally named builds and ambiguous aliases. A repository digest
    // indicates registry provenance, not a guarantee of future availability.
    let (tag, digest) = match (tags.as_slice(), digests.as_slice()) {
        ([], []) => (None, None),
        ([tag], [digest]) => {
            let (repo, version) = tag.rsplit_once(':')?;
            let (source, hash) = digest.rsplit_once('@')?;
            if repo != source
                || repo.is_empty()
                || version.is_empty()
                || !valid_id(hash)
                || !tag.bytes().all(|c| c.is_ascii_graphic())
            {
                return None;
            }
            (Some(tag.to_string()), Some(digest.to_string()))
        }
        _ => return None,
    };
    Some(Image {
        tag,
        digest,
        size,
        unique,
    })
}

// Preserve ineligible IDs too, so becoming ineligible never counts as deletion.
type Inventory = BTreeMap<String, Option<Image>>;

fn parse(data: &[u8]) -> Option<Inventory> {
    let doc: Value = serde_json::from_slice(data).ok()?;
    let mut result = BTreeMap::new();
    for row in doc.get("Images")?.as_array()? {
        let id = row.get("Id")?.as_str()?;
        if !valid_id(id) || result.insert(id.to_owned(), candidate(row)).is_some() {
            return None;
        }
    }
    Some(result)
}

fn read(home: &Path) -> Option<Inventory> {
    #[cfg(not(test))]
    let mut cmd = Command::new("/usr/bin/curl");
    #[cfg(test)]
    let mut cmd = Command::new(home.join("mock-curl"));
    let out = cmd
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .args([
            "-q",
            "--fail",
            "--silent",
            "--max-time",
            "5",
            "--max-filesize",
            "33554432",
            "--unix-socket",
        ])
        .arg(home.join(".docker/run/docker.sock"))
        .arg("http://localhost/v1.47/system/df?type=image")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse(&out.stdout)
}

pub(super) fn scan(home: &Path, groups: &mut Vec<Group>) -> Option<()> {
    let records: BTreeMap<_, _> = read(home)?
        .into_iter()
        .filter_map(|(id, r)| Some((id, r?)))
        .collect();
    if !records.is_empty() {
        groups.push(Group {
            minimum_mode: Mode::Safe,
            title: "Docker · образы",
            detail: "Без контейнеров · проверьте список",
            symbol: "shippingbox.fill",
            guard: "",
            releases: false,
            incremental: false,
            roots: vec![],
            exports: vec![],
            bytes: records.values().map(|r| r.unique).sum(),
            docker: Some(Batch::Images(Images {
                home: home.to_owned(),
                records,
            })),
        });
    }
    Some(())
}

pub struct Images {
    home: PathBuf,
    records: BTreeMap<String, Image>,
}
impl Images {
    pub fn preview(&self) -> String {
        let mut lines: Vec<_> = self.records.iter().collect();
        lines.sort_by_key(|(_, r)| std::cmp::Reverse(r.unique));
        lines
            .into_iter()
            .map(|(id, r)| {
                format!(
                    "{} · {} · {} МБ",
                    r.tag.as_deref().unwrap_or("Без тега"),
                    &id[7..19],
                    r.unique.div_ceil(1_000_000)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(super) fn clean(&self, report: &mut Report) {
        let mut removed = Vec::new();
        for (index, (id, image)) in self.records.iter().enumerate() {
            let Some(current) = read(&self.home) else {
                report.skipped += (self.records.len() - index) as u64;
                break;
            };
            // Removing another ID may have increased this image's unique size.
            // Still credit only the unique bytes shown at scan time.
            if !current.get(id).and_then(Option::as_ref).is_some_and(|now| {
                now.size == image.size
                    && now.tag == image.tag
                    && now.digest == image.digest
                    && now.unique >= image.unique
            }) {
                report.skipped += 1;
                continue;
            }
            let result = client(&self.home)
                .args(["image", "rm", "--no-prune", id])
                .output();
            if result.is_ok_and(|r| r.status.success()) {
                removed.push((id, image.unique));
            } else {
                report.skipped += 1;
            }
        }
        if removed.is_empty() {
            return;
        }
        let remaining = read(&self.home);
        for (id, bytes) in removed {
            if remaining.as_ref().is_some_and(|now| !now.contains_key(id)) {
                report.bytes += bytes;
            } else {
                report.skipped += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn image() -> Value {
        json!({"Id":format!("sha256:{}","a".repeat(64)), "Size":10_000_000,
            "SharedSize":3_000_000, "Containers":0, "RepoTags":[], "RepoDigests":[]})
    }

    #[test]
    fn only_unused_images_with_unique_bytes_and_unambiguous_names() {
        let mut row = image();
        assert_eq!(candidate(&row).unwrap().unique, 7_000_000);
        for (key, value) in [
            ("Containers", json!(1)),
            ("Containers", json!(-1)),
            ("Containers", Value::Null),
            ("SharedSize", json!(-1)),
            ("SharedSize", json!(10_000_000)),
            ("SharedSize", json!(20_000_000)),
            ("RepoTags", json!(["local:dev"])),
            ("RepoTags", json!(["local:one", "local:two"])),
        ] {
            let mut other = row.clone();
            other[key] = value;
            assert!(candidate(&other).is_none());
        }
        row["RepoTags"] = json!(["registry:5000/org/app:v1"]);
        row["RepoDigests"] = json!([format!("registry:5000/org/app@sha256:{}", "b".repeat(64))]);
        assert!(candidate(&row).is_some());
        row["RepoTags"] = json!(["other:tag"]);
        assert!(candidate(&row).is_none());
        row["Id"] = json!("--force");
        assert!(parse(json!({"Images":[row]}).to_string().as_bytes()).is_none());
    }

    #[test]
    fn rechecks_before_image_removal_and_verifies_afterward() {
        let home = std::env::temp_dir().join(format!("trash-cache-image-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        for (name, script) in [
            (
                "mock-curl",
                r#"#!/bin/sh
set -eu
[ "$8" = "--unix-socket" ] && [ "$9" = "$HOME/.docker/run/docker.sock" ] || exit 1
[ "${10}" = "http://localhost/v1.47/system/df?type=image" ] || exit 1
cat "$HOME/df"
"#,
            ),
            (
                "mock-docker",
                r#"#!/bin/sh
set -eu
[ "$DOCKER_HOST" = "unix://$HOME/.docker/run/docker.sock" ] || exit 1
[ "$#" = 4 ] && [ "$1 $2 $3" = "image rm --no-prune" ] || exit 1
echo "$4" >> "$HOME/requests"
if test -e "$HOME/allow"; then echo '{"Images":[]}' > "$HOME/df"; fi
"#,
            ),
        ] {
            let path = home.join(name);
            fs::write(&path, script).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let set = |r: Value| fs::write(home.join("df"), json!({"Images":[r]}).to_string()).unwrap();
        set(image());
        let mut snapshot = crate::Scan::default();
        scan(&home, &mut snapshot.groups).unwrap();
        assert_eq!(snapshot.groups_for(Mode::Safe).count(), 1);
        assert_eq!(snapshot.groups_for(Mode::Aggressive).count(), 1);
        assert_eq!(snapshot.clean(Mode::Safe, 0, |_| true).bytes, 0);
        let mut used = image();
        used["Containers"] = json!(1);
        set(used);
        assert_eq!(snapshot.clean(Mode::Safe, 1, |_| true).skipped, 1);
        let mut tagged = image();
        tagged["RepoTags"] = json!(["keep:v1"]);
        set(tagged);
        assert_eq!(snapshot.clean(Mode::Safe, 1, |_| true).skipped, 1);
        assert!(!home.join("requests").exists());
        set(image());
        assert_eq!(snapshot.clean(Mode::Safe, 1, |_| true).bytes, 0);
        fs::write(home.join("allow"), "").unwrap();
        assert_eq!(snapshot.clean(Mode::Safe, 1, |_| true).bytes, 7_000_000);
        assert_eq!(
            fs::read_to_string(home.join("requests")).unwrap(),
            format!("sha256:{}\n", "a".repeat(64)).repeat(2)
        );
        fs::remove_dir_all(home).unwrap();
    }
}
