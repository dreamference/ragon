//! The firewall of Windows knows a program by its path (§7 of the spec, tracker #217), and every kept
//! version has a path of its own. So each rule for a program at an old path gets a copy for the same
//! program of every kept version, made with that version and removed with it. The rules themselves stay
//! as they are, which is why the undo has nothing to repair. All of this happens while nothing is
//! stopped: an update that cannot make the rules ends there, and a rollback needs none.
//!
//! The supervisor makes rules too, for its own path, when somebody runs `ragon server sidecar firewall`
//! on a machine that is set up. Such a rule has no copy at the old path. When its version goes, it is
//! pointed at the installed one, and by the undo at the old path.

use crate::command_line::below;
use crate::{Layout, Result};
use std::path::{Path, PathBuf};

/// The start of the name of every copy. After it come the version and the name of the rule. The
/// supervisor proves a confined sidecar by the rules `Ragon-Node-*-SC-*-block-*` for its program, and
/// removes those that start with `Ragon-Node-<service>-SC-`: a copy has to be among the first and not
/// among the second (its test `the_copies_for_a_kept_version_prove_its_sidecar`).
const KEPT: &str = "Ragon-Node-Kept-";

/// A rule for one program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    /// Its own name, which no other rule has; not the one that a person sees.
    pub name: String,
    /// Without variables such as `%ProgramFiles%`.
    pub program: String,
}

/// One change of the firewall.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// A new rule `name` for `program`, in everything else as the rule `from`.
    Copy {
        from: String,
        name: String,
        program: String,
    },
    /// The rule stays but for its program.
    Point {
        name: String,
        program: String,
    },
    Remove {
        name: String,
    },
}

/// The firewall of Windows, or a stand-in.
pub trait Rules {
    /// The machine's own rules that name a program. Those of a group policy are not among them.
    fn all(&self) -> Result<Vec<Rule>>;
    /// Every step in this order, up to the first that fails.
    fn change(&self, steps: &[Step]) -> Result<()>;
}

pub(crate) struct Firewall<'a> {
    pub layout: &'a Layout,
    pub rules: &'a dyn Rules,
}

impl Firewall<'_> {
    /// Whatever the firewall says about a program of the generation `from`, or at an old path, it says
    /// about the same program of the generation `to` as well. Repeatable.
    pub fn open(&self, from: Option<&Path>, to: &Path) -> Result<()> {
        let all = self.rules.all()?;
        let mut steps: Vec<Step> = all
            .iter()
            .filter(|rule| in_folder(to, &rule.program).is_some())
            .map(|rule| Step::Remove {
                name: rule.name.clone(),
            })
            .collect();
        let mut found: Vec<(&Rule, &str, PathBuf)> = all
            .iter()
            .filter_map(|rule| {
                let program = match from {
                    Some(from) => join(to, in_folder(from, &rule.program)?),
                    None => self.find_old(to, &rule.program)?,
                };
                Some((
                    rule,
                    from.map_or(&*rule.name, |from| original(from, rule)),
                    program,
                ))
            })
            .collect();
        // The supervisor's own rule is newer than the copy of the one it replaced.
        found.sort_by_key(|(rule, original, _)| (rule.name != *original, rule.name.clone()));
        let mut made: Vec<String> = Vec::new();
        for (rule, original, program) in found {
            let name = format!("{}{original}", prefix(to));
            if !made.contains(&name) {
                steps.push(Step::Copy {
                    from: rule.name.clone(),
                    name: name.clone(),
                    program: text(&program)?,
                });
                made.push(name);
            }
        }
        self.apply(&steps)
    }

    /// The generations `gone` go away: their copies are removed, and any other rule for them is pointed
    /// at the generation `to`, or at the old path. Repeatable.
    pub fn close(&self, gone: &[PathBuf], to: Option<&Path>) -> Result<()> {
        let mut steps = Vec::new();
        for rule in self.rules.all()? {
            let Some((folder, rest)) = gone
                .iter()
                .find_map(|folder| Some((folder, in_folder(folder, &rule.program)?)))
            else {
                continue;
            };
            let place = match to {
                Some(to) => Some(join(to, rest)),
                None => self.to_old(rest),
            };
            steps.push(match place {
                Some(place) if original(folder, &rule) == rule.name => Step::Point {
                    program: text(&place)?,
                    name: rule.name,
                },
                _ => Step::Remove { name: rule.name },
            });
        }
        self.apply(&steps)
    }

    /// Changes the firewall and reads it again.
    fn apply(&self, steps: &[Step]) -> Result<()> {
        if steps.is_empty() {
            return Ok(());
        }
        self.rules.change(steps)?;
        let now = self.rules.all()?;
        for step in steps {
            let (Step::Copy { name, program, .. } | Step::Point { name, program }) = step else {
                continue;
            };
            let there =
                |rule: &Rule| rule.name == *name && below(program, &rule.program) == Some("");
            if !now.iter().any(there) {
                return Err(format!("the firewall did not take its rule {name}"));
            }
        }
        Ok(())
    }

    /// The program at an old path, in the generation `to`. A link to an old path counts as well:
    /// `C:\Ragon\bin` is one.
    fn find_old(&self, to: &Path, program: &str) -> Option<PathBuf> {
        let find = |program: &str| {
            self.layout.old.iter().find_map(|old| {
                let rest = below(old.path.to_str()?, program)?;
                Some(join(&to.join(&old.name), rest))
            })
        };
        let real = || Path::new(program).canonicalize().ok();
        find(program).or_else(|| find(real()?.to_str()?))
    }

    /// The old path of a program, from its path below a generation.
    fn to_old(&self, rest: &str) -> Option<PathBuf> {
        self.layout
            .old
            .iter()
            .find_map(|old| Some(join(&old.path, below(&old.name, rest)?)))
    }
}

/// The path of `program` below `folder`, but not `folder` itself.
fn in_folder<'a>(folder: &Path, program: &'a str) -> Option<&'a str> {
    below(folder.to_str()?, program).filter(|rest| !rest.is_empty())
}

/// Joining an empty path would add a separator.
fn join(folder: &Path, rest: &str) -> PathBuf {
    if rest.is_empty() {
        folder.into()
    } else {
        folder.join(rest)
    }
}

fn prefix(generation: &Path) -> String {
    let id = generation.file_name().unwrap_or_default();
    format!("{KEPT}{}-", id.to_string_lossy())
}

/// The name of the rule that `rule`, for a program of `generation`, is a copy of; its own if of none.
fn original<'a>(generation: &Path, rule: &'a Rule) -> &'a str {
    rule.name
        .strip_prefix(&prefix(generation))
        .unwrap_or(&rule.name)
}

fn text(path: &Path) -> Result<String> {
    let text = path.to_str().map(str::to_owned);
    text.ok_or_else(|| format!("{} is not text", path.display()))
}

#[cfg(windows)]
pub(crate) use windows::Defender;

#[cfg(windows)]
mod windows {
    use super::{Result, Rule, Rules, Step};
    use serde_json::{Value, json};
    use std::io::Write;
    use std::path::Path;
    use std::process::{Command, Stdio};

    /// The names and programs go in and out as JSON of ASCII alone, so no code page changes them.
    const ALL: &str = r"
$rules = @(Get-NetFirewallApplicationFilter -PolicyStore PersistentStore | Where-Object { $_.Program -match '[\\/]' } |
    ForEach-Object { @{ name = $_.InstanceID; program = [Environment]::ExpandEnvironmentVariables($_.Program) } })
$text = ConvertTo-Json -Compress -InputObject $rules
[Console]::Out.Write([regex]::Replace($text, '[^\x20-\x7e]', { param($found) '\u{0:x4}' -f [int][char]$found.Value }))";
    /// A name is no pattern. A rule that is gone already needs no removal.
    const CHANGE: &str = r"
$store = @{ PolicyStore = 'PersistentStore' }
foreach ($step in @([Console]::In.ReadToEnd() | ConvertFrom-Json | ForEach-Object { $_ })) {
    try {
        $name = [WildcardPattern]::Escape($step.name)
        if ($step.kind -eq 'copy') {
            Copy-NetFirewallRule @store -Name ([WildcardPattern]::Escape($step.from)) -NewName $step.name
        }
        if ($step.kind -eq 'remove') {
            Get-NetFirewallRule @store -Name $name -ErrorAction SilentlyContinue | Remove-NetFirewallRule
        } else {
            Set-NetFirewallRule @store -Name $name -Program $step.program
        }
    } catch {
        [Console]::Error.Write('rule ' + $step.name + ': ' + ($_.Exception.Message -replace '\s+', ' '))
        exit 1
    }
}";

    /// The firewall of this machine.
    pub(crate) struct Defender;

    impl Rules for Defender {
        fn all(&self) -> Result<Vec<Rule>> {
            let found: Vec<Value> = serde_json::from_str(&run(ALL, "")?)
                .map_err(|error| format!("the firewall: {error}"))?;
            let text = |rule: &Value, key: &str| rule[key].as_str().unwrap_or_default().to_owned();
            let rules = found.iter().map(|rule| Rule {
                name: text(rule, "name"),
                program: text(rule, "program"),
            });
            Ok(rules.collect())
        }

        fn change(&self, steps: &[Step]) -> Result<()> {
            let steps: Vec<Value> = steps
                .iter()
                .map(|step| match step {
                    Step::Copy {
                        from,
                        name,
                        program,
                    } => json!({ "kind": "copy", "from": from, "name": name, "program": program }),
                    Step::Point { name, program } => {
                        json!({ "kind": "point", "name": name, "program": program })
                    }
                    Step::Remove { name } => json!({ "kind": "remove", "name": name }),
                })
                .collect();
            run(CHANGE, &ascii(&json!(steps).to_string())).map(|_| ())
        }
    }

    fn ascii(json: &str) -> String {
        let mut text = String::new();
        for unit in json.encode_utf16() {
            match u8::try_from(unit) {
                Ok(letter) if letter.is_ascii() => text.push(letter.into()),
                _ => text.push_str(&format!("\\u{unit:04x}")),
            }
        }
        text
    }

    fn run(script: &str, input: &str) -> Result<String> {
        let failed = |why: &dyn std::fmt::Display| format!("the firewall: {why}");
        let root = std::env::var_os("SystemRoot").filter(|root| std::path::Path::new(root).is_absolute()).ok_or("%SystemRoot% is not set to a full path")?;
        let program = Path::new(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let script = format!(
            "$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'{script}"
        );
        let mut child = Command::new(program)
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            // Of a newer PowerShell that started this program: its modules do not load in this one.
            .env_remove("PSModulePath")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| failed(&error))?;
        if let Some(mut pipe) = child.stdin.take() {
            // A script that ended early says why itself.
            let _ = pipe.write_all(input.as_bytes());
        }
        let done = child.wait_with_output().map_err(|error| failed(&error))?;
        if done.status.success() {
            return Ok(String::from_utf8_lossy(&done.stdout).into_owned());
        }
        Err(failed(&String::from_utf8_lossy(&done.stderr).trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Folders, Installed, Old};
    use std::cell::RefCell;

    const CURRENT: &str = r"C:\Program Files\Ragon\current";
    const KEPT_AT: &str = r"C:\Program Files\Ragon-Generations";
    const WEB: &str = "Ragon-Node-ragon-node-Web";
    const BLOCKS: [&str; 2] = [
        "Ragon-Node-ragon-node-SC-netbird-server-block-inbound.0a1b",
        "Ragon-Node-ragon-node-SC-netbird-server-block-outbound.0a1b",
    ];

    /// A firewall. It takes no change when it is `broken`, and drops every one silently when `deaf`.
    #[derive(Default)]
    struct Table {
        rules: RefCell<Vec<Rule>>,
        broken: bool,
        deaf: bool,
    }

    impl Rules for Table {
        fn all(&self) -> Result<Vec<Rule>> {
            Ok(self.rules.borrow().clone())
        }
        fn change(&self, steps: &[Step]) -> Result<()> {
            if self.broken {
                return Err("the firewall is off".into());
            }
            if self.deaf {
                return Ok(());
            }
            let mut rules = self.rules.borrow_mut();
            for step in steps {
                match step {
                    Step::Copy {
                        from,
                        name,
                        program,
                    } => {
                        assert!(rules.iter().any(|rule| rule.name == *from), "{from}");
                        assert!(!rules.iter().any(|rule| rule.name == *name), "{name}");
                        rules.push(Rule {
                            name: name.clone(),
                            program: program.clone(),
                        });
                    }
                    Step::Point { name, program } => {
                        let rule = rules.iter_mut().find(|rule| rule.name == *name);
                        rule.unwrap().program = program.clone();
                    }
                    Step::Remove { name } => rules.retain(|rule| rule.name != *name),
                }
            }
            Ok(())
        }
    }

    impl Table {
        fn add(&self, name: &str, program: &str) {
            self.rules.borrow_mut().push(Rule {
                name: name.into(),
                program: program.into(),
            });
        }
        /// The names of the rules for a program, with either kind of slash.
        fn of(&self, program: &str) -> Vec<String> {
            let rules = self.rules.borrow();
            let same = rules
                .iter()
                .filter(|rule| below(program, &rule.program) == Some(""));
            let mut names: Vec<_> = same.map(|rule| rule.name.clone()).collect();
            names.sort();
            names
        }
    }

    fn node() -> (Layout, Table) {
        let table = Table::default();
        table.add(WEB, &format!(r"{CURRENT}\bin\ragon.exe"));
        for name in BLOCKS {
            table.add(name, &format!(r"{CURRENT}\bin\netbird-server.exe"));
        }
        table.add("Somebody", r"C:\Program Files\Ragon\current-tools\x.exe");
        let folders = Folders {
            generations: KEPT_AT.into(),
            state: r"C:\ProgramData\Ragon-Update".into(),
        };
        let layout = Layout {
            old: vec![Old::new(CURRENT.into(), "node")],
            ..Layout::windows(&folders, &Installed::default())
        };
        (layout, table)
    }

    fn kept(id: &str) -> PathBuf {
        Path::new(KEPT_AT).join(id)
    }

    fn program(id: &str, name: &str) -> String {
        format!(r"{KEPT_AT}\{id}\node\bin\{name}")
    }

    #[test]
    fn every_kept_version_has_the_rules_and_the_undo_leaves_what_was_there() {
        let (layout, table) = node();
        let before = table.all().unwrap();
        let rules: &dyn Rules = &table;
        let firewall = Firewall {
            layout: &layout,
            rules,
        };
        firewall.open(None, &kept("1")).unwrap();
        // A second time, as after an interruption.
        firewall.open(None, &kept("1")).unwrap();
        firewall.open(Some(&kept("1")), &kept("2")).unwrap();
        for id in ["1", "2"] {
            assert_eq!(
                table.of(&program(id, "ragon.exe")),
                [format!("Ragon-Node-Kept-{id}-{WEB}")]
            );
            // The supervisor starts a confined sidecar only with both blocks for its own path.
            let blocks = BLOCKS.map(|name| format!("Ragon-Node-Kept-{id}-{name}"));
            assert_eq!(table.of(&program(id, "netbird-server.exe")), blocks);
        }
        assert_eq!(table.all().unwrap().len(), 4 + 3 + 3);

        firewall.close(&[kept("1")], Some(&kept("2"))).unwrap();
        assert!(table.of(&program("1", "ragon.exe")).is_empty());
        assert_eq!(table.of(&program("2", "ragon.exe")).len(), 1);
        firewall.close(&[kept("2")], None).unwrap();
        firewall.close(&[kept("2")], None).unwrap();
        assert_eq!(table.all().unwrap(), before);
    }

    #[test]
    fn a_rule_that_the_supervisor_made_for_a_kept_version_outlives_it() {
        let (layout, table) = node();
        let rules: &dyn Rules = &table;
        let firewall = Firewall {
            layout: &layout,
            rules,
        };
        firewall.open(None, &kept("1")).unwrap();
        // `ragon server sidecar firewall` of version 1 makes its rules again under a new name.
        let new = BLOCKS.map(|name| name.replace("0a1b", "2c3d"));
        table
            .rules
            .borrow_mut()
            .retain(|rule| !rule.name.starts_with("Ragon-Node-ragon-node-SC-"));
        for name in &new {
            table.add(name, &program("1", "netbird-server.exe"));
        }
        firewall.open(Some(&kept("1")), &kept("2")).unwrap();
        let copies = table.of(&program("2", "netbird-server.exe"));
        for name in &new {
            assert!(copies.contains(&format!("Ragon-Node-Kept-2-{name}")));
        }
        firewall.close(&[kept("1")], Some(&kept("2"))).unwrap();
        firewall.close(&[kept("2")], None).unwrap();
        assert_eq!(table.of(&format!(r"{CURRENT}\bin\netbird-server.exe")), new);
        assert_eq!(table.all().unwrap().len(), 2 + 2);
    }

    #[test]
    fn a_firewall_that_takes_no_rule_is_an_error() {
        for (broken, deaf, words) in [
            (true, false, "the firewall is off"),
            (false, true, "did not take its rule Ragon-Node-Kept-1-"),
        ] {
            let (layout, table) = node();
            let table = Table {
                broken,
                deaf,
                ..table
            };
            let firewall = Firewall {
                layout: &layout,
                rules: &table,
            };
            let why = firewall.open(None, &kept("1")).unwrap_err();
            assert!(why.contains(words), "{why}");
        }
    }
}
