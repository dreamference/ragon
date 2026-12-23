set -u
manifest=/opt/ragon-relay/MANIFEST
has() { grep -qx "$1" "$manifest" 2>/dev/null; }
systemctl disable --now ragon-relay.service 2>/dev/null
rm -f /etc/systemd/system/ragon-relay.service
systemctl daemon-reload
if [ -f /etc/haproxy/haproxy.cfg.ragon-orig ]; then mv -f /etc/haproxy/haproxy.cfg.ragon-orig /etc/haproxy/haproxy.cfg; fi
if has haproxy=installed; then
  systemctl disable --now haproxy 2>/dev/null
  if command -v apt-get >/dev/null; then DEBIAN_FRONTEND=noninteractive apt-get purge -y -q haproxy >/dev/null; else dnf remove -y -q haproxy >/dev/null; fi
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
sshd -t && { systemctl reload ssh 2>/dev/null || systemctl reload sshd; }
pkill -u ragon-tunnel 2>/dev/null; userdel -r ragon-tunnel 2>/dev/null
userdel ragon-relay 2>/dev/null
rm -rf /opt/ragon-relay
echo ragon-box-removed
