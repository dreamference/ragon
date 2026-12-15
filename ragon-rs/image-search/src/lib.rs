//! The native image search sidecar (0.9.11 bar row W5): the Linux sidecar's service
//! (`dreamference/chat/image_search_service.py`) in Rust, answering the same requests with the same
//! answers on 127.0.0.1:8768.
//!
//! One `POST /search` runs the funnel ([`funnel`]): SearXNG's image category with a wide candidate
//! pool ([`upstream::Searxng`]), in-memory thumbnail fetches behind the SSRF guard ([`fetch`]), the
//! SigLIP pre-filter ([`upstream::Embedder`]), perceptual-hash collapse of near duplicates
//! ([`phash`]), the vision re-rank by the served model ([`upstream::VisionRanker`]) with the full
//! downloads prefetching, and the winners kept in the store ([`store`]) that `ragon web` serves back at
//! `/images/<id>.jpg`. [`service`] is the request handling, [`http`] the loopback listener,
//! [`config`] the environment the Linux service reads; [`mcp`] is the `image_search` tool a session
//! starts (`ragon-image-search mcp`). The node's supervisor (rel11/w-shared) starts the service from
//! its descriptor, `ragon-rs/supervisor/sidecars/image-search.json` (interface I1), which
//! [`tests::the_descriptor_is_the_services`] checks against the constants here.

pub mod config;
pub mod fetch;
pub mod funnel;
pub mod http;
pub mod mcp;
#[cfg(feature = "onnx")]
pub mod onnx;
#[cfg(feature = "onnx")]
pub mod parity;
pub mod phash;
pub mod service;
pub mod store;
pub mod upstream;

/// The loopback port the Linux sidecar publishes (`image_search_sidecar.py` IMAGE_SEARCH_HOST_PORT).
pub const SERVICE_PORT: u16 = 8768;
/// The funnel's shape, as on Linux: a wide pool in, eight ranked, a few embedded.
pub const CANDIDATE_POOL_SIZE: usize = 30;
pub const RANK_CANDIDATES: usize = 8;
pub const RESULT_COUNT: i64 = 4;
pub const MAX_RESULT_COUNT: i64 = 10;
/// At most this many queries are searched; the rest are dropped.
pub const MAX_QUERIES: usize = 5;
/// The shared-secret header `POST /search` must carry.
pub const AUTH_HEADER: &str = "X-Ragon-Image-Token";
/// The largest search request body read.
pub const MAX_REQUEST_BYTES: i64 = 1024 * 1024;
/// Thumbnails are re-encoded to at most this edge for ranking.
pub const THUMB_EDGE_PIXELS: u32 = 256;
/// Near duplicates: perceptual hashes this close collapse to the first.
pub const PHASH_HAMMING_MAX: u32 = 8;

#[cfg(test)]
mod tests {
    /// The descriptor the supervisor reads (I1) names this service's port, health check and share.
    #[test]
    fn the_descriptor_is_the_services() {
        let d: serde_json::Value = serde_json::from_str(include_str!("../../supervisor/sidecars/image-search.json")).unwrap();
        assert_eq!(d["id"], "image-search");
        assert_eq!(d["port"], super::SERVICE_PORT);
        assert_eq!(d["bind"], "loopback");
        assert_eq!(d["health"]["http_path"], "/health");
        assert_eq!(d["shed_rank"], 1);
        assert_eq!(d["start"], "on_demand");
        assert_eq!(d["airgapped"], "keep");
        assert_eq!(d["firewall"], false);
        let args: Vec<&str> = d["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
        assert_eq!(args, ["serve", "--port", "{port}", "--home", "{data_dir}"]);
        // The share of the model registry's Windows entry (tests/data/sidecar_conformance/cases.json).
        assert_eq!(d["memory_share_mb"], 2048);
    }

    /// The shipped model is fp32 SigLIP base at a pinned revision, every file with its checksum.
    #[test]
    fn the_model_manifest_pins_every_file() {
        let m: serde_json::Value = serde_json::from_str(include_str!("../model.json")).unwrap();
        assert_eq!(m["name"], crate::config::SIGLIP_MODEL_NAME);
        assert_eq!(m["revision"].as_str().unwrap().len(), 40);
        let names: Vec<&str> = m["files"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["text_model.onnx", "vision_model.onnx", "tokenizer.json"]);
        for f in m["files"].as_array().unwrap() {
            assert_eq!(f["sha256"].as_str().unwrap().len(), 64);
            assert!(!f["path"].as_str().unwrap().contains("quantized"));
        }
    }
}
