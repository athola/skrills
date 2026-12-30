//! Gives `skrills.exe` the 8 MB main thread stack that Linux and macOS give.
//! Windows gives 1 MB, and a debug build overflows it while it reads the
//! command line.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo::rustc-link-arg-bins=/STACK:8388608");
    }
}
