use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=releases.local");
    let config = PathBuf::from("releases.local");
    if config.exists() {
        let text = std::fs::read_to_string(config).expect("Cannot read releases.local");
        let fields: Vec<_> = text.lines().map(str::trim).collect();
        let [product, dir, additional @ ..] = fields.as_slice() else {
            panic!("Expected product and relative path on separate lines")
        };
        let mut products = vec![*product];
        products.extend_from_slice(additional);
        assert!(products.iter().all(|name| !name.is_empty()
            && !name.contains('/')
            && !name.chars().any(char::is_control)));
        assert!(
            !dir.is_empty()
                && !dir.chars().any(char::is_control)
                && std::path::Path::new(dir)
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_))),
            "Release path must be relative to your home directory"
        );
        println!("cargo:rustc-env=CACHE_RELEASE_DIR={dir}");
        println!(
            "cargo:rustc-env=CACHE_RELEASE_NAMES={}",
            products.join("\t")
        );
        let title = if products.len() == 1 {
            format!("{product} · релизы")
        } else {
            products.join(" / ")
        };
        println!("cargo:rustc-env=CACHE_RELEASE_TITLE={title}");
    }
    for name in ["Menu", "Memory"] {
        let source = format!("native/{name}.m");
        println!("cargo:rerun-if-changed={source}");
        let object = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join(format!("{name}.o"));
        let mut clang = Command::new("xcrun");
        clang.args([
            "clang",
            "-fobjc-arc",
            "-Wall",
            "-O2",
            "-mmacosx-version-min=13.0",
        ]);
        if env::var("PROFILE").unwrap() == "debug" {
            clang.arg("-DDEBUG");
        }
        assert!(
            clang
                .args(["-c", &source, "-o"])
                .arg(&object)
                .status()
                .unwrap()
                .success()
        );
        println!("cargo:rustc-link-arg={}", object.display());
    }
    println!("cargo:rustc-link-lib=framework=AppKit");
    println!("cargo:rustc-link-lib=framework=QuartzCore");
    println!("cargo:rustc-link-lib=framework=Foundation");
    println!("cargo:rustc-link-lib=objc");
}
