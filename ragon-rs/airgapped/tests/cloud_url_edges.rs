//! The authority and scheme corners of `validate_cloud_tasks_base_url`: what a port, a host label,
//! a bracketed address or a scheme may look like before the URL is taken as the user's own gate.

use ragon_airgapped::*;

#[test]
fn ports_must_be_digits_between_1_and_65535() {
    for bad in [
        "https://node.internal:0/backend-api",
        "https://node.internal:65536/backend-api",
        "https://node.internal:/backend-api",
        "https://node.internal:80a/backend-api",
        "https://node.internal:+80/backend-api",
        "http://[::1]:0",
        "http://[::1]:x",
        "http://[::1]8000",
    ] {
        assert!(validate_cloud_tasks_base_url(bad).is_err(), "{bad}");
    }
    assert_eq!(validate_cloud_tasks_base_url("https://node.internal:65535").unwrap(), "https://node.internal:65535/backend-api");
    assert_eq!(validate_cloud_tasks_base_url("https://node.internal:1/x").unwrap(), "https://node.internal:1/x");
}

#[test]
fn host_labels_and_authority_shapes_are_checked() {
    for bad in [
        "https://-node.internal/backend-api",
        "https://node.internal-/backend-api",
        "https://no_de.internal/backend-api",
        "https://node.internal:1:2/backend-api",
        "https:///backend-api",
        "https://:8000/backend-api",
        "https://@node.internal/backend-api",
        "https://[::1/backend-api",
        "https://[not-an-address]/backend-api",
        "https://node.internal/a b",
        "https://node.internal/a\tb",
        "node.internal/backend-api",
        "",
    ] {
        assert!(validate_cloud_tasks_base_url(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn plain_http_is_loopback_only_and_other_schemes_are_refused() {
    for ok in ["http://127.0.0.1", "http://127.9.9.9:9000", "http://[::1]", "http://LOCALHOST:8000"] {
        assert!(validate_cloud_tasks_base_url(ok).is_ok(), "{ok}");
    }
    for bad in [
        "http://[::2]:8000",
        "http://[::ffff:127.0.0.1]:8000",
        "http://0.0.0.0:8000",
        "http://localhost.example.com:8000",
        "ftp://node.internal/x",
        "ws://127.0.0.1:8000",
        "file:///etc/passwd",
    ] {
        assert!(validate_cloud_tasks_base_url(bad).is_err(), "{bad}");
    }
    // HTTPS is fine for any non-vendor host, loopback or not, and an upper-case scheme is folded.
    assert!(validate_cloud_tasks_base_url("https://127.0.0.1:8443").is_ok());
    assert_eq!(validate_cloud_tasks_base_url("HTTPS://Node.Internal:8000/Api/").unwrap(), "https://node.internal:8000/Api");
}

#[test]
fn only_the_whole_vendor_domain_is_refused_not_look_alikes() {
    for bad in ["https://openai.com", "https://api.openai.com.", "https://x.y.chatgpt-staging.com/z", "https://[::1]:1/../x"] {
        assert!(validate_cloud_tasks_base_url(bad).is_err(), "{bad}");
    }
    for ok in ["https://notchatgpt.com", "https://openai.com.example.org", "https://chatgpt.company/x", "https://myopenai.com"] {
        assert!(validate_cloud_tasks_base_url(ok).is_ok(), "{ok}");
    }
    // A root slash on its own adds nothing; a bare origin gets the default path once.
    assert_eq!(validate_cloud_tasks_base_url("https://node.internal/").unwrap(), "https://node.internal/backend-api");
}

#[test]
fn a_dot_dot_path_segment_is_refused_but_a_dotted_name_is_not() {
    for bad in [
        "https://node.internal/..",
        "https://node.internal/../backend-api",
        "https://node.internal/a/../b",
        "http://127.0.0.1:8000/a/..",
    ] {
        assert!(validate_cloud_tasks_base_url(bad).is_err(), "{bad:?}");
    }
    assert_eq!(
        validate_cloud_tasks_base_url("https://node.internal/a..b/c").unwrap(),
        "https://node.internal/a..b/c"
    );
}

#[test]
fn normalizing_adds_backend_api_only_to_a_bare_origin() {
    use ragon_airgapped::normalize_cloud_tasks_base_url as norm;
    assert_eq!(norm("https://node.internal"), "https://node.internal/backend-api");
    assert_eq!(norm("https://node.internal///"), "https://node.internal/backend-api");
    assert_eq!(norm("https://node.internal/api/"), "https://node.internal/api");
    assert_eq!(norm("https://node.internal:8443/x/y"), "https://node.internal:8443/x/y");
    // No scheme separator: nothing to append to.
    assert_eq!(norm("node.internal/"), "node.internal");
}
