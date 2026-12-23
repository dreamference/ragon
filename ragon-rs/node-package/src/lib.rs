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

/// A name part no two calls in one process share: macOS's clock ticks in microseconds, so the clock
/// alone gave two parallel tests the same scratch directory (and each deleted the other's files).
#[cfg(test)]
pub(crate) fn unique_suffix() -> u128 {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    (nanos << 24) | u128::from(COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst) & 0xff_ffff)
}

#[cfg(test)]
mod unique_suffix_tests {
    #[test]
    fn calls_in_the_same_clock_tick_get_different_names() {
        let seen: std::collections::HashSet<u128> = (0..10_000).map(|_| super::unique_suffix()).collect();
        assert_eq!(seen.len(), 10_000);
    }

    #[test]
    fn parallel_callers_never_share_a_name() {
        let all = std::sync::Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let mine: Vec<u128> = (0..1_000).map(|_| super::unique_suffix()).collect();
                    all.lock().unwrap().extend(mine);
                });
            }
        });
        let all = all.into_inner().unwrap();
        let unique: std::collections::HashSet<_> = all.iter().collect();
        assert_eq!(unique.len(), all.len());
    }
}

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

#[cfg(test)]
mod digest_tests {
    #[test]
    fn hex_is_lower_case_and_zero_padded() {
        assert_eq!(super::hex(&[0x00, 0x0a, 0xff]), "000aff");
        assert_eq!(super::hex(&[]), "");
    }

    #[test]
    fn the_reader_digest_matches_the_slice_digest_and_counts_bytes_across_pieces() {
        let empty = super::sha256_reader(std::io::empty()).unwrap();
        assert_eq!(empty.0, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(empty.1, 0);
        // More than one 1 MiB read piece.
        let big = vec![7u8; (1 << 20) + 5];
        let (sum, size) = super::sha256_reader(&big[..]).unwrap();
        assert_eq!(size, big.len() as u64);
        assert_eq!(sum, super::hex_sha256(&big));
    }
}
