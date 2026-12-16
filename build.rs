fn main() {
    slint_build::compile_with_config(
        "ui/main.slint",
        slint_build::CompilerConfiguration::new()
            .with_style("fluent-dark".into())
            .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles),
    )
    .expect("Failed to compile RenameXar software UI");
    println!("cargo:rerun-if-changed=assets/xar.ico");
    println!("cargo:rerun-if-changed=assets/xar.rc");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_windows_icon();
    }
}

fn embed_windows_icon() {
    use std::{env, path::PathBuf, process::Command};

    // MSVC's SDK resource compiler is available on the supported Windows
    // build host. Prefer PATH, then look in the installed Windows 10/11 SDK.
    let rc = env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| env::split_paths(&paths).collect::<Vec<_>>())
        .map(|path| path.join("rc.exe"))
        .find(|path| path.is_file())
        .or_else(|| {
            let sdk = env::var_os("WindowsSdkDir")
                .map(PathBuf::from)
                .or_else(|| {
                    env::var_os("ProgramFiles(x86)")
                        .map(PathBuf::from)
                        .map(|path| path.join("Windows Kits").join("10"))
                })?;
            std::fs::read_dir(sdk.join("bin"))
                .ok()?
                .filter_map(Result::ok)
                .map(|entry| entry.path().join("x64").join("rc.exe"))
                .filter(|path| path.is_file())
                .max()
        })
        .expect("Windows SDK resource compiler (rc.exe) not found");
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Missing OUT_DIR")).join("xar.res");
    let status = Command::new(rc)
        .current_dir("assets")
        .arg("/nologo")
        .arg("/fo")
        .arg(&output)
        .arg("xar.rc")
        .status()
        .expect("Failed to start Windows resource compiler");
    assert!(status.success(), "Failed to embed Xar executable icon");
    println!("cargo:rustc-link-arg-bin=renamexar={}", output.display());
}
