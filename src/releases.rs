//! Release folders can use either a numeric code or a UTC timestamp.
//! The installer file name carries the same monotonic build code in both cases.
use crate::tree::{self, Root};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[cfg(not(test))]
pub const DIR: Option<&str> = option_env!("CACHE_RELEASE_DIR");
#[cfg(not(test))]
const PRODUCTS: Option<&str> = option_env!("CACHE_RELEASE_NAMES");
#[cfg(test)]
pub const DIR: Option<&str> = Some("demo/releases");
#[cfg(test)]
const PRODUCTS: Option<&str> = Some("Demo\tLegacy-Demo");
const TYPES: &[&str] = &[
    ".apk",
    "-x64.exe",
    "-universal.dmg",
    "-arm64.dmg",
    "-x64.dmg",
];

fn digits(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_digit())
}

fn parse(root: &Root) -> Option<(&'static str, u64, Vec<usize>)> {
    let dir = root.path.file_name()?.to_str()?;
    let numeric = digits(dir, 9) || digits(dir, 10);
    if !numeric
        && !dir
            .split_once('-')
            .is_some_and(|(d, t)| digits(d, 8) && digits(t, 6))
    {
        return None;
    }
    let mut build = None;
    let mut kinds = vec![];
    let files = root.flat_files()?;
    for &file in &files {
        if matches!(
            file,
            "build.json" | "android.json" | "windows.json" | "downloads.json" | ".DS_Store"
        ) {
            continue;
        }
        if let Some(base) = file.strip_suffix(".idsig")
            && base.ends_with(".apk")
            && files.contains(&base)
        {
            continue;
        }
        let kind = TYPES.iter().position(|suffix| file.ends_with(suffix))?;
        let (base, code) = file.strip_suffix(TYPES[kind])?.rsplit_once('-')?;
        let (name, version) = base.rsplit_once('-')?;
        let product = PRODUCTS?.split('\t').find(|&p| p == name)?;
        let mut date = version.split('.');
        if !digits(date.next()?, 4)
            || !(1..=12).contains(&date.next()?.parse::<u8>().ok()?)
            || !(1..=31).contains(&date.next()?.parse::<u8>().ok()?)
            || date.next().is_some()
            || !(digits(code, 9) || digits(code, 10))
            || (numeric && code != dir)
        {
            return None;
        }
        let id = code.parse::<u64>().ok()?;
        if build
            .replace((product, id))
            .is_some_and(|prior| prior != (product, id))
            || kinds.contains(&kind)
        {
            return None;
        }
        kinds.push(kind);
    }
    let (product, id) = build?;
    Some((product, id, kinds))
}

pub fn old(apps: &Path, warnings: &mut u64) -> Vec<Root> {
    let mut releases = BTreeMap::new();
    let mut versions: BTreeMap<_, [BTreeSet<u64>; TYPES.len()]> = BTreeMap::new();
    for dir in tree::subdirs(apps, warnings) {
        let mut errors = 0;
        let Some(root) = Root::scan(dir, &mut errors) else {
            *warnings += errors;
            continue;
        };
        if errors > 0 {
            *warnings += errors;
            continue;
        }
        let Some((product, id, kinds)) = parse(&root) else {
            continue;
        };
        let by_type = versions.entry(product).or_default();
        for k in &kinds {
            by_type[*k].insert(id);
        }
        releases.insert((id, root.path.clone()), (product, kinds, root));
    }
    releases
        .into_iter()
        .filter_map(|((id, _), (product, kinds, root))| {
            let by_type = &versions[product];
            kinds
                .iter()
                .all(|k| by_type[*k].iter().rev().take(2).all(|n| *n > id))
                .then_some(root)
        })
        .collect()
}
