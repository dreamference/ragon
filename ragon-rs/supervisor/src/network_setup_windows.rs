//! Windows network setup adapter. Callers hold the host-setup lock, collect local
//! approval, and journal the prepared before-state before applying it.

use crate::firewall::{PROFILES, service_name_ok, tcp_rule_name};
use crate::json::{Value, parse};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionId {
    adapter: String,
    network: String,
}

impl ConnectionId {
    pub fn new(adapter: &str, network: &str) -> Result<Self, String> {
        fn guid(value: &str) -> Result<String, String> {
            let bytes = value.as_bytes();
            if bytes.len() == 36
                && bytes.iter().enumerate().all(|(i, b)| match i {
                    8 | 13 | 18 | 23 => *b == b'-',
                    _ => b.is_ascii_hexdigit(),
                })
                && bytes.iter().any(|b| *b != b'0' && *b != b'-')
            {
                return Ok(value.to_ascii_lowercase());
            }
            Err("invalid Windows network or adapter GUID".into())
        }
        Ok(Self {
            adapter: guid(adapter)?,
            network: guid(network)?,
        })
    }

    pub fn adapter(&self) -> &str {
        &self.adapter
    }

    pub fn network(&self) -> &str {
        &self.network
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Public,
    Private,
    Domain,
}

impl Category {
    fn number(self) -> u64 {
        match self {
            Self::Public => 0,
            Self::Private => 1,
            Self::Domain => 2,
        }
    }

    pub fn firewall_profile(self) -> &'static str {
        match self {
            Self::Public | Self::Private => PROFILES[0],
            Self::Domain => PROFILES[1],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connection {
    pub id: ConnectionId,
    pub alias: String,
    pub name: String,
    pub wired: bool,
    pub category: Category,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    service: String,
    program: String,
    port: u16,
}

impl Rule {
    pub fn new(service: &str, program: &str, port: u16) -> Result<Self, String> {
        let path = program.as_bytes();
        let local_program = path.len() > 3
            && path[0].is_ascii_alphabetic()
            && &path[1..3] == b":\\"
            && program.to_ascii_lowercase().ends_with(".exe")
            && !program[3..].contains([':', '*', '?', '[', ']', '%', '\r', '\n', '\0']);
        if !service_name_ok(service) || !local_program || port == 0 {
            return Err("invalid service, executable or port for Windows setup rule".into());
        }
        Ok(Self {
            service: service.into(),
            program: program.into(),
            port,
        })
    }

    pub fn service(&self) -> &str {
        &self.service
    }

    pub fn program(&self) -> &str {
        &self.program
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub connection: Connection,
    pub rule: Rule,
    pub rule_name: String,
    pub rule_already_present: bool,
    pub elevated: bool,
}

impl Preview {
    /// Call from the local confirmation path after displaying the full preview.
    pub fn approve(&self) -> Result<Approval, String> {
        if !self.elevated {
            return Err("Windows network setup requires administrator privileges".into());
        }
        Ok(Approval(self.clone()))
    }
}

/// Persist only in the protected host setup record, using validated values on reload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approval(Preview);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reconcile {
    NeedsApproval,
    Unchanged,
    Change(Prepared),
}

/// Holds the exact observed before-state that the caller journals before applying.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prepared(Preview);

impl Prepared {
    pub fn before(&self) -> &Preview {
        &self.0
    }

    pub fn changes_category(&self) -> bool {
        self.0.connection.category == Category::Public
    }

    pub fn creates_rule(&self) -> bool {
        !self.0.rule_already_present
    }
}

/// `run` is the caller's protected Windows PowerShell runner. The adapter sends fixed
/// operations with typed parameters and expects UTF-8 output. Tests replace only that runner.
pub struct Adapter<R>(pub R);

impl<R: FnMut(&str) -> Result<String, String>> Adapter<R> {
    pub fn connections(&mut self) -> Result<Vec<Connection>, String> {
        let value = self.run("List", Vec::new())?;
        value
            .as_array()
            .ok_or("invalid Windows connection list")?
            .iter()
            .map(connection)
            .collect()
    }

    pub fn preview(
        &mut self,
        selected: &ConnectionId,
        rule: &Rule,
    ) -> Result<Option<Preview>, String> {
        let rule_name = rule_name(&rule.service, selected);
        let value = self.run("Read", parameters(selected, rule, &rule_name))?;
        if value.is_null() {
            return Ok(None);
        }
        let observed = connection(&value)?;
        if observed.id != *selected {
            return Err("Windows returned a different connection".into());
        }
        let present = match field(&value, "rule")? {
            "absent" => false,
            "exact" => true,
            _ => return Err("Windows setup rule conflicts with an existing rule".into()),
        };
        Ok(Some(Preview {
            connection: observed,
            rule: rule.clone(),
            rule_name,
            rule_already_present: present,
            elevated: boolean(&value, "elevated")?,
        }))
    }

    /// Initial confirmation uses the exact displayed before-state.
    pub fn prepare(&mut self, approval: &Approval) -> Result<Reconcile, String> {
        let approved = &approval.0;
        let current = self.preview(&approved.connection.id, &approved.rule)?;
        Ok(match current {
            Some(current) if current == *approved => changes(current),
            _ => Reconcile::NeedsApproval,
        })
    }

    /// A wired notification selects a connection for re-reading. Only an existing
    /// approval for this exact connection and scope can authorize reconciliation.
    pub fn wired_event(
        &mut self,
        selected: &ConnectionId,
        approval: Option<&Approval>,
    ) -> Result<Reconcile, String> {
        let Some(Approval(approved)) = approval else {
            return Ok(Reconcile::NeedsApproval);
        };
        if approved.connection.id != *selected || !approved.connection.wired {
            return Ok(Reconcile::NeedsApproval);
        }
        let Some(current) = self.preview(selected, &approved.rule)? else {
            return Ok(Reconcile::NeedsApproval);
        };
        let observed = &current.connection;
        let original = &approved.connection;
        if !current.elevated
            || !observed.wired
            || observed.alias != original.alias
            || observed.name != original.name
            || (observed.category != original.category
                && !(original.category == Category::Public
                    && observed.category == Category::Private))
        {
            return Ok(Reconcile::NeedsApproval);
        }
        Ok(changes(current))
    }

    pub fn apply(&mut self, prepared: &Prepared) -> Result<(), String> {
        let before = prepared.before();
        let selected = &before.connection.id;
        let rule = &before.rule;
        if self.preview(selected, rule)?.as_ref() != Some(before) {
            return Err("Windows network setup changed after preparation".into());
        }
        let target = match before.connection.category {
            Category::Public => Category::Private,
            other => other,
        };
        let mutate = |category: Category| {
            let mut fields = parameters(selected, rule, &before.rule_name);
            fields.extend([
                ("alias".into(), Value::str(&before.connection.alias)),
                ("name".into(), Value::str(&before.connection.name)),
                ("wired".into(), Value::Bool(before.connection.wired)),
                ("category".into(), Value::num(category.number() as f64)),
                ("present".into(), Value::Bool(before.rule_already_present)),
            ]);
            fields
        };
        if prepared.changes_category() {
            self.run("Private", mutate(Category::Public))?;
        }
        if prepared.creates_rule() {
            self.run("AddRule", mutate(target))?;
        }
        let mut after = before.clone();
        after.connection.category = target;
        after.rule_already_present = true;
        if self.preview(selected, rule)?.as_ref() != Some(&after) {
            return Err("Windows network setup could not verify the category and rule".into());
        }
        Ok(())
    }

    fn run(&mut self, operation: &str, fields: Vec<(String, Value)>) -> Result<Value, String> {
        ask(&mut self.0, include_str!("network_setup_windows.ps1"), operation, fields)
    }
}

/// Runs a setup script with its request in `$setupInput`: hexadecimal, so that no value is ever read
/// as PowerShell.
pub fn ask(
    run: &mut dyn FnMut(&str) -> Result<String, String>,
    script: &str,
    operation: &str,
    mut fields: Vec<(String, Value)>,
) -> Result<Value, String> {
    use std::fmt::Write as _;
    fields.push(("operation".into(), Value::str(operation)));
    let mut bytes = String::new();
    for byte in Value::Object(fields).to_json().bytes() {
        let _ = write!(bytes, "{byte:02x}");
    }
    parse(run(&format!("$setupInput = '{bytes}'\n{script}"))?.trim())
}

pub fn rule_name(service: &str, selected: &ConnectionId) -> String {
    format!("{}-Setup-{}-{}", tcp_rule_name(service), selected.adapter, selected.network)
}

fn changes(current: Preview) -> Reconcile {
    if current.connection.category != Category::Public && current.rule_already_present {
        Reconcile::Unchanged
    } else {
        Reconcile::Change(Prepared(current))
    }
}

fn parameters(selected: &ConnectionId, rule: &Rule, name: &str) -> Vec<(String, Value)> {
    vec![
        ("adapter".into(), Value::str(&selected.adapter)),
        ("network".into(), Value::str(&selected.network)),
        ("program".into(), Value::str(&rule.program)),
        ("port".into(), Value::num(f64::from(rule.port))),
        ("ruleName".into(), Value::str(name)),
    ]
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("invalid Windows network setup field {key}"))
}

fn boolean(value: &Value, key: &str) -> Result<bool, String> {
    match value.get(key) {
        Some(Value::Bool(value)) => Ok(*value),
        _ => Err(format!("invalid Windows network setup field {key}")),
    }
}

fn connection(value: &Value) -> Result<Connection, String> {
    let alias = field(value, "alias")?;
    if alias.is_empty() || alias.contains(['*', '?', '[', ']', '\r', '\n', '\0']) {
        return Err("Windows interface alias cannot be used as an exact firewall filter".into());
    }
    let category = match value.get("category") {
        Some(Value::Number(category)) if *category == 0.0 => Category::Public,
        Some(Value::Number(category)) if *category == 1.0 => Category::Private,
        Some(Value::Number(category)) if *category == 2.0 => Category::Domain,
        _ => return Err("unknown Windows network category".into()),
    };
    Ok(Connection {
        id: ConnectionId::new(field(value, "adapter")?, field(value, "network")?)?,
        alias: alias.into(),
        name: field(value, "name")?.into(),
        wired: boolean(value, "wired")?,
        category,
    })
}
