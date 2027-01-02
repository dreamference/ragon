set -u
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
look removal || exit 1
failed=0
manifest=/opt/ragon-relay/MANIFEST
has() { grep -qx "$1" "$manifest" 2>/dev/null; }
systemctl disable --now ragon-relay.service 2>/dev/null
rm -f /etc/systemd/system/ragon-relay.service
systemctl daemon-reload
if [ -f /etc/haproxy/haproxy.cfg.ragon-orig ]; then mv -f /etc/haproxy/haproxy.cfg.ragon-orig /etc/haproxy/haproxy.cfg || failed=1; fi
if has haproxy=installed; then
  systemctl disable --now haproxy 2>/dev/null
  if command -v apt-get >/dev/null; then DEBIAN_FRONTEND=noninteractive apt-get purge -y -q haproxy >/dev/null || failed=1; else dnf remove -y -q haproxy >/dev/null || failed=1; fi
else systemctl restart haproxy 2>/dev/null; fi
if has firewall=ufw; then
  ufw delete allow 443/tcp >/dev/null 2>&1
  ufw delete allow 33080/tcp >/dev/null 2>&1
  ufw delete allow 33080/udp >/dev/null 2>&1
  ufw delete allow 3478/udp >/dev/null 2>&1
elif has firewall=firewalld; then
  firewall-cmd --quiet --permanent --remove-port=443/tcp
  firewall-cmd --quiet --permanent --remove-port=33080/tcp
  firewall-cmd --quiet --permanent --remove-port=33080/udp
  firewall-cmd --quiet --permanent --remove-port=3478/udp
  firewall-cmd --quiet --reload
fi
rm -f /etc/ssh/sshd_config.d/ragon-tunnel.conf
sshd -t && { systemctl reload ssh 2>/dev/null || systemctl reload sshd; } || failed=1
pkill -u ragon-tunnel 2>/dev/null; userdel -r ragon-tunnel 2>/dev/null
userdel ragon-relay 2>/dev/null
if [ "$failed" -ne 0 ]; then
  echo 'the box is not clean yet; run the removal again' >&2
  find /opt/ragon-relay -mindepth 1 ! -name MANIFEST -exec rm -rf {} +
  exit 1
fi
rm -rf /opt/ragon-relay
echo ragon-box-removed
