//! The SigLIP embedder in process, on ONNX Runtime (bar row W5; owner answers Q12, Q25): DirectML
//! on the GPU where the build has it and the device takes it, otherwise the CPU. The model is the
//! Linux node's (`google/siglip-base-patch16-224`), as its ONNX text and vision towers plus the
//! tokenizer, shipped in the release download (Q42) and installed under the node's model store.
//!
//! The recipe is SigLIP's (and the macOS embedder's, `siglip_onnx_server.py`): text lowercased,
//! tokenized with the end token, cut or padded with id 1 to 64; images decoded to RGB, resized to
//! 224 x 224 bicubic, scaled to [-1, 1], channels first; each tower's pooled output, compared by
//! cosine.

use std::path::Path;
use std::sync::Mutex;

use image::imageops::FilterType;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use tokenizers::Tokenizer;

use crate::upstream::{Embedder, cosine};

pub const IMAGE_SIZE: u32 = 224;
pub const TEXT_LENGTH: usize = 64;
pub const PAD_ID: i64 = 1;
pub const TEXT_MODEL: &str = "text_model.onnx";
pub const VISION_MODEL: &str = "vision_model.onnx";
pub const TOKENIZER: &str = "tokenizer.json";

/// Where the towers run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Device {
    DirectMl,
    Cpu,
}

pub struct OnnxEmbedder {
    text: Mutex<Session>,
    vision: Mutex<Session>,
    tokenizer: Tokenizer,
    pub device: Device,
}

fn session(path: &Path, gpu: bool) -> Result<(Session, Device), String> {
    let builder = || {
        Session::builder()
            .and_then(|b| b.with_optimization_level(GraphOptimizationLevel::Level3).map_err(Into::into))
            .map_err(|e| format!("{}: {e}", path.display()))
    };
    #[cfg(all(windows, feature = "directml"))]
    if gpu {
        let gpu_session = builder()?
            .with_execution_providers([ort::ep::DirectML::default().build().error_on_failure()])
            .map_err(|e| e.to_string())
            .and_then(|mut b| b.commit_from_file(path).map_err(|e| e.to_string()));
        if let Ok(s) = gpu_session {
            return Ok((s, Device::DirectMl));
        }
    }
    let _ = gpu;
    let session = builder()?.commit_from_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((session, Device::Cpu))
}

/// The tower's pooled output: `pooler_output` when the export names it, else its first output.
fn pooled(outputs: &ort::session::SessionOutputs<'_>, rows: usize) -> Result<Vec<Vec<f32>>, String> {
    let value = if outputs.contains_key("pooler_output") { &outputs["pooler_output"] } else { &outputs[0] };
    let (shape, data) = value.try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
    if shape.len() != 2 || shape[0] as usize != rows {
        return Err(format!("unexpected embedding shape {shape:?}"));
    }
    Ok(data.chunks(shape[1] as usize).map(<[f32]>::to_vec).collect())
}

/// The 64 token ids of a text.
pub fn token_ids(tokenizer: &Tokenizer, text: &str) -> Result<Vec<i64>, String> {
    let encoding = tokenizer.encode(text.to_lowercase(), true).map_err(|e| e.to_string())?;
    let mut ids: Vec<i64> = encoding.get_ids().iter().take(TEXT_LENGTH).map(|&i| i64::from(i)).collect();
    ids.resize(TEXT_LENGTH, PAD_ID);
    Ok(ids)
}

/// An image as the vision tower takes it: 3 x 224 x 224, channels first, in [-1, 1].
pub fn preprocess(payload: &[u8]) -> Result<Vec<f32>, String> {
    let rgb = image::load_from_memory(payload).map_err(|e| e.to_string())?.to_rgb8();
    let resized = image::imageops::resize(&rgb, IMAGE_SIZE, IMAGE_SIZE, FilterType::CatmullRom);
    let plane = (IMAGE_SIZE * IMAGE_SIZE) as usize;
    let mut out = vec![0.0f32; 3 * plane];
    for (i, pixel) in resized.pixels().enumerate() {
        for c in 0..3 {
            out[c * plane + i] = f32::from(pixel.0[c]) / 127.5 - 1.0;
        }
    }
    Ok(out)
}

impl OnnxEmbedder {
    /// Loads the towers and the tokenizer from a model folder; `gpu` tries DirectML first.
    pub fn load(dir: &Path, gpu: bool) -> Result<OnnxEmbedder, String> {
        let (text, text_device) = session(&dir.join(TEXT_MODEL), gpu)?;
        let (vision, vision_device) = session(&dir.join(VISION_MODEL), gpu)?;
        let tokenizer = Tokenizer::from_file(dir.join(TOKENIZER)).map_err(|e| e.to_string())?;
        let device = if text_device == Device::DirectMl && vision_device == Device::DirectMl { Device::DirectMl } else { Device::Cpu };
        Ok(OnnxEmbedder { text: Mutex::new(text), vision: Mutex::new(vision), tokenizer, device })
    }

    pub fn embed_texts(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let mut ids = Vec::with_capacity(texts.len() * TEXT_LENGTH);
        for t in texts {
            ids.extend(token_ids(&self.tokenizer, t)?);
        }
        let input = Tensor::from_array(([texts.len(), TEXT_LENGTH], ids)).map_err(|e| e.to_string())?;
        let mut session = self.text.lock().map_err(|_| "text tower poisoned")?;
        let name = session.inputs()[0].name().to_string();
        let outputs = session.run(ort::inputs![name => input]).map_err(|e| e.to_string())?;
        pooled(&outputs, texts.len())
    }

    pub fn embed_images(&self, images: &[Vec<u8>]) -> Result<Vec<Vec<f32>>, String> {
        let mut pixels = Vec::with_capacity(images.len() * 3 * (IMAGE_SIZE * IMAGE_SIZE) as usize);
        for image in images {
            pixels.extend(preprocess(image)?);
        }
        let shape = [images.len(), 3, IMAGE_SIZE as usize, IMAGE_SIZE as usize];
        let input = Tensor::from_array((shape, pixels)).map_err(|e| e.to_string())?;
        let mut session = self.vision.lock().map_err(|_| "vision tower poisoned")?;
        let name = session.inputs()[0].name().to_string();
        let outputs = session.run(ort::inputs![name => input]).map_err(|e| e.to_string())?;
        pooled(&outputs, images.len())
    }
}

/// The SigLIP model directory for [`tests::the_real_model_embeds_and_ranks_colours`]. A release-gate
/// run (`release_gate = true`, i.e. `RAGON_RELEASE_GATE=1`) must have `RAGON_SIGLIP_TEST_MODEL_DIR`:
/// fail, never report `ok` unrun.
#[cfg(test)]
fn test_model_dir(model_dir: Option<String>, release_gate: bool) -> Result<Option<String>, &'static str> {
    match model_dir.filter(|dir| !dir.is_empty()) {
        Some(dir) => Ok(Some(dir)),
        None if release_gate => Err("RAGON_RELEASE_GATE=1 but RAGON_SIGLIP_TEST_MODEL_DIR is unset"),
        None => Ok(None),
    }
}

impl Embedder for OnnxEmbedder {
    fn score(&self, query: &str, thumbnails: &[Vec<u8>]) -> Result<Vec<f32>, String> {
        let text = self.embed_texts(&[query.to_string()])?;
        // An undecodable thumbnail scores lowest rather than failing the whole pre-filter.
        let mut scores = vec![f32::MIN; thumbnails.len()];
        let decodable: Vec<usize> = (0..thumbnails.len()).filter(|&i| preprocess(&thumbnails[i]).is_ok()).collect();
        if decodable.is_empty() {
            return Ok(scores);
        }
        let vectors = self.embed_images(&decodable.iter().map(|&i| thumbnails[i].clone()).collect::<Vec<_>>())?;
        for (slot, vector) in decodable.into_iter().zip(vectors) {
            scores[slot] = cosine(&text[0], &vector);
        }
        Ok(scores)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preprocessing_is_channels_first_in_minus_one_to_one() {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(10, 20, image::Rgb([255, 0, 128])));
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let out = preprocess(png.get_ref()).unwrap();
        let plane = (IMAGE_SIZE * IMAGE_SIZE) as usize;
        assert_eq!(out.len(), 3 * plane);
        assert!((out[0] - 1.0).abs() < 1e-6 && (out[plane] + 1.0).abs() < 1e-6 && out[2 * plane].abs() < 0.01);
        assert!(preprocess(b"junk").is_err());
    }

    fn solid(rgb: [u8; 3]) -> Vec<u8> {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(64, 64, image::Rgb(rgb)));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    /// Minimal protobuf wire helpers for staging tiny two-layer ONNX graphs (`onnx.proto3`, IR v8,
    /// opset 18) with zero external build tools or binaries.
    mod tiny_onnx {
        use std::path::Path;

        use super::{IMAGE_SIZE, TEXT_LENGTH, TEXT_MODEL, TOKENIZER, VISION_MODEL};

        const ELEM_FLOAT: u64 = 1;
        const ELEM_INT64: u64 = 7;

        fn push_varint(out: &mut Vec<u8>, mut n: u64) {
            loop {
                let b = (n & 0x7f) as u8;
                n >>= 7;
                if n == 0 {
                    out.push(b);
                    break;
                }
                out.push(b | 0x80);
            }
        }

        fn field_varint(field: u32, n: u64) -> Vec<u8> {
            let mut out = Vec::new();
            push_varint(&mut out, u64::from(field) << 3);
            push_varint(&mut out, n);
            out
        }

        fn field_bytes(field: u32, payload: &[u8]) -> Vec<u8> {
            let mut out = Vec::with_capacity(payload.len() + 8);
            push_varint(&mut out, (u64::from(field) << 3) | 2);
            push_varint(&mut out, payload.len() as u64);
            out.extend_from_slice(payload);
            out
        }

        fn field_str(field: u32, text: &str) -> Vec<u8> {
            field_bytes(field, text.as_bytes())
        }

        fn tensor_f32(name: &str, dims: &[u64], values: &[f32]) -> Vec<u8> {
            let mut out = Vec::new();
            for &d in dims {
                out.extend(field_varint(1, d));
            }
            out.extend(field_varint(2, ELEM_FLOAT));
            out.extend(field_str(8, name));
            let mut raw = Vec::with_capacity(values.len() * 4);
            for &v in values {
                raw.extend_from_slice(&v.to_le_bytes());
            }
            out.extend(field_bytes(9, &raw));
            out
        }

        fn tensor_i64(name: &str, dims: &[u64], values: &[i64]) -> Vec<u8> {
            let mut out = Vec::new();
            for &d in dims {
                out.extend(field_varint(1, d));
            }
            out.extend(field_varint(2, ELEM_INT64));
            out.extend(field_str(8, name));
            let mut raw = Vec::with_capacity(values.len() * 8);
            for &v in values {
                raw.extend_from_slice(&v.to_le_bytes());
            }
            out.extend(field_bytes(9, &raw));
            out
        }

        fn attr_ints(name: &str, ints: &[i64]) -> Vec<u8> {
            let mut out = field_str(1, name);
            for &v in ints {
                out.extend(field_varint(8, v as u64));
            }
            out.extend(field_varint(20, 7)); // AttributeType::INTS
            out
        }

        fn attr_int(name: &str, v: i64) -> Vec<u8> {
            let mut out = field_str(1, name);
            out.extend(field_varint(3, v as u64));
            out.extend(field_varint(20, 2)); // AttributeType::INT
            out
        }

        fn node(op_type: &str, inputs: &[&str], outputs: &[&str], attrs: &[Vec<u8>]) -> Vec<u8> {
            let mut out = Vec::new();
            for &i in inputs {
                out.extend(field_str(1, i));
            }
            for &o in outputs {
                out.extend(field_str(2, o));
            }
            out.extend(field_str(4, op_type));
            for a in attrs {
                out.extend(field_bytes(5, a));
            }
            out
        }

        enum Dim<'a> {
            Param(&'a str),
            Value(u64),
        }

        fn value_info(name: &str, elem_type: u64, dims: &[Dim<'_>]) -> Vec<u8> {
            let mut shape = Vec::new();
            for d in dims {
                let dim = match *d {
                    Dim::Value(v) => field_varint(1, v),
                    Dim::Param(p) => field_str(2, p),
                };
                shape.extend(field_bytes(1, &dim));
            }
            let mut tensor_type = field_varint(1, elem_type);
            tensor_type.extend(field_bytes(2, &shape));
            let type_proto = field_bytes(1, &tensor_type);
            let mut vi = field_str(1, name);
            vi.extend(field_bytes(2, &type_proto));
            vi
        }

        fn model(graph_name: &str, nodes: &[Vec<u8>], initializers: &[Vec<u8>], input: &[u8], output: &[u8]) -> Vec<u8> {
            let mut graph = Vec::new();
            for n in nodes {
                graph.extend(field_bytes(1, n));
            }
            graph.extend(field_str(2, graph_name));
            for init in initializers {
                graph.extend(field_bytes(5, init));
            }
            graph.extend(field_bytes(11, input));
            graph.extend(field_bytes(12, output));

            let opset = field_varint(2, 18);
            let mut m = field_varint(1, 8); // IR_VERSION = 8
            m.extend(field_bytes(7, &graph));
            m.extend(field_bytes(8, &opset));
            m
        }

        /// Two-layer text tower (`input_ids` `[N, 64]` int64 -> `Gather` + `ReduceSum` -> Layer 1
        /// `MatMul` + `Relu` -> Layer 2 `MatMul` -> `pooler_output` `[N, 4]` f32).
        /// Token 2 ("red") projects to `[1, 0, 0, 0]`, token 3 ("blue") to `[0, 1, 0, 0]`, and token
        /// 4 ("green") to `[0, 0, 1, 0]`; padding/other tokens map to 0.
        fn text_tower_bytes() -> Vec<u8> {
            // Vocab embeddings [8, 3]: token 2 -> e0, token 3 -> e1, token 4 -> e2.
            let mut emb = vec![0.0f32; 8 * 3];
            emb[2 * 3] = 1.0;
            emb[3 * 3 + 1] = 1.0;
            emb[4 * 3 + 2] = 1.0;
            // Layer 1: [3, 3] identity -> Relu; Layer 2: [3, 4] identity into first 3 dims.
            let w1 = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
            let w2 = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
            let nodes = [
                node("Gather", &["emb", "input_ids"], &["tok_emb"], &[attr_int("axis", 0)]),
                node("ReduceSum", &["tok_emb", "sum_axes"], &["summed"], &[attr_int("keepdims", 0)]),
                node("MatMul", &["summed", "w1"], &["h1_pre"], &[]),
                node("Relu", &["h1_pre"], &["h1"], &[]),
                node("MatMul", &["h1", "w2"], &["pooler_output"], &[]),
            ];
            let inits = [
                tensor_f32("emb", &[8, 3], &emb),
                tensor_i64("sum_axes", &[1], &[1]),
                tensor_f32("w1", &[3, 3], &w1),
                tensor_f32("w2", &[3, 4], &w2),
            ];
            let input = value_info("input_ids", ELEM_INT64, &[Dim::Param("N"), Dim::Value(TEXT_LENGTH as u64)]);
            let output = value_info("pooler_output", ELEM_FLOAT, &[Dim::Param("N"), Dim::Value(4)]);
            model("tiny_siglip_text", &nodes, &inits, &input, &output)
        }

        /// Two-layer vision tower (`pixel_values` `[N, 3, 224, 224]` f32 -> spatial `ReduceMean` to
        /// `[N, 3]` -> Layer 1 `MatMul` + `Relu` -> Layer 2 `MatMul` -> unnamed first output
        /// `[N, 4]` f32, exercising `pooled`'s fallback branch too).
        /// Because `preprocess` maps `[0, 255]` to `[-1, 1]`, `+1` shifts each channel mean into
        /// `[0, 2]` before `Relu`, so pure R/G/B images land along axes 0, 2, 1 (`w1` permutes RGB ->
        /// R, B, G to match token ids 2="red", 3="blue", 4="green").
        fn vision_tower_bytes() -> Vec<u8> {
            // Map [R, G, B] shifted into [0, 2] onto [R, B, G] so red->dim 0, blue->dim 1, green->dim 2.
            let w1 = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0];
            let w2 = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
            let nodes = [
                node("ReduceMean", &["pixel_values"], &["rgb_mean"], &[attr_ints("axes", &[2, 3]), attr_int("keepdims", 0)]),
                node("Add", &["rgb_mean", "bias_one"], &["rgb_pos"], &[]),
                node("MatMul", &["rgb_pos", "w1"], &["v1_pre"], &[]),
                node("Relu", &["v1_pre"], &["v1"], &[]),
                node("MatMul", &["v1", "w2"], &["image_embeds"], &[]),
            ];
            let inits = [
                tensor_f32("bias_one", &[1, 3], &[1.0, 1.0, 1.0]),
                tensor_f32("w1", &[3, 3], &w1),
                tensor_f32("w2", &[3, 4], &w2),
            ];
            let side = u64::from(IMAGE_SIZE);
            let input = value_info(
                "pixel_values",
                ELEM_FLOAT,
                &[Dim::Param("N"), Dim::Value(3), Dim::Value(side), Dim::Value(side)],
            );
            let output = value_info("image_embeds", ELEM_FLOAT, &[Dim::Param("N"), Dim::Value(4)]);
            model("tiny_siglip_vision", &nodes, &inits, &input, &output)
        }

        const TOKENIZER_JSON: &str = r#"{
  "version": "1.0",
  "truncation": null,
  "padding": null,
  "added_tokens": [],
  "normalizer": null,
  "pre_tokenizer": { "type": "WhitespaceSplit" },
  "post_processor": null,
  "decoder": null,
  "model": {
    "type": "WordLevel",
    "vocab": {
      "<unk>": 0,
      "<pad>": 1,
      "red": 2,
      "blue": 3,
      "green": 4,
      "a": 5,
      "square": 6
    },
    "unk_token": "<unk>"
  }
}"#;

        pub fn stage(dir: &Path) {
            std::fs::write(dir.join(TEXT_MODEL), text_tower_bytes()).unwrap();
            std::fs::write(dir.join(VISION_MODEL), vision_tower_bytes()).unwrap();
            std::fs::write(dir.join(TOKENIZER), TOKENIZER_JSON).unwrap();
        }
    }

    #[test]
    fn staged_tiny_two_layer_onnx_fixture_embeds_and_ranks_colours() {
        let dir = tempfile::tempdir().unwrap();
        tiny_onnx::stage(dir.path());
        let embedder = OnnxEmbedder::load(dir.path(), false).unwrap();
        assert_eq!(embedder.device, Device::Cpu);

        // Lowercasing + WhitespaceSplit + PAD_ID=1 fill out to TEXT_LENGTH=64.
        let ids = token_ids(&embedder.tokenizer, "A RED Square").unwrap();
        assert_eq!(ids.len(), TEXT_LENGTH);
        assert_eq!(&ids[..4], &[5, 2, 6, PAD_ID]);

        let texts = embedder
            .embed_texts(&["a RED square".into(), "a blue square".into(), "a green square".into()])
            .unwrap();
        assert_eq!((texts.len(), texts[0].len()), (3, 4));

        // Candidate thumbnails with distinct primary and secondary channels so every query yields a
        // strict 3-way ranking:
        //   slot 0: mostly blue with some green  -> blue > green > red
        //   slot 1: mostly green with some red   -> green > red > blue
        //   slot 2: undecodable bytes            -> f32::MIN
        //   slot 3: mostly red with some blue    -> red > blue > green
        let thumbs = [
            solid([10, 80, 240]),
            solid([80, 240, 10]),
            b"not-an-image".to_vec(),
            solid([240, 10, 80]),
        ];

        let red_scores = embedder.score("a red square", &thumbs).unwrap();
        assert_eq!(red_scores[2], f32::MIN);
        assert_eq!(crate::parity::top(&red_scores, 3), vec![3, 1, 0], "red scores: {red_scores:?}");
        assert!(red_scores[3] > red_scores[1] && red_scores[1] > red_scores[0], "red scores: {red_scores:?}");

        let blue_scores = embedder.score("a blue square", &thumbs).unwrap();
        assert_eq!(blue_scores[2], f32::MIN);
        assert_eq!(crate::parity::top(&blue_scores, 3), vec![0, 3, 1], "blue scores: {blue_scores:?}");
        assert!(blue_scores[0] > blue_scores[3] && blue_scores[3] > blue_scores[1], "blue scores: {blue_scores:?}");

        let green_scores = embedder.score("a green square", &thumbs).unwrap();
        assert_eq!(green_scores[2], f32::MIN);
        assert_eq!(crate::parity::top(&green_scores, 3), vec![1, 0, 3], "green scores: {green_scores:?}");
        assert!(green_scores[1] > green_scores[0] && green_scores[0] > green_scores[3], "green scores: {green_scores:?}");

        // End-to-end parity::measure against the staged tiny two-layer ONNX fixture.
        let parity_dir = tempfile::tempdir().unwrap();
        std::fs::write(parity_dir.path().join("blue.png"), &thumbs[0]).unwrap();
        std::fs::write(parity_dir.path().join("green.png"), &thumbs[1]).unwrap();
        std::fs::write(parity_dir.path().join("red.png"), &thumbs[3]).unwrap();
        std::fs::write(
            parity_dir.path().join("manifest.json"),
            serde_json::json!({
                "queries": [
                    { "query": "a red square", "thumbnails": ["blue.png", "green.png", "red.png"], "reference_top10": [2] },
                    { "query": "a blue square", "thumbnails": ["blue.png", "green.png", "red.png"], "reference_top10": [0] },
                    { "query": "a green square", "thumbnails": ["blue.png", "green.png", "red.png"], "reference_top10": [1] }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let (rows, mean) = crate::parity::measure(parity_dir.path(), &embedder).unwrap();
        assert_eq!(rows.len(), 3);
        assert!((mean - 1.0).abs() < 1e-9, "rows: {rows:?}, mean: {mean}");
    }

    #[test]
    fn release_gate_fails_when_siglip_test_model_dir_is_unset() {
        assert_eq!(
            test_model_dir(None, true),
            Err("RAGON_RELEASE_GATE=1 but RAGON_SIGLIP_TEST_MODEL_DIR is unset")
        );
        assert_eq!(
            test_model_dir(Some(String::new()), true),
            Err("RAGON_RELEASE_GATE=1 but RAGON_SIGLIP_TEST_MODEL_DIR is unset")
        );
        assert_eq!(test_model_dir(None, false), Ok(None));
        assert_eq!(test_model_dir(Some("/tmp/siglip".into()), true), Ok(Some("/tmp/siglip".into())));
    }

    /// With the real model (`RAGON_SIGLIP_TEST_MODEL_DIR`, the files of model.json): 768-wide
    /// vectors, and a colour query ranks the image of that colour first.
    #[test]
    fn the_real_model_embeds_and_ranks_colours() {
        let Some(dir) = test_model_dir(
            std::env::var("RAGON_SIGLIP_TEST_MODEL_DIR").ok(),
            std::env::var("RAGON_RELEASE_GATE").is_ok_and(|v| v == "1"),
        )
        .unwrap_or_else(|msg| panic!("{msg}")) else {
            return;
        };
        let embedder = OnnxEmbedder::load(Path::new(&dir), false).unwrap();
        assert_eq!(embedder.device, Device::Cpu);
        let texts = embedder.embed_texts(&["a red square".into(), "a blue square".into()]).unwrap();
        assert_eq!((texts.len(), texts[0].len()), (2, 768));
        let images = [solid([220, 20, 20]), solid([20, 40, 220])];
        let red = embedder.score("a red square", &images).unwrap();
        let blue = embedder.score("a blue square", &images).unwrap();
        assert!(red[0] > red[1] && blue[1] > blue[0], "red {red:?} blue {blue:?}");
        assert_eq!(embedder.score("x", &[b"junk".to_vec()]).unwrap(), vec![f32::MIN]);
    }
}
