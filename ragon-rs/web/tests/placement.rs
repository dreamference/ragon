//! Placement in Admin mode (row A47, T40, RQ-46.1, RQ-46.2): the reason shown for each placement of
//! a mocked fleet matches the rule that decided it. No node, no store and no network: the fleet is
//! a table in the test, standing in for the SINGLE_ENDPOINT rules until they land.

use std::collections::HashMap;
use std::sync::Mutex;

use ragon_web_server::admin::placement::Action;
use ragon_web_server::admin::placement::NodeFacts;
use ragon_web_server::admin::placement::PlacementStore;
use ragon_web_server::admin::placement::Placed;
use ragon_web_server::admin::placement::Recorded;
use ragon_web_server::admin::placement::Reserved;
use ragon_web_server::admin::placement::Rule;
use ragon_web_server::admin::placement::SetError;
use ragon_web_server::admin::placement::Skip;
use ragon_web_server::admin::placement::Task;
use ragon_web_server::admin::placement::Why;
use ragon_web_server::admin::placement::place;
use ragon_web_server::admin::placement::set;
use ragon_web_server::admin::placement::show;
use ragon_web_server::admin::placement::skip_key;
use ragon_web_server::admin::placement::text;
use ragon_web_server::admin::placement::why_key;
use ragon_web_server::admin::Directory;
use serde_json::json;

fn node(id: &str, busy: u32) -> NodeFacts {
    NodeFacts {
        id: id.into(),
        name: format!("name-{id}"),
        rule: Rule::default(),
        drained: false,
        healthy: true,
        sessions_total: 4,
        sessions_busy: busy,
        lru_age_s: Some(10.0),
        ttft_ms: Some(100.0),
        models: vec!["m".into()],
        max_context: 1000,
    }
}

fn task(key: &str) -> Task {
    Task {
        key: key.into(),
        user: "ann".into(),
        groups: vec!["team".into()],
        model: "m".into(),
        tokens: 10,
        interactive: true,
        waited_s: 0.0,
        holder_wait_s: 0.0,
    }
}

fn run(t: &Task, nodes: &[NodeFacts], table: &[(&str, &str)]) -> Placed {
    let table: HashMap<String, String> = table.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    place(t, nodes, &table)
}

fn skip_of(placed: &Placed, id: &str) -> Option<Skip> {
    placed.skipped.iter().find(|(n, _)| n == id).map(|(_, s)| *s)
}

#[test]
fn a_new_task_goes_to_the_node_with_most_free_sessions() {
    let p = run(&task("k"), &[node("a", 3), node("b", 1)], &[]);
    assert_eq!((p.action, p.node.as_deref(), p.why), (Action::New, Some("b"), Why::BestScore));
}

#[test]
fn a_task_returns_to_its_holder_when_it_has_a_seat() {
    let p = run(&task("k"), &[node("a", 0), node("b", 3)], &[("k", "b")]);
    assert_eq!((p.action, p.node.as_deref(), p.why), (Action::Sticky, Some("b"), Why::Holder));
}

#[test]
fn a_busy_holder_is_waited_for_then_left() {
    let nodes = [node("a", 0), node("b", 4)];
    let p = run(&task("k"), &nodes, &[("k", "b")]);
    assert_eq!((p.action, p.why), (Action::Wait, Why::HolderBusy));
    assert!((p.wait_s - 5.0).abs() < 1e-9);
    let mut late = task("k");
    late.holder_wait_s = 5.0;
    let p = run(&late, &nodes, &[("k", "b")]);
    assert_eq!((p.action, p.node.as_deref(), p.why), (Action::Moved, Some("a"), Why::HolderUnavailable));
}

#[test]
fn a_drained_holder_is_left_at_once_and_named_as_drained() {
    let mut b = node("b", 0);
    b.drained = true;
    let p = run(&task("k"), &[node("a", 2), b], &[("k", "b")]);
    assert_eq!((p.action, p.node.as_deref(), p.why), (Action::Moved, Some("a"), Why::HolderUnavailable));
    assert_eq!(skip_of(&p, "b"), Some(Skip::Drained));
}

#[test]
fn a_node_that_does_not_accept_is_skipped_for_that_rule() {
    let mut a = node("a", 0);
    a.rule.accepts = false;
    let p = run(&task("k"), &[a, node("b", 3)], &[]);
    assert_eq!((p.node.as_deref(), p.why), (Some("b"), Why::BestScore));
    assert_eq!(skip_of(&p, "a"), Some(Skip::NotAccepting));
}

#[test]
fn a_reserved_node_takes_its_group_and_its_user_and_nobody_else() {
    let mut a = node("a", 0);
    a.rule.reserved_for = Some(Reserved::Group("team".into()));
    let b = node("b", 3);
    let p = run(&task("k"), &[a.clone(), b.clone()], &[]);
    assert_eq!(p.node.as_deref(), Some("a"));
    let mut other = task("k");
    other.groups = vec!["guests".into()];
    let p = run(&other, &[a.clone(), b.clone()], &[]);
    assert_eq!(p.node.as_deref(), Some("b"));
    assert_eq!(skip_of(&p, "a"), Some(Skip::Reserved));
    a.rule.reserved_for = Some(Reserved::User("ann".into()));
    assert_eq!(run(&task("k"), &[a.clone(), b.clone()], &[]).node.as_deref(), Some("a"));
    other.user = "bob".into();
    assert_eq!(skip_of(&run(&other, &[a, b], &[]), "a"), Some(Skip::Reserved));
}

#[test]
fn only_reserved_nodes_for_someone_else_refuse_instead_of_queueing() {
    let mut a = node("a", 0);
    a.rule.reserved_for = Some(Reserved::User("zed".into()));
    let p = run(&task("k"), &[a], &[]);
    assert_eq!((p.action, p.node, p.why), (Action::Refuse, None, Why::NoNodeAllowed));
}

#[test]
fn a_drained_fleet_queues_because_a_drain_passes() {
    let mut a = node("a", 0);
    a.drained = true;
    let p = run(&task("k"), &[a], &[]);
    assert_eq!((p.action, p.why), (Action::Queue, Why::NoSeat));
}

#[test]
fn a_full_fleet_queues_and_names_each_node_as_full() {
    let p = run(&task("k"), &[node("a", 4), node("b", 4)], &[]);
    assert_eq!((p.action, p.why), (Action::Queue, Why::NoSeat));
    assert_eq!(skip_of(&p, "a"), Some(Skip::Full));
    assert_eq!(skip_of(&p, "b"), Some(Skip::Full));
}

#[test]
fn batch_cannot_take_the_last_seat_until_it_has_waited_a_minute() {
    let nodes = [node("a", 3)];
    let mut t = task("k");
    t.interactive = false;
    assert_eq!(run(&t, &nodes, &[]).why, Why::NoSeat);
    t.waited_s = 60.0;
    assert_eq!(run(&t, &nodes, &[]).node.as_deref(), Some("a"));
}

#[test]
fn an_unknown_model_and_a_too_long_task_are_refused_with_their_own_reasons() {
    let mut t = task("k");
    t.model = "zzz".into();
    assert_eq!(run(&t, &[node("a", 0)], &[]).why, Why::ModelNotFound);
    let mut t = task("k");
    t.tokens = 5000;
    assert_eq!(run(&t, &[node("a", 0)], &[]).why, Why::ContextTooLong);
}

#[test]
fn an_unhealthy_node_is_skipped_and_ties_go_to_the_longest_idle_then_id() {
    let mut a = node("a", 1);
    a.healthy = false;
    let mut b = node("b", 1);
    b.lru_age_s = Some(5.0);
    let c = node("c", 1);
    let p = run(&task("k"), &[a, b, c], &[]);
    assert_eq!(p.node.as_deref(), Some("c"));
    assert_eq!(skip_of(&p, "a"), Some(Skip::Unhealthy));
}

/// T40: every placement of a mocked fleet, its reason text is the text of the rule that decided it.
#[test]
fn t40_the_reason_shown_matches_the_rule_that_decided_it() {
    let mut drained = node("d", 0);
    drained.drained = true;
    let mut closed = node("c", 0);
    closed.rule.accepts = false;
    let mut reserved = node("r", 0);
    reserved.rule.reserved_for = Some(Reserved::Group("staff".into()));
    let open = node("o", 2);
    let fleet = vec![drained, closed, reserved, open];
    let recorded: Vec<Recorded> = ["one", "two"]
        .iter()
        .map(|key| Recorded { key: (*key).into(), placed: run(&task(key), &fleet, &[]) })
        .collect();

    struct Mock(Vec<NodeFacts>, Vec<Recorded>);
    impl PlacementStore for Mock {
        fn nodes(&self) -> Vec<NodeFacts> {
            self.0.clone()
        }
        fn recent(&self) -> Vec<Recorded> {
            self.1.clone()
        }
        fn set_rule(&self, _node: &str, _rule: Rule) -> Result<(), String> {
            Ok(())
        }
        fn groups(&self) -> Vec<String> {
            vec![]
        }
    }
    let shown = show(&Mock(fleet, recorded));
    let recent = shown["recent"].as_array().unwrap();
    assert_eq!(recent.len(), 2);
    for row in recent {
        assert_eq!(row["node"], "name-o");
        assert_eq!(row["why"], why_key(Why::BestScore));
        assert_eq!(row["text"], text(why_key(Why::BestScore)));
        let skipped: HashMap<String, String> = row["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| (s["node"].as_str().unwrap().to_string(), s["text"].as_str().unwrap().to_string()))
            .collect();
        assert_eq!(skipped["name-d"], text(skip_key(Skip::Drained)));
        assert_eq!(skipped["name-c"], text(skip_key(Skip::NotAccepting)));
        assert_eq!(skipped["name-r"], text(skip_key(Skip::Reserved)));
        assert!(!row.to_string().contains("\"d\""), "ids stay out");
    }
    let nodes = shown["nodes"].as_array().unwrap();
    assert_eq!(nodes[0]["drained"], true);
    assert_eq!(nodes[1]["accepts"], false);
    assert_eq!(nodes[2]["reservedFor"], json!({ "kind": "group", "name": "staff" }));
    assert_eq!(nodes[3]["reservedFor"], serde_json::Value::Null);
}

#[test]
fn every_reason_and_skip_key_has_a_sentence() {
    for why in [
        Why::Holder, Why::HolderBusy, Why::BestScore, Why::HolderUnavailable,
        Why::NoSeat, Why::ModelNotFound, Why::ContextTooLong, Why::NoNodeAllowed,
    ] {
        assert!(!text(why_key(why)).is_empty());
    }
    for skip in [
        Skip::Unhealthy, Skip::Drained, Skip::NotAccepting, Skip::Reserved,
        Skip::WrongModel, Skip::TooLong, Skip::Full,
    ] {
        assert!(!text(skip_key(skip)).is_empty());
    }
}

struct Store(Mutex<Vec<(String, Rule)>>);
impl PlacementStore for Store {
    fn nodes(&self) -> Vec<NodeFacts> {
        vec![node("a", 0)]
    }
    fn recent(&self) -> Vec<Recorded> {
        vec![]
    }
    fn set_rule(&self, node: &str, rule: Rule) -> Result<(), String> {
        self.0.lock().unwrap().push((node.into(), rule));
        Ok(())
    }
    fn groups(&self) -> Vec<String> {
        vec!["team".into()]
    }
}
struct People;
impl Directory for People {
    fn role_of(&self, username: &str) -> Option<String> {
        (username == "ann").then(|| "user".to_string())
    }
}

#[test]
fn placement_set_stores_a_checked_rule_and_refuses_the_rest() {
    let store = Store(Mutex::new(vec![]));
    let ok = set(&store, &People, &json!({ "node": "name-a", "accepts": false, "reservedFor": { "group": "team" } })).unwrap();
    assert_eq!(ok["reservedFor"], json!({ "kind": "group", "name": "team" }));
    assert_eq!(
        store.0.lock().unwrap()[0],
        ("a".to_string(), Rule { accepts: false, reserved_for: Some(Reserved::Group("team".into())) })
    );
    assert!(set(&store, &People, &json!({ "node": "name-a", "accepts": true, "reservedFor": { "user": "ann" } })).is_ok());
    let cases = [
        (json!({ "node": "nope", "accepts": true }), SetError::UnknownNode),
        (json!({ "accepts": true }), SetError::UnknownNode),
        (json!({ "node": "name-a" }), SetError::BadAccepts),
        (json!({ "node": "name-a", "accepts": "yes" }), SetError::BadAccepts),
        (json!({ "node": "name-a", "accepts": true, "reservedFor": "team" }), SetError::BadReserved),
        (json!({ "node": "name-a", "accepts": true, "reservedFor": { "group": "team", "user": "ann" } }), SetError::BadReserved),
        (json!({ "node": "name-a", "accepts": true, "reservedFor": { "group": "" } }), SetError::BadReserved),
        (json!({ "node": "name-a", "accepts": true, "reservedFor": { "group": "x\ny" } }), SetError::BadReserved),
        (json!({ "node": "name-a", "accepts": true, "reservedFor": { "group": "ghosts" } }), SetError::UnknownGroup),
        (json!({ "node": "name-a", "accepts": true, "reservedFor": { "user": "eve" } }), SetError::UnknownUser),
    ];
    let before = store.0.lock().unwrap().len();
    for (inputs, error) in cases {
        assert_eq!(set(&store, &People, &inputs), Err(error), "{inputs}");
    }
    assert_eq!(store.0.lock().unwrap().len(), before, "a refused set stores nothing");
}
