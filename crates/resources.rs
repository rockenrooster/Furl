//! The build script of all programs: gives them icon, version information and manifest.
use std::path::{Path, PathBuf};
use std::{env, fs};

fn main() {
    let of = |name: &str| env::var(name).unwrap();
    let is_app = of("CARGO_PKG_NAME") == "furl-app";
    let is_backup = of("CARGO_PKG_NAME") == "furl-backup-app";
    let is_menu = of("CARGO_PKG_NAME") == "furl-menu";
    let is_without_avx2 = of("CARGO_PKG_NAME") == "furl-no-avx2";
    let is_library = is_menu || is_without_avx2;
    if of("CARGO_CFG_TARGET_OS") != "windows" {
        if is_app || is_library {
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
        _ if is_menu => ("FurlMenu.dll", of("CARGO_PKG_DESCRIPTION")),
        _ if is_without_avx2 => ("FurlNoAVX2.dll", of("CARGO_PKG_DESCRIPTION")),
        _ if is_extractor => ("Furl.sfx", "Furl self-extracting archive".into()),
        _ if is_backup => ("FurlBackup.exe", of("CARGO_PKG_DESCRIPTION")),
        _ if is_app => ("FurlApp.exe", of("CARGO_PKG_DESCRIPTION")),
        _ => ("furl.exe", of("CARGO_PKG_DESCRIPTION")),
    };
    let name = file.split('.').next().unwrap();
    let numbers = version.replace('.', ",") + ",0";
    // nobody sees the libraries themselves, and what they show comes from the program
    let icon = if is_library { String::new() } else { format!("1 ICON \"{}\"", slashes(&icon)) };
    let kind = if is_library { 2 } else { 1 };
    // what .furl files look like in Explorer
    let file_icon = if is_app && !is_extractor { format!("2 ICON \"{}\"", slashes(&file_icon)) } else { String::new() };
    let script = format!(
        r#"#pragma code_page(65001)
LANGUAGE 9, 1
{icon}
{file_icon}
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEFLAGSMASK 0x3FL
FILEOS 0x40004L
FILETYPE {kind}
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
    if is_library {
        embed_resource::compile_for_cdylib(&rc, embed_resource::NONE).manifest_required().unwrap();
        println!("cargo:rustc-link-arg-cdylib=/DEPENDENTLOADFLAG:0x800"); // the same as below
        if is_without_avx2 {
            // The command line tool does without them, and it takes a while to load them all.
            for list in ["of-the-app.txt", "of-the-backup.txt"] {
                println!("cargo:rerun-if-changed={list}");
                for library in fs::read_to_string(here.join(list)).unwrap().lines() {
                    println!("cargo:rustc-link-arg-cdylib=/DELAYLOAD:{library}");
                }
            }
            println!("cargo:rustc-link-arg-cdylib=delayimp.lib");
        }
        return;
    }
    embed_resource::compile(&rc, embed_resource::NONE).manifest_required().unwrap();
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", manifest.display());
    println!("cargo:rustc-link-arg-bins=/MANIFESTUAC:NO"); // it says so itself
    // Windows is to take libraries from its own folder only, and not from whatever lies beside the program.
    println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    if is_backup {
        // The service and the process that makes a backup are the same program and never have a window. They do without all this.
        delay(&["comctl32", "d2d1", "d3d11", "dcomp", "dwmapi", "dwrite", "mpr", "uiautomationcore"]);
    }
    if is_extractor {
        // It is started where downloads lie, beside whatever else has come there. Some of the libraries look beside the program for
        // others in turn, so they have to wait until `main()` has forbidden that.
        delay(&["comctl32", "d2d1", "d3d11", "dcomp", "dwmapi", "dwrite", "uiautomationcore"]);
    }
}
/// These are only loaded when somebody needs them.
fn delay(libraries: &[&str]) {
    libraries.iter().for_each(|library| println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{library}.dll"));
    println!("cargo:rustc-link-arg-bins=delayimp.lib");
}
