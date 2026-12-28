//! Local OCI exports are separate from Docker Desktop's internal BuildKit cache.
//! Hold the exporter's cache.lock and keep every tag, including shared layers.
use crate::tree::{self, Report, Root};
use serde_json::Value;
use std::{
    collections::HashSet,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

const INDEX: &str = "application/vnd.oci.image.index.v1+json";
const MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";

fn json(path: &Path) -> Option<Value> {
    let mut bytes = Vec::new();
    let mut file = tree::regular(path)?;
    if file.metadata().ok()?.len() > 1024 * 1024 {
        return None;
    }
    file.by_ref().take(128).read_to_end(&mut bytes).ok()?;
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return None;
    }
    file.take(1024 * 1024 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 1024 * 1024 {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

fn digest(name: &str) -> bool {
    name.len() == 64
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn descriptor(dir: &Path, ref_: &Value) -> Option<String> {
    let name = ref_["digest"].as_str()?.strip_prefix("sha256:")?;
    if !digest(name)
        || tree::regular(&dir.join(name))?.metadata().ok()?.len() != ref_["size"].as_u64()?
    {
        return None;
    }
    Some(name.into())
}

// Only accept complete BuildKit image manifests. Unsupported layouts are skipped.
fn manifest(dir: &Path, name: &str) -> Option<HashSet<String>> {
    let value = json(&dir.join(name))?;
    let config = &value["config"];
    if value["schemaVersion"] != 2
        || value["mediaType"] != MANIFEST
        || config["mediaType"] != "application/vnd.buildkit.cacheconfig.v0"
        || value.get("subject").is_some()
        || value.get("manifests").is_some()
    {
        return None;
    }
    let mut names = HashSet::from([name.into(), descriptor(dir, config)?]);
    for layer in value["layers"].as_array()? {
        if !matches!(
            layer["mediaType"].as_str()?,
            "application/vnd.oci.image.layer.v1.tar"
                | "application/vnd.oci.image.layer.v1.tar+gzip"
                | "application/vnd.oci.image.layer.v1.tar+zstd"
        ) {
            return None;
        }
        names.insert(descriptor(dir, layer)?);
    }
    Some(names)
}

fn lock(dir: &Path) -> Option<File> {
    let file = tree::regular(&dir.join("cache.lock"))?;
    file.try_lock().ok()?;
    if dir.join("index.json.lock").try_exists().ok()?
        || dir.join("ingest").read_dir().ok()?.next().is_some()
    {
        return None;
    }
    Some(file)
}

pub struct Export {
    pub dir: PathBuf,
    index: Value,
    obsolete: Root,
}

impl Export {
    fn read(path: &Path) -> Option<Self> {
        if json(&path.join("oci-layout"))?["imageLayoutVersion"] != "1.0.0" {
            return None;
        }
        let index = json(&path.join("index.json"))?;
        if index["schemaVersion"] != 2
            || index["mediaType"] != INDEX
            || index.get("subject").is_some()
        {
            return None;
        }
        let blobs = path.join("blobs/sha256");
        let mut live = HashSet::new();
        for entry in index["manifests"].as_array()? {
            if entry["mediaType"] != MANIFEST {
                return None;
            }
            let name = descriptor(&blobs, entry)?;
            live.extend(manifest(&blobs, &name)?);
        }
        if live.is_empty() {
            return None;
        }
        let mut warnings = 0;
        let mut files = Root::scan(blobs.clone(), &mut warnings)?;
        if warnings != 0 {
            return None;
        }
        // Never infer that an arbitrary loose file is disposable. Only take files
        // belonging to a recognizable previous export, minus all current references.
        let mut old = HashSet::new();
        for name in files.flat_files()? {
            if digest(name)
                && !live.contains(name)
                && let Some(previous) = manifest(&blobs, name)
            {
                old.extend(previous);
            }
        }
        files.retain_blobs(|n| old.contains(n) && !live.contains(n));
        if files.bytes == 0 || json(&path.join("index.json"))? != index {
            return None;
        }
        Some(Self {
            dir: path.into(),
            index,
            obsolete: files,
        })
    }

    pub fn scan(dir: &Path) -> Option<Self> {
        let _lock = lock(dir)?;
        Self::read(dir)
    }

    pub fn bytes(&self) -> u64 {
        self.obsolete.bytes
    }

    pub fn clean(&self, report: &mut Report) {
        let Some(_lock) = lock(&self.dir) else {
            report.skipped += 1;
            return;
        };
        if Self::read(&self.dir)
            .is_some_and(|now| now.index == self.index && now.obsolete == self.obsolete)
        {
            self.obsolete.clean(report);
        } else {
            report.skipped += 1;
        }
    }
}
