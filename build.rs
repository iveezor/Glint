use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=glint.ico");
    println!("cargo:rerun-if-changed=glint.rc");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let path = out.join(if msvc { "glint.res" } else { "glint.o" });
    let result = if msvc {
        Command::new("rc.exe")
            .args(["/nologo", "/fo"])
            .arg(&path)
            .arg("glint.rc")
            .status()
    } else {
        Command::new("windres")
            .args(["-i", "glint.rc", "-O", "coff", "-o"])
            .arg(&path)
            .status()
    };
    if result.is_ok_and(|v| v.success()) {
        println!("cargo:rustc-link-arg={}", path.display());
    } else {
        println!("cargo:warning=No resource compiler available. Building without a custom executable icon.");
    }
}
