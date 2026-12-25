//! The build script of all programs: gives them icon, version information and manifest.
use std::path::{Path, PathBuf};
use std::{env, fs};

fn main() {
    let of = |name: &str| env::var(name).unwrap();
    let is_app = of("CARGO_PKG_NAME") == "furl-app";
    if of("CARGO_CFG_TARGET_OS") != "windows" {
        if is_app {
            println!(
                "cargo::error=The app is for Windows only. Name the others: -p furl-engine -p furl-cli -p furl-tests"
            );
        }
        return; // programs have nothing of that kind there
    }
    let here = PathBuf::from(of("CARGO_MANIFEST_DIR"));
    let root = here.parent().and_then(Path::parent).unwrap();
    let slashes = |p: &Path| p.display().to_string().replace('\\', "/");
    // the same package makes what self-extracting archives begin with, where every byte counts
    let is_extractor = env::var_os("CARGO_FEATURE_EXTRACTOR").is_some();
    let icon = root.join(if is_extractor { "assets/furl-sfx.ico" } else { "assets/furl.ico" });
    let file_icon = root.join("assets/furl-file.ico");
    let manifest = root.join("crates/furl.manifest");
    println!("cargo:rerun-if-changed=../resources.rs");
    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rerun-if-changed={}", file_icon.display());
    println!("cargo:rerun-if-changed={}", manifest.display());

    let version = of("CARGO_PKG_VERSION");
    let (file, about) = match () {
        _ if is_extractor => ("Furl.sfx", "Furl self-extracting archive".into()),
        _ if is_app => ("FurlApp.exe", of("CARGO_PKG_DESCRIPTION")),
        _ => ("furl.exe", of("CARGO_PKG_DESCRIPTION")),
    };
    let name = file.split('.').next().unwrap();
    let numbers = version.replace('.', ",") + ",0";
    let icon = slashes(&icon);
    // what .furl files look like in Explorer
    let file_icon = if is_app && !is_extractor { format!("2 ICON \"{}\"", slashes(&file_icon)) } else { String::new() };
    let script = format!(
        r#"#pragma code_page(65001)
LANGUAGE 9, 1
1 ICON "{icon}"
{file_icon}
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEFLAGSMASK 0x3FL
FILEOS 0x40004L
FILETYPE 0x1L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "CompanyName", "rockenrooster"
            VALUE "FileDescription", "{about}"
            VALUE "FileVersion", "{version}"
            VALUE "InternalName", "{name}"
            VALUE "LegalCopyright", "Copyright (c) 2026 rockenrooster, MIT License"
            VALUE "OriginalFilename", "{file}"
            VALUE "ProductName", "Furl"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
"#
    );
    let rc = PathBuf::from(of("OUT_DIR")).join("furl.rc");
    fs::write(&rc, script).unwrap();
    embed_resource::compile(&rc, embed_resource::NONE).manifest_required().unwrap();
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", manifest.display());
    println!("cargo:rustc-link-arg-bins=/MANIFESTUAC:NO"); // it says so itself
    if is_extractor {
        // It is started where downloads lie, beside whatever else has come there. Windows is to take libraries from its own folder
        // only. Some of those look beside the program for others in turn, so they have to wait until `main()` has forbidden that.
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
        for library in ["comctl32", "d2d1", "d3d11", "dcomp", "dwmapi", "dwrite", "uiautomationcore"] {
            println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{library}.dll");
        }
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
}
