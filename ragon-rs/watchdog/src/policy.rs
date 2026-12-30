//! The repair ladder uses one incident for all overlapping symptoms.

use crate::Outcome;
use serde::{Deserialize, Serialize};

pub const RESTART_SERVICE_LIMIT: u8 = 1;
pub const RESTART_GROUP_LIMIT: u8 = 1;
pub const RECLAIM_CACHES_LIMIT: u8 = 1;
pub const MODEL_START_LIMIT: u8 = 1;
pub const ROLLBACK_LIMIT: u8 = 1;
pub const SOFTWARE_REBOOT_LIMIT: u8 = 1;
pub const FAILED_LADDER_LIMIT: u8 = 1;

pub const AFTER_SERVICE_S: u64 = 15;
pub const AFTER_GROUP_S: u64 = 30;
pub const AFTER_CACHES_S: u64 = 60;
pub const AFTER_MODEL_S: u64 = 15;
pub const AFTER_ROLLBACK_S: u64 = 120;
pub const RECOVERY_S: u64 = 600;
pub const MAX_SAMPLE_GAP_S: u64 = 30;
pub const ROLLBACK_WINDOW_S: u64 = 1800;

const SERVICE_COUNT: usize = 5;
const DISK_FAULT: u8 = 1 << SERVICE_COUNT;
const MODEL_FAULT: u8 = DISK_FAULT << 1;
const STEP_LIMITS: [u8; 6] = [
    RESTART_SERVICE_LIMIT,
    RESTART_GROUP_LIMIT,
    RECLAIM_CACHES_LIMIT,
    MODEL_START_LIMIT,
    ROLLBACK_LIMIT,
    SOFTWARE_REBOOT_LIMIT,
];

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum Service {
    Web,
    CodeIndex,
    NodeMonitor,
    Chat,
    Signal,
}

pub(crate) const SERVICES: [Service; SERVICE_COUNT] = [
    Service::Web,
    Service::CodeIndex,
    Service::NodeMonitor,
    Service::Chat,
    Service::Signal,
];

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum Action {
    RestartService(Service),
    RestartGroup,
    ReclaimCaches,
    StartModel,
    Rollback { update_generation: u64 },
    SoftwareReboot,
}

impl Action {
    fn step(self) -> usize {
        match self {
            Self::RestartService(_) => 0,
            Self::RestartGroup => 1,
            Self::ReclaimCaches => 2,
            Self::StartModel => 3,
            Self::Rollback { .. } => 4,
            Self::SoftwareReboot => 5,
        }
    }

    fn limit(self) -> u8 {
        let limit = STEP_LIMITS[self.step()];
        match self {
            Self::StartModel | Self::SoftwareReboot => limit.min(1),
            _ => limit,
        }
    }

    fn wait(self) -> u64 {
        match self {
            Self::RestartService(_) => AFTER_SERVICE_S,
            Self::RestartGroup => AFTER_GROUP_S,
            Self::ReclaimCaches => AFTER_CACHES_S,
            Self::StartModel => AFTER_MODEL_S,
            Self::Rollback { .. } => AFTER_ROLLBACK_S,
            Self::SoftwareReboot => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Readiness {
    Passing,
    Disabled,
    Starting,
    Failed,
    Unknown,
}

impl Readiness {
    fn is_known(self) -> bool {
        matches!(self, Self::Passing | Self::Disabled | Self::Failed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryWindow {
    /// Ordinary recovery has finished, and no manual update is running.
    Ready,
    OrdinaryRecovery,
    ManualUpdate,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelSafety {
    /// Fresh low pressure and the same safety gate as the normal manual start.
    FreshLowAndManualStartAllowed,
    UnsafeOrUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpdateFailure {
    /// The committed generation that is still failing startup.
    pub generation: u64,
    /// In the terms of [`Observation::now`], counted back from its age, so a clock that was set in
    /// between does not move it. `None`, not known: neither a rollback nor a reboot follows from it.
    pub activated_at: Option<u64>,
}

/// All fields describe one sample. The native adapter owns freshness and
/// provenance checks, and sets a permit only when it has positive evidence.
#[derive(Clone, Copy, Debug)]
pub struct Observation {
    pub now: u64,
    /// Stable within one boot, distinct across boots. Used only for recovery evidence.
    pub boot: u64,
    /// In Service enum order. A failed service must have failed application readiness.
    pub services: [Readiness; SERVICE_COUNT],
    /// In the same order: the failed service may be restarted by itself. A service whose restart is
    /// skipped spends no step and does not stand in the way of another one.
    pub service_restart_allowed: [bool; SERVICE_COUNT],
    /// Failed means the disk is full.
    pub disk: Readiness,
    /// For passive liveness, map Ok (including verified idle) to Passing, Down to
    /// Failed, Off to Disabled, and Unknown or Degraded to Unknown. Use Starting
    /// when the readiness adapter confirms startup is in progress.
    pub model: Readiness,
    pub window: RecoveryWindow,
    pub cache_reclaim_allowed: bool,
    /// A dependent service has failed, and the group can be safely restarted if Web failed.
    pub group_restart_allowed: bool,
    pub model_safety: ModelSafety,
    /// Keep reporting the failed generation while its failure remains unresolved,
    /// including after the rollback deadline.
    pub update_failure: Option<UpdateFailure>,
    /// Rollback is available locally and cannot cause an unguarded model start.
    pub rollback_allowed: bool,
    /// Boot cannot cause an unguarded model start.
    pub reboot_allowed: bool,
}

impl Observation {
    fn status_mask(&self, readiness: Readiness) -> u8 {
        let mut mask = 0;
        for (index, service) in self.services.iter().enumerate() {
            if *service == readiness {
                mask |= 1 << index;
            }
        }
        if self.disk == readiness {
            mask |= DISK_FAULT;
        }
        if self.model == readiness {
            mask |= MODEL_FAULT;
        }
        mask
    }

    fn next_action(&self, incident: &Incident) -> Option<Action> {
        let service = self.services.contains(&Readiness::Failed);
        let restart = SERVICES
            .into_iter()
            .zip(self.services.into_iter().zip(self.service_restart_allowed))
            .find(|(_, (status, allowed))| *status == Readiness::Failed && *allowed)
            .map(|(service, _)| service);
        let within_update_window = self.update_failure.is_none_or(|failure| {
            failure
                .activated_at
                .and_then(|at| self.now.checked_sub(at))
                .is_some_and(|age| age <= ROLLBACK_WINDOW_S)
        });
        let rollback = self
            .update_failure
            .filter(|_| self.rollback_allowed && service && within_update_window);
        let web_failed = incident.faults_seen & (1 << Service::Web as usize) != 0;
        [
            restart.map(Action::RestartService),
            (service && self.group_restart_allowed && web_failed).then_some(Action::RestartGroup),
            (self.disk == Readiness::Failed && self.cache_reclaim_allowed)
                .then_some(Action::ReclaimCaches),
            (self.model == Readiness::Failed
                && self.model_safety == ModelSafety::FreshLowAndManualStartAllowed)
                .then_some(Action::StartModel),
            rollback.map(|failure| Action::Rollback {
                update_generation: failure.generation,
            }),
            (service && self.reboot_allowed && within_update_window)
                .then_some(Action::SoftwareReboot),
        ]
        .into_iter()
        .flatten()
        .find(|action| incident.attempts[action.step()].count < action.limit())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
struct Recovery {
    boot: u64,
    since: u64,
    last: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
struct Reservation {
    action: Action,
    at: u64,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
struct Attempts {
    count: u8,
    last: Option<Reservation>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
struct Incident {
    faults_seen: u8,
    active_faults: u8,
    failed_update: Option<u64>,
    attempts: [Attempts; STEP_LIMITS.len()],
    next_action: u64,
    recovery: Option<Recovery>,
    failed_ladders: u8,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct Record {
    episode: u64,
    last_at: u64,
    incident: Option<Incident>,
    clock_fault: bool,
}

/// The ledger's own account of the current incident, without its internals.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct History {
    pub episode: u64,
    pub incident_open: bool,
    pub clock_fault: bool,
    /// The last reservation of each step and its time. A reservation is written before the
    /// request, so it also shows an action whose result was lost.
    pub actions: Vec<(u64, Action)>,
}

impl Record {
    pub(crate) fn history(&self) -> History {
        let mut actions: Vec<_> = self
            .incident
            .iter()
            .flat_map(|incident| incident.attempts)
            .filter_map(|attempts| attempts.last)
            .map(|reservation| (reservation.at, reservation.action))
            .collect();
        actions.sort_by_key(|(at, action)| (*at, action.step()));
        History {
            episode: self.episode,
            incident_open: self.incident.is_some(),
            clock_fault: self.clock_fault,
            actions,
        }
    }

    pub(crate) fn evaluate(&mut self, sample: Observation) -> (Outcome, Option<Action>) {
        if self.clock_fault || sample.now < self.last_at {
            self.clock_fault = true;
            return (Outcome::AlertOnly, None);
        }
        if sample.window != RecoveryWindow::Ready {
            if let Some(incident) = &mut self.incident {
                // A suspended interval cannot count toward continuous recovery.
                incident.recovery = None;
            }
            return (Outcome::Waiting, None);
        }

        let faults = sample.status_mask(Readiness::Failed);
        if self.incident.is_none() && faults != 0 {
            let Some(episode) = self.episode.checked_add(1) else {
                return (Outcome::AlertOnly, None);
            };
            self.episode = episode;
            self.incident = Some(Incident::default());
        }

        let Some(incident) = &mut self.incident else {
            let known = sample.services.iter().all(|status| status.is_known())
                && sample.disk.is_known()
                && sample.model.is_known();
            return (
                if known {
                    Outcome::Healthy
                } else {
                    Outcome::Waiting
                },
                None,
            );
        };
        // A quiescent ledger needs no writes. Keep a clock watermark while an
        // incident is active, including while its recovery evidence accumulates.
        self.last_at = sample.now;
        incident.faults_seen |= faults;
        incident.active_faults = faults;
        if let Some(update) = sample.update_failure {
            incident.failed_update = Some(update.generation);
        }
        if faults == 0 && incident.faults_seen & !sample.status_mask(Readiness::Passing) == 0 {
            let recovery = incident.recovery.get_or_insert(Recovery {
                boot: sample.boot,
                since: sample.now,
                last: sample.now,
            });
            if recovery.boot != sample.boot || sample.now - recovery.last > MAX_SAMPLE_GAP_S {
                recovery.boot = sample.boot;
                recovery.since = sample.now;
            }
            recovery.last = sample.now;
            return if sample.now - recovery.since >= RECOVERY_S {
                self.incident = None;
                (Outcome::Recovered, None)
            } else {
                (Outcome::Healthy, None)
            };
        }
        incident.recovery = None;
        if incident.failed_ladders >= FAILED_LADDER_LIMIT {
            return (Outcome::AlertOnly, None);
        }
        if faults == 0 || sample.now < incident.next_action {
            return (Outcome::Waiting, None);
        }
        let Some(action) = sample.next_action(incident) else {
            incident.failed_ladders = FAILED_LADDER_LIMIT;
            return (Outcome::AlertOnly, None);
        };
        let attempts = &mut incident.attempts[action.step()];
        attempts.count += 1;
        attempts.last = Some(Reservation {
            action,
            at: sample.now,
        });
        incident.next_action = sample.now.saturating_add(action.wait());
        if action == Action::SoftwareReboot {
            incident.failed_ladders = FAILED_LADDER_LIMIT;
        }
        (Outcome::Waiting, Some(action))
    }
}
