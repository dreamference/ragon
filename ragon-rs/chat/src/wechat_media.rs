//! Files and images through iLink's media path (specs/DREAMFERENCE_RAGON_MESSENGERS_KAKAO_WECHAT.md,
//! KW-1 and KW-2). iLink does not carry a file in a message: the bytes go to a CDN encrypted with
//! AES-128-ECB (PKCS#7) under a key the sender makes, and the message carries the CDN's query
//! parameter and the key. This file holds the pure parts: the cipher, the key forms, the item
//! parsing, name and type hygiene. The HTTP half is in `wechat_ilink.rs`.
//!
//! The wire shapes follow the ClawBot plugin's published behaviour and are **[?]** until KW0's live
//! probes confirm them; every parse here fails closed: an item that does not read exactly is "lost",
//! never guessed at.

use aes::Aes128;
use aes::cipher::BlockDecrypt;
use aes::cipher::BlockEncrypt;
use aes::cipher::KeyInit;
use aes::cipher::generic_array::GenericArray;
use serde_json::Value;

/// The most one item may be, in and out (owner answer Q58 of 2026-12-07).
pub const LIMIT: usize = 20 * 1024 * 1024;
/// Items taken from one message; more are counted as not received.
pub const MAX_ITEMS: usize = 9;
/// The longest query parameter taken from the server.
const PARAM_MAX: usize = 4096;

/// Which kind of item iLink carries it as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Image,
    File,
}

/// What an inbound item says about where its bytes are and how to open them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaRef {
    pub kind: Kind,
    /// The CDN's `encrypted_query_param`; never a URL: the download address is built here.
    pub param: String,
    pub key: [u8; 16],
    pub name: String,
    /// The size the sender's client declared (the real limit is enforced on the bytes).
    pub declared: Option<u64>,
}

/// An item as parsed from a message: usable, or a kind not taken, or one that did not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Media(MediaRef),
    /// A video or a voice message: named in the "can't take" line.
    Dropped,
    /// An image or file item with a missing or malformed field.
    Lost,
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || !text.is_ascii() {
        return None;
    }
    // `from_str_radix` takes a sign, so `+f` would parse as a nibble; only hex digits count.
    if !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

/// Standard base64 (padding optional), or None on any other character.
pub fn unbase64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.trim_end_matches('=').chars() {
        let v = match c {
            'A'..='Z' => c as u32 - 'A' as u32,
            'a'..='z' => c as u32 - 'a' as u32 + 26,
            '0'..='9' => c as u32 - '0' as u32 + 52,
            '+' => 62,
            '/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// The key as iLink sends it: 32 hex characters, or base64 of the 16 raw bytes, or base64 of
/// those 32 hex characters (the plugin's form). Anything else is not a key.
pub fn parse_key(text: &str) -> Option<[u8; 16]> {
    let text = text.trim();
    let raw = if text.len() == 32 && text.chars().all(|c| c.is_ascii_hexdigit()) { unhex(text)? } else { unbase64(text)? };
    match raw.len() {
        16 => raw.try_into().ok(),
        32 => unhex(std::str::from_utf8(&raw).ok()?)?.try_into().ok(),
        _ => None,
    }
}

/// The length of `n` bytes after PKCS#7 padding (always at least one pad byte).
pub fn padded_len(n: usize) -> usize {
    (n / 16 + 1) * 16
}

pub fn encrypt(key: &[u8; 16], plain: &[u8]) -> Vec<u8> {
    let cipher = Aes128::new(GenericArray::from_slice(key));
    let pad = 16 - plain.len() % 16;
    let mut data = plain.to_vec();
    data.extend(std::iter::repeat_n(pad as u8, pad));
    for block in data.chunks_exact_mut(16) {
        cipher.encrypt_block(GenericArray::from_mut_slice(block));
    }
    data
}

/// The plain bytes, or None when the length is not whole blocks or the padding is not valid.
pub fn decrypt(key: &[u8; 16], data: &[u8]) -> Option<Vec<u8>> {
    if data.is_empty() || data.len() % 16 != 0 {
        return None;
    }
    let cipher = Aes128::new(GenericArray::from_slice(key));
    let mut plain = data.to_vec();
    for block in plain.chunks_exact_mut(16) {
        cipher.decrypt_block(GenericArray::from_mut_slice(block));
    }
    let pad = usize::from(*plain.last()?);
    if pad == 0 || pad > 16 || pad > plain.len() || plain[plain.len() - pad..].iter().any(|b| usize::from(*b) != pad) {
        return None;
    }
    plain.truncate(plain.len() - pad);
    Some(plain)
}

/// Percent-encodes everything outside the unreserved set, for a query value.
pub fn percent(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The image type the bytes themselves show, or None: a name or a vendor's word is not believed.
pub fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// The extension of an image type.
fn image_ext(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "jpg",
    }
}

/// Characters that draw nothing or reorder what is drawn (bidirectional overrides and isolates, zero-width
/// and joiner marks, the soft hyphen, the byte-order mark): `invoice<U+202E>fdp.exe` shows as `invoiceexe.pdf`.
fn invisible(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}' | '\u{180b}'..='\u{180f}'
        | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}'
        | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}'
        | '\u{e0000}'..='\u{e0fff}')
}

/// The most bytes a kept name takes: file systems cut a name at 255, and an extension may be added.
const NAME_BYTES: usize = 200;
/// The most characters a kept name takes.
const NAME_CHARS: usize = 100;

/// A file name that is safe to keep: the last path part only, no control, invisible or separator
/// characters, at most 100 characters and 200 bytes, never empty and never starting with a dot. A long
/// name loses the end of its stem, never its final suffix when that fits the limits.
pub fn clean_name(raw: &str, fallback: &str) -> String {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let kept: String = last.chars().filter(|c| !c.is_control() && !invisible(*c) && !matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|')).collect();
    let kept = kept.trim_start_matches(|c: char| c == '.' || c.is_whitespace()).trim_end();
    if kept.is_empty() {
        return fallback.to_string();
    }

    // Reserve room for a visible one-byte stem as well as the entire final suffix.
    let (stem, suffix) = match kept.rfind('.') {
        Some(i) if kept[i..].len() < NAME_BYTES && kept[i..].chars().count() < NAME_CHARS => kept.split_at(i),
        _ => (kept, ""),
    };
    let stem_bytes = NAME_BYTES - suffix.len();
    let stem_chars = NAME_CHARS - suffix.chars().count();
    let mut name = String::new();
    for c in stem.chars().take(stem_chars) {
        if name.len() + c.len_utf8() > stem_bytes {
            break;
        }
        name.push(c);
    }
    if suffix.is_empty() {
        if name.len() < stem.len() {
            // Truncating an over-budget suffix can expose an earlier extension.
            name = name.replace('.', "_");
        }
        name.truncate(name.trim_end().len());
    } else {
        if name.is_empty() {
            name.push('_');
        }
        name.push_str(suffix);
    }
    name
}

/// The name and type an inbound item is handed to the hub under. An image is an image only when its
/// bytes say so; a file is never one, whatever its name claims, so it is saved, not read as a picture.
pub fn describe(item: &MediaRef, bytes: &[u8]) -> (String, String) {
    match (item.kind, sniff_image(bytes)) {
        (Kind::Image, Some(mime)) => {
            let stem = clean_name(&item.name, "photo");
            let name = if stem.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case(image_ext(mime))) { stem } else { format!("photo.{}", image_ext(mime)) };
            (name, mime.to_string())
        }
        (Kind::Image, None) => (clean_name(&item.name, "photo.bin"), "application/octet-stream".to_string()),
        (Kind::File, _) => {
            let name = clean_name(&item.name, "file");
            let mime = match name.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase()).as_deref() {
                Some("pdf") => "application/pdf",
                Some("txt" | "md" | "log") => "text/plain",
                Some("csv") => "text/csv",
                Some("json") => "application/json",
                Some("zip") => "application/zip",
                _ => "application/octet-stream",
            };
            (name, mime.to_string())
        }
    }
}

fn media_of(node: &Value) -> Option<(String, Option<String>)> {
    let param = node.pointer("/media/encrypt_query_param").and_then(Value::as_str)?;
    if param.is_empty() || param.len() > PARAM_MAX || param.chars().any(char::is_control) {
        return None;
    }
    Some((param.to_string(), node.pointer("/media/aes_key").and_then(Value::as_str).map(str::to_string)))
}

fn size_of(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

/// One message item (`type` 2 image, 3 voice, 4 file, 5 video), or None for text and the rest.
pub fn parse_item(item: &Value) -> Option<Item> {
    match item.get("type").and_then(Value::as_i64)? {
        3 | 5 => Some(Item::Dropped),
        2 => {
            let node = item.get("image_item").unwrap_or(&Value::Null);
            // The image's own `aeskey` (hex) is the plugin's first choice, then the media's key.
            let key = node.get("aeskey").and_then(Value::as_str).and_then(parse_key).or_else(|| media_of(node).and_then(|(_, key)| key).and_then(|k| parse_key(&k)));
            Some(match (media_of(node), key) {
                (Some((param, _)), Some(key)) => Item::Media(MediaRef { kind: Kind::Image, param, key, name: String::new(), declared: size_of(node.get("mid_size")) }),
                _ => Item::Lost,
            })
        }
        4 => {
            let node = item.get("file_item").unwrap_or(&Value::Null);
            let key = media_of(node).and_then(|(_, key)| key).and_then(|k| parse_key(&k));
            Some(match (media_of(node), key) {
                (Some((param, _)), Some(key)) => Item::Media(MediaRef {
                    kind: Kind::File,
                    param,
                    key,
                    name: node.get("file_name").and_then(Value::as_str).unwrap_or_default().to_string(),
                    declared: size_of(node.get("len")),
                }),
                _ => Item::Lost,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn aes_matches_the_fips_197_vector() {
        let key: [u8; 16] = std::array::from_fn(|i| i as u8);
        let plain: Vec<u8> = (0..16u8).map(|i| i * 0x11).collect();
        let sealed = encrypt(&key, &plain);
        assert_eq!(hex(&sealed[..16]), "69c4e0d86a7b0430d8cdb78070b4c55a");
        assert_eq!(sealed.len(), 32, "a whole block still gets one block of padding");
        assert_eq!(decrypt(&key, &sealed), Some(plain));
    }

    #[test]
    fn padding_is_checked_and_lengths_are_whole_blocks() {
        let key = [7u8; 16];
        for n in [0usize, 1, 15, 16, 17, 1000] {
            let plain = vec![0xAB; n];
            let sealed = encrypt(&key, &plain);
            assert_eq!(sealed.len(), padded_len(n));
            assert_eq!(decrypt(&key, &sealed), Some(plain));
        }
        let mut sealed = encrypt(&key, b"hello");
        assert_eq!(decrypt(&key, &sealed[..15]), None);
        assert_eq!(decrypt(&key, &[]), None);
        assert_eq!(decrypt(&[8u8; 16], &sealed), None, "the wrong key does not read");
        *sealed.last_mut().unwrap() ^= 1;
        assert_eq!(decrypt(&key, &sealed), None, "a damaged last block does not read");
    }

    #[test]
    fn a_key_reads_in_the_three_forms_and_no_other() {
        let key: [u8; 16] = std::array::from_fn(|i| (i * 3) as u8);
        let h = hex(&key);
        let b64_raw = crate::wechat_ilink::base64(&key);
        let b64_hex = crate::wechat_ilink::base64(h.as_bytes());
        for form in [&h, &b64_raw, &b64_hex] {
            assert_eq!(parse_key(form), Some(key), "{form}");
        }
        for bad in ["", "zz", "AAAA", &h[..30], &format!("{h}00"), "!!!!!!!!!!!!!!!!!!!!!!=="] {
            assert_eq!(parse_key(bad), None, "{bad}");
        }
    }

    #[test]
    fn names_are_safe_and_only_bytes_make_an_image() {
        assert_eq!(clean_name("../../etc/passwd", "file"), "passwd");
        assert_eq!(clean_name("C:\\x\\.hidden.txt", "file"), "hidden.txt");
        assert_eq!(clean_name("a\nb\0c.txt", "file"), "abc.txt");
        assert_eq!(clean_name("..", "file"), "file");
        assert_eq!(clean_name(&"x".repeat(300), "f").len(), 100);
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0];
        let item = |kind, name: &str| MediaRef { kind, param: "p".into(), key: [0; 16], name: name.into(), declared: None };
        assert_eq!(describe(&item(Kind::Image, ""), &png), ("photo.png".to_string(), "image/png".to_string()));
        assert_eq!(describe(&item(Kind::Image, "x.exe"), b"MZ not an image").1, "application/octet-stream");
        assert_eq!(describe(&item(Kind::File, "evil.png"), &png).1, "application/octet-stream", "a file named .png is not an image");
        assert_eq!(describe(&item(Kind::File, "r.pdf"), b"%PDF").1, "application/pdf");
    }

    #[test]
    fn a_long_name_keeps_its_final_extension_on_a_character_boundary() {
        let item = |name: String| MediaRef { kind: Kind::File, param: "p".into(), key: [0; 16], name, declared: None };
        // Multibyte stem past both caps, an earlier suffix and a final extension.
        let raw = format!("{}.png{}.pdf", "\u{1F600}".repeat(150), "\u{00e9}".repeat(150));
        let (name, mime) = describe(&item(raw), b"%PDF");
        assert!(name.ends_with(".pdf"), "{name}");
        assert!(name.len() <= NAME_BYTES && name.chars().count() <= NAME_CHARS, "{} {}", name.len(), name.chars().count());
        assert_eq!(mime, "application/pdf");
        let ascii = format!("{}.txt", "a".repeat(300));
        assert_eq!(clean_name(&ascii, "f").len(), 100);
        assert!(clean_name(&ascii, "f").ends_with(".txt"));
        // A name whose cut would expose an earlier suffix as the type keeps the real one.
        let tricky = format!("{}.exe.pdf", "b".repeat(300));
        assert!(clean_name(&tricky, "f").ends_with(".exe.pdf") || clean_name(&tricky, "f").ends_with(".pdf"));
    }

    #[test]
    fn a_cut_name_with_a_long_final_suffix_exposes_no_earlier_type() {
        let item = |name: String| MediaRef { kind: Kind::File, param: "p".into(), key: [0; 16], name, declared: None };
        // A long final suffix that fits both limits is kept whole, so `.pdf` at the old cut is never the type.
        let tail = ".notanextensionatall";
        let raw = format!("{}.pdf{}{tail}", "a".repeat(95), "b".repeat(200));
        let name = clean_name(&raw, "f");
        assert!(name.ends_with(tail) && name.chars().count() <= NAME_CHARS && name.len() <= NAME_BYTES, "{name}");
        let (name, mime) = describe(&item(raw), b"MZ");
        assert!(name.ends_with(tail) && !name.ends_with(".pdf"), "{name}");
        assert_eq!(mime, "application/octet-stream");
        // A final suffix over the character budget cannot be kept: the dots go, no type is left.
        let big = format!(".{}", "z".repeat(120));
        let raw = format!("{}.pdf{}{big}", "a".repeat(95), "b".repeat(200));
        let name = clean_name(&raw, "f");
        assert!(name.chars().count() <= NAME_CHARS && !name.contains('.'), "{name}");
        let (name, mime) = describe(&item(raw), b"MZ");
        assert!(!name.contains('.'), "{name}");
        assert_eq!(mime, "application/octet-stream");
        // Over the byte budget while within characters (multibyte suffix): same.
        let wide = format!(".{}", "\u{1F600}".repeat(60));
        let raw = format!("{}.pdf{}{wide}", "a".repeat(95), "b".repeat(200));
        let (name, mime) = describe(&item(raw), b"MZ");
        assert!(!name.contains('.') && name.len() <= NAME_BYTES, "{name}");
        assert_eq!(mime, "application/octet-stream");
    }

    #[test]
    fn describe_keeps_the_separator_when_the_first_stem_character_cannot_fit() {
        for spare in 1..=4 {
            // The dot and 48 four-byte characters use 193 bytes.
            let suffix = format!(".{}{}", "😀".repeat(48), "a".repeat(7 - spare));
            let original = format!("😀.pdf{suffix}");
            let item = MediaRef { kind: Kind::File, param: "p".into(), key: [0; 16], name: original, declared: None };
            let (name, mime) = describe(&item, b"file");
            let stem = if spare < 4 { "_" } else { "😀" };
            assert_eq!(name, format!("{stem}{suffix}"), "{spare} stem bytes available");
            assert_eq!(mime, "application/octet-stream");
        }
    }

    #[test]
    fn describe_keeps_a_suffix_only_if_it_leaves_room_for_a_stem() {
        for (suffix, fits) in [
            (format!(".{}", "x".repeat(98)), true),  // 99 characters
            (format!(".{}", "x".repeat(99)), false), // 100 characters
            (format!(".{}xx", "😀".repeat(49)), true), // 199 bytes
            (format!(".{}xxx", "😀".repeat(49)), false), // 200 bytes
        ] {
            let item = MediaRef {
                kind: Kind::File, param: "p".into(), key: [0; 16],
                name: format!("{}.pdf{suffix}", "a".repeat(96)), declared: None,
            };
            let (name, mime) = describe(&item, b"file");
            if fits {
                assert_eq!(name, format!("a{suffix}"));
            } else {
                assert!(!name.contains('.'), "{name}");
            }
            assert!(name.len() <= NAME_BYTES && name.chars().count() <= NAME_CHARS);
            assert_eq!(mime, "application/octet-stream");
        }
    }

    #[test]
    fn hidden_prefixes_and_interlinear_controls_cannot_become_a_file_name() {
        for raw in [". . . . .", "\u{fff9}", "\u{fffa}", "\u{fffb}"] {
            assert_eq!(clean_name(raw, "file"), "file");
        }
        assert_eq!(clean_name(". . . . .x\u{fffa}.txt", "file"), "x.txt");
    }

    #[test]
    fn default_ignorables_and_line_separators_are_dropped() {
        for c in ['\u{e0001}', '\u{e0020}', '\u{2028}', '\u{2029}', '\u{34f}', '\u{180e}', '\u{3164}', '\u{fe0f}', '\u{115f}', '\u{ffa0}'] {
            assert_eq!(clean_name(&format!("{c}{c}"), "file"), "file", "{c:?} alone falls back");
            assert_eq!(clean_name(&format!("a{c}b.txt"), "file"), "ab.txt", "{c:?} is removed");
        }
    }

    #[test]
    fn items_parse_exactly_or_are_lost() {
        let key = hex(&[1u8; 16]);
        let image = json!({ "type": 2, "image_item": { "aeskey": key, "media": { "encrypt_query_param": "AB=c&d", "aes_key": "bad" }, "mid_size": 99 } });
        let Some(Item::Media(got)) = parse_item(&image) else { panic!() };
        assert_eq!((got.kind, got.param.as_str(), got.key, got.declared), (Kind::Image, "AB=c&d", [1u8; 16], Some(99)));
        let file = json!({ "type": 4, "file_item": { "file_name": "r.pdf", "len": "12", "media": { "encrypt_query_param": "P", "aes_key": crate::wechat_ilink::base64(key.as_bytes()), "encrypt_type": 1 } } });
        let Some(Item::Media(got)) = parse_item(&file) else { panic!() };
        assert_eq!((got.kind, got.name.as_str(), got.declared), (Kind::File, "r.pdf", Some(12)));
        assert_eq!(parse_item(&json!({ "type": 5, "video_item": {} })), Some(Item::Dropped));
        assert_eq!(parse_item(&json!({ "type": 3, "voice_item": {} })), Some(Item::Dropped));
        assert_eq!(parse_item(&json!({ "type": 1, "text_item": { "text": "x" } })), None);
        for lost in [
            json!({ "type": 2, "image_item": {} }),
            json!({ "type": 2, "image_item": { "media": { "encrypt_query_param": "P" } } }),
            json!({ "type": 4, "file_item": { "media": { "aes_key": "AAAA" } } }),
            json!({ "type": 4, "file_item": { "media": { "encrypt_query_param": "", "aes_key": key } } }),
            json!({ "type": 4, "file_item": { "media": { "encrypt_query_param": "P", "aes_key": "short" } } }),
        ] {
            assert_eq!(parse_item(&lost), Some(Item::Lost), "{lost}");
        }
        assert_eq!(percent("a=b&c d/é"), "a%3Db%26c%20d%2F%C3%A9");
    }

    #[test]
    fn hex_and_base64_readers_refuse_what_is_not_theirs() {
        assert_eq!(unhex("00ff10"), Some(vec![0, 255, 16]));
        assert_eq!(unhex(""), Some(vec![]));
        for bad in ["f", "+f", "-1", "0x", "zz", "é1", "ab cd"] {
            assert_eq!(unhex(bad), None, "{bad}");
        }
        assert_eq!(unbase64("aGk"), Some(b"hi".to_vec()), "padding is optional");
        assert_eq!(unbase64("aGk="), Some(b"hi".to_vec()));
        assert_eq!(unbase64("aGVsbG8="), Some(b"hello".to_vec()));
        assert_eq!(unbase64("+/8"), Some(vec![0xfb, 0xff]));
        for bad in ["a-b_", "aG k", "aGk=x", "é"] {
            assert_eq!(unbase64(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_media_param_or_size_that_is_not_usable_loses_the_item() {
        let key = hex(&[2u8; 16]);
        let item = |param: &str, size: serde_json::Value| json!({ "type": 4, "file_item": { "len": size, "media": { "encrypt_query_param": param, "aes_key": key } } });
        let Some(Item::Media(ok)) = parse_item(&item("P", json!(7))) else { panic!() };
        assert_eq!(ok.declared, Some(7));
        for (size, want) in [(json!("x"), None), (json!(-1), None), (json!(1.5), None), (json!(null), None), (json!(true), None), (json!("42"), Some(42))] {
            let Some(Item::Media(got)) = parse_item(&item("P", size.clone())) else { panic!("{size}") };
            assert_eq!(got.declared, want, "{size}");
        }
        for bad in ["a\nb", "a\u{7f}b", "\0"] {
            assert_eq!(parse_item(&item(bad, json!(1))), Some(Item::Lost), "{bad:?}");
        }
        assert_eq!(parse_item(&item(&"p".repeat(PARAM_MAX), json!(1))).map(|i| matches!(i, Item::Media(_))), Some(true));
        assert_eq!(parse_item(&item(&"p".repeat(PARAM_MAX + 1), json!(1))), Some(Item::Lost));
        assert_eq!(parse_item(&json!({ "type": "2" })), None, "a type that is not a number is no item");
        assert_eq!(parse_item(&json!({ "image_item": {} })), None);
    }
}
