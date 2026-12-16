use std::fs::File;
use std::io;
use std::path::PathBuf;

mod payload;

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=../assets/wisp.ico");
    println!("cargo:rerun-if-changed=../LICENSE");
    println!("cargo:rerun-if-changed=../README.md");
    println!("cargo:rerun-if-env-changed=LEANSHELL_EMBED_DIR");

    // Optionally embed release executables (leanshell.exe, leanshell-settings.exe) into payload.zip
    // when packaged with LEANSHELL_EMBED_DIR set so leanshell-setup.exe is a single self-contained installer.
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").ok_or_else(|| io::Error::other("OUT_DIR missing"))?);
    let payload_zip = out_dir.join("payload.zip");
    if let Some(dir) = std::env::var_os("LEANSHELL_EMBED_DIR").filter(|s| !s.is_empty()) {
        let dir = PathBuf::from(dir);
        payload::write(File::create(&payload_zip)?, |name| {
            let src = dir.join(name);
            println!("cargo:rerun-if-changed={}", src.display());
            File::open(&src).map_err(|error| io::Error::new(error.kind(), format!("Cannot embed {name}: {error}")))
        })?;
    } else {
        std::fs::write(&payload_zip, [])?;
    }

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        let nightly = std::env::var_os("CARGO_FEATURE_NIGHTLY").is_some();
        res.set_icon_with_id("../assets/wisp.ico", "1");
        res.set(
            "FileDescription",
            &format!("LeanShell Setup{}", if nightly { " (Nightly)" } else { "" }),
        );
        res.set("ProductName", if nightly { "LeanShell Nightly" } else { "LeanShell" });
        res.set(
            "LegalCopyright",
            "Copyright (c) 2026 Sumir Seth, LeanShell Contributors. MIT License.",
        );
        if let Err(e) = res.compile() {
            println!("cargo:warning=failed to embed Windows resources: {e}");
        }
    }
    Ok(())
}
