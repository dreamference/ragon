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
echo '8fbaf4085cb98db91e5538b443941c3b097b56441c7d150e8c92618bf3b62c92  '"$stage"/netbird-relay | sha256sum -c --quiet -
install -d -m 0755 /opt/ragon-relay
manifest=/opt/ragon-relay/MANIFEST
ours=$(grep -x 'haproxy=installed' "$manifest" 2>/dev/null || true); : > "$manifest"
if [ -n "$ours" ] && command -v haproxy >/dev/null; then echo 'haproxy=installed' >> "$manifest"
elif command -v haproxy >/dev/null; then echo 'haproxy=present' >> "$manifest"; else
  DEBIAN_FRONTEND=noninteractive apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -y -q haproxy
  echo 'haproxy=installed' >> "$manifest"
fi
[ -f /etc/haproxy/haproxy.cfg.ragon-orig ] || cp /etc/haproxy/haproxy.cfg /etc/haproxy/haproxy.cfg.ragon-orig 2>/dev/null || true
install -m 0644 "$stage"/haproxy.cfg /etc/haproxy/haproxy.cfg
haproxy -c -q -f /etc/haproxy/haproxy.cfg
id -u ragon-relay >/dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin ragon-relay
install -m 0755 "$stage"/netbird-relay /opt/ragon-relay/netbird-relay
install -m 0644 -o ragon-relay "$stage"/relay.crt /opt/ragon-relay/relay.crt
install -m 0600 -o ragon-relay "$stage"/relay.key /opt/ragon-relay/relay.key
install -m 0600 -o root "$stage"/relay.env /opt/ragon-relay/relay.env
install -m 0644 "$stage"/ragon-relay.service /etc/systemd/system/ragon-relay.service
id -u ragon-tunnel >/dev/null 2>&1 || useradd --system --create-home --home-dir /var/lib/ragon-tunnel --shell /usr/sbin/nologin ragon-tunnel
install -d -m 0700 -o ragon-tunnel /var/lib/ragon-tunnel/.ssh
install -m 0600 -o ragon-tunnel "$stage"/authorized_keys /var/lib/ragon-tunnel/.ssh/authorized_keys
global_before=$(sshd -T -C user=root,host=localhost,addr=127.0.0.1 2>/dev/null | sort)
install -m 0644 "$stage"/sshd-tunnel.conf /etc/ssh/sshd_config.d/ragon-tunnel.conf
sshd -t
global_after=$(sshd -T -C user=root,host=localhost,addr=127.0.0.1 2>/dev/null | sort)
if [ "$global_before" != "$global_after" ]; then rm -f /etc/ssh/sshd_config.d/ragon-tunnel.conf; echo 'the sshd drop-in changed settings beyond the tunnel account; undone' >&2; exit 1; fi
systemctl reload ssh 2>/dev/null || systemctl reload sshd
systemctl daemon-reload
systemctl enable --now ragon-relay.service
systemctl restart ragon-relay.service
systemctl enable haproxy
systemctl restart haproxy
if command -v ufw >/dev/null && ufw status | grep -q '^Status: active'; then
  ufw allow 443/tcp >/dev/null
  ufw allow 33080/tcp >/dev/null
  ufw allow 33080/udp >/dev/null
  ufw allow 3478/udp >/dev/null
  echo 'firewall=ufw' >> "$manifest"
elif command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null 2>&1; then
  firewall-cmd --quiet --permanent --add-port=443/tcp
  firewall-cmd --quiet --permanent --add-port=33080/tcp
  firewall-cmd --quiet --permanent --add-port=33080/udp
  firewall-cmd --quiet --permanent --add-port=3478/udp
  firewall-cmd --quiet --reload
  echo 'firewall=firewalld' >> "$manifest"
fi
rm -rf "$stage"
echo ragon-box-ready
