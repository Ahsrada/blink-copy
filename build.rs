#[path = "packaging/windows/mod.rs"]
mod windows;

fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=packaging/windows");
    println!("cargo:rerun-if-changed=Cargo.toml");
    if std::env::var("TARGET").as_deref() == Ok("x86_64-pc-windows-gnu") {
        let dir = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let object = dir.join("blink-resources.o");
        std::fs::write(&object, windows::object())?;
        println!("cargo:rustc-link-arg-bin=blink-copy={}", object.display());
    }
    Ok(())
}
