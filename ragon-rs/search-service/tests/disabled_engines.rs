//! #5985: naming only engines the user has switched off is not a search that found nothing.

use std::net::Ipv4Addr;

use ragon_search_service::core::{EngineCtx, router};
use ragon_search_service::engines::engines;
use reqwest::StatusCode;

// The only test in this binary: it sets the configuration path for the whole process.
#[test]
fn naming_only_disabled_engines_is_unavailable() {
    let folder = tempfile::tempdir().unwrap();
    let config = folder.path().join("dreamference.toml");
    let id = engines()[0].id();
    std::fs::write(
        &config,
        format!("[sidecars.search]\ndisabled_engines = [\"{id}\"]\n"),
    )
    .unwrap();
    // SAFETY: no other thread of this process exists yet that could read the environment.
    unsafe { std::env::set_var("DREAMFERENCE_CONFIG_PATH", &config) };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = router(engines(), EngineCtx::new(Default::default()).unwrap()).unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let reply = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("{base}/search?q=x&format=json&engines={id}"))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), StatusCode::UNPROCESSABLE_ENTITY);
    });
}
