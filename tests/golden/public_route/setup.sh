set -eu
stage=$(mktemp -d)
tar -xzf /tmp/ragon-remote-stage-x/stage.tgz -C "$stage" && rm -rf /tmp/ragon-remote-stage-x
manifest=/opt/ragon-relay/MANIFEST
if [ ! -f "$manifest" ] || ! command -v haproxy >/dev/null; then
  echo 'no remote access on this box: run `ragon-admin remote setup` first' >&2; exit 1; fi
haproxy -c -q -f "$stage"/haproxy.cfg
if ! grep -q 'ragon-public-route' /etc/haproxy/haproxy.cfg; then cp -p /etc/haproxy/haproxy.cfg /etc/haproxy/haproxy.cfg.ragon-prev; fi
id -u ragon-tunnel >/dev/null 2>&1 || { echo 'the tunnel account is missing: run `ragon-admin remote setup` first' >&2; exit 1; }
install -m 0600 -o ragon-tunnel "$stage"/authorized_keys /var/lib/ragon-tunnel/.ssh/authorized_keys
install -m 0644 "$stage"/haproxy.cfg /etc/haproxy/haproxy.cfg
if ! systemctl restart haproxy; then
  cp -p /etc/haproxy/haproxy.cfg.ragon-prev /etc/haproxy/haproxy.cfg; systemctl restart haproxy || true
  echo 'haproxy did not start with the public route; the previous one is back' >&2; exit 1; fi
if command -v ufw >/dev/null && ufw status | grep -q '^Status: active'; then
  ufw allow 80/tcp >/dev/null
  echo 'public_firewall=ufw' >> "$manifest"
elif command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null 2>&1; then
  firewall-cmd --quiet --permanent --add-port=80/tcp
  firewall-cmd --quiet --reload
  echo 'public_firewall=firewalld' >> "$manifest"
fi
rm -rf "$stage"
echo ragon-public-route-ready
