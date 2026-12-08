set -eu
stage=$(mktemp -d)
tar -xzf /tmp/ragon-stage-x/stage.tgz -C "$stage" && rm -rf /tmp/ragon-stage-x
manifest=/opt/ragon-relay/MANIFEST
if [ -f "$manifest" ]; then fresh=no; else
  fresh=yes; install -d -m 0755 /opt/ragon-relay; echo 'public_only=yes' > "$manifest"; fi
if ! command -v haproxy >/dev/null; then
  if command -v apt-get >/dev/null; then DEBIAN_FRONTEND=noninteractive apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -y -q haproxy; else dnf install -y -q haproxy; fi
  echo 'haproxy=installed' >> "$manifest"
elif [ "$fresh" = yes ]; then echo 'haproxy=present' >> "$manifest"; fi
haproxy -c -q -f "$stage"/haproxy.cfg
rm -f /etc/rsyslog.d/48-ragon-relay-haproxy.conf /etc/logrotate.d/ragon-relay-haproxy /var/log/ragon-relay-haproxy.log /var/log/ragon-relay-haproxy.log.*
if command -v rsyslogd >/dev/null; then systemctl restart rsyslog 2>/dev/null || true; fi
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
