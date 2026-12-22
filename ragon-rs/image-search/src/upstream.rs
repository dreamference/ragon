//! The service's upstreams, asked as the Linux service asks them: SearXNG's image category, the
//! SigLIP embedder's OpenAI-style `/embeddings` (Infinity's API on Linux, the in-process ONNX
//! embedder or the same API natively), and the served multimodal model's `/chat/completions`.

use std::io::Read;
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};
use url::Url;

/// One image search result: where the image is, where its thumbnail is, its page's title, and
/// the stored file standing in for both when the source URL is already in the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub image_url: String,
    pub thumb_url: String,
    pub title: String,
    pub file_id: Option<String>,
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(timeout).build()
}

fn data_uri(payload: &[u8]) -> String {
    format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(payload))
}

/// SearXNG (on a Windows node, the native search service on 8888, which answers the same JSON).
pub struct Searxng {
    pub base_url: String,
    /// The host thumbnails may come from although it is private: SearXNG's own `/image_proxy`.
    pub host: String,
}

impl Searxng {
    pub fn new(base_url: &str) -> Searxng {
        let base_url = base_url.trim_end_matches('/').to_string();
        let host = Url::parse(&base_url)
            .ok()
            .and_then(|u| u.host().map(|h| match h {
                url::Host::Ipv6(a) => a.to_string(),
                other => other.to_string(),
            }))
            .unwrap_or_default();
        Searxng { base_url, host }
    }

    /// The search URL for one query (`q`, `categories=images`, `format=json`).
    pub fn search_url(&self, query: &str) -> String {
        let mut url = format!("{}/search?", self.base_url);
        url.push_str(
            &url::form_urlencoded::Serializer::new(String::new())
                .append_pair("q", query)
                .append_pair("categories", "images")
                .append_pair("format", "json")
                .finish(),
        );
        url
    }

    /// One image-category search; candidates keep SearXNG's order.
    pub fn search_images(&self, query: &str) -> Result<Vec<Candidate>, String> {
        let response = agent(Duration::from_secs(15)).get(&self.search_url(query)).call().map_err(|e| e.to_string())?;
        let data: Value = response.into_json().map_err(|e| e.to_string())?;
        Ok(self.candidates(&data))
    }

    /// The candidates in a SearXNG answer: results with an http(s) image URL; a missing thumbnail
    /// is the image itself, and a relative one is resolved against SearXNG.
    pub fn candidates(&self, data: &Value) -> Vec<Candidate> {
        let base = Url::parse(&format!("{}/", self.base_url)).ok();
        let mut out = Vec::new();
        for item in data.get("results").and_then(Value::as_array).into_iter().flatten() {
            let image_url = item.get("img_src").and_then(Value::as_str).unwrap_or("");
            if !image_url.starts_with("http") {
                continue;
            }
            let thumb = item.get("thumbnail_src").and_then(Value::as_str).filter(|t| !t.is_empty()).unwrap_or(image_url);
            let thumb_url = match &base {
                Some(b) => b.join(thumb).map(|u| u.to_string()).unwrap_or_else(|_| thumb.to_string()),
                None => thumb.to_string(),
            };
            let title = item.get("title").and_then(Value::as_str).filter(|t| !t.is_empty()).unwrap_or("image").trim();
            out.push(Candidate { image_url: image_url.to_string(), thumb_url, title: title.to_string(), file_id: None });
        }
        out
    }
}

/// Scores thumbnails against a query (higher is closer).
pub trait Embedder: Send + Sync {
    fn score(&self, query: &str, thumbnails: &[Vec<u8>]) -> Result<Vec<f32>, String>;
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let norm = a.iter().map(|x| x * x).sum::<f32>().sqrt() * b.iter().map(|y| y * y).sum::<f32>().sqrt();
    if norm == 0.0 { 0.0 } else { dot / norm }
}

/// An embedder behind the `/embeddings` API: Infinity on Linux, or a native one.
pub struct RemoteEmbedder {
    pub base_url: String,
    pub model: String,
}

impl RemoteEmbedder {
    fn embed(&self, inputs: Vec<String>, modality: &str) -> Result<Vec<Vec<f32>>, String> {
        let mut payload = json!({"input": inputs, "modality": modality});
        if !self.model.is_empty() {
            payload["model"] = json!(self.model);
        }
        let response = agent(Duration::from_secs(60))
            .post(&format!("{}/embeddings", self.base_url.trim_end_matches('/')))
            .send_json(payload)
            .map_err(|e| e.to_string())?;
        let data: Value = response.into_json().map_err(|e| e.to_string())?;
        let mut rows: Vec<&Value> = data.get("data").and_then(Value::as_array).map(|r| r.iter().collect()).unwrap_or_default();
        rows.sort_by_key(|r| r.get("index").and_then(Value::as_i64).unwrap_or(0));
        rows.iter()
            .map(|r| {
                r.get("embedding")
                    .and_then(Value::as_array)
                    .map(|v| v.iter().map(|x| x.as_f64().unwrap_or(0.0) as f32).collect())
                    .ok_or_else(|| "embedding missing".to_string())
            })
            .collect()
    }
}

impl Embedder for RemoteEmbedder {
    fn score(&self, query: &str, thumbnails: &[Vec<u8>]) -> Result<Vec<f32>, String> {
        let text = self.embed(vec![query.to_string()], "text")?;
        let text = text.first().ok_or("no text embedding")?;
        let images = self.embed(thumbnails.iter().map(|t| data_uri(t)).collect(), "image")?;
        Ok(images.iter().map(|v| cosine(text, v)).collect())
    }
}

/// Python's `repr()` of a string, which the vision prompt quotes the query with.
pub fn py_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::from(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// The first `[...]` of digits, commas and white space in a model's answer, as indices.
pub fn first_index_array(text: &str) -> Option<Vec<i64>> {
    let bytes = text.as_bytes();
    for (start, &b) in bytes.iter().enumerate() {
        if b != b'[' {
            continue;
        }
        let rest = &bytes[start + 1..];
        let end = rest.iter().position(|c| !(c.is_ascii_digit() || *c == b',' || c.is_ascii_whitespace()));
        if let Some(end) = end {
            if rest[end] == b']' {
                // An array that is not valid JSON ("[1,,2]") is a parse failure: the fallback.
                return serde_json::from_str::<Vec<i64>>(&text[start..=start + 1 + end]).ok();
            }
        }
    }
    None
}

const MAX_VISION_REPLY_BYTES: usize = 64 * 1024;

/// Bound the body before parsing, including replies with no Content-Length.
fn vision_reply(response: ureq::Response) -> Option<Value> {
    let mut body = Vec::new();
    response.into_reader().take((MAX_VISION_REPLY_BYTES + 1) as u64).read_to_end(&mut body).ok()?;
    if body.len() > MAX_VISION_REPLY_BYTES {
        return None;
    }
    serde_json::from_slice(&body).ok()
}

/// The served multimodal model, asked which thumbnails show what the query asks for.
pub enum VisionRanker {
    Configured { base_url: String, model: String },
    Supervised { status_file: std::path::PathBuf },
}

impl VisionRanker {
    pub fn from_config(config: &crate::config::Config) -> Option<Self> {
        if !config.vision_url.is_empty() && !config.vision_model.is_empty() {
            return Some(Self::Configured { base_url: config.vision_url.clone(), model: config.vision_model.clone() });
        }
        config.engine_status_file.clone().map(|status_file| Self::Supervised { status_file })
    }

    /// The engine may start later than this sidecar or change its served model.
    fn endpoint(&self) -> Option<(String, String)> {
        match self {
            Self::Configured { base_url, model } => Some((base_url.clone(), model.clone())),
            Self::Supervised { status_file } => {
                let status = std::fs::read_to_string(status_file).ok()?;
                let probe = Url::parse(status.lines().find_map(|line| line.strip_prefix("url: "))?).ok()?;
                if probe.scheme() != "http" || probe.path() != "/v1/models" {
                    return None;
                }
                // The engine is on this node. Use only its advertised port.
                let base = format!("http://127.0.0.1:{}/v1", probe.port_or_known_default()?);
                let local = ureq::AgentBuilder::new().redirects(0).timeout(Duration::from_secs(5)).build();
                let models = vision_reply(local.get(&format!("{base}/models")).call().ok()?)?;
                let id = models.pointer("/data/0/id")?.as_str()?.trim();
                (!id.is_empty()).then(|| (base, id.to_owned()))
            }
        }
    }

    /// The request body sent to `/chat/completions`.
    fn request(model: &str, query: &str, thumbnails: &[Vec<u8>]) -> Value {
        let mut content = vec![json!({
            "type": "text",
            "text": format!(
                "You are filtering image search results for the query {}. Of these {} images, which actually show \
                 what the query asks for? Answer with ONLY a JSON array of the matching image numbers, best first, \
                 e.g. [2,0]. Numbers are 0-based. EXCLUDE any image that does not clearly match -- an empty array [] \
                 is a valid answer. Never pad the array with unrelated images.",
                py_repr(query),
                thumbnails.len()
            ),
        })];
        content.extend(thumbnails.iter().map(|t| json!({"type": "image_url", "image_url": {"url": data_uri(t)}})));
        json!({"model": model, "messages": [{"role": "user", "content": content}], "max_tokens": 200, "temperature": 0})
    }

    /// Indices best first. A verdict filters (left-out images are rejected); only a transport or
    /// parse failure falls back to the given order.
    pub fn rank(&self, query: &str, thumbnails: &[Vec<u8>]) -> Vec<usize> {
        let fallback: Vec<usize> = (0..thumbnails.len()).collect();
        let Some((base_url, model)) = self.endpoint() else { return fallback };
        let answer = ureq::AgentBuilder::new().redirects(0).timeout(Duration::from_secs(120)).build()
            .post(&format!("{}/chat/completions", base_url.trim_end_matches('/')))
            .send_json(Self::request(&model, query, thumbnails))
            .ok()
            .and_then(vision_reply)
            .and_then(|d| d.pointer("/choices/0/message/content").and_then(Value::as_str).map(str::to_string));
        let Some(text) = answer else { return fallback };
        match first_index_array(&text) {
            Some(order) => verdict(&order, thumbnails.len()),
            None => fallback,
        }
    }
}

/// Valid indices of a verdict, first occurrence kept.
pub fn verdict(order: &[i64], n: usize) -> Vec<usize> {
    let mut seen = Vec::new();
    for &i in order {
        if i >= 0 && (i as usize) < n && !seen.contains(&(i as usize)) {
            seen.push(i as usize);
        }
    }
    seen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_search_url_asks_the_image_category_as_json() {
        let s = Searxng::new("http://127.0.0.1:8888/");
        assert_eq!(s.search_url("a red bicycle"), "http://127.0.0.1:8888/search?q=a+red+bicycle&categories=images&format=json");
        assert_eq!(s.host, "127.0.0.1");
    }

    #[test]
    fn candidates_need_an_http_image_and_resolve_relative_thumbnails() {
        let s = Searxng::new("http://127.0.0.1:8888");
        let data = json!({"results": [
            {"img_src": "data:x", "thumbnail_src": "/image_proxy?i=1"},
            {"img_src": "https://e.test/a.jpg", "thumbnail_src": "/image_proxy?url=x", "title": "  A  "},
            {"img_src": "https://e.test/b.jpg", "thumbnail_src": ""},
            {"img_src": "https://e.test/c.jpg", "title": ""},
        ]});
        let c = s.candidates(&data);
        assert_eq!(c.len(), 3);
        assert_eq!((c[0].thumb_url.as_str(), c[0].title.as_str()), ("http://127.0.0.1:8888/image_proxy?url=x", "A"));
        assert_eq!(c[1].thumb_url, "https://e.test/b.jpg");
        assert_eq!(c[2].title, "image");
    }

    #[test]
    fn the_prompt_quotes_the_query_as_python_does() {
        assert_eq!(py_repr("cats"), "'cats'");
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(py_repr("a'b\"c\n"), "'a\\'b\"c\\n'");
        let body = VisionRanker::request("m", "cats", &[vec![1, 2]]);
        let text = body.pointer("/messages/0/content/0/text").unwrap().as_str().unwrap();
        assert!(text.starts_with("You are filtering image search results for the query 'cats'. Of these 1 images"));
        assert_eq!(body.pointer("/messages/0/content/1/image_url/url").unwrap(), "data:image/jpeg;base64,AQI=");
        assert_eq!((body["max_tokens"].as_i64(), body["temperature"].as_i64()), (Some(200), Some(0)));
    }

    #[test]
    fn installed_sidecar_ranks_with_the_served_model() {
        use std::{collections::BTreeMap, fs, io::{BufReader, Read, Write}, net::TcpListener};

        let dir = tempfile::tempdir().unwrap();
        let descriptor: Value = serde_json::from_str(include_str!("../../supervisor/sidecars/image-search.json")).unwrap();
        let mut env: BTreeMap<_, _> = descriptor["env"].as_object().unwrap().iter().map(|(key, value)| {
            (key.clone(), value.as_str().unwrap().replace("{state_dir}", dir.path().to_str().unwrap()))
        }).collect();
        env.insert(crate::config::NODE_DIR_ENV.to_owned(), dir.path().to_str().unwrap().to_owned());
        let config = crate::config::Config::from_env(&env, None, Some(dir.path().into())).unwrap();
        let ranker = VisionRanker::from_config(&config).expect("installed vision ranker");
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        // State is published after the sidecar starts.
        fs::write(dir.path().join("status.txt"), format!("url: http://127.0.0.1:{port}/v1/models\n")).unwrap();
        let server = std::thread::spawn(move || {
            for path in ["/v1/models", "/v1/chat/completions"] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&stream);
                let head = crate::http::read_head(&mut reader).ok().unwrap();
                assert_eq!(head.path(), path);
                let reply = if path == "/v1/models" {
                    assert_eq!(head.method, "GET");
                    json!({"data": [{"id": "test-vision"}]})
                } else {
                    assert_eq!(head.method, "POST");
                    let mut body = vec![0; head.header("Content-Length").unwrap().parse().unwrap()];
                    reader.read_exact(&mut body).unwrap();
                    let body: Value = serde_json::from_slice(&body).unwrap();
                    assert_eq!(body["model"], "test-vision");
                    json!({"choices":[{"message":{"content":"[1]"}}]})
                }.to_string();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
            }
        });
        assert_eq!(ranker.rank("cats", &[vec![1], vec![2]]), [1]);
        server.join().unwrap();
    }

    #[test]
    fn supervised_model_list_enforces_the_reply_limit_without_a_content_length() {
        use std::{io::{BufReader, Write}, net::TcpListener};

        let dir = tempfile::tempdir().unwrap();
        let status_file = dir.path().join("status.txt");
        let models = r#"{"data":[{"id":"test-vision"}]}"#;
        let limit = 64 * 1024;
        for (size, accepted) in [(limit, true), (limit + 1, false)] {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let base = format!("http://{}/v1", listener.local_addr().unwrap());
            std::fs::write(&status_file, format!("url: {base}/models\n")).unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let head = crate::http::read_head(&mut BufReader::new(&stream)).ok().unwrap();
                assert_eq!(head.path(), "/v1/models");
                let padding = " ".repeat(size - models.len());
                let reply = format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{models}{padding}");
                stream.write_all(reply.as_bytes()).unwrap();
            });
            let ranker = VisionRanker::Supervised { status_file: status_file.clone() };
            let endpoint = ranker.endpoint();
            server.join().unwrap();
            assert_eq!(endpoint, accepted.then(|| (base, "test-vision".to_owned())), "body size {size}");
        }
    }

    #[test]
    fn a_verdict_filters_and_a_missing_one_falls_back() {
        assert_eq!(first_index_array("sure: [2, 0] ok"), Some(vec![2, 0]));
        assert_eq!(first_index_array("[x] then []"), Some(vec![]));
        assert_eq!(first_index_array("none"), None);
        assert_eq!(first_index_array("[1,,2]"), None);
        assert_eq!(verdict(&[2, 0, 2, 9, -1], 3), vec![2, 0]);
    }

    #[test]
    fn cosine_of_parallel_and_zero_vectors() {
        assert!((cosine(&[1.0, 2.0], &[2.0, 4.0]) - 1.0).abs() < 1e-6);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 0.0]), 0.0);
    }
}
