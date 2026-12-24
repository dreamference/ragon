//! Alerts of Admin mode (specs/DREAMFERENCE_RAGON_ADMIN_UI.md row A36; RQ-20.1, RQ-20.2, RQ-34.2):
//! the five kinds, the dashboard list, which kinds also go to the admin's paired phone, and the
//! phone quiet hours. The monitor is a trait so the tests mock it; the stored choice is a plain
//! value the primary keeps wherever A14's seams keep admin state. These are the PHONE quiet hours;
//! the background quiet hours of RQ-62.2 are a different setting (§10).

use serde_json::{Value, json};

/// The kinds, in dashboard order; the ids match `ragon-node-monitor`'s `alerts::KINDS`.
pub const KINDS: [&str; 5] = [
    "node-down",
    "disk-full",
    "memory-pressure",
    "backup-failed",
    "update-failed",
];

/// Every sentence this module says (English source; A3 takes the keys over in one step).
pub mod text {
    pub const BAD_KIND: &str = "admin.alerts.badKind";
    pub const BAD_CHANNEL: &str = "admin.alerts.badChannel";
    pub const BAD_TIME: &str = "admin.alerts.badTime";
    pub const QUIET_PAIR: &str = "admin.alerts.quietPair";

    pub fn english(key: &str) -> &'static str {
        match key {
            BAD_KIND => "That is not an alert kind.",
            BAD_CHANNEL => "Choose the dashboard, or the dashboard and the phone.",
            BAD_TIME => "Phone quiet hours are times like 22:00.",
            QUIET_PAIR => "Give both the start and the end of the phone quiet hours, or neither.",
            "admin.alerts.node-down" => "{node} is down.",
            "admin.alerts.disk-full" => "The disk on {node} is nearly full.",
            "admin.alerts.memory-pressure" => "{node} is short of memory.",
            "admin.alerts.backup-failed" => "The last backup on {node} failed.",
            "admin.alerts.update-failed" => "The last update on {node} failed.",
            _ => "",
        }
    }
}

/// One active alert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    pub kind: String,
    pub node: String,
    pub node_name: String,
    pub detail: String,
}

/// What the monitor says, per node (mocked in tests).
pub trait Monitor: Send + Sync {
    fn active(&self) -> Vec<Alert>;
}

/// Where an alert goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Dashboard,
    DashboardAndPhone,
}

impl Channel {
    fn parse(s: &str) -> Option<Channel> {
        match s {
            "dashboard" => Some(Channel::Dashboard),
            "dashboard and phone" | "dashboardAndPhone" => Some(Channel::DashboardAndPhone),
            _ => None,
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Channel::Dashboard => "dashboard",
            Channel::DashboardAndPhone => "dashboard and phone",
        }
    }
}

/// The stored choice: a channel per kind (dashboard by default) and optional phone quiet hours,
/// minutes after midnight, `from == to` meaning an empty window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    channels: [Channel; 5],
    quiet: Option<(u32, u32)>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { channels: [Channel::Dashboard; 5], quiet: None }
    }
}

fn parse_time(s: &str) -> Option<u32> {
    let (h, m) = s.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

fn clock(min: u32) -> String {
    format!("{:02}:{:02}", min / 60, min % 60)
}

impl Settings {
    /// Apply an `alerts.set` input; on error nothing changes and the text key is returned.
    /// Kinds are the five ids as keys; unknown keys are refused. `quietFrom`/`quietTo` both given
    /// set the window, both empty strings clear it, one alone is refused.
    pub fn set(&mut self, inputs: &Value) -> Result<(), &'static str> {
        let obj = inputs.as_object().ok_or(text::BAD_KIND)?;
        let mut next = self.clone();
        for (k, v) in obj {
            if k == "quietFrom" || k == "quietTo" {
                continue;
            }
            let i = KINDS.iter().position(|x| x == k).ok_or(text::BAD_KIND)?;
            next.channels[i] = v.as_str().and_then(Channel::parse).ok_or(text::BAD_CHANNEL)?;
        }
        let get = |k: &str| match obj.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.as_str())),
            Some(_) => Err(text::BAD_TIME),
        };
        match (get("quietFrom")?, get("quietTo")?) {
            (None, None) => {}
            (Some(""), Some("")) => next.quiet = None,
            (Some(a), Some(b)) => {
                next.quiet = Some((
                    parse_time(a).ok_or(text::BAD_TIME)?,
                    parse_time(b).ok_or(text::BAD_TIME)?,
                ));
            }
            _ => return Err(text::QUIET_PAIR),
        }
        *self = next;
        Ok(())
    }

    pub fn channel_of(&self, kind: &str) -> Channel {
        KINDS.iter().position(|x| *x == kind).map_or(Channel::Dashboard, |i| self.channels[i])
    }

    /// Whether `minute` (after midnight) is inside the phone quiet hours; a window past midnight
    /// (22:00 to 07:00) wraps.
    pub fn is_quiet(&self, minute: u32) -> bool {
        match self.quiet {
            None => false,
            Some((a, b)) if a == b => false,
            Some((a, b)) if a < b => minute >= a && minute < b,
            Some((a, b)) => minute >= a || minute < b,
        }
    }

    /// The stored choice as the `alerts.set` answer (RQ-20.2).
    pub fn to_json(&self) -> Value {
        let mut o = serde_json::Map::new();
        for (k, c) in KINDS.iter().zip(self.channels) {
            o.insert((*k).into(), json!(c.as_str()));
        }
        let (from, to) = self.quiet.map_or((String::new(), String::new()), |(a, b)| (clock(a), clock(b)));
        o.insert("quietFrom".into(), json!(from));
        o.insert("quietTo".into(), json!(to));
        Value::Object(o)
    }

    /// Loads `admin-alerts.json` from `<home>/.local/state/dreamference/admin-alerts.json` if present.
    pub fn load_from_home(home: &std::path::Path) -> Option<Settings> {
        let path = home.join(".local/state/dreamference/admin-alerts.json");
        let raw = std::fs::read_to_string(path).ok()?;
        let doc: Value = serde_json::from_str(&raw).ok()?;
        let obj = doc.as_object()?;
        let mut flat = serde_json::Map::new();
        if let Some(channels) = obj.get("channels").and_then(Value::as_object) {
            for (k, v) in channels {
                if KINDS.contains(&k.as_str()) {
                    flat.insert(k.clone(), v.clone());
                }
            }
        }
        for k in KINDS {
            if let Some(v) = obj.get(k) {
                flat.insert(k.into(), v.clone());
            }
        }
        let qf = obj.get("quietFrom").and_then(Value::as_str).unwrap_or("");
        let qt = obj.get("quietTo").and_then(Value::as_str).unwrap_or("");
        if !qf.is_empty() && !qt.is_empty() {
            flat.insert("quietFrom".into(), json!(qf));
            flat.insert("quietTo".into(), json!(qt));
        }
        let mut settings = Settings::default();
        settings.set(&Value::Object(flat)).ok()?;
        Some(settings)
    }

    /// Whether a monitor component event may be delivered to the phone at `minute`.
    pub fn allows_component(&self, component: &str, minute: u32) -> bool {
        if self.is_quiet(minute) {
            return false;
        }
        match kind_of_monitor_component(component) {
            Some(kind) => self.channel_of(kind) == Channel::DashboardAndPhone,
            None => true,
        }
    }

    /// Whether a notice about a service that Ragon repairs may go to the phone at `now`, when the
    /// monitor stored it at `stored` (both Unix seconds). With every kind on the dashboard alone the
    /// phone is muted. A failed repair (`urgent`) does not wait for the end of the quiet hours. The
    /// monitor holds the others back itself, so one from just before they began still goes out.
    pub fn allows_repair(&self, urgent: bool, stored: i64, now: i64) -> bool {
        let quiet = |at: i64| self.is_quiet(at.div_euclid(60).rem_euclid(24 * 60) as u32);
        let just_before = !quiet(stored) && (0..=300).contains(&(now - stored));
        self.channels.contains(&Channel::DashboardAndPhone)
            && (urgent || !quiet(now) || just_before)
    }
}

/// Maps a `ragon-node-monitor` component name to one of the five Admin alert kinds, if applicable.
pub fn kind_of_monitor_component(component: &str) -> Option<&'static str> {
    if matches!(component, "liveness" | "reach" | "node-down") {
        Some("node-down")
    } else if component == "disk-full" || component == "disk" || component.starts_with("disk:") {
        Some("disk-full")
    } else if matches!(component, "psi" | "mem_available" | "memory" | "memory-pressure") {
        Some("memory-pressure")
    } else if component == "backup-failed" || component == "backup" || component.starts_with("backup:") {
        Some("backup-failed")
    } else if component == "update-failed" || component == "update" || component.starts_with("update:") {
        Some("update-failed")
    } else {
        None
    }
}

/// The dashboard list (RQ-20.1): the active alerts, kinds in dashboard order, then by node name,
/// each with its sentence.
pub fn list(monitor: &dyn Monitor) -> Value {
    let mut all = monitor.active();
    all.retain(|a| KINDS.contains(&a.kind.as_str()));
    all.sort_by_key(|a| (KINDS.iter().position(|k| *k == a.kind), a.node_name.clone()));
    let rows: Vec<Value> = all
        .iter()
        .map(|a| {
            let key = format!("admin.alerts.{}", a.kind);
            json!({
                "kind": a.kind,
                "node": a.node,
                "message": text::english(&key).replace("{node}", &a.node_name),
                "detail": a.detail,
            })
        })
        .collect();
    json!({ "alerts": rows })
}

/// The alerts to send to the phone at `minute`: those whose kind is set to "dashboard and phone",
/// none inside the quiet hours (RQ-20.2).
pub fn for_phone(monitor: &dyn Monitor, settings: &Settings, minute: u32) -> Vec<Alert> {
    if settings.is_quiet(minute) {
        return Vec::new();
    }
    monitor
        .active()
        .into_iter()
        .filter(|a| settings.channel_of(&a.kind) == Channel::DashboardAndPhone)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mock(Vec<Alert>);
    impl Monitor for Mock {
        fn active(&self) -> Vec<Alert> {
            self.0.clone()
        }
    }
    fn alert(kind: &str, name: &str) -> Alert {
        Alert { kind: kind.into(), node: format!("id-{name}"), node_name: name.into(), detail: "d".into() }
    }

    #[test]
    fn the_list_holds_all_five_kinds_in_order_with_sentences() {
        let m = Mock(vec![
            alert("update-failed", "b"),
            alert("node-down", "b"),
            alert("backup-failed", "a"),
            alert("memory-pressure", "a"),
            alert("disk-full", "a"),
            alert("bogus", "a"),
        ]);
        let v = list(&m);
        let kinds: Vec<_> = v["alerts"].as_array().unwrap().iter().map(|r| r["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, KINDS);
        assert_eq!(v["alerts"][0]["message"], "b is down.");
        assert_eq!(v["alerts"][4]["message"], "The last update on b failed.");
    }

    #[test]
    fn an_empty_monitor_lists_nothing() {
        assert_eq!(list(&Mock(vec![])), json!({"alerts": []}));
    }

    #[test]
    fn the_phone_choice_is_per_kind_and_defaults_to_dashboard() {
        let mut s = Settings::default();
        let m = Mock(vec![alert("disk-full", "a"), alert("node-down", "a")]);
        assert!(for_phone(&m, &s, 600).is_empty());
        s.set(&json!({"node-down": "dashboard and phone"})).unwrap();
        let sent = for_phone(&m, &s, 600);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].kind, "node-down");
        assert_eq!(s.to_json()["node-down"], "dashboard and phone");
        assert_eq!(s.to_json()["disk-full"], "dashboard");
    }

    #[test]
    fn quiet_hours_silence_the_phone_and_wrap_past_midnight() {
        let mut s = Settings::default();
        s.set(&json!({"node-down": "dashboard and phone", "quietFrom": "22:00", "quietTo": "07:00"})).unwrap();
        let m = Mock(vec![alert("node-down", "a")]);
        assert!(for_phone(&m, &s, 23 * 60).is_empty());
        assert!(for_phone(&m, &s, 3 * 60).is_empty());
        assert!(for_phone(&m, &s, 7 * 60).len() == 1);
        assert!(for_phone(&m, &s, 21 * 60 + 59).len() == 1);
        // The dashboard list is not touched by the phone's quiet hours.
        assert_eq!(list(&m)["alerts"].as_array().unwrap().len(), 1);
        assert_eq!(s.to_json()["quietFrom"], "22:00");
    }

    #[test]
    fn a_same_day_window_and_clearing_it() {
        let mut s = Settings::default();
        s.set(&json!({"quietFrom": "09:00", "quietTo": "17:30"})).unwrap();
        assert!(s.is_quiet(9 * 60) && s.is_quiet(17 * 60 + 29));
        assert!(!s.is_quiet(17 * 60 + 30) && !s.is_quiet(8 * 60));
        s.set(&json!({"quietFrom": "", "quietTo": ""})).unwrap();
        assert!(!s.is_quiet(12 * 60));
        assert_eq!(s.to_json()["quietFrom"], "");
    }

    #[test]
    fn bad_input_is_refused_and_changes_nothing() {
        let mut s = Settings::default();
        let before = s.clone();
        for bad in [
            json!({"fire": "dashboard"}),
            json!({"node-down": "sms"}),
            json!({"node-down": "dashboard and phone", "quietFrom": "22:00"}),
            json!({"quietFrom": "25:00", "quietTo": "07:00"}),
            json!({"quietFrom": "9:00", "quietTo": "07:00"}),
            json!({"quietFrom": 5, "quietTo": "07:00"}),
            json!("x"),
        ] {
            assert!(s.set(&bad).is_err(), "{bad}");
            assert_eq!(s, before);
        }
    }

    #[test]
    fn repair_notices_keep_to_the_mute_and_only_a_failed_repair_breaks_the_quiet_hours() {
        let mut settings = Settings::default();
        settings
            .set(&json!({"quietFrom": "22:00", "quietTo": "07:00"}))
            .unwrap();
        let at = |hour: i64, minute: i64| 20_000 * 86_400 + hour * 3600 + minute * 60;
        assert!(
            !settings.allows_repair(true, at(12, 0), at(12, 0)),
            "a muted phone hears nothing"
        );
        settings
            .set(&json!({"disk-full": "dashboard and phone"}))
            .unwrap();
        assert!(settings.allows_repair(false, at(12, 0), at(12, 0)));
        assert!(!settings.allows_repair(false, at(23, 0), at(23, 0)));
        assert!(settings.allows_repair(true, at(23, 0), at(23, 0)));
        assert!(
            settings.allows_repair(false, at(21, 59), at(22, 1)),
            "stored just before"
        );
        assert!(!settings.allows_repair(false, at(21, 0), at(22, 1)));
    }
}
