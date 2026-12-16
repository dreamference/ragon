// Embeds the Ragon UI build in the binary (specs/DREAMFERENCE_RAGON_ASK.md §4.1: no files
// to go stale, nothing loaded from elsewhere). `RAGON_WEB_UI_DIST` names the UI's `dist` folder
// (desktop/ui after `npm run build`; `CodexBrandedBuilder` builds it and sets this for every `ragon`
// build); without it the table is empty and `/` serves a placeholder.

use std::path::Path;
use std::path::PathBuf;

fn walk(root: &Path, dir: &Path, files: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            walk(root, &path, files);
        } else if let Ok(relative) = path.strip_prefix(root) {
            let name = relative.components().map(|part| part.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
            files.push((name, path.clone()));
        }
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=RAGON_WEB_UI_DIST");
    println!("cargo:rerun-if-changed=static/design.css");
    println!("cargo:rerun-if-changed=static/pair.css");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("ui_assets.rs");
    let output_dir = out.parent().expect("output directory");
    let mut access_css = String::new();
    let mut files = Vec::new();
    if let Some(dist) = std::env::var_os("RAGON_WEB_UI_DIST").filter(|dist| !dist.is_empty()) {
        // Absolute, so `include_bytes!` finds the files from OUT_DIR; not canonical, because on
        // Windows that is a verbatim (`\\?\`) path.
        let dist = std::path::absolute(PathBuf::from(dist)).expect("RAGON_WEB_UI_DIST is a usable path");
        assert!(dist.join("index.html").is_file(), "RAGON_WEB_UI_DIST={} has no index.html", dist.display());
        println!("cargo:rerun-if-changed={}", dist.display());
        walk(&dist, &dist, &mut files);
        if dist.join("access-fonts.css").is_file() {
            access_css = std::fs::read_to_string(dist.join("access-fonts.css")).expect("read bundled fonts");
            files.retain(|(name, _)| name != "access-fonts.css");
        }
    }
    access_css.push_str(include_str!("static/design.css"));
    access_css.push_str(include_str!("static/pair.css"));
    std::fs::write(output_dir.join("pair.css"), access_css).expect("write public stylesheet");
    let mut code = String::from("pub static UI_ASSETS: &[(&str, &[u8])] = &[\n");
    for (name, path) in &files {
        println!("cargo:rerun-if-changed={}", path.display());
        code.push_str(&format!("    ({name:?}, include_bytes!({:?})),\n", path.display().to_string()));
    }
    code.push_str("];\n");
    std::fs::write(out, code).expect("write ui_assets.rs");
}
