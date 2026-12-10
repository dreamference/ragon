//! The shared KakaoTalk relay service (KW14, spec §16.5): `ragon-kakao-relay <relay.conf>`.
//! It prints nothing about requests: its only records are the name table and counters (SR-4, SR-8).

#[tokio::main]
async fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("Usage: ragon-kakao-relay <relay.conf>");
        std::process::exit(2);
    };
    let config = match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|text| ragon_chat::relay::RelayConfig::parse(&text)) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("ragon-kakao-relay: configuration: {err}");
            std::process::exit(2);
        }
    };
    let _relay = match ragon_chat::relay::start(config).await {
        Ok(relay) => relay,
        Err(err) => {
            eprintln!("ragon-kakao-relay: not started: {err}");
            std::process::exit(1);
        }
    };
    let _ = tokio::signal::ctrl_c().await;
}
