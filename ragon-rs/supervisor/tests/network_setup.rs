use ragon_supervisor::firewall;

#[test]
fn the_approved_model_rule_is_scoped_to_the_selected_interface() {
    let program = r"C:\Ragon\ragon-serve.exe";
    let script = firewall::install_script("ragon-node", r"C:\Ragon\ragon.exe", program, 8000);
    let rule = script
        .split("; ")
        .find(|part| part.starts_with("New-NetFirewallRule -Name 'Ragon-Node-ragon-node-TCP'"))
        .expect("model rule");
    assert!(rule.contains("-InterfaceAlias 'Wired test adapter'"), "{rule}");
    assert!(rule.contains("-Profile Private "), "{rule}");
    assert!(rule.contains("-LocalPort 8000 "), "{rule}");
    assert!(rule.contains(&format!("-Program '{program}' ")), "{rule}");
}
