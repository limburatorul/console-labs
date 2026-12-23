//! Puts Microsoft's newer console next to the program, where the engine looks for it: twice as fast as the one in
//! Windows when a lot of text comes. Without these files the program still works, with the console in Windows.

fn main() {
    println!("cargo::rerun-if-changed=conpty");
    let out = std::env::var("OUT_DIR").unwrap(); // target/<profile>/build/..., as deep as this Cargo likes
    let program = std::path::Path::new(&out).ancestors().find(|p| p.ends_with("build")).unwrap().parent().unwrap();
    for file in ["conpty.dll", "OpenConsole.exe"] {
        std::fs::copy(format!("conpty/{file}"), program.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
    }
}
