fn main() {
    println!("cargo:rustc-check-cfg=cfg(bundled_mighty)");
    println!("cargo:rerun-if-env-changed=SMOL_STUDIO_MIGHTY");
    let release = std::env::var("PROFILE").as_deref() == Ok("release");
    let provider = std::env::var_os("SMOL_STUDIO_MIGHTY")
        .map(std::path::PathBuf::from)
        .or_else(|| release.then(build_provider));
    if let Some(binary) = provider {
        let binary = binary.canonicalize().expect("Mighty executable");
        assert!(binary.is_file());
        println!("cargo:rerun-if-changed={}", binary.display());
        println!("cargo:rustc-env=MIGHTY_EMBED_PATH={}", binary.display());
        println!("cargo:rustc-cfg=bundled_mighty");
    }
    let source = "src/resource_monitor/cpu_energy.c";
    println!("cargo:rerun-if-changed={source}");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos")
        && std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64")
    {
        println!("cargo:rustc-link-lib=framework=IOKit");
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
        cc::Build::new().file(source).compile("studio_cpu_energy");
    }
}

fn build_provider() -> std::path::PathBuf {
    let script = "packaging/build-mighty.sh";
    println!("cargo:rerun-if-changed={script}");
    assert_eq!(
        std::env::var_os("HOST"),
        std::env::var_os("TARGET"),
        "Set SMOL_STUDIO_MIGHTY to the target executable for cross builds"
    );
    let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let status = std::process::Command::new("bash")
        .arg(script)
        .arg(&output)
        .env_remove("CARGO_MAKEFLAGS")
        .env_remove("MAKEFLAGS")
        .status()
        .expect("Bash is required to build the Mighty provider");
    assert!(status.success(), "Building the Mighty provider failed");
    output.join(format!("mighty{}", std::env::consts::EXE_SUFFIX))
}
