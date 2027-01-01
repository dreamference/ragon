//! The Mac node's engine: the Metal `ragon-serve` that `ragon server run|install|start` puts after
//! `--` when no engine is given (specs/DREAMFERENCE_MAC_NODE.md §5: the supervisor runs
//! `ragon-serve` natively). Its arguments are [`MetalRecipe::serve_args`] of the recipe for the
//! machine's memory (src/metal_recipe.rs, the registry's export); a recipe without a session count
//! leaves it to the engine, which fits the sessions to the free memory at the start.
//!
//! Where things are, all under the node's state directory (`--state-dir`, the supervisor's):
//! - the engine: `<state dir>/engine/bin/ragon-serve` when present (a node run as its own user,
//!   no root), else the installed one, `/usr/local/lib/ragon/engine/bin/ragon-serve` (install.sh
//!   unpacks `ragon-engine-macos-arm64-<version>.tar.gz` there, root-owned);
//! - the weights: `<state dir>/model` (a directory or a link to one);
//! - the drafter: `<state dir>/drafter`, its sparse head in the recipe's `sparse_head_dir` under it.
//!
//! Everything here is pure (paths and argument lists) and tested on every platform; reading the
//! machine's memory is the only macOS call.

use crate::metal_recipe::{MetalRecipe, MetalRecipes};
use std::path::{Path, PathBuf};

/// Where install.sh unpacks the engine tarball (root-owned; `engine` links to `engine-<version>`).
pub const INSTALLED_ENGINE_DIR: &str = "/usr/local/lib/ragon/engine";
/// The serve inside an engine directory (the tarball's own layout).
pub const ENGINE_BIN: &str = "bin/ragon-serve";
/// The node's own engine directory under the state directory (checked before the installed one).
pub const STATE_ENGINE_DIR: &str = "engine";
/// The weights under the state directory.
pub const MODEL_DIR: &str = "model";
/// The drafter under the state directory; the recipe's sparse head sits inside it.
pub const DRAFTER_DIR: &str = "drafter";

/// The id the serve answers to (`--served-model-name`): the registry entry's Hugging Face repository,
/// as the Linux node's ragon-serve serves it (dreamference/vllm_server/ragon_serve_launch_builder.py),
/// so a client maps it back to `qwen3.8-27b-nvfp4-dflash2`.
pub const SERVED_MODEL: &str = "RadixArk/Qwen3.8-27B-NVFP4";
/// The projection weights (`RAGON_METAL_PROJ`): `q4` converts the NVFP4 checkpoint's FP8 projections
/// to the Mac-native 4-bit format at load, as the measured Metal runs serve; `fp8` keeps them as
/// shipped. The choice between them is the owner's; `RAGON_METAL_PROJ` in the environment of
/// `ragon server run|install|start` overrides this default and is written into the command line.
pub const DEFAULT_PROJ: &str = "q4";
/// The variable the engine reads.
pub const PROJ_ENV: &str = "RAGON_METAL_PROJ";
/// The node's mode (`RAGON_MAC_MODE`), read by `ragon server run|install|start` (install.sh passes
/// it): `standard` serves the recipe as it is; `slower` serves one conversation at a time
/// (`--sessions 1`), the labelled slower mode for older Apple silicon (owner ruling S29): a second
/// conversation waits for the first instead of sharing the GPU with it, so each answer comes at the
/// speed of one conversation on a chip without the M5's matrix units. The installed service keeps the
/// command line it was installed with, so the mode lasts until the next install.
pub const MODE_ENV: &str = "RAGON_MAC_MODE";
/// The modes [`MODE_ENV`] takes; the first is the default.
pub const MODES: [&str; 3] = ["standard", "older", "slower"];
/// The context cap of the older-Mac class (`older` and `slower`): the largest size whose whole row
/// of the release timing table passes the unchanged bar on older Apple silicon (owner decision
/// S11). The M5 class (`standard`) keeps its recipe's context.
pub const OLDER_MAX_CONTEXT: u32 = 65536;
/// Sets the engine's environment on its command line, so an installed service (launchd starts it
/// with an empty environment) runs it the same; `env` execs the serve in place, so its pid and
/// process name stay the engine's.
const ENV_PROGRAM: &str = "/usr/bin/env";

/// Where the engine listens when the supervisor probes it on loopback: every interface, so clients
/// on the LAN reach the node (specs/DREAMFERENCE_MAC_NODE.md §7: the LAN is trusted, as for GB10 and
/// Windows nodes, whose model servers listen on the LAN; install.ps1 gives its engine `--host
/// 0.0.0.0` while the supervisor probes 127.0.0.1). The supervisor keeps probing loopback.
pub const LAN_HOST: &str = "0.0.0.0";

/// The engine's listen address for the supervisor's probe host: a loopback probe means "this
/// machine", so the engine listens on every interface in the probe address family.
/// Any other address is where it listens.
pub fn listen_host(probe_host: &str) -> &str {
    match probe_host {
        "127.0.0.1" | "localhost" => LAN_HOST,
        "::1" => "::",
        other => other,
    }
}

/// The commands whose engine this module fills in when none is given after `--`.
const NEEDS_ENGINE: [&str; 3] = ["run", "install", "start"];

/// The engine binary for a state directory: the node's own copy first, then the installed one.
pub fn engine_binary(state_dir: &Path, exists: impl Fn(&Path) -> bool) -> Result<PathBuf, String> {
    let candidates = [
        state_dir.join(STATE_ENGINE_DIR).join(ENGINE_BIN),
        Path::new(INSTALLED_ENGINE_DIR).join(ENGINE_BIN),
    ];
    candidates.iter().find(|p| exists(p)).cloned().ok_or_else(|| {
        format!(
            "no Metal engine: neither {} nor {} exists (install.sh --role node puts it in place; or give \
             the engine after `--`)",
            candidates[0].display(),
            candidates[1].display()
        )
    })
}

/// The recipe a node with `memory_gb` of RAM serves: the registry's for that size, as it is (the
/// 64 and 128 GB recipes name no session count: an explicit `--sessions` the engine cannot fit at
/// the start is refused, so the node leaves the count to the engine). A Mac below the smallest
/// recipe gets the smallest one without its session count (the engine fits what the memory
/// allows): it starts with the recipes' small-memory warning, it is not refused (owner ruling
/// 2026-12-08).
pub fn node_recipe(recipes: &MetalRecipes, memory_gb: u32) -> Result<MetalRecipe, String> {
    if let Some(recipe) = recipes.pick(memory_gb) {
        return Ok(recipe.clone());
    }
    let mut smallest = recipes
        .recipes
        .iter()
        .min_by_key(|r| r.memory_gb)
        .cloned()
        .ok_or_else(|| "the Metal recipes list no recipe".to_string())?;
    smallest.sessions = None;
    Ok(smallest)
}

/// The engine command line (program first) for a node: `env RAGON_METAL_PROJ=<proj>`, the engine,
/// then the recipe's serve arguments with the weights and drafter of `state_dir`, listening where
/// the supervisor probes, under [`SERVED_MODEL`]. `mode` is one of [`MODES`]: `older` and `slower` cap the
/// recipe's context at [`OLDER_MAX_CONTEXT`]; `slower` also sets its session count to one.
pub fn engine_command(
    state_dir: &Path,
    host: &str,
    port: u16,
    memory_gb: u32,
    proj: &str,
    mode: &str,
    recipes: &MetalRecipes,
    exists: impl Fn(&Path) -> bool,
) -> Result<Vec<String>, String> {
    if !["q4", "fp8"].contains(&proj) {
        return Err(format!("{PROJ_ENV}={proj}: the engine takes q4 or fp8"));
    }
    if !MODES.contains(&mode) {
        return Err(format!("{MODE_ENV}={mode}: the node takes {}", MODES.join(" or ")));
    }
    let program = engine_binary(state_dir, &exists)?;
    let model = state_dir.join(MODEL_DIR);
    let drafter = state_dir.join(DRAFTER_DIR);
    for (what, dir) in [("weights", &model), ("drafter", &drafter)] {
        if !exists(dir) {
            return Err(format!("no {what}: {} does not exist", dir.display()));
        }
    }
    let mut recipe = node_recipe(recipes, memory_gb)?;
    if mode != "standard" {
        recipe.max_context = recipe.max_context.min(OLDER_MAX_CONTEXT);
    }
    if mode == "slower" {
        recipe.sessions = Some(1);
    }
    if let Some(warning) = recipes.small_memory_warning(memory_gb) {
        eprintln!("ragon server: {warning}");
    }
    let head = drafter.join(&recipe.sparse_head_dir);
    if !exists(&head) {
        return Err(format!("no sparse head: {} does not exist", head.display()));
    }
    let (model, drafter) = (model.display().to_string(), drafter.display().to_string());
    let mut argv = vec![ENV_PROGRAM.to_string(), format!("{PROJ_ENV}={proj}"), program.display().to_string()];
    argv.extend(recipe.serve_args(&model, &drafter, &drafter, host, port));
    argv.extend(["--served-model-name".to_string(), SERVED_MODEL.to_string()]);
    Ok(argv)
}

/// `ragon server <args>` with the node's engine after `--` when the command needs one and none is
/// given; any other command, or one that names its engine, comes back unchanged. `installed` says
/// whether the service `name` is installed: `start` then runs it as installed and needs no engine.
/// `proj` is `RAGON_METAL_PROJ` from the caller's environment ([`DEFAULT_PROJ`] when unset), `mode`
/// is `RAGON_MAC_MODE` (the first of [`MODES`] when unset).
pub fn with_engine(
    args: &[String],
    memory_gb: impl FnOnce() -> Option<u32>,
    proj: Option<&str>,
    mode: Option<&str>,
    installed: impl FnOnce(&str) -> bool,
    exists: impl Fn(&Path) -> bool,
) -> Result<Vec<String>, String> {
    let Some(command) = args.first() else { return Ok(args.to_vec()) };
    if !NEEDS_ENGINE.contains(&command.as_str()) || args.iter().any(|a| a == "--") {
        return Ok(args.to_vec());
    }
    // The supervisor's own reading of the options (state directory, host, port), from a command
    // that needs no engine.
    let mut probe = args.to_vec();
    probe[0] = "status".to_string();
    let opts = match ragon_supervisor::cli::parse(&probe) {
        Ok(opts) => opts,
        // A bad option: the supervisor says so with its usage.
        Err(_) => return Ok(args.to_vec()),
    };
    if command == "start" && installed(&opts.name) {
        return Ok(args.to_vec());
    }
    let memory_gb = memory_gb().ok_or("could not read the machine's memory (sysctl hw.memsize)")?;
    let (proj, mode) = (proj.unwrap_or(DEFAULT_PROJ), mode.unwrap_or(MODES[0]));
    let engine = engine_command(
        &opts.state_dir,
        listen_host(&opts.host),
        opts.port,
        memory_gb,
        proj,
        mode,
        &MetalRecipes::bundled(),
        exists,
    )?;
    let mut out = args.to_vec();
    out.push("--".to_string());
    out.extend(engine);
    Ok(out)
}

/// The variable that keeps the engine off the Neural Engine (`0`).
pub const ANE_ENV: &str = "RAGON_METAL_ANE";

/// Writes the caller's `RAGON_METAL_ANE` into the engine command that [`with_engine`] added to
/// `typed`.
///
/// # Errors
/// A value the engine does not take.
pub fn with_ane(typed: &[String], args: Vec<String>, ane: Option<&str>) -> Result<Vec<String>, String> {
    let mut args = args;
    // An engine that was typed keeps its own command, and an empty value is no setting.
    let Some(ane) = ane.filter(|value| !value.is_empty() && args != typed) else { return Ok(args) };
    if !["0", "1"].contains(&ane) {
        return Err(format!("{ANE_ENV}={ane}: the engine takes 0 or 1"));
    }
    // After `--`, `env` and the projection setting: before the engine it sets them for.
    if let Some(at) = args.iter().position(|a| a == "--") {
        args.insert(at + 3, format!("{ANE_ENV}={ane}"));
    }
    Ok(args)
}

/// The supervisor's options for `args`, which [`with_engine`] made of `typed`: a command it names
/// repeats `typed`, so that an engine found here is looked for again where that command runs (under
/// `sudo`, for the service's folder), and sets `proj`, `mode` and `ane` again when the engine was added.
///
/// # Errors
/// What the supervisor says of an option it does not take.
pub fn options(
    typed: &[String],
    args: &[String],
    proj: Option<&str>,
    mode: Option<&str>,
    ane: Option<&str>,
) -> Result<ragon_supervisor::cli::Options, String> {
    let set = [(MODE_ENV, mode), (PROJ_ENV, proj), (ANE_ENV, ane.filter(|value| !value.is_empty()))];
    let env: Vec<String> = set
        .iter()
        .filter(|_| args != typed)
        .filter_map(|(name, value)| value.map(|value| format!("{name}={value}")))
        .collect();
    ragon_supervisor::cli::parse_typed(args, typed, &env)
}

/// The label a client shows for a node on older Apple silicon, from the engine's own `/model_info`
/// (never from the chip's name): `gpu_path` `fallback` is the slower path of older Apple silicon.
/// It states the context cap the engine reports (`max_model_len`, else `context_length`) and, when the engine serves one
/// session, the one-conversation clause. A server that does not say gets no label.
pub fn slower_mode_line(info: &serde_json::Value) -> Option<String> {
    if info.get("gpu_path").and_then(serde_json::Value::as_str) != Some("fallback") {
        return None;
    }
    let one = info.get("sessions").and_then(serde_json::Value::as_u64) == Some(1);
    let window = ["max_model_len", "context_length"].iter().find_map(|key| info.get(*key)?.as_u64());
    let cap = match window {
        Some(n) => format!("conversations are limited to {}K tokens of context and ", n / 1024),
        None => String::new(),
    };
    Some(format!(
        "Older-Mac mode: the node's Mac is older Apple silicon, so {cap}answers come more slowly than on an M5{}",
        if one { ", and it serves one conversation at a time (a second one waits for the first)." } else { "." }
    ))
}

/// The file in `$CODEX_HOME` where the launcher leaves the label for `ragon web` and the desktop
/// app, which show it beside the node's name (the same sentence; no second decision).
pub const SLOWER_MODE_FILE: &str = "slower_mode.txt";

/// Leave the label for the UI, or remove it when this node is not in the slower mode.
pub fn record_slower_mode(codex_home: &Path, line: Option<&str>) {
    let path = codex_home.join(SLOWER_MODE_FILE);
    match line {
        Some(line) => {
            let _ = std::fs::create_dir_all(codex_home);
            let _ = std::fs::write(&path, line);
        }
        None => {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// [`slower_mode_line`] for the server at `host`, asked once at the start.
pub async fn served_slower_mode_line(client: &reqwest::Client, host: &str) -> Option<String> {
    let response = client.get(format!("{}/model_info", host.trim_end_matches('/'))).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    slower_mode_line(&response.json::<serde_json::Value>().await.ok()?)
}

/// The machine's memory in GB (GiB, as the recipes count it), from `sysctl -n hw.memsize`.
pub fn memory_gb() -> Option<u32> {
    let out = std::process::Command::new("/usr/sbin/sysctl").args(["-n", "hw.memsize"]).output().ok()?;
    parse_memsize(&String::from_utf8_lossy(&out.stdout))
}

/// `hw.memsize` bytes -> GiB.
pub fn parse_memsize(text: &str) -> Option<u32> {
    let bytes: u64 = text.trim().parse().ok()?;
    u32::try_from(bytes >> 30).ok()
}

// Unix paths throughout (the node is a Mac); Windows would join them with `\`.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn s(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    fn present(paths: &[&str]) -> impl Fn(&Path) -> bool {
        let set: HashSet<PathBuf> = paths.iter().map(PathBuf::from).collect();
        move |p: &Path| set.contains(p)
    }

    const NODE: [&str; 4] =
        ["/n/engine/bin/ragon-serve", "/n/model", "/n/drafter", "/n/drafter/sparse-head"];

    fn value<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
        argv.iter().position(|a| a == flag).map(|i| argv[i + 1].as_str())
    }

    #[test]
    fn mac_pictures_reach_the_installed_command_and_follow_the_next_start() {
        use ragon_supervisor::{core::Engine, mac_pictures, process::ChildEngine};
        use std::{fs, io::Read, os::unix::fs::PermissionsExt};

        let home = tempfile::tempdir().unwrap();
        let state = home.path().join("node");
        let binary = state.join(STATE_ENGINE_DIR).join(ENGINE_BIN);
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        fs::create_dir_all(state.join(MODEL_DIR)).unwrap();
        fs::create_dir_all(state.join(DRAFTER_DIR).join("sparse-head")).unwrap();
        let stand_in = |help: &str| {
            fs::write(&binary, format!(
                "#!/bin/sh\nif [ \"$1\" = --help ]; then echo '{help}' >&2; exit 0; fi\nprintf '%s\\n' \"$@\"\n"
            )).unwrap();
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        };
        stand_in("[--vision on|off]");
        let child = |gb| {
            let args = s(&["install", "--state-dir", state.to_str().unwrap()]);
            let added = with_engine(&args, || Some(gb), None, None, |_| false, Path::exists).unwrap();
            let opts = ragon_supervisor::cli::parse(&added).unwrap();
            // The plist stores this command. Parsing the saved line simulates a later launchd start.
            let run = ragon_supervisor::cli::run_args(&opts, false);
            let engine = ragon_supervisor::cli::parse(&run[1..]).unwrap().engine;
            let mut child = ChildEngine::new(PathBuf::from(&engine[0]), engine[1..].to_vec(), None).unwrap();
            child.capture = true;
            child.mac_pictures = Some((home.path().to_path_buf(), Some(gb)));
            child
        };
        let start = |child: &mut ChildEngine| {
            child.start().unwrap();
            let (mut output, _) = child.take_output().unwrap();
            let mut args = String::new();
            output.read_to_string(&mut args).unwrap();
            while child.try_wait().unwrap().is_none() {
                std::thread::yield_now();
            }
            args
        };

        // Default at each tier, including the fallback used on a 32 GB Mac.
        assert!(MetalRecipes::bundled().recipes.iter().all(|recipe| !recipe.vision));
        for gb in [32, 36, 48, 64, 128, 256] {
            assert!(!start(&mut child(gb)).contains("--vision"));
        }

        let mut installed = child(64);
        mac_pictures::cli(home.path(), Some(64), &s(&["on"])).unwrap();
        assert!(start(&mut installed).ends_with("--vision\non\n"));
        assert_eq!(
            mac_pictures::cli(home.path(), Some(32), &s(&["on"])).unwrap_err(),
            mac_pictures::UNAVAILABLE,
        );
        assert!(!start(&mut child(32)).contains("--vision"));
        mac_pictures::cli(home.path(), Some(64), &s(&["off"])).unwrap();
        assert!(!start(&mut installed).contains("--vision"));

        // An older binary can occupy the same installed command after an update or rollback.
        mac_pictures::cli(home.path(), Some(64), &s(&["on"])).unwrap();
        stand_in("usage: ragon-serve --model DIR");
        assert!(!start(&mut installed).contains("--vision"));
    }

    #[test]
    fn the_node_serves_its_memory_recipe_and_leaves_the_session_count_to_the_engine() {
        let argv = engine_command(Path::new("/n"), "127.0.0.1", 8000, 128, "q4", "standard", &MetalRecipes::bundled(), present(&NODE))
            .unwrap();
        assert_eq!(&argv[..3], ["/usr/bin/env", "RAGON_METAL_PROJ=q4", "/n/engine/bin/ragon-serve"]);
        assert_eq!(value(&argv, "--served-model-name"), Some("RadixArk/Qwen3.8-27B-NVFP4"));
        assert_eq!(value(&argv, "--model"), Some("/n/model"));
        assert_eq!(value(&argv, "--draft"), Some("/n/drafter"));
        assert_eq!(value(&argv, "--sparse-head-dir"), Some("/n/drafter/sparse-head"));
        assert_eq!(value(&argv, "--sessions"), None);
        assert_eq!(value(&argv, "--host"), Some("127.0.0.1"));
        assert_eq!(value(&argv, "--port"), Some("8000"));
        // The 128 GB recipe's context and chunk; a 64 GB Mac gets its own.
        assert_eq!(value(&argv, "--max-context"), Some("262144"));
        let small = engine_command(Path::new("/n"), "h", 1, 64, "fp8", "standard", &MetalRecipes::bundled(), present(&NODE)).unwrap();
        assert_eq!(value(&small, "--max-context"), Some("131072"));
        assert_eq!(value(&small, "--sessions"), None);
        assert_eq!(small[1], "RAGON_METAL_PROJ=fp8");
    }

    #[test]
    fn the_installed_engine_when_the_node_has_none_of_its_own() {
        let mut paths = NODE[1..].to_vec();
        paths.push("/usr/local/lib/ragon/engine/bin/ragon-serve");
        let argv = engine_command(Path::new("/n"), "h", 1, 128, "q4", "standard", &MetalRecipes::bundled(), present(&paths)).unwrap();
        assert_eq!(argv[2], "/usr/local/lib/ragon/engine/bin/ragon-serve");
    }

    #[test]
    fn a_mac_below_the_smallest_recipe_starts_with_it() {
        let recipes = MetalRecipes::bundled();
        // The 36 GB recipe names two sessions; a smaller Mac leaves the count to the engine.
        assert_eq!(node_recipe(&recipes, 36).unwrap().sessions, Some(2));
        for gb in [16, 32] {
            let argv = engine_command(Path::new("/n"), "h", 1, gb, "q4", "standard", &recipes, present(&NODE)).unwrap();
            assert_eq!(value(&argv, "--max-context"), Some("32768"), "{gb} GB");
            assert_eq!(value(&argv, "--sessions"), None, "{gb} GB: the engine fits the count");
        }
    }

    #[test]
    fn what_is_missing_is_named() {
        let recipes = MetalRecipes::bundled();
        let err = |paths: &[&str], gb| engine_command(Path::new("/n"), "h", 1, gb, "q4", "standard", &recipes, present(paths)).unwrap_err();
        assert!(err(&NODE[1..], 128).contains("no Metal engine"));
        assert!(err(&[NODE[0], NODE[2], NODE[3]], 128).contains("no weights: /n/model"));
        assert!(err(&[NODE[0], NODE[1], NODE[3]], 128).contains("no drafter: /n/drafter"));
        assert!(err(&NODE[..3], 128).contains("no sparse head"));
        let bad = engine_command(Path::new("/n"), "h", 1, 128, "q8", "standard", &recipes, present(&NODE)).unwrap_err();
        assert!(bad.contains("RAGON_METAL_PROJ=q8"), "{bad}");
    }

    #[test]
    fn run_install_and_start_get_the_engine_after_the_options() {
        for command in ["run", "install", "start"] {
            let args = s(&[command, "--state-dir", "/n", "--port", "18080"]);
            let out = with_engine(&args, || Some(128), None, None, |_| false, present(&NODE)).unwrap();
            assert_eq!(&out[..5], &args[..]);
            assert_eq!(out[5], "--");
            assert_eq!(out[6], "/usr/bin/env");
            assert_eq!(out[8], "/n/engine/bin/ragon-serve");
            assert_eq!(value(&out, "--port"), Some("18080"));
            // The supervisor reads the whole line back.
            let opts = ragon_supervisor::cli::parse(&out).unwrap();
            assert_eq!(opts.engine[..3], ["/usr/bin/env", "RAGON_METAL_PROJ=q4", "/n/engine/bin/ragon-serve"]);
            assert_eq!(value(&opts.engine, "--max-context"), Some("262144"));
        }
    }

    #[test]
    fn the_engine_listens_on_the_lan_while_the_supervisor_probes_loopback() {
        // The supervisor's default host (127.0.0.1) and an explicit loopback one.
        for given in [&[][..], &["--host", "127.0.0.1"][..], &["--host", "localhost"][..]] {
            let mut args = s(&["install", "--state-dir", "/n"]);
            args.extend(s(given));
            let out = with_engine(&args, || Some(128), None, None, |_| false, present(&NODE)).unwrap();
            let opts = ragon_supervisor::cli::parse(&out).unwrap();
            assert_eq!(opts.host, if given.is_empty() { "127.0.0.1" } else { given[1] }, "{given:?}");
            assert_eq!(value(&opts.engine, "--host"), Some("0.0.0.0"), "{given:?}");
        }
        // A named address is where the engine listens.
        let args = s(&["run", "--state-dir", "/n", "--host", "node.example"]);
        let out = with_engine(&args, || Some(128), None, None, |_| false, present(&NODE)).unwrap();
        assert_eq!(value(&ragon_supervisor::cli::parse(&out).unwrap().engine, "--host"), Some("node.example"));
    }

    #[test]
    fn the_neural_engine_setting_is_written_into_the_engine_command() {
        let typed = s(&["install", "--state-dir", "/n"]);
        let added = with_engine(&typed, || Some(128), None, None, |_| false, present(&NODE)).unwrap();
        let out = with_ane(&typed, added, Some("0")).unwrap();
        let engine = ragon_supervisor::cli::parse(&out).unwrap().engine;
        assert_eq!(&engine[..4], ["/usr/bin/env", "RAGON_METAL_PROJ=q4", "RAGON_METAL_ANE=0", "/n/engine/bin/ragon-serve"]);
        // Unset, the command is as it was; an engine that was typed is not touched.
        let added = with_engine(&typed, || Some(128), None, None, |_| false, present(&NODE)).unwrap();
        assert_eq!(with_ane(&typed, added.clone(), None).unwrap(), added);
        let own = s(&["install", "--", "/x/serve"]);
        assert_eq!(with_ane(&own, own.clone(), Some("0")).unwrap(), own);
        assert!(with_ane(&typed, added, Some("off")).unwrap_err().contains("RAGON_METAL_ANE=off"));
    }

    #[test]
    fn an_ipv6_probe_gets_an_ipv6_listener() {
        let args = s(&["run", "--state-dir", "/n", "--host", "::1"]);
        let out = with_engine(&args, || Some(128), None, None, |_| false, present(&NODE)).unwrap();
        let opts = ragon_supervisor::cli::parse(&out).unwrap();
        assert_eq!(opts.host, "::1");
        assert_eq!(value(&opts.engine, "--host"), Some("::"));
    }

    /// #1946: what is to be typed under sudo has none of the login's engine in it.
    #[test]
    fn a_command_it_names_repeats_what_was_typed_and_not_the_engine_added_here() {
        let typed = s(&["install", "--state-dir", "/n"]);
        let added = with_engine(&typed, || Some(128), Some("q4"), Some("slower"), |_| false, present(&NODE)).unwrap();
        let opts = options(&typed, &added, None, Some("slower"), Some("0")).unwrap();
        assert!(!opts.engine.is_empty(), "what is run has the engine");
        // The mode the engine was made from is set again: `sudo` drops the environment.
        let again = ragon_supervisor::cli::server_command(&opts, "install");
        assert_eq!(again, "RAGON_MAC_MODE=slower RAGON_METAL_ANE=0 ragon server install --state-dir /n");
        // An engine that was typed stays, and what it was not made from is not repeated.
        let typed = s(&["install", "--", "/x/serve"]);
        let opts = options(&typed, &typed, Some("fp8"), Some("older"), Some("0")).unwrap();
        assert_eq!(ragon_supervisor::cli::server_command(&opts, "install"), "ragon server install -- /x/serve");
        assert!(opts.typed_env.is_empty());
    }

    #[test]
    fn a_given_engine_and_other_commands_are_left_alone() {
        let given = s(&["run", "--state-dir", "/n", "--", "/x/standin", "--port", "1"]);
        assert_eq!(with_engine(&given, || None, None, None, |_| false, present(&[])).unwrap(), given);
        for command in ["stop", "status", "uninstall"] {
            let args = s(&[command, "--state-dir", "/n"]);
            assert_eq!(with_engine(&args, || None, None, None, |_| false, present(&[])).unwrap(), args);
        }
        assert_eq!(with_engine(&[], || None, None, None, |_| false, present(&[])).unwrap(), Vec::<String>::new());
        // A bad option is the supervisor's to report, with its usage.
        let bad = s(&["run", "--bogus"]);
        assert_eq!(with_engine(&bad, || None, None, None, |_| false, present(&[])).unwrap(), bad);
    }

    #[test]
    fn start_of_an_installed_service_needs_no_engine() {
        let args = s(&["start", "--state-dir", "/n"]);
        assert_eq!(with_engine(&args, || None, None, None, |name| name == "ragon-node", present(&[])).unwrap(), args);
        // Not installed and nothing to run: the reason, not a restart loop.
        let err = with_engine(&args, || Some(128), None, None, |_| false, present(&[])).unwrap_err();
        assert!(err.contains("no Metal engine"), "{err}");
        let err = with_engine(&s(&["run", "--state-dir", "/n"]), || None, None, None, |_| false, present(&NODE)).unwrap_err();
        assert!(err.contains("hw.memsize"), "{err}");
    }

    #[test]
    fn the_slower_mode_serves_one_conversation_and_standard_leaves_the_recipe() {
        let recipes = MetalRecipes::bundled();
        for gb in [32, 64, 128, 192] {
            let one = engine_command(Path::new("/n"), "h", 1, gb, "q4", "slower", &recipes, present(&NODE)).unwrap();
            assert_eq!(one.iter().filter(|a| *a == "--sessions").count(), 1, "{gb} GB");
            assert_eq!(value(&one, "--sessions"), Some("1"), "{gb} GB");
            let standard = engine_command(Path::new("/n"), "h", 1, gb, "q4", "standard", &recipes, present(&NODE)).unwrap();
            let recipe = node_recipe(&recipes, gb).unwrap().sessions.map(|n| n.to_string());
            assert_eq!(value(&standard, "--sessions"), recipe.as_deref(), "{gb} GB");
            // Only the session count and the context cap differ.
            let rest = |argv: &[String]| -> Vec<String> {
                let at = |flag: &str| argv.iter().position(|a| a == flag);
                let (sessions, context) = (at("--sessions"), at("--max-context"));
                let skip = |i: usize| [sessions, context].iter().flatten().any(|s| i == *s || i == *s + 1);
                argv.iter().enumerate().filter(|(i, _)| !skip(*i)).map(|(_, a)| a.clone()).collect()
            };
            assert_eq!(rest(&one), rest(&standard), "{gb} GB");
        }
        // The second candidate: the slower mode with the projections as shipped.
        let fp8 = engine_command(Path::new("/n"), "h", 1, 64, "fp8", "slower", &recipes, present(&NODE)).unwrap();
        assert_eq!((fp8[1].as_str(), value(&fp8, "--sessions")), ("RAGON_METAL_PROJ=fp8", Some("1")));
        let bad = engine_command(Path::new("/n"), "h", 1, 64, "q4", "slow", &recipes, present(&NODE)).unwrap_err();
        assert!(bad.contains("RAGON_MAC_MODE=slow") && bad.contains("standard or older or slower"), "{bad}");
        // From the environment through `ragon server install`; unset is standard.
        let args = s(&["install", "--state-dir", "/n"]);
        let out = with_engine(&args, || Some(64), None, Some("slower"), |_| false, present(&NODE)).unwrap();
        assert_eq!(value(&ragon_supervisor::cli::parse(&out).unwrap().engine, "--sessions"), Some("1"));
        let out = with_engine(&args, || Some(64), None, None, |_| false, present(&NODE)).unwrap();
        assert_eq!(value(&out, "--sessions"), None);
    }

    #[test]
    fn the_older_class_is_capped_at_64k_and_the_m5_class_keeps_its_context() {
        let recipes = MetalRecipes::bundled();
        for gb in [48, 64, 128, 192] {
            let cap = |mode: &str| {
                let argv = engine_command(Path::new("/n"), "h", 1, gb, "q4", mode, &recipes, present(&NODE)).unwrap();
                value(&argv, "--max-context").map(str::to_string)
            };
            let recipe = node_recipe(&recipes, gb).unwrap().max_context;
            assert_eq!(cap("standard"), Some(recipe.to_string()), "{gb} GB");
            assert_eq!(cap("older"), Some(OLDER_MAX_CONTEXT.min(recipe).to_string()), "{gb} GB");
            assert_eq!(cap("slower"), cap("older"), "{gb} GB");
        }
        // `older` leaves the session count to the engine.
        let argv = engine_command(Path::new("/n"), "h", 1, 64, "q4", "older", &recipes, present(&NODE)).unwrap();
        assert_eq!(value(&argv, "--sessions"), None);
    }

    #[test]
    fn the_slower_mode_label_is_left_for_the_ui_and_removed_when_it_no_longer_applies() {
        use serde_json::json;
        let dir = std::env::temp_dir().join(format!("slower-mode-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let line = slower_mode_line(&json!({"gpu_path": "fallback", "sessions": 1}));
        record_slower_mode(&dir, line.as_deref());
        assert_eq!(std::fs::read_to_string(dir.join(SLOWER_MODE_FILE)).ok(), line);
        record_slower_mode(&dir, None);
        assert!(!dir.join(SLOWER_MODE_FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_slower_mode_label_comes_from_what_the_engine_runs() {
        use serde_json::json;
        let one = slower_mode_line(&json!({"gpu_path": "fallback", "sessions": 1, "max_model_len": 65536, "context_length": 65536})).unwrap();
        assert!(one.contains("limited to 64K tokens of context"), "{one}");
        assert!(one.starts_with("Older-Mac mode: ") && one.contains("one conversation at a time"), "{one}");
        assert_eq!(
            one,
            "Older-Mac mode: the node's Mac is older Apple silicon, so conversations are limited to 64K tokens of context and answers come more slowly than on an M5, and it serves one conversation at a time (a second one waits for the first)."
        );
        let two = slower_mode_line(&json!({"gpu_path": "fallback", "sessions": 2})).unwrap();
        assert!(two.starts_with("Older-Mac mode: ") && !two.contains("one conversation"), "{two}");
        // The engine's own /model_info keys (max_model_len, context_length); a bare context_length is enough.
        let real = slower_mode_line(&json!({"gpu_path": "fallback", "sessions": 2, "max_model_len": 65536, "context_length": 65536, "max_context": 1})).unwrap();
        assert!(real.contains("limited to 64K tokens of context and answers"), "{real}");
        let only = slower_mode_line(&json!({"gpu_path": "fallback", "context_length": 65536})).unwrap();
        assert!(only.contains("limited to 64K"), "{only}");
        let bare = slower_mode_line(&json!({"gpu_path": "fallback"})).unwrap();
        assert!(!bare.contains("limited to"), "{bare}");
        // The fast path, or a server that does not say (an engine before the field, SGLang): no label.
        assert_eq!(slower_mode_line(&json!({"gpu_path": "fast", "sessions": 1})), None);
        assert_eq!(slower_mode_line(&json!({"sessions": 1})), None);
    }

    #[test]
    fn memsize_is_counted_in_gib() {
        assert_eq!(parse_memsize("137438953472\n"), Some(128));
        assert_eq!(parse_memsize("68719476736"), Some(64));
        assert_eq!(parse_memsize("nope"), None);
    }
}
