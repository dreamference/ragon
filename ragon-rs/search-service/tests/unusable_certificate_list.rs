//! A computer whose own list of authorities holds nothing usable (#5518): the search service starts
//! and trusts the built-in authorities, as it does without a list. Windows: see
//! company_certificates.rs.
#![cfg(not(windows))]

use std::time::Duration;

use company::Company;
use company::SITE;
use ragon_search_service::core::EngineCtx;
use rustls::AlertDescription;

mod company;

// The only test in this binary: it sets the environment of the whole process.
#[test]
fn the_built_in_authorities_stay_when_the_computer_s_list_is_unusable() {
    let folder = tempfile::tempdir().unwrap();
    let config = folder.path().join("dreamference.toml");
    std::fs::write(&config, "").unwrap();
    for (signer, reason) in [
        (Company::new("Company"), AlertDescription::UnknownCA),
        (
            Company::posing_as_a_built_in_authority(),
            AlertDescription::DecryptError,
        ),
    ] {
        let (proxy, reasons) = signer.refused_proxy();
        // SAFETY: no other thread of this process reads the environment: a proxy's never does.
        unsafe {
            std::env::set_var("DREAMFERENCE_CONFIG_PATH", &config);
            company::set_environment(&proxy, &company::unusable_list(&folder));
        }
        let ctx = EngineCtx::new(Default::default()).unwrap();
        let reply = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(ctx.send(ctx.get(&format!("https://{SITE}/search"))));
        assert!(reply.is_err(), "{reply:?}");
        let said = reasons.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(said, Some(reason));
    }
}
