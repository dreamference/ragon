set -eu
stage=$(mktemp -d)
tar -xzf /tmp/ragon-remote-stage-x/stage.tgz -C "$stage" && rm -rf /tmp/ragon-remote-stage-x
manifest=/opt/ragon-relay/MANIFEST
if [ -f "$manifest" ]; then fresh=no; else
  fresh=yes; install -d -m 0755 /opt/ragon-relay; echo 'public_only=yes' > "$manifest"; fi
if ! command -v haproxy >/dev/null; then
  if command -v apt-get >/dev/null; then DEBIAN_FRONTEND=noninteractive apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -y -q haproxy; else dnf install -y -q haproxy; fi
  echo 'haproxy=installed' >> "$manifest"
elif [ "$fresh" = yes ]; then echo 'haproxy=present' >> "$manifest"; fi
haproxy -c -q -f "$stage"/haproxy.cfg
if ! command -v rsyslogd >/dev/null; then
  if command -v apt-get >/dev/null; then DEBIAN_FRONTEND=noninteractive apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -y -q rsyslog logrotate; else dnf install -y -q rsyslog logrotate; fi
  echo 'rsyslog=installed' >> "$manifest"
elif ! command -v logrotate >/dev/null; then
  if command -v apt-get >/dev/null; then DEBIAN_FRONTEND=noninteractive apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -y -q rsyslog logrotate; else dnf install -y -q rsyslog logrotate; fi
fi
old="$stage"/old-rules; mkdir -p "$old"
if [ -f /etc/rsyslog.d/48-ragon-relay-haproxy.conf ]; then cp -p /etc/rsyslog.d/48-ragon-relay-haproxy.conf "$old"/rsyslog; fi
if [ -f /etc/logrotate.d/ragon-relay-haproxy ]; then cp -p /etc/logrotate.d/ragon-relay-haproxy "$old"/logrotate; fi
restore_rules() {
  if [ -f "$old"/rsyslog ]; then cp -p "$old"/rsyslog /etc/rsyslog.d/48-ragon-relay-haproxy.conf;
  else rm -f /etc/rsyslog.d/48-ragon-relay-haproxy.conf; fi
  if [ -f "$old"/logrotate ]; then cp -p "$old"/logrotate /etc/logrotate.d/ragon-relay-haproxy;
  else rm -f /etc/logrotate.d/ragon-relay-haproxy; fi
}
if ! install -m 0644 "$stage"/rsyslog.conf /etc/rsyslog.d/48-ragon-relay-haproxy.conf || ! install -m 0644 "$stage"/logrotate.conf /etc/logrotate.d/ragon-relay-haproxy; then
  restore_rules; echo 'the log rules could not be written; the previous ones are back' >&2; exit 1; fi
if ! rsyslogd -N1 -q || ! logrotate -d /etc/logrotate.d/ragon-relay-haproxy >/dev/null 2>&1; then
  restore_rules; echo 'the log rules were refused; the previous ones are back' >&2; exit 1; fi
systemctl enable rsyslog >/dev/null 2>&1 || true
if ! systemctl restart rsyslog; then restore_rules; systemctl restart rsyslog || true; echo 'rsyslog did not restart; the previous log rules are back' >&2; exit 1; fi
[ -f /etc/haproxy/haproxy.cfg.ragon-orig ] || cp /etc/haproxy/haproxy.cfg /etc/haproxy/haproxy.cfg.ragon-orig 2>/dev/null || true
if ! grep -q 'ragon-public-route' /etc/haproxy/haproxy.cfg; then cp -p /etc/haproxy/haproxy.cfg /etc/haproxy/haproxy.cfg.ragon-prev; fi
id -u ragon-tunnel >/dev/null 2>&1 || useradd --system --create-home --home-dir /var/lib/ragon-tunnel --shell /usr/sbin/nologin ragon-tunnel
install -d -m 0700 -o ragon-tunnel /var/lib/ragon-tunnel/.ssh
before=$(sshd -T -C user=root,host=localhost,addr=127.0.0.1 2>/dev/null | sort)
install -m 0644 "$stage"/sshd-tunnel.conf /etc/ssh/sshd_config.d/ragon-tunnel.conf
sshd -t
after=$(sshd -T -C user=root,host=localhost,addr=127.0.0.1 2>/dev/null | sort)
if [ "$before" != "$after" ]; then rm -f /etc/ssh/sshd_config.d/ragon-tunnel.conf; echo 'the sshd drop-in changed settings beyond the tunnel account; undone' >&2; exit 1; fi
systemctl reload ssh 2>/dev/null || systemctl reload sshd
install -m 0644 "$stage"/haproxy.cfg /etc/haproxy/haproxy.cfg
systemctl enable haproxy
if ! systemctl restart haproxy; then
  cp -p /etc/haproxy/haproxy.cfg.ragon-prev /etc/haproxy/haproxy.cfg; systemctl restart haproxy || true
  echo 'haproxy did not start with the public route; the previous one is back' >&2; exit 1; fi
install -m 0600 -o ragon-tunnel "$stage"/authorized_keys /var/lib/ragon-tunnel/.ssh/authorized_keys
ports="80/tcp"; [ "$fresh" = no ] || ports="80/tcp 443/tcp"
if command -v ufw >/dev/null && ufw status | grep -q '^Status: active'; then
  for rule in $ports; do ufw allow "$rule" >/dev/null; done
  echo 'public_firewall=ufw' >> "$manifest"
elif command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null 2>&1; then
  for rule in $ports; do firewall-cmd --quiet --permanent --add-port="$rule"; done
  firewall-cmd --quiet --reload
  echo 'public_firewall=firewalld' >> "$manifest"
fi
rm -rf "$stage"
echo ragon-public-route-ready
