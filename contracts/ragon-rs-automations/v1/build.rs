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

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap_or_default());
    let staged_src = out_dir.join("real_src");
    if staged_src.exists() {
        let _ = fs::remove_dir_all(&staged_src);
    }
    copy_and_normalize_tree(&real_src, &staged_src, true);

    let source = fs::read_to_string(&lib_rs)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", lib_rs.display()));
    let rewritten = rewrite_root_source(&source, &staged_src);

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

/// Copies `src_dir` into `dst_dir`, converting Rust 2018+ `<mod>.rs` + `<mod>/` pairs into
/// `<mod>/mod.rs` so `#[path = ".../<mod>/mod.rs"] mod <mod>;` resolves nested submodules
/// at any depth without E0583.
fn copy_and_normalize_tree(src_dir: &Path, dst_dir: &Path, is_root: bool) {
    fs::create_dir_all(dst_dir)
        .unwrap_or_else(|err| panic!("failed to create {}: {err}", dst_dir.display()));
    let Ok(entries) = fs::read_dir(src_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let src_path = entry.path();
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        if src_path.is_dir() {
            copy_and_normalize_tree(&src_path, &dst_dir.join(name_str), false);
            continue;
        }
        if let Some(stem) = name_str.strip_suffix(".rs")
            && stem != "mod"
            && !(is_root && stem == "lib")
        {
            let sub_src_dir = src_dir.join(stem);
            if sub_src_dir.is_dir() && !sub_src_dir.join("mod.rs").is_file() {
                let target_dir = dst_dir.join(stem);
                fs::create_dir_all(&target_dir).unwrap_or_else(|err| {
                    panic!("failed to create {}: {err}", target_dir.display())
                });
                let mod_dest = target_dir.join("mod.rs");
                fs::copy(&src_path, &mod_dest).unwrap_or_else(|err| {
                    panic!(
                        "failed to copy {} to {}: {err}",
                        src_path.display(),
                        mod_dest.display()
                    )
                });
                continue;
            }
        }
        let dst_path = dst_dir.join(name_str);
        fs::copy(&src_path, &dst_path).unwrap_or_else(|err| {
            panic!(
                "failed to copy {} to {}: {err}",
                src_path.display(),
                dst_path.display()
            )
        });
    }
}

#[derive(Default)]
struct LexState {
    brace_depth: usize,
    block_comment_depth: usize,
    in_string: bool,
    raw_string_hashes: Option<usize>,
}

impl LexState {
    fn at_top_level_code(&self) -> bool {
        self.brace_depth == 0
            && self.block_comment_depth == 0
            && !self.in_string
            && self.raw_string_hashes.is_none()
    }

    fn advance_line(&mut self, line: &str) {
        let bytes = line.as_bytes();
        let len = bytes.len();
        let mut i = 0;

        while i < len {
            if self.block_comment_depth > 0 {
                if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    self.block_comment_depth += 1;
                    i += 2;
                } else if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    self.block_comment_depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }

            if let Some(hashes) = self.raw_string_hashes {
                if bytes[i] == b'"' && i + 1 + hashes <= len {
                    let closing = bytes[i + 1..i + 1 + hashes].iter().all(|&b| b == b'#');
                    if closing {
                        self.raw_string_hashes = None;
                        i += 1 + hashes;
                        continue;
                    }
                }
                i += 1;
                continue;
            }

            if self.in_string {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(len);
                } else if bytes[i] == b'"' {
                    self.in_string = false;
                    i += 1;
                } else {
                    i += 1;
                }
                continue;
            }

            if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'/' {
                break;
            }
            if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                self.block_comment_depth = 1;
                i += 2;
                continue;
            }
            if bytes[i] == b'r'
                && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
            {
                let mut h = 0;
                while i + 1 + h < len && bytes[i + 1 + h] == b'#' {
                    h += 1;
                }
                if i + 1 + h < len && bytes[i + 1 + h] == b'"' {
                    self.raw_string_hashes = Some(h);
                    i += 2 + h;
                    continue;
                }
            }
            if bytes[i] == b'"' {
                self.in_string = true;
                i += 1;
                continue;
            }
            if bytes[i] == b'\'' {
                if let Some(after_char) = skip_char_literal(&line[i..]) {
                    i += after_char;
                    continue;
                }
                i += 1;
                continue;
            }
            if bytes[i] == b'{' {
                self.brace_depth = self.brace_depth.saturating_add(1);
            } else if bytes[i] == b'}' {
                self.brace_depth = self.brace_depth.saturating_sub(1);
            }
            i += 1;
        }
    }
}

fn skip_char_literal(rest: &str) -> Option<usize> {
    let mut chars = rest.char_indices();
    let (0, '\'') = chars.next()? else {
        return None;
    };
    let (_, second) = chars.next()?;
    if second == '\\' {
        for (idx, ch) in chars {
            if ch == '\'' {
                return Some(idx + 1);
            }
        }
        None
    } else if second != '\'' {
        let (idx, third) = chars.next()?;
        if third == '\'' { Some(idx + 1) } else { None }
    } else {
        None
    }
}

fn rewrite_root_source(source: &str, staged_src: &Path) -> String {
    let mut out = String::with_capacity(source.len() + 256);
    let mut has_explicit_path_attr = false;
    let mut lex = LexState::default();
    let mut inner_attr_brackets: usize = 0;
    let mut in_inner_block_doc = false;

    for line in source.lines() {
        let trimmed = line.trim();

        if in_inner_block_doc {
            out.push_str("// ");
            out.push_str(line);
            out.push('\n');
            if trimmed.contains("*/") {
                in_inner_block_doc = false;
            }
            continue;
        }

        if inner_attr_brackets > 0 {
            out.push_str("// ");
            out.push_str(line);
            out.push('\n');
            inner_attr_brackets = update_bracket_depth(inner_attr_brackets, trimmed);
            continue;
        }

        if lex.at_top_level_code() && trimmed.starts_with("/*!") {
            out.push_str("// ");
            out.push_str(line);
            out.push('\n');
            if !trimmed.contains("*/") {
                in_inner_block_doc = true;
            }
            continue;
        }

        if lex.at_top_level_code() && trimmed.starts_with("//!") {
            out.push_str("// ");
            out.push_str(line);
            out.push('\n');
            continue;
        }

        if lex.at_top_level_code() && trimmed.starts_with("#![") {
            out.push_str("// ");
            out.push_str(line);
            out.push('\n');
            inner_attr_brackets = update_bracket_depth(0, trimmed);
            continue;
        }

        if lex.at_top_level_code() && trimmed.starts_with("#[") && trimmed.contains("path") {
            if let Some(rewritten_attr) = rewrite_explicit_path_attr(line, staged_src) {
                out.push_str(&rewritten_attr);
                out.push('\n');
            } else {
                out.push_str(line);
                out.push('\n');
            }
            has_explicit_path_attr = true;
            lex.advance_line(line);
            continue;
        }

        if lex.at_top_level_code()
            && !has_explicit_path_attr
            && let Some(mod_name) = parse_file_mod_decl(trimmed)
        {
            let dir_candidate = staged_src.join(&mod_name).join("mod.rs");
            let file_candidate = staged_src.join(format!("{mod_name}.rs"));
            let resolved = if dir_candidate.is_file() {
                dir_candidate
            } else {
                file_candidate
            };
            let escaped = escape_path(&resolved);
            out.push_str(&format!("#[path = \"{escaped}\"]\n"));
        }

        if lex.at_top_level_code()
            && !trimmed.starts_with("#[")
            && !trimmed.starts_with("//")
            && !trimmed.is_empty()
        {
            has_explicit_path_attr = false;
        }

        lex.advance_line(line);

        out.push_str(line);
        out.push('\n');
    }
    out
}

fn update_bracket_depth(mut depth: usize, line: &str) -> usize {
    let code = line.split("//").next().unwrap_or(line);
    let mut in_str = false;
    let mut prev_backslash = false;
    for b in code.bytes() {
        if in_str {
            if b == b'"' && !prev_backslash {
                in_str = false;
            }
            prev_backslash = b == b'\\' && !prev_backslash;
            continue;
        }
        if b == b'"' {
            in_str = true;
            prev_backslash = false;
        } else if b == b'[' {
            depth = depth.saturating_add(1);
        } else if b == b']' {
            depth = depth.saturating_sub(1);
        }
    }
    depth
}

fn rewrite_explicit_path_attr(line: &str, staged_src: &Path) -> Option<String> {
    let start_quote = line.find('"')?;
    let rest = &line[start_quote + 1..];
    let end_quote = rest.find('"')?;
    let rel = &rest[..end_quote];
    let p = Path::new(rel);
    if p.is_absolute() {
        return None;
    }
    let joined = staged_src.join(p);
    let escaped = escape_path(&joined);
    let mut out = String::new();
    out.push_str(&line[..=start_quote]);
    out.push_str(&escaped);
    out.push_str(&rest[end_quote..]);
    Some(out)
}

fn escape_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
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
