//! `ragon-image-search`: `serve [--port N] [--home DIR]` (also the bare `--port N` the
//! conformance harness passes) runs the sidecar on 127.0.0.1; `mcp [--ragon PATH]` is the
//! `image_search` tool over stdio. The node's supervisor starts `serve` from
//! `ragon-rs/supervisor/sidecars/image-search.json` (interface I1) with the environment of I2;
//! everything goes to stdout and stderr, which the supervisor keeps (no log files of our own).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use ragon_image_search::config::Config;
use ragon_image_search::fetch::Fetcher;
use ragon_image_search::funnel::ImageSearch;
use ragon_image_search::service::Service;
use ragon_image_search::store::{GC_MAX_AGE_SECONDS, GC_MAX_VOLUME_BYTES, Store, now};
use ragon_image_search::upstream::{Embedder, RemoteEmbedder, Searxng, VisionRanker};
use ragon_image_search::{http, mcp};

const GC_INTERVAL: Duration = Duration::from_secs(3600);

fn usage() -> ExitCode {
    eprintln!("usage: ragon-image-search [serve] [--port N] [--home DIR] | mcp [--ragon PATH] | embedder-check --model-dir DIR [--cpu] | --version");
    ExitCode::from(2)
}

/// The pre-filter: the `/embeddings` service when one is named (Linux's Infinity, the conformance
/// stand-in), else the in-process ONNX model when this build has it and the model is installed,
/// else none (the funnel ranks its first candidates, as a GB10 Linux node does).
fn embedder(config: &Config) -> (Option<Box<dyn Embedder>>, String) {
    if !config.siglip_url.is_empty() {
        let remote = RemoteEmbedder { base_url: config.siglip_url.clone(), model: String::new() };
        return (Some(Box::new(remote)), "embedder: remote".into());
    }
    #[cfg(feature = "onnx")]
    if let Some(dir) = &config.siglip_model_dir {
        if dir.join(ragon_image_search::onnx::VISION_MODEL).exists() {
            return match ragon_image_search::onnx::OnnxEmbedder::load(dir, true) {
                Ok(e) => {
                    let device = format!("embedder: {:?}", e.device).to_lowercase();
                    eprintln!("ragon-image-search: SigLIP loaded from {} ({device})", dir.display());
                    (Some(Box::new(e)), device)
                }
                Err(e) => {
                    eprintln!("ragon-image-search: SigLIP not loaded ({e}); ranking without the pre-filter");
                    (None, "embedder: failed to load".into())
                }
            };
        }
    }
    (None, "embedder: off".into())
}

fn serve(port: Option<u16>, home: Option<PathBuf>) -> Result<(), String> {
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let config = Config::from_env(&env, port, home)?;
    let store = Arc::new(
        Store::open(&config.data_dir).map_err(|e| format!("cannot open the store {}: {e}", config.data_dir.display()))?,
    );
    let (embedder, detail) = embedder(&config);
    let ranker = VisionRanker::from_config(&config);
    let listener = http::bind(config.port).map_err(|e| format!("cannot listen on port {}: {e}. If the port is in use, stop the program that holds it or choose another with --port.", config.port))?;
    let gc_store = store.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(GC_INTERVAL);
            gc_store.collect_garbage(now(), GC_MAX_AGE_SECONDS, GC_MAX_VOLUME_BYTES);
        }
    });
    if config.secret.is_empty() {
        eprintln!("ragon-image-search: no secret configured: every search is refused");
    }
    eprintln!("ragon-image-search: listening on 127.0.0.1:{} ({detail})", config.port);
    let service = Service {
        search: ImageSearch { store, searxng: Searxng::new(&config.searxng_url), embedder, ranker, fetcher: Fetcher::default() },
        secret: config.secret,
        detail,
    };
    http::serve(listener, Arc::new(service)).map_err(|e| e.to_string())
}

/// `mcp [--ragon <path>]`: the tool over stdio. The air gap is asked of the built `ragon` the
/// session passes (default: the one beside this binary), never one found on PATH.
fn run_mcp(args: &[String]) -> ExitCode {
    let ragon = match args {
        [] => {
            let name = if cfg!(windows) { "ragon.exe" } else { "ragon" };
            // Empty where this program does not know its own folder: no launcher, so no internet.
            std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join(name))).unwrap_or_default()
        }
        [flag, path] if flag == "--ragon" => path.into(),
        _ => return usage(),
    };
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let live = mcp::Live::from_env(ragon, &env, mcp::parent_pid());
    match mcp::run(&live, std::io::stdin().lock(), std::io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// `embedder-check --model-dir DIR [--cpu]`: loads the SigLIP towers (DirectML first unless
/// `--cpu`), embeds one query and 30 generated thumbnails, and prints the device, the time and the
/// best thumbnail, for the box proofs (W5 speed, the DirectML-to-CPU fallback).
#[cfg(feature = "onnx")]
fn embedder_check(args: &[String]) -> ExitCode {
    use ragon_image_search::upstream::Embedder as _;
    let (dir, gpu) = match args {
        [flag, dir] if flag == "--model-dir" => (PathBuf::from(dir), true),
        [flag, dir, cpu] if flag == "--model-dir" && cpu == "--cpu" => (PathBuf::from(dir), false),
        _ => return usage(),
    };
    let started = std::time::Instant::now();
    let embedder = match ragon_image_search::onnx::OnnxEmbedder::load(&dir, gpu) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("embedder-check: {e}");
            return ExitCode::FAILURE;
        }
    };
    let loaded = started.elapsed();
    let thumbs: Vec<Vec<u8>> = (0..30u32)
        .map(|i| {
            let img = image::RgbImage::from_fn(256, 192, |x, y| image::Rgb([(x + i * 8) as u8, (y * 2) as u8, (i * 8) as u8]));
            let mut out = std::io::Cursor::new(Vec::new());
            let _ = image::DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Jpeg);
            out.into_inner()
        })
        .collect();
    let started = std::time::Instant::now();
    match embedder.score("a red square", &thumbs) {
        Ok(scores) => {
            let best = scores.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map_or(0, |(i, _)| i);
            println!(
                "{{\"device\": \"{:?}\", \"load_ms\": {}, \"score_30_ms\": {}, \"best\": {best}}}",
                embedder.device,
                loaded.as_millis(),
                started.elapsed().as_millis()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("embedder-check: {e}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut rest: &[String] = &args;
    match rest.first().map(String::as_str) {
        Some("--version") => {
            println!("ragon-image-search {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("mcp") => return run_mcp(&rest[1..]),
        #[cfg(feature = "onnx")]
        Some("embedder-check") => return embedder_check(&rest[1..]),
        Some("serve") => rest = &rest[1..],
        _ => {}
    }
    let (mut port, mut home) = (None, None);
    let mut flags = rest.iter();
    while let Some(flag) = flags.next() {
        match (flag.as_str(), flags.next()) {
            ("--port", Some(v)) => match v.parse::<u16>() {
                Ok(p) => port = Some(p),
                Err(_) => return usage(),
            },
            ("--home", Some(v)) => home = Some(PathBuf::from(v)),
            _ => return usage(),
        }
    }
    match serve(port, home) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ragon-image-search: {e}");
            ExitCode::FAILURE
        }
    }
}
