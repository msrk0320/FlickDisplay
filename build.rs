use std::path::PathBuf;
use std::process::Command;

fn find_rc_exe() -> Option<PathBuf> {
    if Command::new("rc.exe").arg("/?").output().is_ok() {
        return Some(PathBuf::from("rc.exe"));
    }
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = std::fs::read_dir(&kits) {
        let mut versions: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path().join("x64").join("rc.exe"))
            .filter(|p| p.exists())
            .collect();
        versions.sort();
        if let Some(latest) = versions.pop() {
            return Some(latest);
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
        let res_path = out_dir.join("app.res");
        if let Some(rc) = find_rc_exe() {
            let status = Command::new(rc)
                .args(["/nologo", "/fo"])
                .arg(&res_path)
                .arg("app.rc")
                .status()
                .expect("failed to execute rc.exe");
            assert!(status.success(), "rc.exe failed compiling app.rc");
            println!("cargo:rustc-link-arg={}", res_path.display());
            println!("cargo:rustc-link-arg=/MANIFEST:NO");
        } else {
            let manifest = PathBuf::from("app.manifest").canonicalize().unwrap();
            println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
            println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
        }
    }
}
