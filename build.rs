//! Puts Microsoft's newer console next to the program, where the engine looks for it: twice as fast as the one in
//! Windows when a lot of text comes. Without these files the program still works, with the console in Windows.
//! Then gives the program its icon and version, with the resource compiler of the Windows SDK.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo::rerun-if-changed=conpty");
    println!("cargo::rerun-if-changed=assets/console.ico");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()); // target/<profile>/build/..., as deep as this Cargo likes
    let program = out.ancestors().find(|p| p.ends_with("build")).unwrap().parent().unwrap();
    for file in ["conpty.dll", "OpenConsole.exe"] {
        std::fs::copy(format!("conpty/{file}"), program.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
    }

    let version = env!("CARGO_PKG_VERSION");
    let (script, resource) = (out.join("app.rc"), out.join("app.res"));
    std::fs::write(&script, format!(r#"1 ICON "assets/console.ico"
1 VERSIONINFO FILEVERSION {numbers},0 PRODUCTVERSION {numbers},0 FILEOS 0x40004 FILETYPE 1
{{
  BLOCK "StringFileInfo" {{ BLOCK "040904b0" {{
    VALUE "CompanyName", "Protagonist Labs"
    VALUE "FileDescription", "Console Labs"
    VALUE "FileVersion", "{version}"
    VALUE "LegalCopyright", "Copyright (c) 2026 Protagonist Labs"
    VALUE "OriginalFilename", "ConsoleLabs.exe"
    VALUE "ProductName", "Console Labs"
    VALUE "ProductVersion", "{version}"
  }} }}
  BLOCK "VarFileInfo" {{ VALUE "Translation", 0x409, 1200 }}
}}
"#, numbers = version.replace('.', ","))).unwrap();
    let done = Command::new(rc()).args(["/nologo", "/fo"]).args([&resource, &script]).status().unwrap();
    assert!(done.success(), "rc.exe could not compile {}", script.display());
    println!("cargo::rustc-link-arg-bins={}", resource.display());
}

/// The newest resource compiler installed.
fn rc() -> PathBuf {
    let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let found = std::fs::read_dir(kits).into_iter().flatten().flatten().map(|kit| kit.path().join(r"x64\rc.exe")).filter(|rc| rc.exists()).max();
    found.expect("the Windows SDK is needed, for rc.exe")
}
