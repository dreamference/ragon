//! A computer whose own list of authorities holds nothing usable (#5518): the converters' download
//! starts and trusts the built-in authorities, as it does without a list.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

use company::{Company, SITE};
use ragon_desk::fetch::{HttpFetcher, fetch_bytes};
use rustls::AlertDescription;

#[path = "../../search-service/tests/company/mod.rs"]
mod company;

// The only test in this binary: it sets the environment of the whole process.
#[test]
fn the_built_in_authorities_stay_when_the_computer_s_list_is_unusable() {
    let folder = tempfile::tempdir().unwrap();
    for (signer, reason) in [
        (Company::new("Company"), AlertDescription::UnknownCA),
        (
            Company::posing_as_a_built_in_authority(),
            AlertDescription::DecryptError,
        ),
    ] {
        let (proxy, reasons) = signer.refused_proxy();
        // SAFETY: no other thread of this process reads the environment: a proxy's never does.
        unsafe { company::set_environment(&proxy, &company::unusable_list(&folder)) };
        // A mirror on this machine needs no certificate at all.
        let fetched = fetch_bytes(&HttpFetcher, &mirror(), 64);
        assert_eq!(fetched.unwrap().unwrap(), b"a bundle");
        let fetched = fetch_bytes(&HttpFetcher, &format!("https://{SITE}/bundle"), 64);
        assert!(fetched.is_err(), "{fetched:?}");
        let said = reasons.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(said, Some(reason));
    }
}

/// Serves one download over plain http; gives its address.
fn mirror() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/bundle", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0u8; 4096]);
        let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\na bundle";
        stream.write_all(reply).unwrap();
    });
    address
}
