//! Exercise the shipping voice descriptor and node policy without allocating a node's memory.
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

use ragon_supervisor::core::{Engine, Probe};
use ragon_supervisor::fleet::{
    Answer, Fleet, Hold, MEMORY_SAMPLE, OVER_SHARE_SAMPLES, SHED_BELOW_BYTES, SHED_HOLD,
    SHED_SETTLE,
};
use ragon_supervisor::sidecar::{
    Bind, Descriptor, Folders, Health, Network, Plan, Policy, Settings, StartMode, Tier,
};

const VOICE: &str = include_str!("../../../ragon-rs/supervisor/sidecars/voice.json");
const RULES: &str = include_str!("../../../ragon-rs/supervisor/sidecars/policy.json");
const MIB: u64 = 1 << 20;

fn plan(descriptor: Descriptor, tier: Tier) -> Plan {
    let folders = Folders {
        install: "bin".into(),
        data_root: "data".into(),
        state: "state".into(),
    };
    let policy = Policy::parse(RULES, "policy.json").unwrap();
    descriptor
        .plan(&policy, &Settings::default(), tier, &folders)
        .unwrap()
}

fn voice(tier: Tier) -> Plan {
    plan(Descriptor::parse(VOICE, "voice.json").unwrap(), tier)
}

struct Child {
    starts: Arc<AtomicU32>,
    running: bool,
}
impl Engine for Child {
    fn start(&mut self) -> io::Result<u32> {
        assert!(!self.running, "a sidecar must stop before it restarts");
        self.running = true;
        Ok(self.starts.fetch_add(1, Ordering::SeqCst) + 1)
    }
    fn try_wait(&mut self) -> io::Result<Option<i32>> {
        Ok((!self.running).then_some(0))
    }
    fn kill(&mut self) -> io::Result<()> {
        self.running = false;
        Ok(())
    }
}

struct Healthy;
impl Probe for Healthy {
    fn healthy(&mut self) -> bool {
        true
    }
}

fn fleet(plans: Vec<Plan>, starts: Arc<AtomicU32>) -> Fleet {
    Fleet::new(
        plans,
        |_| {
            (
                Box::new(Child {
                    starts: starts.clone(),
                    running: false,
                }),
                Box::new(Healthy),
            )
        },
        Arc::new(|_, _| None),
    )
}

#[test]
fn voice_resolves_the_private_endpoint_model_and_both_tier_rules() {
    for (gib, mode) in [(64, StartMode::OnDemand), (128, StartMode::Always)] {
        let p = voice(Tier::of(gib << 30));
        assert_eq!(p.program, PathBuf::from("bin/voice/ragon-voice.exe"));
        let model = PathBuf::from("data").join("models").join("ggml-small.bin");
        assert!(
            p.args
                .windows(2)
                .any(|a| a[0] == "--model" && PathBuf::from(&a[1]) == model)
        );
        assert!(p.args.windows(2).any(|a| a == ["--port", "8100"]));
        assert_eq!(p.network, Network::Local);
        assert_eq!(p.ports.len(), 1);
        let port = p.port("http").unwrap();
        assert_eq!(
            (port.bind, port.port, &port.advertise),
            (Bind::Loopback, 8100, &None)
        );
        assert_eq!(
            p.health,
            Health::Http {
                port: "http".into(),
                path: "/health".into()
            }
        );
        assert_eq!(p.start, mode);
        assert_eq!(p.share_bytes, 1536 * MIB);
        assert_eq!(p.shed_rank, 2);
        assert_eq!(p.vram_reserve_mb, Some(1280));
    }
}

#[test]
fn small_tier_starts_voice_on_request_and_restarts_it_after_three_over_share_samples() {
    let p = voice(Tier::Small);
    let used = Arc::new(AtomicU64::new(p.share_bytes));
    let sampled = used.clone();
    let starts = Arc::new(AtomicU32::new(0));
    let mut f = fleet(vec![p], starts.clone()).with_memory(
        Arc::new(move |_| Some(sampled.load(Ordering::SeqCst))),
        Box::new(|| None),
    );
    let mut now = Instant::now();
    f.tick(now);
    assert_eq!(f.member("voice").unwrap().hold(), &Hold::Demand);
    assert_eq!(starts.load(Ordering::SeqCst), 0);
    assert_eq!(f.request_start("voice"), Answer::Done);
    for _ in 0..=OVER_SHARE_SAMPLES {
        now += MEMORY_SAMPLE;
        f.tick(now);
    }
    assert!(f.member("voice").unwrap().running());
    assert_eq!(
        starts.load(Ordering::SeqCst),
        1,
        "the assigned share is inclusive"
    );
    used.fetch_add(1, Ordering::SeqCst);
    for _ in 0..OVER_SHARE_SAMPLES {
        now += MEMORY_SAMPLE;
        f.tick(now);
        assert_eq!(starts.load(Ordering::SeqCst), 1);
    }
    f.tick(now + MEMORY_SAMPLE);
    assert_eq!(starts.load(Ordering::SeqCst), 2);
}

#[test]
fn pressure_sheds_images_then_voice_before_forge_or_search() {
    // Peer programs are stand-ins. Their ranks come from the shipping policy.
    let mut plans = vec![voice(Tier::Large)];
    for id in ["image-search", "forge", "search"] {
        let descriptor = Descriptor::process(id, &["standin".into()]).unwrap();
        plans.push(plan(descriptor, Tier::Large));
    }
    let mut f = fleet(plans, Arc::default());
    let now = Instant::now();
    f.tick(now);
    let short = SHED_BELOW_BYTES - 1;
    f.shed_step(now, short);
    f.shed_step(now + SHED_HOLD, short);
    assert!(matches!(
        f.member("image-search").unwrap().hold(),
        Hold::Shed(_)
    ));
    assert!(f.member("voice").unwrap().running());
    f.shed_step(now + SHED_HOLD + SHED_SETTLE, short);
    assert!(matches!(f.member("voice").unwrap().hold(), Hold::Shed(_)));
    assert!(f.member("forge").unwrap().running());
    assert!(f.member("search").unwrap().running());
}
