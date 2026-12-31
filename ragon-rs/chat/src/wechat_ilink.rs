//! The WeChat adapter, owner mode: ClawBot / iLink (specs/DREAMFERENCE_RAGON_MESSENGERS_KAKAO_WECHAT.md
//! §6, row KW4).
//!
//! It long-polls `getupdates` (no webhook, no open port) with the cursor kept in
//! `wechat-state.json`, takes text from paired `ilink_user_id`s only, and answers through
//! `sendmessage` with the message's `context_token`; `sendtyping` shows while a turn runs.
//! Approvals are plain text with a short code (`YES`/`NO`/`是`/`否`/the code). Files, images and the
//! no-edit "working…" progress are KW5.
//!
//! Request and response shapes follow Tencent's published protocol
//! (`github.com/Tencent/openclaw-weixin`, `docs/protocol.md`), checked against a stand-in iLink
//! server in `tests/wechat_ilink.rs`; they are verified against the real server only in Phase 0
//! (KW0) and the live run (KW13). Every wire name sits in this file's builders and parsers.
//!
//! Fail-closed rules: nothing is sent to Tencent before the typed `yes`; the bot token is only ever
//! sent to an `https://` name under `weixin.qq.com` (`api_root`), redirects are not followed, and
//! no error shown to the user carries a URL or the token.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::hash::BuildHasher;
use std::hash::Hasher;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

use crate::telegram::REPLY_LIMIT;
use crate::telegram::read_up_to;
use crate::hub::Hub;
use crate::hub::Inbound;
use crate::hub::Outbound;
pub use crate::lines::Lang;
use crate::wechat_media;
use crate::attachments::Media;
use crate::wechat_media::Item;
use crate::wechat_media::MediaRef;
use crate::lines::Line;
use crate::lines::pick;
use crate::lines::render;
use crate::store;
use crate::store::WechatConfig;
use crate::store::WechatState;

/// iLink's default API root; the QR-code flow always starts here.
/// Where the media CDN is (KW-1, KW-2). Fixed here: a download or upload address is built from it
/// and the server's query parameter, never taken from the server, and no bearer token goes to it.
pub const CDN_ROOT: &str = "https://novac2c.cdn.weixin.qq.com/c2c";
pub const API_ROOT: &str = "https://ilinkai.weixin.qq.com";

/// What `base_info.channel_version` carries (owner decision Q2, spec §6.4): the version string of
/// Tencent's ClawBot plugin for OpenClaw, `@tencent-weixin/openclaw-weixin`, as the npm registry's
/// `latest` tag had it on 2026-12-07 (2.4.10). The server reads the first three numbers. When
/// Tencent's plugin moves on and the server refuses this string, a release bumps it; nothing
/// fetches it. `base_info.bot_agent` stays `Ragon/<version>`.
pub const CHANNEL_VERSION: &str = "2.4.10";

/// Characters per `sendmessage` text: the neighbourhood of WeCom's limit (spec §6.2).
pub const MESSAGE_LIMIT: usize = 2000;
/// How long `errcode -14` pauses the adapter.
pub const PAUSE_SECS: u64 = 3600;
/// The client's patience for one long poll; the server holds it about 35 s.
const POLL_TIMEOUT: Duration = Duration::from_secs(45);
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const MEDIA_TIMEOUT: Duration = Duration::from_secs(120);
const TYPING_EVERY: Duration = Duration::from_secs(5);
/// Wrong pairing codes tolerated (accounts mode) before the adapter stops trying any.
const PAIRING_ATTEMPTS: u32 = 10;
/// Message ids remembered, to drop a redelivery.
const SEEN: usize = 256;

/// The bare `https://host` root for a server-supplied address, or None. Only the name
/// `ilinkai.weixin.qq.com` and names under `weixin.qq.com` qualify: no other scheme, user info,
/// port, path, query or odd character, so the bearer token is never sent anywhere else.
pub fn api_root(url: &str) -> Option<String> {
    let rest = url.trim().strip_prefix("https://")?;
    let host = rest.trim_end_matches('/');
    let ok_chars = !host.is_empty() && host.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-');
    let in_tencent = host == "weixin.qq.com" || host.ends_with(".weixin.qq.com");
    (ok_chars && in_tencent && !host.starts_with('.') && !host.contains("..")).then(|| format!("https://{host}"))
}

/// `iLink-App-ClientVersion`: the plugin version as `0x00MMNNPP`, in decimal.
pub fn client_version_number() -> String {
    let mut parts = CHANNEL_VERSION.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    let (major, minor, patch) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    ((major << 16) | (minor << 8) | patch).to_string()
}

/// An unpredictable number (the standard library's randomly seeded hasher): the `X-WECHAT-UIN`
/// header and message ids need no more than that.
pub(crate) fn random_u64() -> u64 {
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    hasher.finish()
}

/// `N` bytes from `ragon web`'s CSPRNG (`auth::random_hex`), for the file key and the file key's
/// name. Never the hasher above: that is for ids.
fn random_bytes<const N: usize>() -> Result<[u8; N], ApiError> {
    wechat_media::unhex(&ragon_web_server::auth::random_hex(N)).and_then(|v| v.try_into().ok()).ok_or_else(|| ApiError::plain("no random bytes for the file key"))
}

pub(crate) fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(TABLE[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Whether `id` is an iLink user id this adapter will use in a chat key and a URL query: a
/// conservative charset (`wxid…@im.wechat` looks like this), at most 128 bytes.
pub fn valid_user_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-' | '='))
}

/// An iLink error, without the request's URL.
#[derive(Clone, Debug, PartialEq)]
pub struct ApiError {
    pub message: String,
    /// The non-zero `errcode` or `ret` the server answered with.
    pub code: Option<i64>,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.code {
            Some(code) => write!(f, "{} (code {code})", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl ApiError {
    fn plain(message: impl Into<String>) -> ApiError {
        ApiError { message: message.into(), code: None }
    }

    /// `errcode -14`: the session is paused for one hour.
    pub fn is_pause(&self) -> bool {
        self.code == Some(-14)
    }

    /// The server's words say it will not take this client's version. Not in the protocol text:
    /// a guess at the wording, so a refusal worded otherwise shows as an ordinary error until
    /// KW0 or KW13 sees one.
    pub fn is_version_refusal(&self) -> bool {
        let text = self.message.to_ascii_lowercase();
        text.contains("version") && (text.contains("unsupported") || text.contains("too low") || text.contains("outdated") || text.contains("upgrade") || text.contains("update"))
    }
}

/// The iLink HTTP client. It never follows a redirect (the bearer token would go with it).
#[derive(Clone)]
pub struct IlinkApi {
    http: reqwest::Client,
    root: String,
    token: String,
    consent: Option<u64>,
    cdn: String,
}

/// Why a media transfer failed.
#[derive(Debug)]
pub enum MediaError {
    /// Over the 20 MB limit, by the declared size or by the bytes themselves.
    TooBig,
    Api(ApiError),
}

impl From<ApiError> for MediaError {
    fn from(err: ApiError) -> MediaError {
        MediaError::Api(err)
    }
}

impl IlinkApi {
    /// `root` is a bare `https://host` from [`api_root`] (tests pass the stand-in's loopback
    /// address); an empty `token` makes an unauthenticated client (the QR binding).
    pub fn new(root: &str, token: &str) -> IlinkApi {
        let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().expect("the HTTP client builds (rustls)");
        IlinkApi { http, root: root.trim_end_matches('/').to_string(), token: token.to_string(), consent: None, cdn: CDN_ROOT.to_string() }
    }

    fn active(&self, dir: &Path) -> Option<WechatConfig> {
        WechatConfig::load_unchecked(dir).filter(|config| {
            config.bot_token == self.token
                && config.baseurl.trim_end_matches('/') == self.root
                && Some(config.consented) == self.consent
        })
    }

    fn authorized(&self, dir: &Path, user: &str, accounts: bool) -> bool {
        self.admitted(dir, user, accounts).is_some()
    }

    /// What admits `user` under this setup right now; `None` when nothing does.
    fn admitted(&self, dir: &Path, user: &str, accounts: bool) -> Option<Admitted> {
        let config = self.active(dir)?;
        if paused(dir) {
            return None;
        }
        if accounts {
            crate::bindings::Bindings::try_load(dir).ok()?.get("wechat", user).cloned().map(Admitted::Account)
        } else {
            config.users.iter().any(|id| id == user).then_some(Admitted::Listed)
        }
    }

    fn base_info() -> Value {
        json!({ "channel_version": CHANNEL_VERSION, "bot_agent": format!("Ragon/{}", env!("CARGO_PKG_VERSION")) })
    }

    fn app_headers(builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        builder.header("iLink-App-Id", "bot").header("iLink-App-ClientVersion", client_version_number())
    }

    async fn finish(request: reqwest::RequestBuilder) -> Result<Value, ApiError> {
        let response = request.send().await.map_err(|err| ApiError::plain(without_url(&err)))?;
        let status = response.status();
        if !status.is_success() {
            return Err(ApiError::plain(format!("HTTP {}", status.as_u16())));
        }
        let bytes = read_up_to(response, REPLY_LIMIT)
            .await
            .map_err(|err| ApiError::plain(without_url(&err)))?
            .ok_or_else(|| ApiError::plain("iLink's reply is larger than the bridge reads"))?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|err| ApiError::plain(format!("iLink's reply is not JSON: {err}")))?;
        // Either field equal to -14 is the pause; else the first non-zero one.
        let codes: Vec<i64> = ["errcode", "ret"].iter().filter_map(|key| value.get(*key).and_then(Value::as_i64)).filter(|code| *code != 0).collect();
        let code = codes.iter().copied().find(|code| *code == -14).or_else(|| codes.first().copied());
        match code {
            Some(code) => Err(ApiError { message: value.get("errmsg").and_then(Value::as_str).unwrap_or("iLink refused the request").to_string(), code: Some(code) }),
            None => Ok(value),
        }
    }

    /// A bot API call: the bearer token, the headers and `base_info`.
    async fn bot(&self, path: &str, mut body: Value, timeout: Duration) -> Result<Value, ApiError> {
        if self.token.is_empty() {
            return Err(ApiError::plain("no bot token"));
        }
        body["base_info"] = Self::base_info();
        let request = Self::app_headers(self.http.post(format!("{}{path}", self.root)))
            .header("AuthorizationType", "ilink_bot_token")
            .header("Authorization", format!("Bearer {}", self.token))
            .header("X-WECHAT-UIN", base64(&(random_u64() as u32).to_string().into_bytes()))
            .timeout(timeout)
            .json(&body);
        Self::finish(request).await
    }

    /// `getupdates` with the cursor. A client-side timeout is an empty answer (the protocol's
    /// own reading of it), so the loop simply asks again.
    pub async fn get_updates(&self, cursor: &str) -> Result<Value, ApiError> {
        match self.bot("/ilink/bot/getupdates", json!({ "get_updates_buf": cursor }), POLL_TIMEOUT).await {
            Err(err) if err.code.is_none() && err.message.contains("timed out") => Ok(json!({ "ret": 0, "msgs": [], "get_updates_buf": cursor })),
            other => other,
        }
    }

    /// One text message to `to`, in the conversation of `context_token`.
    pub async fn send_text(&self, to: &str, text: &str, context_token: &str) -> Result<(), ApiError> {
        self.send_item(to, json!({ "type": 1, "text_item": { "text": text } }), context_token).await
    }

    async fn send_item(&self, to: &str, item: Value, context_token: &str) -> Result<(), ApiError> {
        let message = json!({
            "from_user_id": "",
            "to_user_id": to,
            "client_id": format!("ragon-{:016x}", random_u64()),
            "message_type": 2,
            "message_state": 2,
            "context_token": context_token,
            "item_list": [item],
        });
        self.bot("/ilink/bot/sendmessage", json!({ "msg": message }), CALL_TIMEOUT).await.map(|_| ())
    }

    /// Tests point the media CDN at their stand-in.
    #[must_use]
    pub fn with_cdn(mut self, cdn: &str) -> IlinkApi {
        self.cdn = cdn.trim_end_matches('/').to_string();
        self
    }

    /// Fetches and opens one inbound item. The declared size is checked first, then the bytes as
    /// they arrive (at most the limit plus one block of padding), then the padding.
    pub async fn download_media(&self, item: &MediaRef) -> Result<Vec<u8>, MediaError> {
        if item.declared.is_some_and(|n| n > wechat_media::LIMIT as u64) {
            return Err(MediaError::TooBig);
        }
        let cap = wechat_media::padded_len(wechat_media::LIMIT);
        let url = format!("{}/download?encrypted_query_param={}", self.cdn, wechat_media::percent(&item.param));
        let mut response = self.http.get(url).timeout(MEDIA_TIMEOUT).send().await.map_err(|err| ApiError::plain(without_url(&err)))?;
        if !response.status().is_success() {
            return Err(ApiError::plain(format!("CDN HTTP {}", response.status().as_u16())).into());
        }
        if response.content_length().is_some_and(|n| n > cap as u64) {
            return Err(MediaError::TooBig);
        }
        let mut sealed = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|err| ApiError::plain(without_url(&err)))? {
            if sealed.len() + chunk.len() > cap {
                return Err(MediaError::TooBig);
            }
            sealed.extend_from_slice(&chunk);
        }
        let plain = wechat_media::decrypt(&item.key, &sealed).ok_or_else(|| ApiError::plain("the item did not decrypt"))?;
        if plain.len() > wechat_media::LIMIT {
            return Err(MediaError::TooBig);
        }
        Ok(plain)
    }

    /// Sends a file or an image: encrypts under a fresh key, asks for an upload slot, puts the
    /// ciphertext on the CDN, then sends the message that points at it.
    async fn send_media(&self, to: &str, name: &str, bytes: &[u8], context_token: &str, authorized: impl Fn() -> bool) -> Result<(), MediaError> {
        if !authorized() {
            return Ok(());
        }
        use md5::Digest;
        if bytes.len() > wechat_media::LIMIT {
            return Err(MediaError::TooBig);
        }
        let (key, filekey) = (random_bytes::<16>()?, random_bytes::<16>()?);
        let (key_hex, filekey) = (wechat_media::hex(&key), wechat_media::hex(&filekey));
        let sealed = wechat_media::encrypt(&key, bytes);
        let image = wechat_media::sniff_image(bytes).is_some();
        let slot = self
            .bot(
                "/ilink/bot/getuploadurl",
                json!({
                    "filekey": filekey, "media_type": if image { 1 } else { 3 }, "to_user_id": to,
                    "rawsize": bytes.len(), "rawfilemd5": wechat_media::hex(&md5::Md5::digest(bytes)),
                    "filesize": sealed.len(), "no_need_thumb": true, "aeskey": key_hex,
                }),
                CALL_TIMEOUT,
            )
            .await?;
        let param = slot.get("upload_param").and_then(Value::as_str).filter(|p| !p.is_empty() && p.len() <= 4096).ok_or_else(|| ApiError::plain("iLink gave no upload slot"))?;
        if !authorized() {
            return Ok(());
        }
        let url = format!("{}/upload?encrypted_query_param={}&filekey={filekey}", self.cdn, wechat_media::percent(param));
        let response = self
            .http
            .post(url)
            .header("Content-Type", "application/octet-stream")
            .timeout(MEDIA_TIMEOUT)
            .body(sealed.clone())
            .send()
            .await
            .map_err(|err| ApiError::plain(without_url(&err)))?;
        if !response.status().is_success() {
            return Err(ApiError::plain(format!("CDN HTTP {}", response.status().as_u16())).into());
        }
        let download = response.headers().get("x-encrypted-param").and_then(|v| v.to_str().ok()).filter(|p| !p.is_empty() && p.len() <= 4096).ok_or_else(|| ApiError::plain("the CDN gave no download parameter"))?.to_string();
        // The message names the key as base64 of its hex text (the plugin's form).
        let media = json!({ "encrypt_query_param": download, "aes_key": base64(key_hex.as_bytes()), "encrypt_type": 1 });
        let item = if image {
            json!({ "type": 2, "image_item": { "media": media, "mid_size": sealed.len() } })
        } else {
            json!({ "type": 4, "file_item": { "media": media, "file_name": wechat_media::clean_name(name, "file"), "len": bytes.len().to_string() } })
        };
        if !authorized() {
            return Ok(());
        }
        self.send_item(to, item, context_token).await?;
        Ok(())
    }

    /// The typing ticket for a user.
    pub async fn typing_ticket(&self, user: &str, context_token: &str) -> Option<String> {
        let answer = self.bot("/ilink/bot/getconfig", json!({ "ilink_user_id": user, "context_token": context_token }), CALL_TIMEOUT).await.ok()?;
        answer.get("typing_ticket").and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_string)
    }

    /// `sendtyping`: `status` 1 types, 2 cancels.
    pub async fn send_typing(&self, user: &str, ticket: &str, status: u8) {
        let _ = self.bot("/ilink/bot/sendtyping", json!({ "ilink_user_id": user, "typing_ticket": ticket, "status": status }), CALL_TIMEOUT).await;
    }

    /// The binding's QR code: `(qrcode, qrcode_img_content)`. No token, no `base_info`.
    pub async fn bot_qrcode(&self) -> Result<(String, String), ApiError> {
        let request = Self::app_headers(self.http.post(format!("{}/ilink/bot/get_bot_qrcode?bot_type=3", self.root)))
            .header("AuthorizationType", "ilink_bot_token")
            .header("X-WECHAT-UIN", base64(&(random_u64() as u32).to_string().into_bytes()))
            .timeout(CALL_TIMEOUT)
            .json(&json!({ "local_token_list": [] }));
        let answer = Self::finish(request).await?;
        let text = |key: &str| answer.get(key).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_string);
        match (text("qrcode"), text("qrcode_img_content")) {
            (Some(code), Some(content)) => Ok((code, content)),
            _ => Err(ApiError::plain("iLink sent no QR code")),
        }
    }

    /// One poll of the binding's status (a long poll of about 35 s; a failure reads as `wait`).
    pub async fn qrcode_status(&self, qrcode: &str, verify_code: Option<&str>) -> Value {
        let mut query = vec![("qrcode", qrcode.to_string())];
        if let Some(code) = verify_code {
            query.push(("verify_code", code.to_string()));
        }
        let request = Self::app_headers(self.http.get(format!("{}/ilink/bot/get_qrcode_status", self.root))).query(&query).timeout(POLL_TIMEOUT);
        Self::finish(request).await.unwrap_or_else(|_| json!({ "status": "wait" }))
    }
}

/// A reqwest error's text without its URL.
fn without_url(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        "timed out".to_string()
    } else if err.is_connect() {
        "could not connect".to_string()
    } else {
        err.to_string().split(" for url").next().unwrap_or_default().to_string()
    }
}

// ---------------------------------------------------------------------------------------------
// Binding (`ragon chat wechat setup`)

/// What setup says and asks, so a test can drive it.
pub trait SetupIo: Send {
    fn say(&mut self, text: &str);
    /// A line of input after `prompt`; None at the end of input.
    fn ask(&mut self, prompt: &str, secret: bool) -> Option<String>;
    /// Shows the QR code for `content` where the user can scan it.
    fn show_qr(&mut self, content: &str);
}

/// How setup ended.
#[derive(Debug, PartialEq)]
pub enum SetupResult {
    /// Bound; the config was saved. Carries the binder's id.
    Bound(String),
    /// No consent: nothing was sent to Tencent.
    NoConsent,
    Failed(String),
}

/// Whether an address is one iLink may send the bot token to. Production: [`api_root`].
pub type RootCheck<'a> = &'a (dyn Fn(&str) -> Option<String> + Sync);

/// How setup paces its status polls and how long it waits for the scan.
#[derive(Clone, Copy, Debug)]
pub struct SetupTiming {
    /// The least time between two status polls (a failed or instant `wait` must not spin).
    pub pace: Duration,
    /// Give up after this long.
    pub deadline: Duration,
}

impl Default for SetupTiming {
    fn default() -> SetupTiming {
        SetupTiming { pace: Duration::from_secs(1), deadline: Duration::from_secs(10 * 60) }
    }
}

/// The consent, the QR code and the binding (spec §6.1). `root` is where the QR flow starts
/// ([`API_ROOT`]); `check` validates the `baseurl` and any redirect host the server names before
/// the token or the polling goes there. Nothing is sent to `root` before the typed `yes`.
pub async fn setup(dir: &Path, root: &str, check: RootCheck<'_>, lang: Lang, timing: SetupTiming, io: &mut dyn SetupIo) -> SetupResult {
    io.say(&render(&Line::ConsentWeChat, lang));
    if io.ask("Type yes to turn WeChat on: ", false).as_deref() != Some("yes") {
        io.say("WeChat stays off.");
        return SetupResult::NoConsent;
    }
    let consented = store::now_secs();
    let mut api = IlinkApi::new(root, "");
    let mut refreshes = 1;
    let mut pin: Option<String> = None;
    let (mut qrcode, content) = match api.bot_qrcode().await {
        Ok(pair) => pair,
        Err(err) => return SetupResult::Failed(format!("WeChat did not give a QR code: {err}")),
    };
    io.say("Scan this code in WeChat: Me → Settings → Plugins → ClawBot. Enter the PIN here if WeChat asks for it.");
    io.show_qr(&content);
    let deadline = std::time::Instant::now() + timing.deadline;
    loop {
        if std::time::Instant::now() >= deadline {
            return SetupResult::Failed("Timed out waiting for the scan; run setup again.".to_string());
        }
        let started = std::time::Instant::now();
        let status = api.qrcode_status(&qrcode, pin.as_deref()).await;
        if let Some(rest) = timing.pace.checked_sub(started.elapsed()) {
            tokio::time::sleep(rest).await;
        }
        let word = status.get("status").and_then(Value::as_str).unwrap_or("wait");
        if word.contains("need_verifycode") {
            match io.ask("PIN shown in WeChat: ", false).filter(|pin| !pin.is_empty() && pin.len() <= 16 && pin.chars().all(|c| c.is_ascii_digit())) {
                Some(digits) => pin = Some(digits),
                None => return SetupResult::Failed("WeChat asked for a PIN and none was typed.".to_string()),
            }
            continue;
        }
        match word {
            "scaned" => pin = None,
            "scaned_but_redirect" => {
                let host = status.get("redirect_host").and_then(Value::as_str).unwrap_or_default();
                match check(&format!("https://{host}")) {
                    Some(next) => api = IlinkApi::new(&next, ""),
                    None => return SetupResult::Failed("WeChat redirected setup to a name outside Tencent's; stopped.".to_string()),
                }
            }
            "binded_redirect" => return SetupResult::Failed("This bot is already bound; no new credentials were issued.".to_string()),
            "expired" | "verify_code_blocked" => {
                refreshes += 1;
                pin = None;
                if refreshes > 3 {
                    return SetupResult::Failed("The code expired three times; try again later.".to_string());
                }
                match api.bot_qrcode().await {
                    Ok((code, content)) => {
                        qrcode = code;
                        io.show_qr(&content);
                    }
                    Err(err) => return SetupResult::Failed(format!("WeChat did not give a new QR code: {err}")),
                }
            }
            "confirmed" => return save_binding(dir, &status, consented, check),
            _ => {}
        }
    }
}

fn save_binding(dir: &Path, status: &Value, consented: u64, check: RootCheck<'_>) -> SetupResult {
    let text = |key: &str| status.get(key).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_string);
    let (Some(bot_token), Some(ilink_bot_id), Some(binder)) = (text("bot_token"), text("ilink_bot_id"), text("ilink_user_id").filter(|id| valid_user_id(id))) else {
        return SetupResult::Failed("WeChat's answer lacked the bot's credentials; nothing was saved.".to_string());
    };
    let Some(baseurl) = text("baseurl").and_then(|url| check(&url)) else {
        return SetupResult::Failed("WeChat named an API address outside Tencent's; nothing was saved.".to_string());
    };
    let _lock = match store::private_dir(dir).and_then(|_| store::messenger_lock(dir)) {
        Ok(lock) => lock,
        Err(err) => return SetupResult::Failed(format!("Could not lock the binding settings: {err}")),
    };
    let config = WechatConfig { bot_token, ilink_bot_id, baseurl, binder: binder.clone(), consented, users: vec![binder.clone()] };
    match config.save(dir) {
        Ok(()) => {
            WechatState::default().save(dir);
            SetupResult::Bound(binder)
        }
        Err(err) => SetupResult::Failed(format!("Could not save the binding: {err}")),
    }
}

// ---------------------------------------------------------------------------------------------
// Inbound

/// One message from a user, as the poller reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct Incoming {
    /// The message's id, to drop a redelivery.
    pub id: String,
    pub from: String,
    pub text: String,
    pub context: Option<String>,
    /// Images and files to fetch (KW-1).
    pub media: Vec<MediaRef>,
    /// A video or a voice message came with it: said once, not taken.
    pub dropped: bool,
    /// Image or file items that did not read, and items past the per-message cap.
    pub lost: usize,
}

/// iLink carries direct messages only. Drop a group marker before creating a private reply route.
fn names_a_group(message: &Value) -> bool {
    ["group_id", "chat_room_id", "chatroom_id", "room_id", "group_name", "chatroom"]
        .iter()
        .any(|field| match message.get(field) {
            None | Some(Value::Null | Value::Bool(false)) => false,
            Some(Value::String(text)) => !text.is_empty(),
            Some(Value::Number(id)) => id.as_i64() != Some(0),
            Some(_) => true,
        })
}

/// The user messages in a `getupdates` answer: `message_type` 1 only, never from the bot itself.
pub fn parse_updates(response: &Value, bot_id: &str) -> Vec<Incoming> {
    let mut out = Vec::new();
    for message in response.get("msgs").and_then(Value::as_array).into_iter().flatten() {
        if message.get("message_type").and_then(Value::as_i64) != Some(1) || names_a_group(message) {
            continue;
        }
        let from = message.get("from_user_id").and_then(Value::as_str).unwrap_or_default();
        if !valid_user_id(from) || from == bot_id {
            continue;
        }
        let mut texts = Vec::new();
        let (mut media, mut dropped, mut lost) = (Vec::new(), false, 0usize);
        for item in message.get("item_list").and_then(Value::as_array).into_iter().flatten() {
            match item.get("type").and_then(Value::as_i64) {
                Some(1) => {
                    if let Some(text) = item.pointer("/text_item/text").and_then(Value::as_str) {
                        texts.push(text.to_string());
                    }
                }
                Some(2..=5) => match wechat_media::parse_item(item) {
                    Some(Item::Media(found)) if media.len() < wechat_media::MAX_ITEMS => media.push(found),
                    Some(Item::Media(_) | Item::Lost) => lost += 1,
                    Some(Item::Dropped) => dropped = true,
                    None => {}
                },
                _ => {}
            }
        }
        let id = ["message_id", "seq"].iter().find_map(|key| message.get(*key).and_then(Value::as_i64)).map(|n| n.to_string()).or_else(|| message.get("client_id").and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
        let context = message.get("context_token").and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_string);
        out.push(Incoming { id, from: from.to_string(), text: texts.join("\n"), context, media, dropped, lost });
    }
    out
}

/// The hub's chat key for an iLink user.
pub fn chat_key(user: &str) -> String {
    format!("wechat:{user}")
}

/// The iLink user in a chat key.
pub fn target(key: &str) -> Option<&str> {
    key.strip_prefix("wechat:").filter(|user| !user.is_empty())
}

/// An approval the user may still answer, as the renderer shows it.
#[derive(Clone, Debug)]
pub(crate) struct Open {
    pub(crate) nonce: String,
    pub(crate) code: String,
    pub(crate) options: usize,
}

impl Open {
    /// A question that takes any text (its only option is the decline): a typed answer is the
    /// user's own words and must reach the hub untouched.
    fn free_text(&self) -> bool {
        self.options == 1
    }
}

/// How a user was admitted: named in `wechat.json`, or bound to an account of the node.
#[derive(Clone, PartialEq)]
enum Admitted {
    Listed,
    Account(crate::bindings::Binding),
}

/// The conversation a user opened, and what admitted them then. An answer goes out only while that still
/// holds: after a pairing with another account, the earlier account's answers stay here.
#[derive(Clone)]
struct Conversation {
    token: String,
    admitted: Admitted,
}

impl Conversation {
    fn open(&self, api: &IlinkApi, dir: &Path, user: &str, accounts: bool) -> bool {
        api.admitted(dir, user, accounts).as_ref() == Some(&self.admitted)
    }
}

/// What the poller and the renderer share: the latest `context_token` of each paired chat, and
/// the open approvals with their codes.
#[derive(Default)]
pub struct Shared {
    contexts: HashMap<String, Conversation>,
    approvals: HashMap<String, Vec<Open>>,
    /// The language of the user's last message, for the lines the renderer says on its own.
    langs: HashMap<String, Lang>,
}

pub type SharedRef = Arc<StdMutex<Shared>>;

fn lock(shared: &SharedRef) -> std::sync::MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// How a typed message relates to the chat's open approvals.
#[derive(Debug, PartialEq)]
pub enum Reading {
    /// Not about approvals: the hub gets this text (`是`/`否` already turned into `yes`/`no`).
    Forward(String),
    /// Answers this approval with this option.
    Answer { approval: String, choice: usize },
    /// Names a code that is not open, or an answer the approval cannot take: nothing is answered.
    Refused,
}

pub(crate) fn read_reply(text: &str, open: &[Open]) -> Reading {
    let word = text.trim().trim_end_matches(['.', '!', '。', '！']).to_lowercase();
    let words: Vec<&str> = word.split_whitespace().collect();
    let polarity = |w: &str| match w {
        "yes" | "y" | "是" => Some(true),
        "no" | "n" | "否" => Some(false),
        _ => None,
    };
    let is_code = |w: &str| w.len() == 4 && w.chars().all(|c| c.is_ascii_digit());
    let decide = |approve: bool, entry: &Open| match entry.options.checked_sub(1) {
        Some(_) if approve && entry.options != 2 => Reading::Refused,
        Some(decline) => Reading::Answer { approval: entry.nonce.clone(), choice: if approve { 0 } else { decline } },
        None => Reading::Refused,
    };
    // The hub answers the newest open request to a typed yes or no.
    let newest = open.last();
    match words.as_slice() {
        // The number of a listed choice with the code shown under it. A yes-or-no or free-text question lists none,
        // so there a number answers nothing; it names an open question and never reaches the model either. While the
        // newest question takes any text, only an earlier list's code is read as such: other text is its answer.
        [n, code] if is_code(code) && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && open.iter().any(|entry| entry.code == *code && (entry.options > 2 || !newest.is_some_and(Open::free_text))) => {
            match (n.parse::<usize>(), open.iter().find(|entry| entry.code == *code)) {
                (Ok(n), Some(entry)) if entry.options > 2 && (1..=entry.options).contains(&n) => Reading::Answer { approval: entry.nonce.clone(), choice: n - 1 },
                _ => Reading::Refused,
            }
        }
        // A free-text question's answer is the user's own text, even "是".
        _ if newest.is_some_and(Open::free_text) && !matches!(words.as_slice(), [w, code] if polarity(w) == Some(false) && is_code(code)) => Reading::Forward(text.to_string()),
        [w] if polarity(w).is_some() && newest.is_some() => match (polarity(w), newest) {
            (Some(true), Some(entry)) if entry.options != 2 => Reading::Refused,
            (Some(true), _) => Reading::Forward("yes".to_string()),
            _ => Reading::Forward("no".to_string()),
        },
        [w, code] if polarity(w).is_some() && is_code(code) => match open.iter().find(|entry| entry.code == *code) {
            Some(entry) => decide(polarity(w) == Some(true), entry),
            None => Reading::Refused,
        },
        [code] if is_code(code) => match open.iter().find(|entry| entry.code == *code) {
            Some(entry) => decide(true, entry),
            None => Reading::Forward(text.to_string()),
        },
        _ => Reading::Forward(text.to_string()),
    }
}

/// Reads one typed message against a chat's open approvals (public for the tests).
pub fn read_approval_reply(shared: &SharedRef, chat: &str, text: &str) -> Reading {
    let open = lock(shared).approvals.get(chat).cloned().unwrap_or_default();
    read_reply(text, &open)
}

/// The poller: one long poll at a time, until WeChat is turned off.
pub struct Poller {
    pub api: IlinkApi,
    pub dir: PathBuf,
    pub hub: mpsc::UnboundedSender<Inbound>,
    pub shared: SharedRef,
    /// The language setting of the user's config, when it names one.
    pub language: Option<Lang>,
    /// Whether the node has accounts: then only a bound identity talks, and the binder may bind.
    accounts: bool,
    bot_id: String,
    binder: String,
    seen: VecDeque<String>,
    wrong_codes: u32,
    backoff: Duration,
}

/// What the poller does after one round.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// WeChat is off: stop.
    Stop,
    /// Go again after this long.
    Again(Duration),
}

impl Poller {
    pub fn new(mut api: IlinkApi, config: &WechatConfig, dir: PathBuf, hub: mpsc::UnboundedSender<Inbound>, shared: SharedRef) -> Poller {
        api.consent = Some(config.consented);
        Poller {
            api,
            dir,
            hub,
            shared,
            language: None,
            accounts: false,
            bot_id: config.ilink_bot_id.clone(),
            binder: config.binder.clone(),
            seen: VecDeque::new(),
            wrong_codes: 0,
            backoff: Duration::from_secs(1),
        }
    }

    #[must_use]
    pub fn with_accounts(mut self, accounts: bool) -> Poller {
        self.accounts = accounts;
        self
    }

    pub async fn run(mut self) {
        loop {
            match self.step().await {
                Step::Stop => return,
                Step::Again(wait) if wait.is_zero() => {}
                Step::Again(wait) => tokio::time::sleep(wait).await,
            }
        }
    }

    /// One round: honours a pause, polls once, handles the answer, keeps the cursor.
    pub async fn step(&mut self) -> Step {
        if self.api.active(&self.dir).is_none() {
            return Step::Stop;
        }
        let state = WechatState::load(&self.dir);
        let now = store::now_secs();
        if state.paused_until > now {
            return Step::Again(Duration::from_secs((state.paused_until - now).min(60)));
        }
        let response = self.api.get_updates(&state.cursor).await;
        if self.api.active(&self.dir).is_none() {
            return Step::Stop;
        }
        match response {
            Ok(response) => {
                self.backoff = Duration::from_secs(1);
                for message in parse_updates(&response, &self.bot_id) {
                    self.handle(message).await;
                }
                if self.api.active(&self.dir).is_none() {
                    return Step::Stop;
                }
                // After the batch: a crash in it replays it (the ids drop what was answered). The
                // update runs under the state's lock, on what the file holds now.
                let cursor = response.get("get_updates_buf").and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_string);
                WechatState::update(&self.dir, |state| {
                    state.version_refused = false;
                    if state.paused_until <= store::now_secs() {
                        state.paused_until = 0;
                    }
                    if let Some(cursor) = cursor {
                        state.cursor = cursor;
                    }
                });
                Step::Again(Duration::ZERO)
            }
            Err(err) if err.is_pause() => {
                let until = store::now_secs() + PAUSE_SECS;
                WechatState::update(&self.dir, |state| state.paused_until = until);
                eprintln!("ragon chat: WeChat paused the session for one hour; the bridge resumes at {}.", until_text(until));
                Step::Again(Duration::from_secs(60))
            }
            Err(err) => {
                if err.is_version_refusal() {
                    WechatState::update(&self.dir, |state| state.version_refused = true);
                }
                eprintln!("ragon chat: WeChat: {err}; retrying in {}s", self.backoff.as_secs());
                let wait = self.backoff;
                self.backoff = (self.backoff * 2).min(Duration::from_secs(300));
                Step::Again(wait)
            }
        }
    }

    async fn reply(&self, to: &str, context: &str, text: &str) {
        if !self.api.authorized(&self.dir, to, self.accounts) {
            return;
        }
        let _ = self.api.send_text(to, text, context).await;
    }

    fn lang(&self, text: &str) -> Lang {
        pick(text, self.language)
    }

    /// One user message.
    pub async fn handle(&mut self, message: Incoming) {
        if paused(&self.dir) || self.api.active(&self.dir).is_none() {
            return;
        }
        if !message.id.is_empty() {
            if self.seen.contains(&message.id) {
                return;
            }
            self.seen.push_back(message.id.clone());
            if self.seen.len() > SEEN {
                self.seen.pop_front();
            }
        }
        let mut admitted = self.api.admitted(&self.dir, &message.from, self.accounts);
        // A code for a pairing that was revoked is redeemed as a first one is.
        if self.accounts
            && admitted.is_some()
            && message.from == self.binder
            && (crate::bindings::pair_code(&message.text).is_some() || crate::bindings::looks_like_code(&message.text))
            && crate::bindings::forget_revoked(&self.dir, &crate::bindings::home_of(&self.dir), "wechat", &message.from).await
        {
            admitted = None;
        }
        let Some(admitted) = admitted else {
            // iLink delivers only the binder's direct messages, but the check stays. Anyone else is
            // ignored without an answer; the binder of an accounts node may redeem a pairing code.
            if self.accounts && message.from == self.binder {
                self.unpaired(&message).await;
            }
            return;
        };
        let chat = chat_key(&message.from);
        let Some(context) = message.context.clone() else {
            // Without the conversation's token there is nothing to answer into.
            return;
        };
        {
            let mut shared = lock(&self.shared);
            let opened = Conversation { token: context.clone(), admitted };
            if shared.contexts.get(&chat).is_some_and(|earlier| earlier.admitted != opened.admitted) {
                // The open approvals were asked of the account paired before.
                shared.approvals.remove(&chat);
            }
            shared.contexts.insert(chat.clone(), opened);
        }
        let text = message.text.trim().to_string();
        if !text.is_empty() {
            let lang = self.lang(&text);
            lock(&self.shared).langs.insert(chat.clone(), lang);
        }
        if !message.media.is_empty() || message.dropped || message.lost > 0 {
            let attachments = self.take_media(&message, &context, &chat, &text).await;
            // A message that carried items never answers an approval, whether or not the items
            // arrived: its caption goes to the hub as the question.
            // (`Inbound::Media` with no attachments is a plain question: no approval reading, no command.)
            if self.api.authorized(&self.dir, &message.from, self.accounts)
                && (!attachments.is_empty() || !text.is_empty())
            {
                let _ = self.hub.send(Inbound::Media { chat, text, attachments, dropped: Vec::new() });
            }
            return;
        }
        if text.is_empty() {
            return;
        }
        match read_approval_reply(&self.shared, &chat, &text) {
            Reading::Forward(text) => {
                let _ = self.hub.send(Inbound::Text { chat, text });
            }
            Reading::Answer { approval, choice } => {
                let _ = self.hub.send(Inbound::Answer { chat, approval, choice });
            }
            Reading::Refused => self.reply(&message.from, &context, &render(&Line::NothingPending, self.lang(&text))).await,
        }
    }

    /// Fetches the message's images and files (KW-1), one line each for what was not taken:
    /// too big, a kind iLink's path does not deliver here, or a transfer that failed. The
    /// bytes are decrypted and bounded before they leave this function.
    async fn take_media(&mut self, message: &Incoming, context: &str, chat: &str, text: &str) -> Vec<Media> {
        let lang = if text.is_empty() { self.language.or_else(|| lock(&self.shared).langs.get(chat).copied()).unwrap_or(Lang::En) } else { self.lang(text) };
        let (mut got, mut too_big, mut lost) = (Vec::new(), false, message.lost);
        for item in &message.media {
            if !self.api.authorized(&self.dir, &message.from, self.accounts) {
                return Vec::new();
            }
            match self.api.download_media(item).await {
                Ok(bytes) => {
                    let (name, mime) = wechat_media::describe(item, &bytes);
                    got.push(Media { name, mime, bytes });
                }
                Err(MediaError::TooBig) => too_big = true,
                Err(MediaError::Api(err)) => {
                    eprintln!("ragon chat: WeChat: could not fetch an attachment ({err})");
                    lost += 1;
                }
            }
        }
        if too_big {
            self.reply(&message.from, context, &render(&Line::TooBig, lang)).await;
        }
        if message.dropped {
            self.reply(&message.from, context, &render(&Line::CantTake, lang)).await;
        }
        if lost > 0 {
            self.reply(&message.from, context, &render(&Line::NotReceived, lang)).await;
        }
        got
    }

    async fn pairing_hint(&self, user: &str, context: &str, text: &str) {
        if !crate::bindings::set_up_elsewhere(&self.dir) {
            self.tell_unpaired(user, context, &Line::NotPaired, text).await;
        } else if self.api.active(&self.dir).is_some() && !paused(&self.dir) {
            let _ = self.api.send_text(user, &crate::bindings::stopped_line("wechat"), context).await;
        }
    }

    /// An answer to a sender with no binding yet, which [`Self::reply`] would drop.
    async fn tell_unpaired(&self, user: &str, context: &str, line: &Line<'_>, text: &str) {
        if self.api.active(&self.dir).is_some() && !paused(&self.dir) {
            let _ = self.api.send_text(user, &render(line, self.lang(text)), context).await;
        }
    }

    /// A sender with no binding on a node with accounts (the binder only gets here).
    async fn unpaired(&mut self, message: &Incoming) {
        let Some(context) = message.context.clone() else { return };
        let text = message.text.trim();
        let text = crate::bindings::pair_code(text).unwrap_or(text);
        if crate::bindings::looks_like_code(text) && self.wrong_codes < PAIRING_ATTEMPTS {
            let home = crate::bindings::home_of(&self.dir);
            match crate::bindings::pair(&self.dir, &home, "wechat", text, &message.from, &chat_key(&message.from)).await {
                Ok((_, line)) => {
                    self.wrong_codes = 0;
                    self.reply(&message.from, &context, &line).await;
                }
                // Only a code the primary refused is a wrong guess: an accounts service that is down
                // or that refused this node must not lock pairing until the bridge restarts (#2414).
                Err(crate::bindings::Refused::Invalid) => {
                    self.wrong_codes += 1;
                    self.pairing_hint(&message.from, &context, text).await;
                }
                Err(crate::bindings::Refused::Unreachable) => {
                    self.tell_unpaired(&message.from, &context, &Line::CodeNotChecked, text).await;
                }
            }
        } else if crate::bindings::hint_due(&self.dir, &chat_key(&message.from), store::now_secs()) {
            self.pairing_hint(&message.from, &context, text).await;
        }
    }
}

/// `YYYY-MM-DD HH:MM UTC` of a time in seconds since the epoch.
pub fn until_text(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rest = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02} UTC", rest / 3600, (rest % 3600) / 60)
}

/// Whether the one-hour pause (`errcode -14`) is running: nothing is sent to iLink meanwhile.
pub fn paused(dir: &Path) -> bool {
    WechatState::load(dir).paused_until > store::now_secs()
}

/// What `ragon chat status` says of the adapter's health, from `wechat-state.json`.
pub fn health_line(dir: &Path, lang: Lang) -> Option<String> {
    let state = WechatState::load(dir);
    if state.version_refused {
        return Some(render(&Line::VersionRefused, lang).replace("The messenger", "WeChat"));
    }
    (state.paused_until > store::now_secs()).then(|| render(&Line::Paused { until: &until_text(state.paused_until) }, lang))
}

// ---------------------------------------------------------------------------------------------
// Outbound

/// An approval as a message without buttons: what each answer does, and the code that names it.
pub(crate) fn approval_body(text: &str, options: &[String], code: &str, lang: Lang) -> String {
    match options.len() {
        // Its answer is typed, and the text says how to decline.
        1 => format!("{text}\n(code {code})"),
        2 => render(&Line::Approval { request: &format!("{text}{}", crate::offer::yes_and_no(options)), code }, lang),
        _ => render(&Line::PickNumber { request: &format!("{text}\n{}", crate::offer::listed(options)), code }, lang),
    }
}

/// The renderer: the hub's output as iLink text messages.
pub struct Renderer {
    api: IlinkApi,
    dir: PathBuf,
    shared: SharedRef,
    language: Option<Lang>,
    typing: HashMap<String, tokio::task::JoinHandle<()>>,
    typing_every: Duration,
    accounts: bool,
    /// Chats whose running turn has had its one "working…" message (KW-3: no edit call).
    working: std::collections::HashSet<String>,
    unshown: crate::hub::Unshown,
}

impl Renderer {
    pub fn new(mut api: IlinkApi, dir: PathBuf, shared: SharedRef) -> Renderer {
        api.consent = WechatConfig::load_unchecked(&dir).map(|config| config.consented);
        Renderer { api, dir, shared, language: None, accounts: false, typing: HashMap::new(), typing_every: TYPING_EVERY, working: std::collections::HashSet::new(), unshown: crate::hub::Unshown::default() }
    }

    #[must_use]
    pub fn with_language(mut self, language: Option<Lang>) -> Renderer {
        self.language = language;
        self
    }

    #[must_use]
    pub fn with_accounts(mut self, accounts: bool) -> Self {
        self.accounts = accounts;
        self
    }

    /// The hub that hears of an approval the user was not shown.
    #[must_use]
    pub fn with_hub(mut self, hub: &mpsc::UnboundedSender<Inbound>) -> Self {
        self.unshown = crate::hub::Unshown::to(hub);
        self
    }

    /// Typing refresh interval (tests shorten it).
    #[must_use]
    pub fn with_typing_every(mut self, every: Duration) -> Renderer {
        self.typing_every = every;
        self
    }

    pub async fn run(mut self, mut outbound: mpsc::UnboundedReceiver<Outbound>) {
        while let Some(out) = outbound.recv().await {
            self.render(out).await;
        }
        for (_, task) in self.typing.drain() {
            task.abort();
        }
    }

    fn context(&self, chat: &str) -> Option<Conversation> {
        lock(&self.shared).contexts.get(chat).cloned()
    }

    /// Sends `text` to the chat's user in its conversation, split under the limit. With no
    /// conversation token (the user has not written since this bridge started) nothing is sent:
    /// iLink is reply-only (spec §6.2). Returns whether all of it was sent.
    async fn send(&self, chat: &str, text: &str) -> bool {
        let (Some(user), Some(context)) = (target(chat), self.context(chat)) else { return false };
        for part in crate::render::split(text, MESSAGE_LIMIT) {
            if !context.open(&self.api, &self.dir, user, self.accounts) {
                return false;
            }
            match self.api.send_text(user, &part, &context.token).await {
                Ok(()) => {}
                Err(err) => {
                    if err.is_pause() {
                        let until = store::now_secs() + PAUSE_SECS;
                        WechatState::update(&self.dir, |state| state.paused_until = until);
                    }
                    eprintln!("ragon chat: WeChat: could not send ({err})");
                    return false;
                }
            }
        }
        true
    }

    fn lang(&self, text: &str) -> Lang {
        pick(text, self.language)
    }

    /// A file the agent made, through iLink's media upload (KW-2). Over the limit or failed: one
    /// line says so; with no conversation token or while paused nothing is sent at all.
    async fn send_file(&self, chat: &str, name: &str, bytes: &[u8]) {
        let (Some(user), Some(context)) = (target(chat), self.context(chat)) else { return };
        let authorized = || context.open(&self.api, &self.dir, user, self.accounts);
        let lang = self.language.or_else(|| lock(&self.shared).langs.get(chat).copied()).unwrap_or(Lang::En);
        match self.api.send_media(user, name, bytes, &context.token, authorized).await {
            Ok(()) => {}
            Err(MediaError::TooBig) => {
                self.send(chat, &render(&Line::TooBig, lang)).await;
            }
            Err(MediaError::Api(err)) => {
                if err.is_pause() {
                    let until = store::now_secs() + PAUSE_SECS;
                    WechatState::update(&self.dir, |state| state.paused_until = until);
                }
                eprintln!("ragon chat: WeChat: could not send a file ({err})");
                if !err.is_pause() {
                    self.send(chat, &render(&Line::NotSent, lang)).await;
                }
            }
        }
    }

    fn start_typing(&mut self, chat: &str) {
        if self.typing.get(chat).is_some_and(|task| !task.is_finished()) {
            return;
        }
        let (Some(user), Some(context)) = (target(chat).map(str::to_string), self.context(chat)) else { return };
        let (api, every, dir) = (self.api.clone(), self.typing_every, self.dir.clone());
        let accounts = self.accounts;
        let task = tokio::spawn(async move {
            if !context.open(&api, &dir, &user, accounts) {
                return;
            }
            let Some(ticket) = api.typing_ticket(&user, &context.token).await else { return };
            loop {
                if !context.open(&api, &dir, &user, accounts) {
                    return;
                }
                api.send_typing(&user, &ticket, 1).await;
                tokio::time::sleep(every).await;
            }
        });
        self.typing.insert(chat.to_string(), task);
    }

    fn stop_typing(&mut self, chat: &str) {
        if let Some(task) = self.typing.remove(chat) {
            task.abort();
        }
    }

    pub async fn render(&mut self, out: Outbound) {
        let chat = out.chat().to_string();
        match out {
            Outbound::Draft { .. } => {
                self.start_typing(&chat);
                // iLink has no edit call (**[?]**, KW0): progress is this one line, then the answer.
                if self.working.insert(chat.clone()) {
                    let lang = self.language.or_else(|| lock(&self.shared).langs.get(&chat).copied()).unwrap_or(Lang::En);
                    self.send(&chat, &render(&Line::Working, lang)).await;
                }
            }
            Outbound::Message { markdown, .. } | Outbound::Report { markdown, .. } => {
                self.stop_typing(&chat);
                self.send(&chat, &markdown).await;
            }
            Outbound::Notice { text, .. } => {
                // `/help` is the hub's list; here it also says what this messenger takes (KW-1).
                // `starts_with`: another row may append a line (the groups line) to the hub's list.
                let help = text.starts_with(crate::hub::HELP);
                self.send(&chat, &text).await;
                if help {
                    let lang = self.language.or_else(|| lock(&self.shared).langs.get(&chat).copied()).unwrap_or(Lang::En);
                    self.send(&chat, &render(&Line::MediaScope, lang)).await;
                }
            }
            // The hub offers node pairing only to NODE_PAIR_KINDS.
            Outbound::NodePairApproval { .. } => {}
            // Repository work happens in the app; nothing about a repository goes to Tencent.
            Outbound::RepoNotice { .. } | Outbound::RepoTypedRefusal { .. } => {
                self.send(&chat, "Repo work happens in the app.").await;
            }
            Outbound::Approval { id, text, options, .. } => {
                let code = self.new_code(&chat);
                {
                    let mut shared = lock(&self.shared);
                    shared.approvals.entry(chat.clone()).or_default().push(Open { nonce: id.clone(), code: code.clone(), options: options.len() });
                }
                let lang = self.lang(&text);
                let body = approval_body(&text, &options, &code, lang);
                // A request the user did not see whole cannot be answered from here.
                if !self.send(&chat, &body).await {
                    if let Some(list) = lock(&self.shared).approvals.get_mut(&chat) {
                        list.retain(|open| open.nonce != id);
                    }
                    self.unshown.tell(&chat, &id);
                }
            }
            Outbound::ApprovalClosed { id, outcome, .. } => {
                if let Some(list) = lock(&self.shared).approvals.get_mut(&chat) {
                    list.retain(|open| open.nonce != id);
                }
                self.send(&chat, &outcome).await;
            }
            Outbound::ThreadNamed { .. } => {}
            Outbound::File { name, bytes, .. } => self.send_file(&chat, &name, &bytes).await,
            Outbound::WecomCallback { .. } => {},
            Outbound::TurnEnded { .. } => {
                self.working.remove(&chat);
                self.stop_typing(&chat);
            }
        }
    }

    /// A four-digit code no open approval of the chat has.
    fn new_code(&self, chat: &str) -> String {
        let shared = lock(&self.shared);
        let taken: Vec<&str> = shared.approvals.get(chat).map(|list| list.iter().map(|open| open.code.as_str()).collect()).unwrap_or_default();
        loop {
            let code = format!("{:04}", random_u64() % 10_000);
            if !taken.contains(&code.as_str()) {
                return code;
            }
        }
    }
}

/// Wires WeChat into the hub and starts its poller and renderer. Returns the bot's id.
pub fn start(
    config: &WechatConfig,
    dir: PathBuf,
    hub: &mut Hub,
    inbound: mpsc::UnboundedSender<Inbound>,
    accounts: bool,
    language: Option<Lang>,
) -> String {
    let api = IlinkApi::new(&config.baseurl, &config.bot_token);
    let shared: SharedRef = Arc::default();
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    hub.add_adapter("wechat", out_tx);
    tokio::spawn(Renderer::new(api.clone(), dir.clone(), shared.clone()).with_hub(&inbound).with_accounts(accounts).with_language(language).run(out_rx));
    let mut poller = Poller::new(api, config, dir, inbound, shared).with_accounts(accounts);
    poller.language = language;
    tokio::spawn(poller.run());
    config.ilink_bot_id.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_that_names_a_group_is_never_taken_for_a_private_one() {
        let message = |id: i64, field: &str, value: Value| {
            let mut message = json!({
                "message_id": id, "message_type": 1, "from_user_id": "member",
                "item_list": [{"type": 1, "text_item": {"text": "hello"}}]
            });
            message[field] = value;
            message
        };
        let msgs = [
            message(1, "group_id", json!("g1")), message(2, "chat_room_id", json!("r1")), message(3, "chatroom_id", json!(5)),
            message(4, "room_id", json!("r")), message(5, "group_name", json!("Team")), message(6, "chatroom", json!({"id": 1})), message(7, "group_id", json!(true)),
            // Empty, null, zero and false mean "no group": those stay one-to-one messages.
            message(100, "group_id", json!("")), message(101, "group_id", json!(null)), message(102, "room_id", json!(0)), message(103, "chatroom_id", json!(false)),
        ];
        let ids: Vec<String> = parse_updates(&json!({ "msgs": msgs }), "bot").into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["100", "101", "102", "103"]);
    }

    #[test]
    fn only_tencents_names_get_the_token() {
        assert_eq!(api_root("https://ilinkai.weixin.qq.com").as_deref(), Some("https://ilinkai.weixin.qq.com"));
        assert_eq!(api_root("https://ilinkai.weixin.qq.com/").as_deref(), Some("https://ilinkai.weixin.qq.com"));
        assert_eq!(api_root("https://x.weixin.qq.com").as_deref(), Some("https://x.weixin.qq.com"));
        for bad in [
            "http://ilinkai.weixin.qq.com",
            "https://evil.example",
            "https://weixin.qq.com.evil.example",
            "https://evilweixin.qq.com",
            "https://ilinkai.weixin.qq.com@evil.example",
            "https://evil.example/ilinkai.weixin.qq.com",
            "https://ilinkai.weixin.qq.com:8443",
            "https://ilinkai.weixin.qq.com/path",
            "https://.weixin.qq.com",
            "https://a..weixin.qq.com",
            "https://ILINKAI.weixin.qq.com",
            "",
        ] {
            assert_eq!(api_root(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_version_string_is_the_clawbot_plugins_and_is_pinned() {
        assert_eq!(CHANNEL_VERSION, "2.4.10");
        assert_eq!(client_version_number(), ((2u32 << 16) | (4 << 8) | 10).to_string());
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b"1234567890"), "MTIzNDU2Nzg5MA==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b""), "");
    }

    #[test]
    fn a_time_reads_as_utc() {
        assert_eq!(until_text(0), "1970-01-01 00:00 UTC");
        assert_eq!(until_text(1_796_644_800), "2026-12-07 12:00 UTC");
    }

    fn open(nonce: &str, code: &str, options: usize) -> Open {
        Open { nonce: nonce.into(), code: code.into(), options }
    }

    #[test]
    fn replies_read_against_the_open_approvals() {
        let two = [open("n1", "4821", 2)];
        assert_eq!(read_reply("YES", &two), Reading::Forward("yes".into()));
        assert_eq!(read_reply("是", &two), Reading::Forward("yes".into()));
        assert_eq!(read_reply("否。", &two), Reading::Forward("no".into()));
        assert_eq!(read_reply("yes 4821", &two), Reading::Answer { approval: "n1".into(), choice: 0 });
        assert_eq!(read_reply("NO 4821", &two), Reading::Answer { approval: "n1".into(), choice: 1 });
        assert_eq!(read_reply("4821", &two), Reading::Answer { approval: "n1".into(), choice: 0 });
        // A stale or wrong code answers nothing.
        assert_eq!(read_reply("yes 9999", &two), Reading::Refused);
        assert_eq!(read_reply("no 9999", &two), Reading::Refused);
        // With nothing open, a bare yes is an ordinary message, and a code with it is refused.
        assert_eq!(read_reply("是", &[]), Reading::Forward("是".into()));
        assert_eq!(read_reply("yes 4821", &[]), Reading::Refused);
        assert_eq!(read_reply("4821", &[]), Reading::Forward("4821".into()));
        assert_eq!(read_reply("2", &two), Reading::Forward("2".into()));
        // Three options (the newest is the one a bare answer goes to): a yes cannot pick, a no declines.
        let three = [open("n1", "4821", 2), open("n2", "1357", 3)];
        assert_eq!(read_reply("yes", &three), Reading::Refused);
        assert_eq!(read_reply("是", &three), Reading::Refused);
        assert_eq!(read_reply("no", &three), Reading::Forward("no".into()));
        assert_eq!(read_reply("yes 1357", &three), Reading::Refused);
        assert_eq!(read_reply("1357", &three), Reading::Refused);
        assert_eq!(read_reply("no 1357", &three), Reading::Answer { approval: "n2".into(), choice: 2 });
        assert_eq!(read_reply("yes 4821", &three), Reading::Answer { approval: "n1".into(), choice: 0 });
        assert_eq!(read_reply("2", &three), Reading::Forward("2".into()), "a number is the hub's to read");
        // A question that takes any text: the user's words go through untouched, even 是 or a code.
        let free = [open("n3", "2468", 1)];
        assert_eq!(read_reply("是", &free), Reading::Forward("是".into()));
        assert_eq!(read_reply("yes", &free), Reading::Forward("yes".into()));
        assert_eq!(read_reply("4821", &free), Reading::Forward("4821".into()));
        assert_eq!(read_reply("no 2468", &free), Reading::Answer { approval: "n3".into(), choice: 0 });
        assert_eq!(read_reply("yes 2468", &free), Reading::Forward("yes 2468".into()));
        // No option at all can never be answered by a code.
        assert_eq!(read_reply("no 1111", &[open("n4", "1111", 0)]), Reading::Refused);
    }

    #[test]
    fn a_user_id_is_conservative() {
        assert!(valid_user_id("o9cq8abc@im.wechat") && valid_user_id("wxid_ab-c.d=e"));
        for bad in ["", "a b", "a&b", "a?b", "a/b", "a%20b", "a\nb", &"x".repeat(129)] {
            assert!(!valid_user_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn updates_keep_user_text_only() {
        let response = json!({ "ret": 0, "msgs": [
            { "message_id": 7, "message_type": 1, "from_user_id": "u1", "context_token": "c1", "item_list": [{ "type": 1, "text_item": { "text": "hello" } }] },
            { "message_id": 8, "message_type": 2, "from_user_id": "bot", "item_list": [{ "type": 1, "text_item": { "text": "echo" } }] },
            { "message_id": 9, "message_type": 1, "from_user_id": "bot", "item_list": [{ "type": 1, "text_item": { "text": "self" } }] },
            { "message_id": 10, "message_type": 1, "from_user_id": "u1", "context_token": "c2", "item_list": [{ "type": 2, "image_item": {} }] },
        ] });
        let messages = parse_updates(&response, "bot");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0], Incoming { id: "7".into(), from: "u1".into(), text: "hello".into(), context: Some("c1".into()), media: Vec::new(), dropped: false, lost: 0 });
        assert!(messages[1].media.is_empty() && messages[1].lost == 1 && messages[1].text.is_empty(), "an image with no media fields is lost, not guessed");
    }

    #[test]
    fn a_time_reads_across_leap_days_and_the_epoch() {
        assert_eq!(until_text(0), "1970-01-01 00:00 UTC");
        assert_eq!(until_text(951_782_400), "2000-02-29 00:00 UTC");
        assert_eq!(until_text(951_868_800 + 3_600 * 23 + 60 * 59 + 59), "2000-03-01 23:59 UTC");
        assert_eq!(until_text(1_700_000_000), "2023-11-14 22:13 UTC");
        assert_eq!(until_text(4_107_542_400), "2100-03-01 00:00 UTC", "2100 is not a leap year");
    }

    #[test]
    fn a_user_id_has_a_length_and_a_charset_bound() {
        assert!(valid_user_id(&"a".repeat(128)));
        assert!(!valid_user_id(&"a".repeat(129)));
        assert!(valid_user_id("wxid_ab-c.d=e@im.wechat"));
        for bad in ["", "a b", "a:b", "a/b", "a?b", "a&b", "é", "a\n", "a%20b"] {
            assert!(!valid_user_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_chat_key_round_trips_and_only_its_own_prefix_names_a_user() {
        assert_eq!(chat_key("u1@im.wechat"), "wechat:u1@im.wechat");
        assert_eq!(target(&chat_key("u1@im.wechat")), Some("u1@im.wechat"));
        assert_eq!(target("wechat:"), None);
        assert_eq!(target("kakao:u1"), None);
        assert_eq!(target("u1"), None);
    }

    #[test]
    fn the_client_version_is_packed_as_major_minor_patch() {
        let mut parts = CHANNEL_VERSION.split('.').map(|p| p.parse::<u32>().unwrap());
        let (a, b, c) = (parts.next().unwrap(), parts.next().unwrap(), parts.next().unwrap());
        assert_eq!(client_version_number(), ((a << 16) + (b << 8) + c).to_string());
    }

    #[test]
    fn an_update_takes_its_id_from_the_first_field_present_and_joins_its_texts() {
        let text = |t: &str| json!({ "type": 1, "text_item": { "text": t } });
        let response = json!({ "msgs": [
            { "seq": 4, "client_id": "cid", "message_type": 1, "from_user_id": "u1", "context_token": "", "item_list": [text("a"), text("b")] },
            { "client_id": "cid", "message_type": 1, "from_user_id": "u2", "item_list": [text("c")] },
            { "message_type": 1, "from_user_id": "u3", "item_list": [] },
            { "message_id": 1, "message_type": 1, "from_user_id": "bad id", "item_list": [text("x")] },
            { "message_id": 2, "message_type": 1, "item_list": [text("x")] },
            { "message_id": 3, "item_list": [text("x")], "from_user_id": "u1" },
            "junk",
        ] });
        let messages = parse_updates(&response, "bot");
        assert_eq!(messages.len(), 3);
        assert_eq!((messages[0].id.as_str(), messages[0].text.as_str(), messages[0].context.clone()), ("4", "a\nb", None), "an empty context token is none");
        assert_eq!((messages[1].id.as_str(), messages[1].text.as_str()), ("cid", "c"));
        assert_eq!((messages[2].id.as_str(), messages[2].text.as_str()), ("", ""));
        assert!(parse_updates(&json!({}), "bot").is_empty());
        assert!(parse_updates(&json!({ "msgs": "no" }), "bot").is_empty());
    }
}

#[cfg(test)]
mod error_gap_tests {
    use super::*;

    fn err(message: &str, code: Option<i64>) -> ApiError {
        ApiError { message: message.to_string(), code }
    }

    #[test]
    fn only_code_minus_14_is_a_session_pause() {
        assert!(err("session timeout", Some(-14)).is_pause());
        assert!(!err("session timeout", Some(14)).is_pause());
        assert!(!err("session timeout", Some(-13)).is_pause());
        assert!(!err("session timeout", None).is_pause());
    }

    #[test]
    fn a_version_refusal_needs_the_word_version_and_a_refusal_word() {
        for text in ["Client version unsupported", "VERSION TOO LOW", "version is outdated", "please upgrade your version", "Update the Version"] {
            assert!(err(text, None).is_version_refusal(), "{text}");
        }
        for text in ["", "unsupported", "please upgrade", "version", "version ok", "bad token"] {
            assert!(!err(text, None).is_version_refusal(), "{text}");
        }
    }

    #[test]
    fn an_error_shows_its_code_only_when_it_has_one() {
        assert_eq!(err("nope", Some(-14)).to_string(), "nope (code -14)");
        assert_eq!(err("nope", None).to_string(), "nope");
    }
}
