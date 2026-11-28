//! Exports `victory_shader::D3D12SDKVersion` and `D3D12SDKPath` from
//! `victory.exe` (its tests only start it), so its D3D12 device uses the
//! Agility SDK runtime when one is beside it (victory-shader's build script
//! copies it).

fn main() {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        for name in ["D3D12SDKVersion", "D3D12SDKPath"] {
            println!("cargo:rustc-link-arg-bins=/EXPORT:{name},DATA");
        }
        // Exports from an executable: no import library to make (or log).
        println!("cargo:rustc-link-arg-bins=/NOIMPLIB");
        println!("cargo:rustc-link-arg-bins=/NOEXP");
    }
}
