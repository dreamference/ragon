//! The converters' download through a company's proxy that reads https (#5518).

use company::{Company, SITE};
use ragon_desk::fetch::{HttpFetcher, fetch_bytes};

#[path = "../../search-service/tests/company/mod.rs"]
mod company;

// The only test in this binary: it sets the environment of the whole process.
#[test]
#[ignore = "bug #5518"]
fn a_download_goes_through_a_proxy_whose_certificate_the_computer_trusts() {
    let (company, other) = (Company::new("Company"), Company::new("Another company"));
    let folder = tempfile::tempdir().unwrap();
    for (signer, trusted) in [(&other, false), (&company, true)] {
        let proxy = signer.inspecting_proxy("application/octet-stream", b"a bundle");
        // SAFETY: no other thread of this process reads the environment: a proxy's never does.
        unsafe {
            for name in ["NO_PROXY", "no_proxy", "HTTPS_PROXY", "SSL_CERT_DIR"] {
                std::env::remove_var(name);
            }
            std::env::set_var("https_proxy", &proxy);
            std::env::set_var("SSL_CERT_FILE", company.list(&folder));
        }
        let fetched = fetch_bytes(&HttpFetcher, &format!("https://{SITE}/bundle"), 64);
        if trusted {
            assert_eq!(fetched.unwrap().unwrap(), b"a bundle");
        } else {
            assert!(fetched.is_err(), "{fetched:?}");
        }
    }
}
