use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const CONTRACT_ID: &str = "ragon-rs-automations@1";

fn main() {
    println!("cargo:rerun-if-env-changed=AGREED_INTERFACE");
    println!("cargo:rerun-if-env-changed=AGREED_INTERFACE_IMPL");
    println!("cargo:rerun-if-env-changed=RAGON_AUTOMATIONS_REAL_SRC");
    println!("cargo:rustc-check-cfg=cfg(agreed_interface_real)");

    let iface = env::var("AGREED_INTERFACE").unwrap_or_default();
    let side = env::var("AGREED_INTERFACE_IMPL").unwrap_or_default();
    if iface != CONTRACT_ID || side != "real" {
        return;
    }

    println!("cargo:rustc-cfg=agreed_interface_real");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let real_src = match env::var("RAGON_AUTOMATIONS_REAL_SRC") {
        Ok(val) if !val.is_empty() => PathBuf::from(val),
        _ => manifest_dir.join("../../../ragon-rs/automations/src"),
    };
    let real_src = fs::canonicalize(&real_src).unwrap_or(real_src);
    let lib_rs = real_src.join("lib.rs");
    assert!(
        lib_rs.is_file(),
        "{CONTRACT_ID}: AGREED_INTERFACE_IMPL=real, but {} does not exist",
        lib_rs.display()
    );

    emit_rerun_tree(&real_src);

    let source = fs::read_to_string(&lib_rs)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", lib_rs.display()));
    let rewritten = rewrite_root_source(&source, &real_src);

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap_or_default());
    let dest = out_dir.join("real_lib.rs");
    fs::write(&dest, rewritten)
        .unwrap_or_else(|err| panic!("failed to write {}: {err}", dest.display()));
}

fn emit_rerun_tree(dir: &Path) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            emit_rerun_tree(&path);
        } else {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
}

fn rewrite_root_source(source: &str, real_src: &Path) -> String {
    let mut out = String::with_capacity(source.len() + 256);
    let mut has_explicit_path_attr = false;
    let mut brace_depth: usize = 0;

    for line in source.lines() {
        let trimmed = line.trim();
        if brace_depth == 0 && (trimmed.starts_with("//!") || trimmed.starts_with("#![")) {
            out.push_str("// ");
            out.push_str(line);
            out.push('\n');
            continue;
        }

        if brace_depth == 0 && trimmed.starts_with("#[") && trimmed.contains("path") {
            has_explicit_path_attr = true;
            out.push_str(line);
            out.push('\n');
            continue;
        }

        if brace_depth == 0
            && !has_explicit_path_attr
            && let Some(mod_name) = parse_file_mod_decl(trimmed)
        {
            let file_candidate = real_src.join(format!("{mod_name}.rs"));
            let dir_candidate = real_src.join(&mod_name).join("mod.rs");
            let resolved = if file_candidate.is_file() || !dir_candidate.is_file() {
                file_candidate
            } else {
                dir_candidate
            };
            let escaped = resolved
                .to_string_lossy()
                .replace('\\', "\\\\")
                .replace('"', "\\\"");
            out.push_str(&format!("#[path = \"{escaped}\"]\n"));
        }

        if !trimmed.starts_with("#[") && !trimmed.starts_with("//") && !trimmed.is_empty() {
            has_explicit_path_attr = false;
        }

        for ch in trimmed.chars() {
            if ch == '{' {
                brace_depth = brace_depth.saturating_add(1);
            } else if ch == '}' {
                brace_depth = brace_depth.saturating_sub(1);
            }
        }

        out.push_str(line);
        out.push('\n');
    }
    out
}

fn parse_file_mod_decl(trimmed: &str) -> Option<String> {
    let without_comment = trimmed.split("//").next().unwrap_or(trimmed).trim();
    if !without_comment.ends_with(';') || without_comment.contains('{') {
        return None;
    }
    let body = without_comment.strip_suffix(';')?.trim();
    let rest = if let Some(r) = body.strip_prefix("mod ") {
        r
    } else if let Some(r) = body.strip_prefix("pub mod ") {
        r
    } else if let Some(r) = body.strip_prefix("pub(crate) mod ") {
        r
    } else {
        body.strip_prefix("pub(super) mod ")?
    };
    let ident = rest.trim().strip_prefix("r#").unwrap_or(rest.trim());
    if !ident.is_empty()
        && ident
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        Some(ident.to_owned())
    } else {
        None
    }
}
