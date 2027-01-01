/// The policy preference domain for a macOS application bundle identifier.
pub(crate) fn bundle_policy_domain(identifier: &str) -> &str {
    if identifier.starts_with("com.google.Chrome") {
        "com.google.Chrome"
    } else {
        identifier
    }
}

#[cfg(test)]
mod tests {
    use super::bundle_policy_domain;

    #[test]
    #[ignore = "bug #6982: Edge bundles must share the Edge preference domain"]
    fn edge_channels_share_one_policy_domain() {
        for identifier in [
            "com.microsoft.edgemac",
            "com.microsoft.edgemac.Beta",
            "com.microsoft.edgemac.Dev",
            "com.microsoft.edgemac.Canary",
        ] {
            assert_eq!(
                bundle_policy_domain(identifier),
                "com.microsoft.Edge",
                "{identifier}"
            );
        }
    }

    #[test]
    fn other_browsers_keep_their_policy_domains() {
        assert_eq!(
            bundle_policy_domain("com.google.Chrome.beta"),
            "com.google.Chrome"
        );
        for identifier in [
            "com.google.chrome.for.testing",
            "org.chromium.Chromium",
            "com.microsoft.edgemacOther",
        ] {
            assert_eq!(bundle_policy_domain(identifier), identifier);
        }
    }
}
