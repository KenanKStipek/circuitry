//! Windows gives a program's main thread 1 MiB of stack, where a Unix gives 8.
//! A document that nests as deep as it may has to fit there too, and what
//! Microsoft's compiler makes of a function needs more of it.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:16777216");
    }
}
