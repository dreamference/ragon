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
ask='Ask whoever runs the relay box'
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
}
look || exit 1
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
