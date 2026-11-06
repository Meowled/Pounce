//! Compiles pounce.rc (icon + version info) with the newest Windows SDK rc.exe and links the .res into the exe.
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=pounce.rc");
    println!("cargo:rerun-if-changed=../pounce.ico");
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut found: Vec<PathBuf> = std::fs::read_dir(&kits).into_iter().flatten().flatten()
        .map(|e| e.path().join("x64").join("rc.exe")).filter(|p| p.exists()).collect();
    found.sort();
    let Some(rc) = found.pop() else { println!("cargo:warning=rc.exe not found: building without the icon"); return };
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("pounce.res");
    let ok = std::process::Command::new(rc).args(["/nologo", "/fo"]).arg(&out).arg("pounce.rc").status().is_ok_and(|s| s.success());
    if ok { println!("cargo:rustc-link-arg-bins={}", out.display()); } else { println!("cargo:warning=rc.exe failed: building without the icon"); }
}
