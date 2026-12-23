set -eu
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
