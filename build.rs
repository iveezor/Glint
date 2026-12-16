use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=glint.ico");
    println!("cargo:rerun-if-changed=glint.rc");
    println!("cargo:rerun-if-changed=glint.manifest");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let path = out.join(if msvc { "glint.res" } else { "glint.o" });
    // Recent WinLibs adds a second, conflicting manifest to every exe.
    // Keep its own endfile flags except that automatic manifest. The
    // resource we link below declares layered child window support.
    if !msvc {
        if let Ok(output) = Command::new("gcc").arg("-dumpspecs").output() {
            let specs = String::from_utf8_lossy(&output.stdout);
            let auto = "%{!shared:%:if-exists(default-manifest.o%s)}";
            if let Some(end) = specs
                .lines()
                .skip_while(|l| *l != "*endfile:")
                .nth(1)
                .filter(|s| s.contains(auto))
            {
                let spec = out.join("glint.specs");
                std::fs::write(&spec, format!("*endfile:\n{}\n\n", end.replace(auto, "")))
                    .expect("write application linker spec");
                println!("cargo:rustc-link-arg=-specs={}", spec.display());
            }
        }
    }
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
        panic!("The application manifest requires rc.exe (MSVC) or windres (GNU).");
    }
}
