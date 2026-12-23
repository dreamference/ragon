//! What the watchdog may touch (spec W10, NODE_HEALTH §2): five services by their fixed names on
//! each platform, the order they come up in, and the caches it may empty. The engine, the model
//! gate, containers, further Signal bridges and the unit that holds a whole node are not here, so
//! no action can name them.

use crate::Service;
use crate::service::Platform;

/// Which service manager holds the service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// The systemd manager of the account Ragon is installed for.
    User,
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub scope: Scope,
    pub name: &'static str,
}

/// The order a group comes up in: the web server before the bridges that need it.
pub const GROUP: [Service; 5] = [
    Service::Web,
    Service::CodeIndex,
    Service::NodeMonitor,
    Service::Chat,
    Service::Signal,
];

/// The folders below the installation's home that hold nothing but what Ragon makes again by
/// itself, without a download. It is the folder that Admin's own clean-up empties.
pub const CACHES: [&str; 1] = [".cache/dreamference/tmp"];

pub fn identity(platform: Platform, service: Service) -> Identity {
    let (linux, macos, windows) = match service {
        Service::Web => (
            "ragon-web.service",
            "ai.dreamference.ragon-web",
            "ragon-web",
        ),
        Service::CodeIndex => (
            "ragon-code-index.service",
            "ai.dreamference.ragon-code-index",
            "ragon-code-index",
        ),
        Service::NodeMonitor => (
            "ragon-node-monitor.service",
            "ai.dreamference.ragon-node-monitor",
            "ragon-node-monitor",
        ),
        Service::Chat => (
            "ragon-chat.service",
            "ai.dreamference.ragon-chat",
            "ragon-chat",
        ),
        Service::Signal => (
            "ragon-signal.service",
            "ai.dreamference.ragon-signal",
            "ragon-signal",
        ),
    };
    match platform {
        Platform::Linux => Identity {
            scope: if service == Service::Signal {
                Scope::System
            } else {
                Scope::User
            },
            name: linux,
        },
        Platform::MacOs => Identity {
            scope: Scope::System,
            name: macos,
        },
        Platform::Windows => Identity {
            scope: Scope::System,
            name: windows,
        },
    }
}

/// The service that has to answer before this one can.
pub fn needs(service: Service) -> Option<Service> {
    matches!(service, Service::Chat | Service::Signal).then_some(Service::Web)
}

/// The fixed commands that restart a service of the system's own manager, in order. `None` for a
/// service of the account's manager: that restart goes through the node's shared three tries (N3).
/// On Windows the first command may fail, because a dead service cannot be stopped.
pub fn restart_commands(platform: Platform, service: Service) -> Option<Vec<Vec<String>>> {
    let Identity { scope, name } = identity(platform, service);
    if scope == Scope::User {
        return None;
    }
    let command = |parts: &[&str]| parts.iter().map(|part| (*part).to_owned()).collect();
    Some(match platform {
        // Without its dependencies: a restart must not start what the owner stopped.
        Platform::Linux => vec![command(&[
            "/usr/bin/systemctl",
            "--job-mode=ignore-dependencies",
            "restart",
            name,
        ])],
        Platform::MacOs => vec![command(&[
            "/bin/launchctl",
            "kickstart",
            "-k",
            &format!("system/{name}"),
        ])],
        Platform::Windows => vec![
            command(&["sc.exe", "stop", name]),
            command(&["sc.exe", "start", name]),
        ],
    })
}
