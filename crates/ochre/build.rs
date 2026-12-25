//! Windows resource embedding: the Ochre icon, version info and the application
//! manifest (per-monitor-v2 DPI, long paths, UTF-8 code page). Cargo links the
//! build script's output into every binary of the package, so both `ochre.exe`
//! and `ochre-app.exe` pick it up. Non-Windows targets embed nothing.

fn main() {
    println!("cargo:rerun-if-changed=assets/ochre.ico");
    println!("cargo:rerun-if-changed=assets/ochre.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // The UI runs on the main thread, whose default stack on Windows is 1 MB; the view code
    // of a debug build needs more.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    }
    #[cfg(windows)]
    embed();
}

/// `winresource` is a build dependency on Windows only.
#[cfg(windows)]
fn embed() {
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/ochre.ico");
    res.set("ProductName", "Ochre");
    res.set(
        "FileDescription",
        "Ochre: a native desktop home for coding agents",
    );
    res.set("LegalCopyright", "MIT");
    res.set("FileVersion", &version);
    res.set("ProductVersion", &version);
    res.set_manifest(include_str!("assets/ochre.manifest"));
    if let Err(e) = res.compile() {
        panic!("failed to compile Windows resources: {e}");
    }
}
