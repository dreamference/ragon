//! What `ragon web` serves from the sidecars on this machine (specs/DREAMFERENCE_RAGON_ASK.md
//! §6, §7): the images the image search service kept, read from its store, and the microphone's
//! audio, passed to the speech-to-text service for text. Both services are started by `ragon-admin
//! images start` and `ragon-admin voice start`; neither is reached anywhere but on loopback.

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

/// The image store, under the user's home folder (`image_search_sidecar.py` IMAGE_STORE_DIR).
pub const IMAGE_STORE: &str = ".config/dreamference/image-search/data/images";

/// The speech-to-text service (`speech_sidecar.py`), published on loopback only.
pub const SPEECH_ADDR: &str = "127.0.0.1:8100";
/// Loopback ports of the local sidecar services (§7.12).
pub const SEARXNG_PORT: u16 = 8888;
pub const GOOGLE_PORT: u16 = 8767;
pub const IMAGE_SEARCH_PORT: u16 = 8768;
pub const SPEECH_PORT: u16 = 8100;

/// The model it transcribes with (`speech_sidecar.py` STT_MODEL).
pub const SPEECH_MODEL: &str = "Systran/faster-whisper-small";

/// The largest recording `/api/transcribe` takes: minutes of compressed speech.
pub const AUDIO_CAP: u64 = 25 * 1024 * 1024;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// A first transcription may wait for the model to load.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_ANSWER_BYTES: u64 = 1024 * 1024;

/// Whether `name` is a stored image's file name: 16 lowercase hex digits and `.jpg`, which is all
/// the service writes. Nothing else is looked up, so no path can leave the store.
pub fn image_name_ok(name: &str) -> bool {
    name.strip_suffix(".jpg")
        .is_some_and(|stem| stem.len() == 16 && stem.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))
}

/// Reads a stored image. A Mac node can fall back to the daemon's private store over loopback.
pub async fn read_image(store: &Path, name: &str, sidecar: Option<SocketAddr>) -> Option<Vec<u8>> {
    if !image_name_ok(name) {
        return None;
    }
    let path = store.join(name);
    // A link is refused: the local store holds only files the service wrote.
    if tokio::fs::symlink_metadata(&path).await.is_ok_and(|metadata| metadata.is_file()) {
        return tokio::fs::read(path).await.ok();
    }
    tokio::time::timeout(CONNECT_TIMEOUT, read_sidecar_image(sidecar?, name)).await.ok()?
}

async fn read_sidecar_image(addr: SocketAddr, name: &str) -> Option<Vec<u8>> {
    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode, header};
    use hyper_util::rt::TokioIo;

    let stream = TcpStream::connect(addr).await.ok()?;
    let (mut client, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.ok()?;
    tokio::spawn(connection);
    let request = Request::get(format!("/images/{name}"))
        .header(header::HOST, addr.to_string())
        .header(header::CONNECTION, "close")
        .body(Body::empty()).ok()?;
    let response = client.send_request(request).await.ok()?;
    if response.status() != StatusCode::OK
        || response.headers().get(header::CONTENT_TYPE)?.as_bytes() != b"image/jpeg"
    {
        return None;
    }
    // Same upper bound as the image search service's full-size download.
    to_bytes(Body::new(response.into_body()), 15 * 1024 * 1024).await.ok().map(|bytes| bytes.to_vec())
}

/// The media type of a recording, without parameters, when it is audio.
pub fn audio_type(content_type: Option<&str>) -> Option<String> {
    let media = content_type?.split(';').next()?.trim().to_ascii_lowercase();
    (media.starts_with("audio/") && media.len() > "audio/".len()).then_some(media)
}

/// Why a transcription failed.
#[derive(Debug, PartialEq, Eq)]
pub enum SpeechError {
    /// Nothing answers: the service is not running.
    Unavailable,
    /// It answered, but not with text.
    Failed(String),
}

fn extension(media: &str) -> &'static str {
    match media {
        "audio/ogg" => "ogg",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" | "audio/aac" => "m4a",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        "audio/mpeg" | "audio/mp3" => "mp3",
        _ => "webm",
    }
}

/// The `multipart/form-data` body the service's `/v1/audio/transcriptions` takes.
pub fn multipart(boundary: &str, audio: &[u8], media: &str) -> Vec<u8> {
    let mut body = Vec::with_capacity(audio.len() + 512);
    for (name, value) in [("model", SPEECH_MODEL), ("response_format", "json")] {
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"speech.{}\"\r\nContent-Type: {media}\r\n\r\n",
            extension(media)
        )
        .as_bytes(),
    );
    body.extend_from_slice(audio);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

/// Splits a raw HTTP response into its status and body, decoding a chunked body.
pub fn parse_response(raw: &[u8]) -> Result<(u16, Vec<u8>), String> {
    let split = raw.windows(4).position(|window| window == b"\r\n\r\n").ok_or("no end of headers")?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let body = &raw[split + 4..];
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| crate::ascii_uint::<u16>(code))
        .ok_or("no status line")?;
    let chunked = head.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });
    Ok((status, if chunked { dechunk(body)? } else { body.to_vec() }))
}

fn dechunk(mut body: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let end = body.windows(2).position(|window| window == b"\r\n").ok_or("bad chunk")?;
        let size_text = String::from_utf8_lossy(&body[..end]);
        let size = crate::ascii_hex_u64(size_text.split(';').next().unwrap_or_default().trim()).and_then(|size| usize::try_from(size).ok()).ok_or("bad chunk size")?;
        body = &body[end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if body.len() < size {
            return Err("short chunk".into());
        }
        out.extend_from_slice(&body[..size]);
        body = body.get(size + 2..).unwrap_or_default();
    }
}

/// Sends a recording to the service at `addr` and returns the text.
pub async fn transcribe(addr: &str, audio: &[u8], media: &str) -> Result<String, SpeechError> {
    let mut stream = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
        Ok(Ok(stream)) => stream,
        _ => return Err(SpeechError::Unavailable),
    };
    let boundary = format!("ragon-{:016x}", rand::random::<u64>());
    let body = multipart(&boundary, audio, media);
    let head = format!(
        "POST /v1/audio/transcriptions HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAccept: application/json\r\n\
Content-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let exchange = async {
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(&body).await?;
        let mut raw = Vec::new();
        (&mut stream).take(MAX_ANSWER_BYTES).read_to_end(&mut raw).await?;
        Ok::<_, std::io::Error>(raw)
    };
    let raw = match tokio::time::timeout(ANSWER_TIMEOUT, exchange).await {
        Ok(Ok(raw)) => raw,
        Ok(Err(err)) => return Err(SpeechError::Failed(err.to_string())),
        Err(_) => return Err(SpeechError::Failed("no answer in time".into())),
    };
    let (status, body) = parse_response(&raw).map_err(SpeechError::Failed)?;
    if status != 200 {
        let detail = String::from_utf8_lossy(&body).chars().take(200).collect::<String>();
        return Err(SpeechError::Failed(format!("HTTP {status}: {detail}")));
    }
    let answer: serde_json::Value = serde_json::from_slice(&body).map_err(|err| SpeechError::Failed(err.to_string()))?;
    answer
        .get("text")
        .and_then(|text| text.as_str())
        .map(|text| text.trim().to_string())
        .ok_or_else(|| SpeechError::Failed("no text in the answer".into()))
}

const ALLOWED_SIDECAR_IDS: &[&str] = &[
    "searxng", "google", "images", "voice", "codex", "code", "docs", "desktop",
];
const ALLOWED_TIERS: &[&str] = &[
    "default", "config", "environment", "session", "sealed", "unavailable",
];
const ALLOWED_OVERRIDES: &[&str] = &[
    "environment", "repository_config", "sealed", "resolver_unavailable",
];
const ALLOWED_AUDIT_SESSIONS: &[&str] = &[
    "exec", "tui", "web", "app", "compat", "ide", "docs", "sync",
];
const ALLOWED_AUDIT_VERDICTS: &[&str] = &["pass", "fail", "unproven"];

fn sanitize_settings(raw: Option<&serde_json::Value>) -> serde_json::Value {
    let Some(map) = raw.and_then(serde_json::Value::as_object) else {
        return serde_json::json!({});
    };
    let mut clean = serde_json::Map::new();
    for (key, value) in map {
        let lower = key.to_ascii_lowercase();
        if lower.contains("secret")
            || lower.contains("token")
            || lower.contains("password")
            || lower.contains("email")
            || lower.contains("path")
            || lower.contains("key")
        {
            continue;
        }
        match value {
            serde_json::Value::Bool(_) | serde_json::Value::Null => {
                clean.insert(key.clone(), value.clone());
            }
            serde_json::Value::Number(num) if num.as_u64().is_some() || num.as_i64().is_some() => {
                clean.insert(key.clone(), value.clone());
            }
            serde_json::Value::String(text)
                if text.len() <= 128
                    && !text.contains('/')
                    && !text.contains('\\')
                    && !text.contains('@')
                    && text.chars().all(|ch| !ch.is_control()) =>
            {
                clean.insert(key.clone(), serde_json::Value::String(text.clone()));
            }
            serde_json::Value::String(text)
                if key == "model"
                    && text.len() <= 128
                    && !text.contains('\\')
                    && !text.contains('@')
                    && !text.starts_with('/')
                    && text.chars().all(|ch| !ch.is_control()) =>
            {
                clean.insert(key.clone(), serde_json::Value::String(text.clone()));
            }
            _ => {}
        }
    }
    serde_json::Value::Object(clean)
}

fn sanitize_sidecar_card(raw: &serde_json::Value) -> Option<serde_json::Value> {
    let map = raw.as_object()?;
    let id = map.get("id").and_then(serde_json::Value::as_str)?;
    if !ALLOWED_SIDECAR_IDS.contains(&id) {
        return None;
    }
    let running = match map.get("running") {
        Some(serde_json::Value::Bool(flag)) => serde_json::Value::Bool(*flag),
        _ => serde_json::Value::Null,
    };
    let enabled = map.get("enabled").and_then(serde_json::Value::as_bool).unwrap_or(false);
    let state = map
        .get("state")
        .and_then(serde_json::Value::as_str)
        .filter(|val| matches!(*val, "running" | "stopped" | "absent" | "ready" | "missing"))
        .unwrap_or("absent");
    let memory_bytes = map
        .get("memoryBytes")
        .and_then(serde_json::Value::as_u64)
        .map_or(serde_json::Value::Null, serde_json::Value::from);
    let settings = sanitize_settings(map.get("settings"));
    Some(serde_json::json!({
        "id": id,
        "running": running,
        "enabled": enabled,
        "state": state,
        "memoryBytes": memory_bytes,
        "settings": settings,
    }))
}

fn sanitize_last_audit(raw: Option<&serde_json::Value>) -> serde_json::Value {
    let Some(map) = raw.and_then(serde_json::Value::as_object) else {
        return serde_json::Value::Null;
    };
    let Some(at) = map
        .get("at")
        .and_then(serde_json::Value::as_str)
        .filter(|val| val.len() <= 40 && val.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | ':' | '+' | 'T' | 'Z')))
    else {
        return serde_json::Value::Null;
    };
    let Some(session) = map
        .get("session")
        .and_then(serde_json::Value::as_str)
        .filter(|val| ALLOWED_AUDIT_SESSIONS.contains(val))
    else {
        return serde_json::Value::Null;
    };
    let Some(verdict) = map
        .get("verdict")
        .and_then(serde_json::Value::as_str)
        .filter(|val| ALLOWED_AUDIT_VERDICTS.contains(val))
    else {
        return serde_json::Value::Null;
    };
    let problem_count = map
        .get("problemCount")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
        .min(1000);
    serde_json::json!({
        "at": at,
        "session": session,
        "verdict": verdict,
        "problemCount": problem_count,
    })
}

/// Why the telemetry export did not confirm an air gap that is set to on, as the node words it
/// (`telemetry-export`, `admin/telemetry_export.rs`). The export passes on what the system told it too,
/// paths included, so any other reason is not repeated.
const UNCONFIRMED: &[&str] = &[
    "an environment value keeps the export on",
    "an environment value keeps the export on: DREAMFERENCE_RAGON_AIRGAPPED says off where the \
     telemetry export runs, and it overrides this setting; remove it there, restart Ragon and set the \
     air gap to on again",
    "the telemetry export still reads the air gap as off",
    "the export has not ended",
    "no telemetry export has answered that it reads the air gap as on",
    "no telemetry export has answered yet",
    "the note about it cannot be read",
    "the answer cannot be read",
];
const UNCONFIRMED_OTHER: &str = "the telemetry export on the node gives the reason";

/// How the node begins each sentence that ends with such a reason (`admin/native_runner.rs`).
const UNCONFIRMED_STATUS: &str = "Air-gap is set to on for this node, but not confirmed: ";
const REFUSED_SET: [&str; 2] = [
    "The air-gap setting is saved, but Air-gap is not confirmed as on: ",
    "Air-gap is off for this node, but the telemetry export stays held: ",
];

/// `start` with the reason that `said` gives after it, if that is a known one (#1700).
fn with_known_reason(start: &str, said: &str) -> String {
    let why = said.strip_prefix(start).and_then(|why| why.strip_suffix('.'));
    let why = why.filter(|why| UNCONFIRMED.contains(why)).unwrap_or(UNCONFIRMED_OTHER);
    format!("{start}{why}.")
}

/// A refused change says why too. Its other refusals are the node's own fixed sentences.
fn sanitize_refused_airgap(response: &mut serde_json::Value) {
    let Some(summary) = response.pointer_mut("/result/summary") else {
        return;
    };
    let said = summary.as_str().unwrap_or_default();
    if let Some(start) = REFUSED_SET.iter().find(|start| said.starts_with(**start)) {
        *summary = serde_json::Value::String(with_known_reason(start, said));
    }
}

/// Enforces fail-closed non-secret field projection for Admin sidecar and air-gap actions.
pub fn sanitize_admin_sidecar_response(action: &str, response: &mut serde_json::Value) {
    if response.get("ok").and_then(serde_json::Value::as_bool) != Some(true) {
        if action == "airgap.set" {
            sanitize_refused_airgap(response);
        }
        return;
    }
    let Some(fields) = response.pointer_mut("/result/fields") else {
        return;
    };
    match action {
        "airgap.status" | "airgap.set" => {
            let level = fields
                .get("level")
                .and_then(serde_json::Value::as_str)
                .filter(|val| matches!(*val, "off" | "on"))
                .unwrap_or("on");
            let configured = fields
                .get("configured")
                .and_then(serde_json::Value::as_str)
                .filter(|val| matches!(*val, "off" | "on"))
                .unwrap_or("on");
            let tier = fields
                .get("tier")
                .and_then(serde_json::Value::as_str)
                .filter(|val| ALLOWED_TIERS.contains(val))
                .unwrap_or("unavailable");
            let override_tier = fields
                .get("overrideTier")
                .and_then(serde_json::Value::as_str)
                .filter(|val| ALLOWED_OVERRIDES.contains(val))
                .map_or(serde_json::Value::Null, |val| serde_json::Value::String(val.to_string()));
            let config_writable = fields
                .get("configWritable")
                .or_else(|| fields.get("writable")) // a node of an older release
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            // By the levels as they go to the page, which offers Off by them. A set answer has no `configured`.
            let unconfirmed = (action == "airgap.status" && level == "off" && configured == "on").then(|| {
                let said = fields.get("unconfirmed").and_then(serde_json::Value::as_str);
                with_known_reason(UNCONFIRMED_STATUS, said.unwrap_or_default())
            });
            let summary = unconfirmed.clone().unwrap_or(format!("Air-gap is {level} for this node."));
            let last_audit = sanitize_last_audit(fields.get("lastAudit"));
            let items: Vec<serde_json::Value> = fields
                .get("items")
                .and_then(serde_json::Value::as_array)
                .map(|arr| arr.iter().take(16).filter_map(sanitize_sidecar_card).collect())
                .unwrap_or_default();
            *fields = serde_json::json!({
                "level": level,
                "configured": configured,
                "tier": tier,
                "overrideTier": override_tier,
                "configWritable": config_writable,
                "lastAudit": last_audit,
                "items": items,
            });
            if let Some(sentence) = unconfirmed {
                fields["unconfirmed"] = serde_json::Value::String(sentence);
            }
            // The node's own summary has the same reason in it.
            if action == "airgap.status" {
                response["result"]["summary"] = serde_json::Value::String(summary);
            }
        }
        "searxng.status" | "google.status" | "images.status" | "voice.status" | "desktop.status" => {
            *fields = sanitize_sidecar_card(fields).unwrap_or_else(|| serde_json::json!({}));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mac_sidecar_image_is_served_with_an_empty_local_store() {
        use axum::{Router, routing::get};

        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let jpeg = [0xff, 0xd8, 0xff, 0xd9];
        let name = "0123456789abcdef.jpg";
        let app = Router::new().route(
            "/images/0123456789abcdef.jpg",
            get(move || async move { ([(axum::http::header::CONTENT_TYPE, "image/jpeg")], jpeg.to_vec()) }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let store = tempfile::tempdir().unwrap();

        assert_eq!(read_image(store.path(), name, Some(addr)).await.as_deref(), Some(jpeg.as_slice()));
        assert!(read_image(store.path(), name, None).await.is_none());
        assert!(read_image(store.path(), "../0123456789abcdef.jpg", Some(addr)).await.is_none());
        server.abort();
    }

    #[test]
    fn only_the_names_the_service_writes_are_images() {
        assert!(image_name_ok("0123456789abcdef.jpg"));
        for bad in ["0123456789ABCDEF.jpg", "0123456789abcde.jpg", "../0123456789abcdef.jpg", "0123456789abcdef.png", "a.jpg", ""] {
            assert!(!image_name_ok(bad), "{bad}");
        }
    }

    #[test]
    fn only_audio_is_transcribed() {
        assert_eq!(audio_type(Some("audio/webm;codecs=opus")), Some("audio/webm".to_string()));
        assert_eq!(audio_type(Some("Audio/OGG")), Some("audio/ogg".to_string()));
        assert_eq!(audio_type(Some("text/plain")), None);
        assert_eq!(audio_type(Some("audio/")), None);
        assert_eq!(audio_type(None), None);
    }

    #[test]
    fn the_form_names_the_model_and_carries_the_audio() {
        let body = String::from_utf8_lossy(&multipart("b", b"RIFFdata", "audio/wav")).into_owned();
        assert!(body.starts_with("--b\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nSystran/faster-whisper-small\r\n"));
        assert!(body.contains("filename=\"speech.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFFdata\r\n--b--\r\n"));
    }

    #[test]
    fn responses_are_parsed_plain_and_chunked() {
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi").unwrap(), (200, b"hi".to_vec()));
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhe\r\n3\r\nllo\r\n0\r\n\r\n";
        assert_eq!(parse_response(chunked).unwrap(), (200, b"hello".to_vec()));
    }

    #[test]
    fn admin_sidecar_projection_fails_closed_and_strips_secrets_and_paths() {
        let mut payload = serde_json::json!({
            "ok": true,
            "result": {
                "ok": true,
                "fields": {
                    "level": "invalid",
                    "configured": "off",
                    "tier": "/home/user/.config/dreamference/config.toml",
                    "overrideTier": "environment",
                    "configWritable": true,
                    "source": "/home/user/secret",
                    "lastAudit": {
                        "at": "2026-12-06T08:30:00Z",
                        "session": "web",
                        "verdict": "pass",
                        "problemCount": 0,
                        "problems": ["192.0.2.9:443"],
                        "path": "/home/user/.ragon/audit/x.json"
                    },
                    "items": [
                        {
                            "id": "google",
                            "running": true,
                            "enabled": true,
                            "state": "running",
                            "memoryBytes": 67108864_u64,
                            "settings": {
                                "port": GOOGLE_PORT,
                                "bind": "loopback",
                                "connectedAccounts": 2,
                                "accessToken": "ya29.PLANTED",
                                "email": "person@example.com",
                                "configPath": "/home/user/.config"
                            }
                        },
                        {
                            "id": "voice",
                            "running": false,
                            "enabled": true,
                            "state": "stopped",
                            "memoryBytes": null,
                            "settings": {
                                "port": SPEECH_PORT,
                                "model": SPEECH_MODEL
                            }
                        }
                    ]
                }
            }
        });
        sanitize_admin_sidecar_response("airgap.status", &mut payload);
        let fields = &payload["result"]["fields"];
        assert_eq!(fields["level"], "on");
        assert_eq!(fields["tier"], "unavailable");
        assert_eq!(fields["overrideTier"], "environment");
        assert!(fields.get("source").is_none());
        assert_eq!(fields["lastAudit"], serde_json::json!({
            "at": "2026-12-06T08:30:00Z",
            "session": "web",
            "verdict": "pass",
            "problemCount": 0
        }));
        let serialized = payload.to_string();
        for marker in ["ya29.PLANTED", "person@example.com", "/home/user", "192.0.2.9"] {
            assert!(!serialized.contains(marker), "leaked {marker}");
        }
        assert_eq!(fields["items"][0]["settings"]["connectedAccounts"], 2);
        assert_eq!(fields["items"][1]["settings"]["model"], SPEECH_MODEL);
    }

    /// #1700: only sentences this server knows go to the page, and the reason is never lost.
    #[test]
    fn why_an_air_gap_is_not_confirmed_is_one_of_the_known_sentences() {
        let vectors: serde_json::Value =
            serde_json::from_str(include_str!("../vectors/airgap-unconfirmed.json")).unwrap();
        let answer = |level: &str, configured: &str, said: Option<&str>| {
            let mut fields = serde_json::json!({ "level": level, "configured": configured, "configWritable": true });
            if let Some(said) = said {
                fields["unconfirmed"] = said.into();
            }
            let mut wire = serde_json::json!({ "ok": true, "result": {
                "ok": true, "summary": said.unwrap_or("/home/user/private/summary"), "fields": fields,
            } });
            sanitize_admin_sidecar_response("airgap.status", &mut wire);
            wire
        };
        for case in vectors["cases"].as_array().unwrap() {
            let times = case["repeat"].as_u64().unwrap_or(1) as usize;
            let said = case["reason"].as_str().map(|why| {
                format!("Air-gap is set to on for this node, but not confirmed: {}.", why.repeat(times))
            });
            let wire = answer("off", "on", said.as_deref());
            assert_eq!(wire["result"]["fields"]["unconfirmed"], case["shown"], "{}", case["name"]);
            assert_eq!(wire["result"]["summary"], case["shown"], "{}", case["name"]);
            assert!(!wire.to_string().contains("/home/user"), "{wire}");
        }
        // A refused change has the same reasons in its summary; what else it refuses for stays.
        for start in [
            "The air-gap setting is saved, but Air-gap is not confirmed as on: ",
            "Air-gap is off for this node, but the telemetry export stays held: ",
        ] {
            for case in vectors["cases"].as_array().unwrap() {
                let Some(why) = case["reason"].as_str() else { continue };
                let why = why.repeat(case["repeat"].as_u64().unwrap_or(1) as usize);
                let mut wire = serde_json::json!({ "ok": false, "result": {
                    "ok": false, "refused": "export", "summary": format!("{start}{why}."),
                } });
                sanitize_admin_sidecar_response("airgap.set", &mut wire);
                let shown = case["shown"].as_str().unwrap().split_once("confirmed: ").unwrap().1;
                assert_eq!(wire["result"]["summary"], format!("{start}{shown}"), "{}", case["name"]);
            }
        }
        let refused = serde_json::json!({ "ok": false, "result": {
            "ok": false, "refused": "stricter_tier", "summary": "Air-gap stays on.",
        } });
        let mut wire = refused.clone();
        sanitize_admin_sidecar_response("airgap.set", &mut wire);
        assert_eq!(wire, refused);
        // An answer without `configured` counts as set to on, and then it has its sentence too.
        let mut wire = serde_json::json!({ "ok": true, "result": { "ok": true, "fields": { "level": "off" } } });
        sanitize_admin_sidecar_response("airgap.status", &mut wire);
        let fields = &wire["result"]["fields"];
        assert_eq!((&fields["configured"], fields["unconfirmed"].is_string()), (&"on".into(), true), "{wire}");
        for (level, configured) in [("on", "on"), ("off", "off")] {
            let wire = answer(level, configured, Some("/home/user/private/reason"));
            assert!(wire["result"]["fields"].get("unconfirmed").is_none(), "{wire}");
            assert_eq!(wire["result"]["summary"], format!("Air-gap is {level} for this node."));
            assert!(!wire.to_string().contains("/home/user"), "{wire}");
        }
    }
}

#[cfg(test)]
mod radix_plus_tests {
    use super::*;

    #[test]
    fn a_response_with_a_signed_status_or_chunk_size_is_refused() {
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nx").unwrap().0, 200);
        assert!(parse_response(b"HTTP/1.1 +200 OK\r\nContent-Length: 1\r\n\r\nx").is_err());
        assert!(parse_response("HTTP/1.1 \u{662}00 OK\r\nContent-Length: 1\r\n\r\nx".as_bytes()).is_err());
        assert_eq!(dechunk(b"1\r\nx\r\n0\r\n\r\n").unwrap(), b"x");
        assert!(dechunk(b"+1\r\nx\r\n0\r\n\r\n").is_err());
        assert!(dechunk("\u{661}\r\nx\r\n0\r\n\r\n".as_bytes()).is_err());
    }
}
