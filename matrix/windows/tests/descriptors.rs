use std::{collections::BTreeSet, fs, path::Path};

use ragon_supervisor::sidecar::{Bind, Descriptor, Health};

#[test]
fn the_real_loader_accepts_every_installed_descriptor() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ragon-rs/supervisor/sidecars");
    let mut ids = BTreeSet::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|v| v.to_str()) != Some("json")
            || path.file_name().unwrap() == "policy.json"
        {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        let name = path.to_str().unwrap();
        let descriptor = Descriptor::parse(&text, name).unwrap_or_else(|e| panic!("{e}"));
        if matches!(
            descriptor.id.as_str(),
            "bridge-matrix" | "matrix-homeserver"
        ) {
            assert!(
                descriptor
                    .ports
                    .iter()
                    .all(|p| p.bind == Bind::Loopback && p.advertise.is_none())
            );
            let health_port = if descriptor.id == "matrix-homeserver" {
                "client"
            } else {
                "health"
            };
            assert!(
                matches!(descriptor.health, Health::Http { ref port, ref path } if port == health_port && path == "/healthz")
            );
            assert!(
                !text.contains("\"depends_on\""),
                "{name} relies on an unsupported dependency"
            );
        }
        assert!(ids.insert(descriptor.id), "duplicate descriptor in {name}");
    }
    for id in ["bridge-matrix", "matrix-homeserver"] {
        assert!(ids.contains(id), "missing {id}");
    }
}

#[test]
fn supervisor_overrides_reach_the_process_and_health_probe() {
    use ragon_supervisor::sidecar::{Folders, Policy, Settings, Tier};
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ragon-rs/supervisor");
    let fixtures = root.join("tests/sidecars/standin.json");
    Descriptor::parse(&fs::read_to_string(fixtures).unwrap(), "standin").unwrap();
    let dir = root.join("sidecars");
    let policy = Policy::parse(
        &fs::read_to_string(dir.join("policy.json")).unwrap(),
        "policy",
    )
    .unwrap();
    let folders = Folders {
        install: root.join("bin"),
        data_root: root.join("data"),
        state: root.join("node"),
    };
    let settings = Settings::parse(r#"{"matrix-homeserver":{"ports":{"client":28448}},"bridge-matrix":{"ports":{"health":26168}}}"#, "settings").unwrap();
    for (id, health) in [("matrix-homeserver", 28448), ("bridge-matrix", 26168)] {
        let d = Descriptor::parse(
            &fs::read_to_string(dir.join(format!("{id}.json"))).unwrap(),
            id,
        )
        .unwrap();
        let plan = d.plan(&policy, &settings, Tier::Large, &folders).unwrap();
        assert_eq!(plan.health_port(), Some(health));
        assert_eq!(plan.args[4], health.to_string());
        assert_eq!(Path::new(&plan.args[5]), folders.data_root.join(id));
        assert_eq!(Path::new(&plan.args[6]), folders.state);
        if id == "matrix-homeserver" {
            assert!(plan.env.contains(&("TUWUNEL_PORT".into(), "28448".into())));
        }
    }
}
