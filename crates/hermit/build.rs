//! Windows resource embedding: the Hermit icon, version info and the application
//! manifest (per-monitor-v2 DPI, long paths, UTF-8 code page). Cargo links the
//! build script's output into every binary of the package, so both `hermit.exe`
//! and `hermit-app.exe` pick it up. Non-Windows targets embed nothing.

fn main() {
    println!("cargo:rerun-if-changed=assets/hermit.ico");
    println!("cargo:rerun-if-changed=assets/hermit.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/hermit.ico");
    res.set("ProductName", "Hermit");
    res.set(
        "FileDescription",
        "Hermit: a native desktop home for coding agents",
    );
    res.set("LegalCopyright", "MIT");
    res.set("FileVersion", &version);
    res.set("ProductVersion", &version);
    res.set_manifest(include_str!("assets/hermit.manifest"));
    if let Err(e) = res.compile() {
        panic!("failed to compile Windows resources: {e}");
    }
}
