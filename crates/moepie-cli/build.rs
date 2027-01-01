fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    // Static imports are resolved before main can set the runtime search path.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        println!("cargo::rustc-link-arg-bin=moepie=/DEPENDENTLOADFLAG:0x800");
    }
}
