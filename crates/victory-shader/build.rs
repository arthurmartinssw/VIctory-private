//! `VICTORY_SHADER_SOURCE_HASH`: what the translator is built from (this
//! crate's sources, manifest and build script, the workspace's lock file
//! and the compiler's version), for caches of translations
//! (`victory_shader::SOURCE_HASH`).

use std::hash::{DefaultHasher, Hasher};
use std::path::{Path, PathBuf};

fn main() {
    let dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("set by cargo"));
    let mut files = vec![
        dir.join("Cargo.toml"),
        dir.join("build.rs"),
        dir.join("../../Cargo.lock"),
    ];
    sources(&dir.join("src"), &mut files);
    files.sort();
    // SipHash with fixed keys: stable for one compiler, whose version is
    // hashed too.
    let mut h = DefaultHasher::new();
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let version = std::process::Command::new(rustc).arg("-vV").output();
    h.write(&version.map(|o| o.stdout).unwrap_or_default());
    for f in &files {
        let name = f
            .strip_prefix(&dir)
            .unwrap_or(f)
            .to_string_lossy()
            .replace('\\', "/");
        h.write(name.as_bytes());
        h.write(&std::fs::read(f).unwrap_or_default());
    }
    for watched in ["src", "Cargo.toml", "build.rs", "../../Cargo.lock"] {
        println!("cargo:rerun-if-changed={watched}");
    }
    println!(
        "cargo:rustc-env=VICTORY_SHADER_SOURCE_HASH={:016x}",
        h.finish()
    );
    export_agility_sdk();

    // Agility SDK: D3D12Core.dll (and the debug layer) from
    // `VICTORY_D3D12_SDK` into `D3D12\` beside this profile's binaries and
    // its test binaries (`deps`), where `D3D12SDKPath` points.
    println!("cargo:rerun-if-env-changed=VICTORY_D3D12_SDK");
    if let Some(sdk) = std::env::var_os("VICTORY_D3D12_SDK") {
        let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("set by cargo"));
        // OUT_DIR is <target>/<profile>/build/<package>-<hash>/out.
        let profile = out.ancestors().nth(3).expect("cargo's OUT_DIR layout");
        let sdk = Path::new(&sdk);
        if !sdk.join("D3D12Core.dll").exists() {
            println!(
                "cargo:warning=VICTORY_D3D12_SDK has no D3D12Core.dll: {}",
                sdk.display()
            );
        }
        for dir in ["", "deps", "examples"].map(|sub| profile.join(sub).join("D3D12")) {
            std::fs::create_dir_all(&dir).expect("creating the D3D12 folder");
            for dll in ["D3D12Core.dll", "d3d12SDKLayers.dll"] {
                if sdk.join(dll).exists() {
                    std::fs::copy(sdk.join(dll), dir.join(dll)).expect("copying the Agility SDK");
                }
            }
        }
    }
}

/// Exports `victory_shader::D3D12SDKVersion` and `D3D12SDKPath` from this
/// package's binaries; the same function is in every build script whose
/// package makes a D3D12 device in a binary.
fn export_agility_sdk() {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        for name in ["D3D12SDKVersion", "D3D12SDKPath"] {
            println!("cargo:rustc-link-arg=/EXPORT:{name},DATA");
        }
        // Exports from an executable: no import library to make (or log).
        println!("cargo:rustc-link-arg=/NOIMPLIB");
        println!("cargo:rustc-link-arg=/NOEXP");
    }
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else {
            out.push(path);
        }
    }
}
