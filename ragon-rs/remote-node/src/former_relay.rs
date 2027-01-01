//! The relay service of a box set up before the product's rename.
//!
//! The product never moves it: whoever runs the box does that by hand, and the way back needs the
//! old files. So every change of the box looks first, and refuses when the relay still runs there
//! or a move is not finished. The Python has the same texts
//! (`dreamference/remote/remote_former_relay.py`), and the fixtures of the tests hold both to one
//! wording.

/// What a script of the box prints before the sentence that says why it changed nothing.
const REFUSED_MARK: &str = "ragon-box-refused ";

/// Prints each former service whose unit and MANIFEST are wholly those of that setup, so a relay
/// the box's owner installed is never taken for one.
const FIND: &str = r#"former_relays() {
  wanted='#
[Unit]
Description=
After=network-online.target
Wants=network-online.target

[Service]
User=@
EnvironmentFile=/opt/@/relay.env
ExecStart=/opt/@/netbird-relay
  --listen-address :33080
  --exposed-address @
  --tls-cert-file /opt/@/relay.crt
  --tls-key-file /opt/@/relay.key
  --enable-stun
  --stun-ports 3478
  --health-listen-address 127.0.0.1:9000
Restart=always
RestartSec=5
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes

[Install]
WantedBy=multi-user.target'
  for unit in /etc/systemd/system/*.service; do
    name=${unit##*/}
    name=${name%.service}
    record=/opt/$name/MANIFEST
    case $name in ragon-relay|*[!a-z0-9-]*) continue;; esac
    [ -f "$unit" ] && [ ! -L "$unit" ] && [ -f "$record" ] || continue
    grep -qxE 'haproxy=(installed|present)' "$record" || continue
    if grep -qvxE 'haproxy=(installed|present)|firewall=(ufw|firewalld)' "$record"; then continue; fi
    seen=$(sed -e '1s/^# Written by `[a-z]*-admin remote setup` on the [A-Za-z]* node (REMOTE_ACCESS .*3)\.$/#/' \
      -e 's/^Description=[A-Za-z]* remote access: NetBird relay and STUN$/Description=/' \
      -e 's#rels://[A-Za-z0-9.-]*:33080#@#' -e "s|/opt/$name/|/opt/@/|g" -e "s|^User=$name\$|User=@|" \
      -e 's/ --/\n  --/g' "$unit")
    [ "$seen" != "$wanted" ] || echo "$name.service"
  done
}"#;

/// Root's look before a change. It holds the lock of a move by hand until the script ends, so
/// neither starts while the other is at work.
const LOOK: &str = r#"ask='Ask whoever runs the relay box'
refused() { echo "ragon-box-refused $1; nothing on the box was changed."; return 1; }
look() {
  keep=/var/lib/ragon-relay-move state=
  if ! { exec 9</etc/systemd/system && flock -n 9; } 2>/dev/null; then
    refused 'Another change of the relay on this box is at work. Run this again when it has finished'
    return
  fi
  { read -r state <"$keep/state"; } 2>/dev/null || :
  case $state in moved|back) ;; *)
    if find "$keep" -mindepth 1 2>/dev/null | grep -q .; then state=unfinished; fi;;
  esac
  link=/etc/systemd/system/multi-user.target.wants/ragon-relay-move.service
  if [ "$state" = unfinished ] || [ -e "$link" ] || [ -L "$link" ]; then
    refused "The move of the relay on this box to its new service is not finished. $ask to finish it first"
    return
  fi
  set -- $(former_relays)
  if [ $# -gt 1 ]; then
    refused "This box has more than one former relay service ($*). $ask which one is in use"
    return
  fi
  [ $# -eq 1 ] || return 0
  case $(systemctl is-active "$1"):$(systemctl is-enabled "$1" 2>/dev/null) in
    inactive:disabled|failed:disabled) return 0;;
  esac
  refused "The relay on this box still runs under its former service, $1. $ask to move it first"
}"#;

/// The states of haproxy and the relay, one a line, then each former service with its own.
const STATES: &str = r#"systemctl is-active haproxy ragon-relay.service
for unit in $(former_relays); do echo "$unit $(systemctl is-active "$unit")"; done"#;

/// The functions of a script that changes the box; it calls `look` first.
pub(crate) fn look() -> String {
    format!("{FIND}\n{LOOK}")
}

/// The root script that only looks.
pub fn look_script() -> String {
    format!("set -u\n{}\nlook\n", look())
}

/// The command that prints the states [`states`] reads.
pub(crate) fn states_command() -> String {
    format!("{FIND}\n{STATES}")
}

/// The sentence of a box that refused, from what its script printed.
pub fn refused(stdout: &str) -> Option<String> {
    stdout.lines().find_map(|line| line.strip_prefix(REFUSED_MARK)).map(|sentence| sentence.trim().to_string())
}

/// The states of `haproxy`, of `relay` and of each former service under its own name; None when
/// the answer is not the command's.
pub(crate) fn states(stdout: &str) -> Option<Vec<(String, String)>> {
    let lines: Vec<Vec<&str>> = stdout.lines().map(|line| line.split_whitespace().collect()).collect();
    let [haproxy, relay, former @ ..] = &lines[..] else { return None };
    let ([haproxy], [relay]) = (&haproxy[..], &relay[..]) else { return None };
    let mut units = vec![("haproxy".to_string(), haproxy.to_string()), ("relay".to_string(), relay.to_string())];
    for line in former {
        let [name, state] = line[..] else { return None };
        units.push((name.to_string(), state.to_string()));
    }
    Some(units)
}

/// Whether haproxy and exactly one relay service run, whichever name it has.
pub fn units_ok(units: &[(String, String)]) -> bool {
    let active = |haproxy: bool| units.iter().filter(|(name, state)| (name == "haproxy") == haproxy && state == "active").count();
    active(true) == 1 && active(false) == 1
}

/// What to do about a former service that runs, or None when none does.
pub fn advice(units: &[(String, String)]) -> Option<String> {
    let running: Vec<&str> = units
        .iter()
        .filter(|(name, state)| name != "haproxy" && name != "relay" && state == "active")
        .map(|(name, _)| name.as_str())
        .collect();
    (!running.is_empty()).then(|| {
        format!(
            "{} is the relay's former service. Ask whoever runs the relay box to move it; setup, renewal and removal wait for that.",
            running.join(" ")
        )
    })
}
