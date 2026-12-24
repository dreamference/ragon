//! Desktop's opt-in use of the app-server's synchronous approval reviewer.

use std::sync::Arc;

use codex_core::config::Config;
use codex_extension_api::{
    ApprovalDecision, ApprovalDecisionInput, ApprovalReviewContributor, ExtensionFuture,
    ExtensionRegistryBuilder, ThreadLifecycleContributor, ThreadStartInput,
};
use codex_protocol::{
    approvals::GuardianReviewReason, config_types::ApprovalsReviewer, protocol::ReviewDecision,
};
use serde_json::Value;

struct DesktopReviewer;
struct LocalReviewer;

pub(crate) fn install(registry: &mut ExtensionRegistryBuilder<Config>) {
    if matches!(
        std::env::var("RAGON_DESKTOP_APPROVAL_REVIEW").as_deref(),
        Ok("1")
    ) {
        registry.thread_lifecycle_contributor(Arc::new(DesktopReviewer));
        registry.approval_review_contributor(Arc::new(DesktopReviewer));
        // Electron consumes this before exposing the mode. Older binaries never advertise it.
        eprintln!("ragon-desktop-approval-review-v1");
    } else {
        registry.thread_lifecycle_contributor(Arc::new(RestoredReviewer));
        registry.approval_review_contributor(Arc::new(RestoredReviewer));
    }
}

/// Where Desktop's restricted reviewer is not installed (its switch is off, `ragon web`, a phone bridge, a
/// terminal), a chat last used with "Approve for me" still comes back with the automatic reviewer: the
/// app-server saves the reviewer with the chat and restores it on resume. Codex's own reviewer would then
/// answer every request, commands outside the sandbox included. Such a request goes to the user, unless the
/// user chose the automatic reviewer in their own configuration.
struct RestoredReviewer;
struct ReviewerFromConfig;

impl ThreadLifecycleContributor<Config> for RestoredReviewer {
    fn on_thread_start<'a>(
        &'a self,
        input: ThreadStartInput<'a, Config>,
    ) -> ExtensionFuture<'a, ()> {
        Box::pin(async move {
            // The layers, not `config.approvals_reviewer`: that one already holds the restored value.
            if chosen_in_config(&input.config.config_layer_stack.effective_config()) {
                input.thread_store.insert(ReviewerFromConfig);
            }
        })
    }
}

impl ApprovalReviewContributor for RestoredReviewer {
    fn decide<'a>(
        &'a self,
        input: &'a ApprovalDecisionInput<'_>,
    ) -> ExtensionFuture<'a, Option<ApprovalDecision>> {
        Box::pin(async move {
            let restored = input.approvals_reviewer == ApprovalsReviewer::AutoReview
                && !input.require_guardian
                && input.thread_store.get::<ReviewerFromConfig>().is_none();
            restored.then_some(ApprovalDecision::AskUser)
        })
    }
}

/// The reviewer set in the configuration, or Codex's own "Approve for me" turned on there: Ragon turns that
/// feature off by default, and with it on the terminal's `/permissions` offers the mode for the open chat.
fn chosen_in_config(config: &toml::Value) -> bool {
    let reviewer = config.get("approvals_reviewer").and_then(toml::Value::as_str);
    let feature = config
        .get("features")
        .and_then(|features| features.get("guardian_approval"))
        .and_then(toml::Value::as_bool);
    matches!(reviewer, Some("auto_review" | "guardian_subagent")) || feature == Some(true)
}

impl ThreadLifecycleContributor<Config> for DesktopReviewer {
    fn on_thread_start<'a>(
        &'a self,
        input: ThreadStartInput<'a, Config>,
    ) -> ExtensionFuture<'a, ()> {
        Box::pin(async move {
            let config = input.config;
            if config.model_provider_id != crate::PROVIDER
                || config.model_provider.model_catalog_url.is_some()
            {
                return;
            }
            let Some(url) = config
                .model_provider
                .base_url
                .as_deref()
                .and_then(|url| reqwest::Url::parse(url).ok())
            else {
                return;
            };
            let loopback = url.host_str().is_some_and(|host| {
                host == "localhost"
                    || host
                        .trim_matches(['[', ']'])
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|addr| addr.is_loopback())
            });
            let single_model = config.model_catalog.as_ref().is_some_and(|catalog| {
                matches!(catalog.models.as_slice(), [model] if model.auto_review_model_override.is_none())
            });
            if loopback && single_model && !input.session_source.is_non_root_agent() {
                input.thread_store.insert(LocalReviewer);
            }
        })
    }
}

impl ApprovalReviewContributor for DesktopReviewer {
    fn decide<'a>(
        &'a self,
        input: &'a ApprovalDecisionInput<'_>,
    ) -> ExtensionFuture<'a, Option<ApprovalDecision>> {
        Box::pin(async move {
            if input.approvals_reviewer != ApprovalsReviewer::AutoReview || input.require_guardian {
                return None;
            }
            if input.full_access
                || input.require_fresh_review
                || input.thread_store.get::<LocalReviewer>().is_none()
                || !is_read_only_probe(input.action)
            {
                return Some(ApprovalDecision::AskUser);
            }
            match input
                .synchronous_reviewer
                .review(GuardianReviewReason::Policy)
                .await
            {
                Some(decision @ (ReviewDecision::Approved | ReviewDecision::Abort)) => {
                    Some(ApprovalDecision::Reviewed(decision))
                }
                _ => Some(ApprovalDecision::AskUser),
            }
        })
    }
}

// Allow one directory inspection with the active sandbox's original permissions.
// A reviewer cannot authorize shell composition, file access, or a permission grant.
fn is_read_only_probe(action: &Value) -> bool {
    if action["tool"] != "exec_command"
        || action["sandbox_permissions"] != "use_default"
        || action.get("additional_permissions").is_some()
        || action["tty"] != false
    {
        return false;
    }
    let Some(command) = action["command"].as_array() else {
        return false;
    };
    let Some(args) = command
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    match args.as_slice() {
        ["pwd"] => true,
        [shell, "-c", "pwd"] => is_system_shell(shell),
        [shell, "-NoProfile", "-Command", "Get-Location" | "pwd"] => {
            let name = shell.rsplit(['/', '\\']).next().unwrap_or(shell);
            ["powershell.exe", "pwsh.exe"]
                .iter()
                .any(|known| name.eq_ignore_ascii_case(known))
        }
        _ => false,
    }
}

// The app-server keeps the path it found the shell at (the account's own, else the first on PATH), so the same
// bash is `/bin/bash` on one computer and `/usr/bin/bash` on another. A shell outside these folders, for
// example one in the project, is not trusted to be a shell.
fn is_system_shell(path: &str) -> bool {
    let Some((folder, name)) = path.rsplit_once('/') else {
        return false;
    };
    matches!(name, "sh" | "bash" | "zsh")
        && matches!(
            folder,
            "/bin" | "/usr/bin" | "/usr/local/bin" | "/opt/homebrew/bin"
        )
}

#[cfg(test)]
mod tests {
    use super::{chosen_in_config, is_read_only_probe};
    use serde_json::json;

    #[test]
    fn only_the_configuration_makes_the_automatic_reviewer_the_users_choice() {
        for (text, chosen) in [
            ("", false),
            ("approvals_reviewer = \"user\"", false),
            ("[features]\nguardian_approval = false", false),
            ("approvals_reviewer = \"auto_review\"", true),
            ("approvals_reviewer = \"guardian_subagent\"", true),
            ("[features]\nguardian_approval = true", true),
        ] {
            assert_eq!(chosen_in_config(&toml::from_str(text).unwrap()), chosen, "{text}");
        }
    }

    #[test]
    fn only_a_sandboxed_directory_probe_is_eligible_for_desktop_review() {
        let probe = json!({
            "tool": "exec_command",
            "command": ["/bin/bash", "-c", "pwd"],
            "sandbox_permissions": "use_default",
            "tty": false
        });
        assert!(is_read_only_probe(&probe));
        for shell in [
            "/bin/sh",
            "/usr/bin/bash",
            "/usr/bin/zsh",
            "/opt/homebrew/bin/bash",
        ] {
            let mut found = probe.clone();
            found["command"][0] = json!(shell);
            assert!(is_read_only_probe(&found), "{shell}");
        }

        for (field, value) in [
            ("tool", json!("network_access")),
            ("command", json!(["/bin/bash", "-c", "pwd; echo extra"])),
            ("command", json!(["/bin/bash", "-c", "pwd > output"])),
            ("command", json!(["/bin/bash", "-lc", "pwd"])),
            ("command", json!(["/usr/bin/bash", "-lc", "pwd"])),
            ("command", json!(["/home/user/project/bash", "-c", "pwd"])),
            ("command", json!(["/usr/bin/../../tmp/bash", "-c", "pwd"])),
            ("command", json!(["bash", "-c", "pwd"])),
            ("command", json!(["/usr/bin/fish", "-c", "pwd"])),
            ("command", json!(["/bin/bash", "-c", "pwd", "extra"])),
            ("sandbox_permissions", json!("require_escalated")),
            ("sandbox_permissions", json!("with_additional_permissions")),
            (
                "additional_permissions",
                json!({"network": {"enabled": true}}),
            ),
            ("tty", json!(true)),
        ] {
            let mut action = probe.clone();
            action[field] = value;
            assert!(!is_read_only_probe(&action), "{field}: {action}");
        }
        let mut windows = probe;
        windows["command"] = json!(["powershell.exe", "-NoProfile", "-Command", "Get-Location"]);
        assert!(is_read_only_probe(&windows));
    }
}
