fn main() {
    let source = "src/resource_monitor/cpu_energy.c";
    println!("cargo:rerun-if-changed={source}");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos")
        && std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64")
    {
        cc::Build::new().file(source).compile("studio_cpu_energy");
    }
}
