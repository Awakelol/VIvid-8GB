fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if !std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|v| v == "msvc") {
        return;
    }
    // (KLBF Lab, from our Neptune base) The two symbols by which the D3D12 loader finds the
    // redistributable runtime (Agility SDK) in `D3D12\` beside the executable; without that folder
    // Windows' own D3D12 is used, as before.
    println!("cargo:rustc-link-arg-bins=/EXPORT:D3D12SDKVersion,DATA");
    println!("cargo:rustc-link-arg-bins=/EXPORT:D3D12SDKPath,DATA");
}
