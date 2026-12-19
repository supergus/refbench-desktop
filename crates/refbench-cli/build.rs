//! Embed the RefBench icon and version info into `refbench.exe`.
//!
//! `winresource` is only invoked when this build script runs on Windows.
//! Linux and macOS builds do not touch the resource compiler.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/refbench.ico");
    #[cfg(windows)]
    embed_windows_icon();
}

#[cfg(windows)]
fn embed_windows_icon() {
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/refbench.ico");
    res.set("ProductName", "RefBench");
    res.set(
        "FileDescription",
        "RefBench Local Acoustic Metrology CLI & MCP",
    );
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "1.0.0".to_string());
    res.set("FileVersion", &version);
    res.set("ProductVersion", &version);
    res.compile()
        .expect("failed to embed assets/refbench.ico into refbench.exe");
}
