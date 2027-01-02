//! Whether the served model takes images, asked of the model server, never assumed
//! (specs/DREAMFERENCE_RAGON_CHAT.md §16).
//!
//! SGLang answers `/model_info` (and its older name `/get_model_info`) with
//! `has_image_understanding`. The answer goes into the catalog as Codex's `input_modalities`:
//! `["text", "image"]` or `["text"]`, so Codex itself refuses an image a text-only model cannot
//! read, and `ragon web` tells the phone bridges whether to attach a photo or only its text. A
//! server that does not say (vLLM, llama.cpp) leaves the field out: Codex keeps its own default,
//! and the bridges, which never take silence for a yes, send the text alone.

use std::sync::Mutex;

/// The model server's answer, once the launcher has asked: Some(true) or Some(false), or None when
/// it did not say.
static IMAGE_INPUT: Mutex<Option<bool>> = Mutex::new(None);

/// `has_image_understanding` from a `/model_info` answer.
pub fn image_input_from_info(body: &serde_json::Value) -> Option<bool> {
    body.get("has_image_understanding")
        .and_then(serde_json::Value::as_bool)
        // The Metal engine omits the field when the tower is off, including older builds.
        .or_else(|| (body["backend"].as_str() == Some("metal")).then_some(false))
}

/// Asks the server at `host`; None when neither endpoint answers with the field.
pub async fn served_image_input(client: &reqwest::Client, host: &str) -> Option<bool> {
    let base = host.trim_end_matches('/');
    for path in ["/model_info", "/get_model_info"] {
        let Ok(response) = client.get(format!("{base}{path}")).send().await else { continue };
        if !response.status().is_success() {
            continue;
        }
        if let Ok(body) = response.json::<serde_json::Value>().await
            && let Some(answer) = image_input_from_info(&body)
        {
            return Some(answer);
        }
    }
    None
}

/// Records this process's answer, before the catalog is written.
pub fn set_image_input(answer: Option<bool>) {
    *IMAGE_INPUT.lock().unwrap_or_else(|p| p.into_inner()) = answer;
}

/// The catalog's `input_modalities` for an answer, or None to leave the field out.
pub fn input_modalities(answer: Option<bool>) -> Option<serde_json::Value> {
    answer.map(|images| if images { serde_json::json!(["text", "image"]) } else { serde_json::json!(["text"]) })
}

/// The catalog's `input_modalities` for this process's answer.
pub fn current_input_modalities() -> Option<serde_json::Value> {
    input_modalities(*IMAGE_INPUT.lock().unwrap_or_else(|p| p.into_inner()))
}

/// This process's answer: Some(false) when the server said it takes no images.
pub fn current_image_input() -> Option<bool> {
    *IMAGE_INPUT.lock().unwrap_or_else(|p| p.into_inner())
}

/// Marks a `view_image = false` the launcher wrote, so a later start against a server with
/// vision can take it back and a user's own `false` stays.
pub const VIEW_IMAGE_MARK: &str = "# set by the launcher: the served model takes no images";

/// Switches Codex's image-viewing tool in `[features]` by the server's answer. Codex builds the
/// tool from `features.view_image` alone, so `input_modalities` in the catalog is not enough.
/// Off (marked) when the server says no image input; a mark left by an earlier start is removed
/// when the server now has vision or does not say; the user's own value is never touched. A marked
/// value the user has edited (anything but `false`) is theirs: it stays and loses the mark.
pub fn apply_view_image(features: &mut toml_edit::Table, answer: Option<bool>) {
    let prefix = features
        .key("view_image")
        .and_then(|k| k.leaf_decor().prefix())
        .and_then(|p| p.as_str())
        .unwrap_or_default()
        .to_owned();
    let marked = prefix.lines().any(|line| line.trim() == VIEW_IMAGE_MARK);
    if marked {
        let ours = features.get("view_image").and_then(toml_edit::Item::as_bool) == Some(false);
        if ours && answer == Some(false) {
            return;
        }
        let kept: String = prefix.split_inclusive('\n').filter(|line| line.trim() != VIEW_IMAGE_MARK).collect();
        if ours {
            let item = features.remove("view_image").expect("marked value exists");
            let suffix = item.as_value().and_then(|value| value.decor().suffix()).and_then(|raw| raw.as_str()).unwrap_or_default();
            if kept.contains('#') || suffix.contains('#') {
                // A removed key cannot carry comments. Keep them with its table.
                let before = features.decor().prefix().and_then(|raw| raw.as_str()).unwrap_or_default();
                let mut comments = format!("{before}{kept}");
                if suffix.contains('#') {
                    if !comments.is_empty() && !comments.ends_with('\n') {
                        comments.push('\n');
                    }
                    comments.push_str(suffix.trim_start());
                    comments.push('\n');
                }
                features.decor_mut().set_prefix(comments);
            }
        } else if let Some(mut key) = features.key_mut("view_image") {
            key.leaf_decor_mut().set_prefix(kept);
        }
    } else if answer == Some(false) && !features.contains_key("view_image") {
        features.insert("view_image", toml_edit::value(false));
        if let Some(mut key) = features.key_mut("view_image") {
            key.leaf_decor_mut().set_prefix(format!("{VIEW_IMAGE_MARK}\n"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn features_after(existing: &str, answer: Option<bool>) -> (toml_edit::DocumentMut, Option<bool>) {
        let mut doc: toml_edit::DocumentMut = existing.parse().unwrap();
        let features = doc.entry("features").or_insert(toml_edit::table()).as_table_mut().unwrap();
        apply_view_image(features, answer);
        let got = doc["features"].get("view_image").and_then(toml_edit::Item::as_bool);
        (doc, got)
    }

    #[test]
    fn a_metal_node_only_advertises_images_when_the_engine_says_yes() {
        for (info, expected) in [
            (json!({"backend": "metal"}), json!(["text"])),
            (json!({"backend": "metal", "has_image_understanding": false}), json!(["text"])),
            (json!({"backend": "metal", "has_image_understanding": true}), json!(["text", "image"])),
        ] {
            assert_eq!(input_modalities(image_input_from_info(&info)), Some(expected));
        }
    }

    #[test]
    fn the_image_tool_goes_off_only_when_the_server_has_no_vision() {
        assert_eq!(features_after("", Some(false)).1, Some(false));
        assert_eq!(features_after("", Some(true)).1, None);
        assert_eq!(features_after("", None).1, None);
    }

    #[test]
    fn a_mark_from_an_earlier_start_is_taken_back_but_the_users_own_value_stays() {
        let (doc, _) = features_after("", Some(false));
        let text = doc.to_string();
        assert!(text.contains(VIEW_IMAGE_MARK), "{text}");
        assert_eq!(features_after(&text, Some(true)).1, None);
        assert_eq!(features_after(&text, Some(false)).1, Some(false));
        assert_eq!(features_after("[features]\nview_image = false\n", Some(true)).1, Some(false));
        assert_eq!(features_after("[features]\nview_image = true\n", Some(false)).1, Some(true));
    }

    #[test]
    fn a_marked_value_the_user_edited_stays_theirs_on_every_answer() {
        let written = features_after("", Some(false)).0.to_string();
        let edited = written.replace("view_image = false", "view_image = true");
        assert!(edited.contains(VIEW_IMAGE_MARK), "{edited}");
        for answer in [Some(false), Some(true), None] {
            let (doc, got) = features_after(&edited, answer);
            let text = doc.to_string();
            assert_eq!(got, Some(true), "{answer:?}: {text}");
            assert!(!text.contains(VIEW_IMAGE_MARK), "{answer:?}: {text}");
            // Later launches, after the file is written and read again, still leave it alone.
            for later in [Some(false), Some(true), None] {
                assert_eq!(features_after(&text, later).1, Some(true), "{answer:?} then {later:?}");
            }
        }
    }

    #[test]
    fn refreshing_and_removing_a_marked_value_preserves_user_comments() {
        let text = format!("# table note\n[features]\n# before\n{VIEW_IMAGE_MARK}\n# after\nview_image = false # inline\nother = true\n");
        let refreshed = features_after(&text, Some(false)).0.to_string();
        assert_eq!(refreshed, text);
        for answer in [Some(true), None] {
            let (removed, value) = features_after(&refreshed, answer);
            assert_eq!(value, None);
            let saved = removed.to_string();
            for comment in ["# table note", "# before", "# after", "# inline"] {
                assert_eq!(saved.matches(comment).count(), 1, "{saved}");
            }
            assert!(!saved.contains(VIEW_IMAGE_MARK));
            let parsed: toml_edit::DocumentMut = saved.parse().unwrap();
            assert_eq!(parsed["features"]["other"].as_bool(), Some(true));
        }
    }

    #[test]
    fn the_servers_own_answer_decides_and_silence_says_nothing() {
        assert_eq!(image_input_from_info(&json!({"model_path": "m", "has_image_understanding": true})), Some(true));
        assert_eq!(image_input_from_info(&json!({"has_image_understanding": false})), Some(false));
        assert_eq!(image_input_from_info(&json!({"model_path": "m"})), None);
        assert_eq!(input_modalities(Some(true)), Some(json!(["text", "image"])));
        assert_eq!(input_modalities(Some(false)), Some(json!(["text"])));
        assert_eq!(input_modalities(None), None);
    }

    #[tokio::test]
    async fn the_launcher_asks_model_info_then_its_older_name() {
        use std::io::BufRead;
        use std::io::BufReader;
        use std::io::Write;
        // vLLM-like: no `/model_info`; an older SGLang's `/get_model_info`.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                let mut header = String::new();
                while reader.read_line(&mut header).is_ok_and(|n| n > 2) {
                    header.clear();
                }
                let (status, body) = if line.starts_with("GET /get_model_info ") {
                    ("200 OK", r#"{"has_image_understanding":true}"#)
                } else {
                    ("404 Not Found", "{}")
                };
                let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        assert_eq!(served_image_input(&client, &format!("http://127.0.0.1:{port}/")).await, Some(true));
        assert_eq!(served_image_input(&client, "http://127.0.0.1:9").await, None);
    }
}
