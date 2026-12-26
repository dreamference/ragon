use ragon_supervisor::{firewall, json};

#[path = "../src/network_setup_windows.rs"]
mod network_setup_windows;

use json::Value;
use network_setup_windows::{Adapter, Category, ConnectionId, Prepared, Reconcile, Rule};

const WIRED_ADAPTER: &str = "11111111-1111-1111-1111-111111111111";
const WIRED_NETWORK: &str = "22222222-2222-2222-2222-222222222222";
const WIFI_ADAPTER: &str = "33333333-3333-3333-3333-333333333333";
const WIFI_NETWORK: &str = "44444444-4444-4444-4444-444444444444";
const OTHER_NETWORK: &str = "55555555-5555-5555-5555-555555555555";
const PROGRAM: &str = r"C:\Ragon\ragon-serve.exe";

fn rule() -> Rule {
    Rule::new("ragon-node", PROGRAM, 8000).unwrap()
}

fn wired() -> ConnectionId {
    ConnectionId::new(WIRED_ADAPTER, WIRED_NETWORK).unwrap()
}

fn wifi() -> ConnectionId {
    ConnectionId::new(WIFI_ADAPTER, WIFI_NETWORK).unwrap()
}

fn request(script: &str) -> Value {
    let line = script.lines().next().unwrap();
    let hex = line
        .strip_prefix("$setupInput = '")
        .unwrap()
        .strip_suffix('\'')
        .unwrap();
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|start| u8::from_str_radix(&hex[start..start + 2], 16).unwrap())
        .collect();
    json::parse(&String::from_utf8(bytes).unwrap()).unwrap()
}

fn string<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).unwrap().as_str().unwrap()
}

fn prepared(reconcile: Reconcile) -> Prepared {
    match reconcile {
        Reconcile::Change(prepared) => prepared,
        other => panic!("expected a prepared change, got {other:?}"),
    }
}

struct Link {
    adapter: &'static str,
    network: &'static str,
    alias: &'static str,
    wired: bool,
    online: bool,
    category: u8,
    rule: &'static str,
}

impl Link {
    fn observation(&self) -> String {
        format!(
            r#"{{"adapter":"{}","network":"{}","alias":"{}","name":"Test network","wired":{},"category":{},"rule":"{}","elevated":true}}"#,
            self.adapter, self.network, self.alias, self.wired, self.category, self.rule,
        )
    }
}

struct Host {
    links: [Link; 2],
    writes: Vec<(String, String)>,
    fail_rule: bool,
}

impl Host {
    fn new() -> Self {
        Self {
            links: [
                Link {
                    adapter: WIRED_ADAPTER,
                    network: WIRED_NETWORK,
                    alias: "Wired test adapter",
                    wired: true,
                    online: true,
                    category: 0,
                    rule: "absent",
                },
                Link {
                    adapter: WIFI_ADAPTER,
                    network: WIFI_NETWORK,
                    alias: "Wireless test adapter",
                    wired: false,
                    online: true,
                    category: 0,
                    rule: "absent",
                },
            ],
            writes: Vec::new(),
            fail_rule: false,
        }
    }

    fn run(&mut self, script: &str) -> Result<String, String> {
        let input = request(script);
        let operation = string(&input, "operation");
        if operation == "List" {
            let found: Vec<_> = self
                .links
                .iter()
                .filter(|link| link.online)
                .map(Link::observation)
                .collect();
            return Ok(format!("[{}]", found.join(",")));
        }
        let link = self.links.iter_mut().find(|link| {
            link.online
                && link.adapter == string(&input, "adapter")
                && link.network == string(&input, "network")
        });
        let Some(link) = link else {
            assert_eq!(
                operation, "Read",
                "an unknown connection must not be changed"
            );
            return Ok("null".into());
        };
        if operation == "Read" {
            return Ok(link.observation());
        }
        assert_eq!(string(&input, "alias"), link.alias);
        assert!(matches!(input.get("present"), Some(Value::Bool(false))));
        assert_eq!(
            input.get("category").and_then(Value::as_u64),
            Some(link.category.into())
        );
        assert_eq!(input.get("port").and_then(Value::as_u64), Some(8000));
        assert_eq!(string(&input, "program"), PROGRAM);
        assert!(string(&input, "ruleName").starts_with("Ragon-Node-ragon-node-TCP-Setup-"));
        self.writes.push((operation.into(), link.network.into()));
        match operation {
            "Private" => link.category = 1,
            "AddRule" if self.fail_rule => return Err("firewall write failed".into()),
            "AddRule" => link.rule = "exact",
            other => panic!("unexpected Windows operation {other}"),
        }
        Ok("null".into())
    }
}

#[test]
fn the_approved_model_rule_is_scoped_to_the_selected_interface() {
    let mut host = Host::new();
    let id = wired();
    {
        let mut adapter = Adapter(|script: &str| {
            let input = request(script);
            if string(&input, "operation") == "AddRule" {
                assert!(script.contains("-Profile $profile -InterfaceAlias $observed.alias"));
                assert!(script.contains("-LocalPort $request.port -Program $request.program"));
                assert!(script.contains("-Direction Inbound -Action Allow -Protocol TCP"));
                assert!(script.contains("-RemoteAddress LocalSubnet -EdgeTraversalPolicy Block"));
                assert!(!script.contains("Remove-NetFirewallRule"));
                assert!(!script.contains("Disable-NetAdapter"));
                assert!(!script.contains("NetRoute"));
            }
            host.run(script)
        });
        let inventory = adapter.connections().unwrap();
        assert_eq!(inventory.len(), 2);
        assert_eq!(inventory[0].id, id);
        let preview = adapter.preview(&id, &rule()).unwrap().unwrap();
        assert_eq!(preview.connection.alias, "Wired test adapter");
        assert_eq!(preview.rule.service(), "ragon-node");
        assert_eq!(preview.rule.program(), PROGRAM);
        assert_eq!(preview.rule.port(), 8000);
        assert_eq!(preview.connection.category.firewall_profile(), "Private");
        let before = prepared(adapter.prepare(&preview.approve().unwrap()).unwrap());
        assert_eq!(before.before().connection.category, Category::Public);
        assert!(!before.before().rule_already_present);
        adapter.apply(&before).unwrap();
    }
    assert_eq!(
        host.writes,
        [
            ("Private".to_owned(), WIRED_NETWORK.to_owned()),
            ("AddRule".to_owned(), WIRED_NETWORK.to_owned())
        ]
    );
    assert_eq!(host.links[1].category, 0);
    assert_eq!(host.links[1].rule, "absent");
}

#[test]
fn later_wired_notifications_require_the_approved_network_and_are_idempotent() {
    let mut host = Host::new();
    let other = ConnectionId::new(WIRED_ADAPTER, OTHER_NETWORK).unwrap();
    {
        let mut adapter = Adapter(|script: &str| host.run(script));
        let approved = adapter
            .preview(&wired(), &rule())
            .unwrap()
            .unwrap()
            .approve()
            .unwrap();
        assert_eq!(
            adapter.wired_event(&wired(), None).unwrap(),
            Reconcile::NeedsApproval
        );
        assert_eq!(
            adapter.wired_event(&other, Some(&approved)).unwrap(),
            Reconcile::NeedsApproval
        );
        assert!(adapter.preview(&other, &rule()).unwrap().is_none());
        let next = prepared(adapter.wired_event(&wired(), Some(&approved)).unwrap());
        adapter.apply(&next).unwrap();
        assert_eq!(
            adapter.wired_event(&wired(), Some(&approved)).unwrap(),
            Reconcile::Unchanged
        );
        assert_eq!(
            adapter.wired_event(&wired(), Some(&approved)).unwrap(),
            Reconcile::Unchanged
        );
    }
    assert_eq!(host.writes.len(), 2);
}

#[test]
fn a_new_alias_or_rule_conflict_never_grants_a_write() {
    let mut host = Host::new();
    let approval = {
        let mut adapter = Adapter(|script: &str| host.run(script));
        adapter
            .preview(&wired(), &rule())
            .unwrap()
            .unwrap()
            .approve()
            .unwrap()
    };
    host.links[0].alias = "Renamed adapter";
    {
        let mut adapter = Adapter(|script: &str| host.run(script));
        assert_eq!(
            adapter.prepare(&approval).unwrap(),
            Reconcile::NeedsApproval
        );
        assert_eq!(
            adapter.wired_event(&wired(), Some(&approval)).unwrap(),
            Reconcile::NeedsApproval
        );
    }
    host.links[0].rule = "conflict";
    let mut adapter = Adapter(|script: &str| host.run(script));
    assert!(
        adapter
            .preview(&wired(), &rule())
            .unwrap_err()
            .contains("conflicts")
    );
    assert!(host.writes.is_empty());
}

#[test]
fn independent_changes_after_preparation_stop_the_write() {
    let mut host = Host::new();
    let before = {
        let mut adapter = Adapter(|script: &str| host.run(script));
        let approved = adapter
            .preview(&wired(), &rule())
            .unwrap()
            .unwrap()
            .approve()
            .unwrap();
        prepared(adapter.prepare(&approved).unwrap())
    };
    host.links[0].category = 2;
    let mut adapter = Adapter(|script: &str| host.run(script));
    assert!(
        adapter
            .apply(&before)
            .unwrap_err()
            .contains("changed after preparation")
    );
    assert!(host.writes.is_empty());
}

#[test]
fn domain_stays_domain_and_wifi_does_not_authorize_a_wired_event() {
    let mut host = Host::new();
    host.links[0].category = 2;
    {
        let mut adapter = Adapter(|script: &str| host.run(script));
        let wifi_approval = adapter
            .preview(&wifi(), &rule())
            .unwrap()
            .unwrap()
            .approve()
            .unwrap();
        assert_eq!(
            adapter.wired_event(&wifi(), Some(&wifi_approval)).unwrap(),
            Reconcile::NeedsApproval
        );
        let domain = adapter.preview(&wired(), &rule()).unwrap().unwrap();
        assert_eq!(domain.connection.category.firewall_profile(), "Domain");
        let next = prepared(adapter.prepare(&domain.approve().unwrap()).unwrap());
        assert!(!next.changes_category());
        adapter.apply(&next).unwrap();
    }
    assert_eq!(host.links[0].category, 2);
    assert_eq!(
        host.writes,
        [("AddRule".to_owned(), WIRED_NETWORK.to_owned())]
    );
}

#[test]
fn a_retry_after_firewall_failure_keeps_the_first_category_change() {
    let mut host = Host::new();
    host.fail_rule = true;
    let approval = {
        let mut adapter = Adapter(|script: &str| host.run(script));
        let approval = adapter
            .preview(&wired(), &rule())
            .unwrap()
            .unwrap()
            .approve()
            .unwrap();
        let initial = prepared(adapter.prepare(&approval).unwrap());
        assert!(
            adapter
                .apply(&initial)
                .unwrap_err()
                .contains("firewall write failed")
        );
        assert_eq!(initial.before().connection.category, Category::Public);
        approval
    };
    host.fail_rule = false;
    {
        let mut adapter = Adapter(|script: &str| host.run(script));
        let retry = prepared(adapter.wired_event(&wired(), Some(&approval)).unwrap());
        assert!(!retry.changes_category());
        assert!(retry.creates_rule());
        adapter.apply(&retry).unwrap();
    }
    assert_eq!(
        host.writes.iter().filter(|(op, _)| op == "Private").count(),
        1
    );
    assert_eq!(host.links[0].rule, "exact");
}

#[test]
fn wifi_setup_does_not_preapprove_a_wired_network_connected_later() {
    let mut host = Host::new();
    host.links[0].online = false;
    let wifi_approval = {
        let mut adapter = Adapter(|script: &str| host.run(script));
        assert_eq!(adapter.connections().unwrap().len(), 1);
        assert!(adapter.preview(&wired(), &rule()).unwrap().is_none());
        let approved = adapter
            .preview(&wifi(), &rule())
            .unwrap()
            .unwrap()
            .approve()
            .unwrap();
        let initial = prepared(adapter.prepare(&approved).unwrap());
        adapter.apply(&initial).unwrap();
        approved
    };
    host.links[0].online = true;
    {
        let mut adapter = Adapter(|script: &str| host.run(script));
        assert_eq!(
            adapter.wired_event(&wired(), Some(&wifi_approval)).unwrap(),
            Reconcile::NeedsApproval
        );
        let preview = adapter.preview(&wired(), &rule()).unwrap().unwrap();
        assert_eq!(preview.connection.category, Category::Public);
        let approved = preview.approve().unwrap();
        let change = prepared(adapter.prepare(&approved).unwrap());
        adapter.apply(&change).unwrap();
    }
    assert!(host.links[1].online);
    assert_eq!(host.links[1].category, 1);
    assert_eq!(host.writes.len(), 4);
}
