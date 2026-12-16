//! The node's signed sidecar archive (bar W13): one zip per release and target, beside the engine
//! zip, listed in the release's signed `SHA256SUMS`.
//!
//! Layout of `ragon-sidecars-<version>-<target>.zip`:
//! - `ragon-sidecars.json`, the manifest ([`manifest`]): every other entry with its SHA-256 and size;
//! - `bin/...`: the sidecar programs and their DLLs, and `bin/sidecars/<id>.json`, one descriptor per
//!   sidecar (interface I1) plus the node policy `bin/sidecars/policy.json`. They land in the
//!   update's tree beside `ragon.exe`, so the supervisor's `{install}` and `sidecars` folder are where
//!   the descriptors expect them and a rollback of the tree rolls them back too;
//! - `models/...`: the voice and image models, into the node's model store
//!   (`ProgramData\Ragon\models`, the descriptors' `{models}`), outside the swapped tree;
//! - `notices/...`: the redistribution notices of what the archive carries.
//!
//! Order on the node: the archive's checksum against the signed sums ([`archive::check_sums`]),
//! then the full set against its manifest ([`archive::open`]) before anything changes, then
//! [`archive::stage`]; at the swap [`models::apply`] (replaced models are moved aside, never
//! copied), then [`health::wait_healthy`], then [`models::commit`] or [`models::rollback`].

pub mod archive;
pub mod cli;
pub mod health;
pub mod manifest;
pub mod models;
pub mod pack;

/// SHA-256 of a byte slice, lower-case hex.
pub fn hex_sha256(bytes: &[u8]) -> String {
    use sha2::Digest;
    hex(&sha2::Sha256::digest(bytes))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 and length of everything `reader` yields, read in 1 MiB pieces (models are gigabytes).
pub fn sha256_reader(mut reader: impl std::io::Read) -> std::io::Result<(String, u64)> {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hex(&hasher.finalize()), total))
}

/// SHA-256 of a file, streamed.
pub fn sha256_file(path: &std::path::Path) -> std::io::Result<String> {
    Ok(sha256_reader(std::fs::File::open(path)?)?.0)
}
