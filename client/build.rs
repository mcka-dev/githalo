#[path = "build/locales.rs"]
mod locales;

use std::path::PathBuf;
use std::process::Command;

fn sdk_resource_compiler() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        // A .res file is architecture-independent. Use the SDK tools for the build host.
        let sdk = find_msvc_tools::find_windows_sdk(std::env::consts::ARCH)?;
        sdk.path()
            .map(|dir| dir.join("rc.exe"))
            .find(|path| path.is_file())
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn resource_compiler() -> Option<PathBuf> {
    std::env::var_os("RC")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("GPUI_FXC_PATH")
                .map(|path| PathBuf::from(path).with_file_name("rc.exe"))
                .filter(|path| path.is_file())
        })
        .or_else(sdk_resource_compiler)
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build/locales.rs");
    println!("cargo:rerun-if-changed=locales");
    locales::generate().expect("cannot compile translation resources");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var_os("CARGO_FEATURE_DESKTOP").is_none()
    {
        return;
    }
    for resource in ["githalo.rc", "githalo.ico"] {
        println!("cargo:rerun-if-changed=windows/{resource}");
    }
    for variable in ["RC", "GPUI_FXC_PATH", "WindowsSdkDir", "WindowsSDKVersion"] {
        println!("cargo:rerun-if-env-changed={variable}");
    }
    let compiler = resource_compiler().expect(
        "Windows SDK rc.exe was not found. Install the Windows SDK or set RC to its rc.exe path.",
    );
    let res =
        PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR")).join("githalo.res");
    let status = Command::new(&compiler)
        .current_dir("windows")
        .args(["/nologo", "/fo"])
        .arg(&res)
        .arg("githalo.rc")
        .status()
        .unwrap_or_else(|error| {
            panic!(
                "Could not run Windows resource compiler {}: {error}",
                compiler.display()
            )
        });
    assert!(
        status.success(),
        "Windows resource compiler {} failed: {status}",
        compiler.display()
    );
    println!("cargo:rustc-link-arg-bin=githalo={}", res.display());
    // GPUI supplies the process manifest, including PerMonitorV2 and common controls.
    println!("cargo:rustc-link-arg-bin=githalo=/MANIFEST:NO");
    // The GPUI settings view can exhaust the default 1 MiB main stack in debug builds.
    // Reserve address space without increasing the initial stack commit.
    println!("cargo:rustc-link-arg-bin=githalo=/STACK:8388608");
}
