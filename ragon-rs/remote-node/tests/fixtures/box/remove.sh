set -u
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
