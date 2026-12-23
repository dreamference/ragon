//! An adapter lane owns only its directory. Register it when that directory
//! lands, so the interface and each group can be built independently.
use std::path::Path;
fn main() {
    println!("cargo:rerun-if-changed=src/engines");
    for group in ["general", "code", "science", "media"] {
        println!("cargo:rustc-check-cfg=cfg(engine_{group})");
        if Path::new("src/engines")
            .join(group)
            .join("mod.rs")
            .is_file()
        {
            println!("cargo:rustc-cfg=engine_{group}");
        }
    }
}
