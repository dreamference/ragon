//! The signature check `ragon desk setup` and the first-use fetch run before they trust a desk
//! bundle's checksum: the same chain as `ragon update` (the release-wide `SHA256SUMS` signed by
//! Ragon's release key, which lists the per-target `.sha256sums`; src/release_signature.rs).

use ragon_desk::fetch::{Fetcher, fetch_bytes};

use crate::{release_signature as signature, update};

const SMALL_ASSET_BYTES: u64 = 1024 * 1024;

/// Checks `sums` (the per-target checksum file `sums_name`) against the release at `base`, with the
/// keys this build trusts.
pub fn verify_sums(fetcher: &dyn Fetcher, base: &str, sums_name: &str, sums: &[u8]) -> Result<(), String> {
    let trusted = signature::parse_keys(signature::TRUSTED_KEYS).map_err(|error| format!("{error:#}"))?;
    verify_with_keys(fetcher, base, sums_name, sums, &trusted)
}

fn verify_with_keys(
    fetcher: &dyn Fetcher,
    base: &str,
    sums_name: &str,
    sums: &[u8],
    trusted: &[[u8; 32]],
) -> Result<(), String> {
    let get = |name: &str| fetch_bytes(fetcher, &format!("{base}/{name}"), SMALL_ASSET_BYTES);
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).map_err(|_| "a signature file is not text".to_string());
    let all_sums = get(signature::SUMS_ASSET)?
        .ok_or_else(|| format!("the release is not signed ({} is missing)", signature::SUMS_ASSET))?;
    let signed = get(signature::SIGNATURE_ASSET)?
        .ok_or_else(|| format!("the release is not signed ({} is missing)", signature::SIGNATURE_ASSET))?;
    let signed = text(signed)?;
    let transition = match (get(signature::TRANSITION_KEY_ASSET)?, get(signature::TRANSITION_SIGNATURE_ASSET)?) {
        (Some(key), Some(endorsement)) => Some((text(key)?, text(endorsement)?)),
        _ => None,
    };
    update::check_signed_sums(
        sums_name,
        sums,
        &all_sums,
        &signed,
        transition.as_ref().map(|(key, endorsement)| (key.as_str(), endorsement.as_str())),
        trusted,
    )
    .map(|_| ())
    .map_err(|error| format!("{error:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use ragon_desk::fetch::Fetched;
    use std::collections::HashMap;
    use std::io::Write;

    struct Map(HashMap<String, Vec<u8>>);

    impl Fetcher for Map {
        fn fetch(&self, url: &str, out: &mut (dyn Write + Send), _: u64) -> Result<Fetched, String> {
            match self.0.get(url) {
                Some(bytes) => {
                    out.write_all(bytes).map_err(|error| error.to_string())?;
                    Ok(Fetched::Done { sha256: String::new(), bytes: bytes.len() as u64 })
                }
                None => Ok(Fetched::Missing),
            }
        }
    }

    fn release(key: &SigningKey, sums: &[u8]) -> Map {
        let all = format!("{}  ragon-x.sha256sums\n", update::hex_sha256(sums)).into_bytes();
        let signed = crate::release_signature::testing::sign(&all, key, signature::RELEASE_NAMESPACE);
        let mut files = HashMap::new();
        files.insert("https://r/SHA256SUMS".to_string(), all);
        files.insert("https://r/SHA256SUMS.sig".to_string(), signed.into_bytes());
        Map(files)
    }

    #[test]
    fn a_signed_release_passes_and_a_swapped_or_unsigned_one_fails() {
        let key = SigningKey::from_bytes(&[5; 32]);
        let trusted = [key.verifying_key().to_bytes()];
        let sums = b"aaaa  ragon-desk-x.tar.zst\n";
        let fetcher = release(&key, sums);
        verify_with_keys(&fetcher, "https://r", "ragon-x.sha256sums", sums, &trusted).unwrap();
        let swapped = b"bbbb  ragon-desk-x.tar.zst\n";
        assert!(verify_with_keys(&fetcher, "https://r", "ragon-x.sha256sums", swapped, &trusted).is_err());
        let stranger = [SigningKey::from_bytes(&[6; 32]).verifying_key().to_bytes()];
        assert!(verify_with_keys(&fetcher, "https://r", "ragon-x.sha256sums", sums, &stranger).is_err());
        let unsigned = Map(HashMap::new());
        let error = verify_with_keys(&unsigned, "https://r", "ragon-x.sha256sums", sums, &trusted).unwrap_err();
        assert!(error.contains("not signed"), "{error}");
    }

    #[test]
    fn a_missing_signature_a_non_text_signature_and_an_unlisted_sums_file_each_fail_with_their_reason() {
        let key = SigningKey::from_bytes(&[5; 32]);
        let trusted = [key.verifying_key().to_bytes()];
        let sums = b"aaaa  ragon-desk-x.tar.zst\n";

        let mut no_sig = release(&key, sums);
        no_sig.0.remove("https://r/SHA256SUMS.sig");
        let error = verify_with_keys(&no_sig, "https://r", "ragon-x.sha256sums", sums, &trusted).unwrap_err();
        assert!(error.contains("SHA256SUMS.sig is missing"), "{error}");

        let mut binary_sig = release(&key, sums);
        binary_sig.0.insert("https://r/SHA256SUMS.sig".to_string(), vec![0xff, 0xfe, 0x00]);
        let error = verify_with_keys(&binary_sig, "https://r", "ragon-x.sha256sums", sums, &trusted).unwrap_err();
        assert!(error.contains("not text"), "{error}");

        // The signed list names ragon-x.sha256sums only: another per-target file is not covered.
        let signed = release(&key, sums);
        assert!(verify_with_keys(&signed, "https://r", "ragon-y.sha256sums", sums, &trusted).is_err());
    }
}
