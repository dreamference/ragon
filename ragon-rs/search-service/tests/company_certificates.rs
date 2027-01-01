//! A provider asked through a company's proxy that reads https (#5518). On Windows the client is
//! Schannel, which has always used the computer's own list.
#![cfg(not(windows))]

use company::Company;
use company::SITE;
use ragon_search_service::core::EngineCtx;

mod company;

// The only test in this binary: it sets the environment of the whole process.
#[test]
fn a_provider_is_asked_through_a_proxy_whose_certificate_the_computer_trusts() {
    let (company, other) = (Company::new("Company"), Company::new("Another company"));
    let folder = tempfile::tempdir().unwrap();
    let config = folder.path().join("dreamference.toml");
    std::fs::write(&config, "").unwrap();
    for (signer, trusted) in [(&other, false), (&company, true)] {
        let proxy = signer.inspecting_proxy("application/json", b"[\"handbook\"]");
        // SAFETY: no other thread of this process reads the environment: a proxy's never does.
        unsafe {
            std::env::set_var("DREAMFERENCE_CONFIG_PATH", &config);
            company::set_environment(&proxy, &company.list(&folder));
        }
        let ctx = EngineCtx::new(Default::default()).unwrap();
        let reply = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(ctx.send(ctx.get(&format!("https://{SITE}/search"))));
        if trusted {
            assert_eq!(reply.unwrap(), b"[\"handbook\"]");
        } else {
            assert!(reply.is_err(), "{reply:?}");
        }
    }
}
