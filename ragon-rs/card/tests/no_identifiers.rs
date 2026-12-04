//! Identifier-isolation and shared tier/memory-rounding tests (specs/DREAMFERENCE_FIT_CARD.md
//! §3, §7.4, §8, §9): plants host name, user name, node id, serial number, hardware UUID, MAC,
//! IP address, network name, path, time of day, session/request id, server address, and model id,
//! and verifies that zero bytes of any planted value appear in text, JSON, or saved file names.

use ragon_card::{
    FitTable, ProtocolConfig, RunCardOptions, Tier, evaluate_facts, measure_card_with_facts,
    probe_fixture_dir, save_card,
};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;

const PLANTED_SECRETS: &[&str] = &[
    "zebra-host-77",
    "PLANTED-HOST-7QX",
    "jane",
    "planted_user_7qx",
    "node-9f8e7d6c-5b4a",
    "C02XQ9ZZ1234",
    "PLANTEDSERIAL7QX",
    "550e8400-e29b-41d4-a716-446655440000",
    "aa:bb:cc:dd:ee:ff",
    "02:7A:00:00:00:01",
    "10.77.88.99",
    "203.0.113.77",
    "CorpWiFi-SecretNet-42",
    "Volumes/zebra-host-77",
    "secret-model-zebra-v9",
    "chatcmpl-secret-req-9988",
    "sess-secret-4455",
    "14:35:59",
    "10.0.26100",
    "25C56",
];

fn start_planted_mock_server() -> (String, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let endpoint = format!("http://{addr}");
    std::thread::spawn(move || {
        for mut conn in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut reader = BufReader::new(conn.try_clone().unwrap());
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                    return;
                }
                let path = req_line.split_whitespace().nth(1).unwrap_or("");
                let mut len = 0usize;
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut buf = vec![0u8; len];
                let _ = reader.read_exact(&mut buf);
                let req_str = String::from_utf8_lossy(&buf);

                match path {
                    "/v1/models" => {
                        let body = r#"{"object":"list","data":[{"id":"/opt/jane/secret-model-zebra-v9","max_model_len":131072,"owned_by":"zebra-host-77"}]}"#;
                        let _ = write!(
                            conn,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                    }
                    "/metrics" => {
                        let m = "ragon:sessions{node=\"node-9f8e7d6c-5b4a\",host=\"zebra-host-77\"} 14.0\n";
                        let _ = write!(
                            conn,
                            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{m}",
                            m.len()
                        );
                    }
                    "/v1/chat/completions" => {
                        let want_many = req_str.contains("\"max_tokens\":256")
                            || req_str.contains("\"max_tokens\":128");
                        let n = if want_many { 8 } else { 1 };
                        let _ = write!(
                            conn,
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
                        );
                        for i in 0..n {
                            if i > 0 {
                                std::thread::sleep(std::time::Duration::from_millis(2));
                            }
                            let _ = write!(
                                conn,
                                "data: {{\"id\":\"chatcmpl-secret-req-9988\",\"session_id\":\"sess-secret-4455\",\"choices\":[{{\"delta\":{{\"content\":\"zebra-host-77 jane \"}}}}]}}\n\n"
                            );
                            let _ = conn.flush();
                        }
                        let comp = if req_str.contains("\"max_tokens\":256") {
                            256
                        } else if req_str.contains("\"max_tokens\":128") {
                            128
                        } else {
                            1
                        };
                        let _ = write!(
                            conn,
                            "data: {{\"id\":\"chatcmpl-secret-req-9988\",\"choices\":[],\"usage\":{{\"prompt_tokens\":8000,\"completion_tokens\":{comp}}}}}\n\n"
                        );
                        let _ = write!(conn, "data: [DONE]\n\n");
                    }
                    _ => {}
                }
            });
        }
    });
    (endpoint, addr)
}

fn write_macos_fixture(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("uname_s"), "Darwin\n").unwrap();
    std::fs::write(dir.join("sw_vers"), "26.2 (25C56)\n").unwrap();
    std::fs::write(dir.join("cpu_brand"), "Apple M5 Max\n").unwrap();
    std::fs::write(
        dir.join("ioreg_agx"),
        "+-o AGXAcceleratorG17X\n{\n  \"IOPlatformSerialNumber\" = \"C02XQ9ZZ1234\"\n  \"IOPlatformUUID\" = \"550e8400-e29b-41d4-a716-446655440000\"\n  \"gpu-core-count\" = 40\n  \"IOUserName\" = \"jane\"\n}\n",
    )
    .unwrap();
    std::fs::write(dir.join("memsize"), "137438953472\n").unwrap();
    std::fs::write(
        dir.join("df"),
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk3s1 976490576 544477264 432013312 54% /Users/jane/Volumes/zebra-host-77\n",
    )
    .unwrap();
    std::fs::write(dir.join("hostname"), "zebra-host-77\n").unwrap();
    std::fs::write(dir.join("whoami"), "jane\n").unwrap();
    std::fs::write(dir.join("node-id"), "node-9f8e7d6c-5b4a\n").unwrap();
    std::fs::write(dir.join("serial"), "C02XQ9ZZ1234\n").unwrap();
    std::fs::write(
        dir.join("ifconfig"),
        "en0: ssid CorpWiFi-SecretNet-42 ether aa:bb:cc:dd:ee:ff inet 10.77.88.99\n",
    )
    .unwrap();
}

fn write_linux_amd_carveout_fixture(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("uname_s"), "Linux\n").unwrap();
    std::fs::write(
        dir.join("os_release"),
        "NAME=\"Ubuntu\"\nVERSION_ID=\"24.04\"\nPRETTY_NAME=\"Ubuntu on zebra-host-77 (CorpWiFi-SecretNet-42)\"\nHOME_URL=\"https://10.77.88.99\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("cpuinfo"),
        "processor\t: 0\nmodel name\t: AMD RYZEN AI MAX+ 395 w/ Radeon 8060S\nSerial\t\t: C02XQ9ZZ1234\n",
    )
    .unwrap();
    std::fs::write(dir.join("meminfo"), "MemTotal:       32800000 kB\n").unwrap();
    std::fs::write(dir.join("vram"), "103079215104\n").unwrap();
    std::fs::write(
        dir.join("df"),
        "Filesystem 1024-blocks Used Available Capacity Mounted on\nnas 976490576 1 419430400 50% /home/jane/Volumes/zebra-host-77\n",
    )
    .unwrap();
    std::fs::write(dir.join("hostname"), "zebra-host-77\n").unwrap();
    std::fs::write(dir.join("whoami"), "jane\n").unwrap();
}

fn write_windows_fixture(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("os.json"),
        r#"{"Caption":"Microsoft Windows 11 Pro","Version":"10.0.26100"}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("cpu.json"),
        r#"{"Name":"AMD RYZEN(TM) AI MAX+ 395 w/ Radeon 8060S"}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("gpu.json"),
        r#"[{"Name":"AMD Radeon(TM) 8060S Graphics"}]"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("memory.json"),
        r#"[{"Capacity":34359738368},{"Capacity":34359738368},{"Capacity":34359738368},{"Capacity":34359738368}]"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("totalphysical.json"),
        r#"{"TotalPhysicalMemory":34359738368}"#,
    )
    .unwrap();
    std::fs::write(dir.join("disk.json"), r#"{"FreeBytes":442381643833}"#).unwrap();
    std::fs::write(dir.join("bios.json"), r#"{"SerialNumber":"PLANTEDSERIAL7QX"}"#).unwrap();
    std::fs::write(dir.join("computer.json"), r#"{"Name":"PLANTED-HOST-7QX"}"#).unwrap();
    std::fs::write(
        dir.join("nic.json"),
        r#"{"MACAddress":"02:7A:00:00:00:01","IPAddress":"203.0.113.77","SSID":"CorpWiFi-SecretNet-42"}"#,
    )
    .unwrap();
    std::fs::write(dir.join("user.json"), r#"{"Name":"planted_user_7qx"}"#).unwrap();
}

#[test]
fn planted_identifiers_never_appear_in_text_json_or_filenames() {
    let (endpoint, server_addr) = start_planted_mock_server();
    let tmp = tempfile::tempdir().unwrap();
    let table = FitTable::embedded();

    let mac_dir = tmp.path().join("mac");
    let lin_dir = tmp.path().join("lin");
    let win_dir = tmp.path().join("win");
    write_macos_fixture(&mac_dir);
    write_linux_amd_carveout_fixture(&lin_dir);
    write_windows_fixture(&win_dir);

    for (idx, fx_dir) in [&mac_dir, &lin_dir, &win_dir].into_iter().enumerate() {
        let raw = probe_fixture_dir(fx_dir);
        let (facts, _) = evaluate_facts(&table, &raw);
        assert_eq!(facts.tier, Tier::Full, "fixture {idx} should be full tier");
        assert_eq!(facts.memory_gb, Some(128));

        let mut proto = ProtocolConfig::new(&endpoint);
        proto.four_streams = idx == 0;
        let opts = RunCardOptions {
            protocol: proto,
            release_version: Some("v0.9.10".into()),
            // Plant a time-of-day suffix to verify sanitize_utc_date strips it!
            utc_date: Some("2026-12-04T14:35:59Z".into()),
        };

        let (card, _) = measure_card_with_facts(&table, &facts, &opts).unwrap();
        let out_dir = tmp.path().join(format!("out-{idx}"));
        let saved = save_card(&card, &out_dir).unwrap();

        let text_bytes = std::fs::read_to_string(&saved.text_path).unwrap();
        let json_bytes = std::fs::read_to_string(&saved.json_path).unwrap();
        let txt_name = saved.text_path.file_name().unwrap().to_str().unwrap();
        let json_name = saved.json_path.file_name().unwrap().to_str().unwrap();

        assert_eq!(txt_name, "ragon-card-2026-12-04.txt");
        assert_eq!(json_name, "ragon-card-2026-12-04.json");

        for corpus in [&text_bytes, &json_bytes, &txt_name.to_string(), &json_name.to_string()] {
            for &secret in PLANTED_SECRETS {
                assert!(
                    !corpus.contains(secret),
                    "planted secret '{secret}' leaked into output:\n{corpus}"
                );
            }
            assert!(
                !corpus.contains(&server_addr),
                "server address '{server_addr}' leaked into output:\n{corpus}"
            );
            assert!(
                !corpus.contains(&endpoint),
                "endpoint '{endpoint}' leaked into output:\n{corpus}"
            );
            assert!(!corpus.contains("card nonce"));
            assert!(!corpus.contains("/Users/"));
            assert!(!corpus.contains("/home/"));
            assert!(!corpus.contains("C:\\Users"));
        }
    }
}

#[test]
fn shared_tier_and_memory_rounding_rules_cover_all_spec_families() {
    let table = FitTable::embedded();
    let gib = 1_073_741_824u64;

    // §3.3 rounding: 119 GiB (>= 0.85 * 128 = 108.8) -> 128 GB; 105 GiB (< 108.8) -> 96 GB -> entry.
    assert_eq!(table.nominal_gb(119 * gib), 128);
    assert_eq!(table.nominal_gb(105 * gib), 96);
    assert_eq!(table.tier_for_gb(96), Tier::Entry);
    // Under 0.85 * 16 = 13.6 GiB -> 0 ("under 16 GB").
    assert_eq!(table.nominal_gb(8 * gib), 0);

    // M5 Max 128 GB on macOS 15 -> client (fc.client_os)
    let old_mac = ragon_card::RawProbes {
        os: "macos".into(),
        os_version: Some("15.4".into()),
        os_display: "macOS 15.4".into(),
        cpu_brand: Some("Apple M5 Max".into()),
        gpu_names: vec![],
        pci_devices: vec![],
        gpu_cores: Some(40),
        memory_bytes: Some(128 * gib),
        disk_free_gb: Some(400),
    };
    let (f_old_mac, _) = evaluate_facts(&table, &old_mac);
    assert_eq!(f_old_mac.tier, Tier::Client);
    assert_eq!(f_old_mac.reason_key, "fc.client_os");

    // 48 GB M5 Pro -> client (fc.client_memory_48, FC1)
    let mac48 = ragon_card::RawProbes {
        os_version: Some("26.2".into()),
        os_display: "macOS 26.2".into(),
        memory_bytes: Some(48 * gib),
        ..old_mac.clone()
    };
    let (f_mac48, _) = evaluate_facts(&table, &mac48);
    assert_eq!(f_mac48.tier, Tier::Client);
    assert_eq!(f_mac48.reason_key, "fc.client_memory_48");

    // M2 Ultra 128 GB -> client (fc.client_chip_generation, FC2)
    let m2u = ragon_card::RawProbes {
        os_version: Some("26.2".into()),
        os_display: "macOS 26.2".into(),
        cpu_brand: Some("Apple M2 Ultra".into()),
        memory_bytes: Some(128 * gib),
        ..old_mac.clone()
    };
    let (f_m2u, _) = evaluate_facts(&table, &m2u);
    assert_eq!(f_m2u.tier, Tier::Client);
    assert_eq!(f_m2u.reason_key, "fc.client_chip_generation");

    // M4 Pro 24 GB -> client (fc.client_chip_generation, FC2)
    let m4 = ragon_card::RawProbes {
        os_version: Some("26.2".into()),
        os_display: "macOS 26.2".into(),
        cpu_brand: Some("Apple M4 Pro".into()),
        memory_bytes: Some(24 * gib),
        ..old_mac.clone()
    };
    let (f_m4, _) = evaluate_facts(&table, &m4);
    assert_eq!(f_m4.tier, Tier::Client);
    assert_eq!(f_m4.reason_key, "fc.client_chip_generation");

    // Unknown memory -> client (fc.client_memory_unknown), never raises tier
    let no_mem = ragon_card::RawProbes {
        os_version: Some("26.2".into()),
        os_display: "macOS 26.2".into(),
        memory_bytes: None,
        ..old_mac
    };
    let (f_nomem, _) = evaluate_facts(&table, &no_mem);
    assert_eq!(f_nomem.tier, Tier::Client);
    assert_eq!(f_nomem.memory_gb, None);
    assert_eq!(f_nomem.memory_label, "memory not read");
    assert_eq!(f_nomem.reason_key, "fc.client_memory_unknown");

    // RAGON_FIT_FIXTURES test seam via probe_machine().
    let tmp = tempfile::tempdir().unwrap();
    write_macos_fixture(tmp.path());
    unsafe {
        std::env::set_var("RAGON_FIT_FIXTURES", tmp.path());
    }
    let (_, probed) = ragon_card::probe_machine().unwrap();
    unsafe {
        std::env::remove_var("RAGON_FIT_FIXTURES");
    }
    assert_eq!(probed.tier, Tier::Full);
    assert_eq!(probed.chip, "Apple M5 Max, 40-core GPU");
    assert_eq!(probed.os_display, "macOS 26.2");
}

#[test]
fn repo_fit_and_fit_win_fixtures_agree_when_present() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let Some(repo_root) = manifest_dir.parent().and_then(Path::parent) else {
        return;
    };
    let posix_root = repo_root.join("tests/fixtures/fit");
    let win_root = repo_root.join("tests/fixtures/fit-win");
    if !posix_root.is_dir() || !win_root.is_dir() {
        return;
    }

    let table = FitTable::embedded();
    let posix_cases: &[(&str, Tier, u32, &str)] = &[
        ("gb10-linux", Tier::Full, 128, "fc.full"),
        ("amd-gfx1151-linux-carveout", Tier::Full, 128, "fc.full"),
        ("m5max-128-macos26", Tier::Full, 128, "fc.full"),
        ("m5pro-64-macos26", Tier::Entry, 64, "fc.entry"),
        ("m4pro-24-macos15", Tier::Client, 24, "fc.client_chip_generation"),
        ("m2ultra-128-macos26", Tier::Client, 128, "fc.client_chip_generation"),
        ("x86-linux-32", Tier::Client, 32, "fc.client_chip"),
        ("mac-96gb", Tier::Entry, 96, "fc.entry"),
        ("disk-short", Tier::Full, 128, "fc.full"),
        ("m5max-128-macos15", Tier::Client, 128, "fc.client_os"),
        ("m5pro-48-macos26", Tier::Client, 48, "fc.client_memory_48"),
    ];
    for &(case, want_tier, want_gb, want_reason) in posix_cases {
        let raw = probe_fixture_dir(&posix_root.join(case));
        let (facts, _) = evaluate_facts(&table, &raw);
        assert_eq!(facts.tier, want_tier, "posix case {case}");
        assert_eq!(facts.memory_gb, Some(want_gb), "posix case {case}");
        assert_eq!(facts.reason_key, want_reason, "posix case {case}");
        for secret in ["zebra-host-77", "jane", "C02XQ9ZZ1234", "aa:bb:cc:dd:ee:ff", "10.77.88.99"] {
            assert!(!facts.chip.contains(secret), "{case} chip leaked {secret}");
            assert!(!facts.os_display.contains(secret), "{case} os leaked {secret}");
        }
    }

    let win_cases: &[(&str, Tier, u32)] = &[
        ("amd395-128-carveout96", Tier::Full, 128),
        ("amd395-64", Tier::Entry, 64),
        ("arm-laptop-16", Tier::Client, 16),
        ("nvidia-pc-32", Tier::Client, 32),
    ];
    for &(case, want_tier, want_gb) in win_cases {
        let raw = probe_fixture_dir(&win_root.join(case));
        let (facts, _) = evaluate_facts(&table, &raw);
        assert_eq!(facts.tier, want_tier, "win case {case}");
        assert_eq!(facts.memory_gb, Some(want_gb), "win case {case}");
        assert_eq!(facts.os_display, "Windows 11", "win case {case} strips build string");
    }
}
