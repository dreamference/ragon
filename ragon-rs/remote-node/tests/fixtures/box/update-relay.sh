set -eu
former_relays() {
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
}
refused() {
  echo "ragon-box-refused The relay on the box was left as it is because $1:" \
    "ask the administrator of the relay box $2."
  return 1
}
look() {
  keep=/var/lib/ragon-relay-move state= change=${1:-}
  if ! { exec 9</etc/systemd/system && flock -n 9; } 2>/dev/null; then
    refused 'another change of it is at work' 'when that is finished'
    return
  fi
  { read -r state <"$keep/state"; } 2>/dev/null || :
  case $state in moved|back) ;; *)
    if find "$keep" -mindepth 1 2>/dev/null | grep -q .; then state=unfinished; fi;;
  esac
  link=/etc/systemd/system/multi-user.target.wants/ragon-relay-move.service
  if [ "$state" = unfinished ] || [ -e "$link" ] || [ -L "$link" ]; then
    refused 'its move to its new service is not finished' 'to finish it first'
    return
  fi
  if [ "$state:$change" = moved:removal ]; then
    refused 'it was moved by hand and the way back still needs its files' 'to give up the way back first'
    return
  fi
  set -- $(former_relays)
  if [ $# -gt 1 ]; then
    refused "it has more than one former service ($*)" 'to leave only the one in use'
    return
  fi
  [ $# -eq 1 ] || return 0
  # A former service that is off was moved only when a finished move says so.
  case $state:$(systemctl is-active "$1"):$(systemctl is-enabled "$1" 2>/dev/null) in
    moved:inactive:disabled|moved:failed:disabled) return 0;;
    moved:*)
      refused "it was moved but its former service ($1) is running or enabled at boot" \
        'to switch the former service off'
      return;;
  esac
  refused "it was set up under its former service, $1, and was not moved" 'to move it first'
}
look || { rm -rf /tmp/ragon-remote-stage-00112233445566778899aabbccddeeff; exit 1; }
stage=$(mktemp -d)
tar -xzf /tmp/ragon-remote-stage-00112233445566778899aabbccddeeff/stage.tgz -C "$stage" && rm -rf /tmp/ragon-remote-stage-00112233445566778899aabbccddeeff
install -m 0644 -o ragon-relay "$stage"/relay.crt /opt/ragon-relay/relay.crt
install -m 0600 -o ragon-relay "$stage"/relay.key /opt/ragon-relay/relay.key
install -m 0644 "$stage"/ragon-relay.service /etc/systemd/system/ragon-relay.service
systemctl daemon-reload
systemctl restart ragon-relay.service
sleep 3
systemctl is-active --quiet ragon-relay.service
rm -rf "$stage"
echo ragon-box-ready
