use std::env;
use std::fs;
use std::path::Path;

fn main() {
    let root = env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let out = env::var("OUT_DIR").unwrap_or_default();
    let windows = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let mut code = String::new();
    for (name, file) in [("RG", "rg.exe"), ("FD", "fd.exe")] {
        let p = Path::new(&root).join(".jarvis").join("bin").join(file);
        println!("cargo:rerun-if-changed={}", p.display());
        if windows && p.is_file() {
            code.push_str(&format!(
                "pub const {name}: Option<&[u8]> = Some(include_bytes!({:?}));\n",
                p.display().to_string()
            ));
        } else {
            code.push_str(&format!("pub const {name}: Option<&[u8]> = None;\n"));
        }
    }
    let _ = fs::write(Path::new(&out).join("bins.rs"), code);
    println!("cargo:rerun-if-changed=build.rs");
}
