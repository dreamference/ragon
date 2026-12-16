//! `ragon-node-package`: the sidecar archive's commands (crate docs in lib.rs; verbs in cli.rs).

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match ragon_node_package::cli::main("ragon-node-package", &args) {
        0 => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    const VOICE_JSON: &[u8] = br#"{"schema":1,"id":"voice","label":"Voice","program":"voice/ragon-voice.exe","start_timeout_s":30}"#;

    /// An archive not made by the packer: these entries and a manifest that agrees with them.
    fn raw_zip(path: &Path, files: &[(&str, &[u8])]) {
        use ragon_node_package::manifest::{Entry, MANIFEST, Manifest};
        use std::io::Write;
        let manifest = Manifest {
            version: "0.9.11".into(),
            target: "windows-x86_64".into(),
            sidecars: files
                .iter()
                .filter_map(|(p, _)| p.strip_prefix("bin/sidecars/").and_then(|n| n.strip_suffix(".json")))
                .filter(|n| *n != "policy")
                .map(str::to_string)
                .collect(),
            files: files.iter().map(|(p, b)| Entry { path: p.to_string(), sha256: ragon_node_package::hex_sha256(b), size: b.len() as u64 }).collect(),
        };
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file(MANIFEST, opts).unwrap();
        zip.write_all(manifest.to_json().as_bytes()).unwrap();
        for (p, b) in files {
            zip.start_file(*p, opts).unwrap();
            zip.write_all(b).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn pack_and_verify_refuse_an_empty_payload_and_one_without_the_policy() {
        // Review rv4's fixture, through the command: both used to exit 0.
        let dir = std::env::temp_dir().join(format!("ragon-np-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let (b, out) = (bin.display().to_string(), dir.join("a.zip"));
        let o = out.display().to_string();
        let pack = args(&["pack", "--version", "0.9.11", "--target", "windows-x86_64", "--bin", &b, "--out", &o]);
        assert!(run(&pack).unwrap_err().contains("describes no sidecar"));
        std::fs::create_dir_all(bin.join("sidecars")).unwrap();
        std::fs::create_dir_all(bin.join("voice")).unwrap();
        std::fs::write(bin.join("sidecars/voice.json"), VOICE_JSON).unwrap();
        std::fs::write(bin.join("voice/ragon-voice.exe"), b"MZ voice").unwrap();
        assert!(run(&pack).unwrap_err().contains("lacks bin/sidecars/policy.json"));
        assert!(!out.exists());
        // An archive made some other way is refused by verify.
        raw_zip(&out, &[("bin/sidecars/voice.json", VOICE_JSON), ("bin/voice/ragon-voice.exe", b"MZ voice")]);
        assert!(run(&args(&["verify", "--archive", &o])).unwrap_err().contains("lacks bin/sidecars/policy.json"));
        raw_zip(&out, &[]);
        assert!(run(&args(&["verify", "--archive", &o])).unwrap_err().contains("describes no sidecar"));
        // With the policy it packs and verifies.
        std::fs::write(bin.join("sidecars/policy.json"), b"{}").unwrap();
        run(&pack).unwrap();
        run(&args(&["verify", "--archive", &o])).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
