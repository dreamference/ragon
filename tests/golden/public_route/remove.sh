set -u
manifest=/opt/ragon-relay/MANIFEST
has() { grep -qx "$1" "$manifest" 2>/dev/null; }
if [ -f /etc/haproxy/haproxy.cfg.ragon-prev ]; then mv -f /etc/haproxy/haproxy.cfg.ragon-prev /etc/haproxy/haproxy.cfg; fi
rm -f /etc/rsyslog.d/48-ragon-relay-haproxy.conf /etc/logrotate.d/ragon-relay-haproxy /var/log/ragon-relay-haproxy.log /var/log/ragon-relay-haproxy.log.*
if [ -f /var/lib/ragon-tunnel/.ssh/authorized_keys ]; then sed -i -E 's/,permitlisten="127\.0\.0\.1:8444"|,permitlisten="127\.0\.0\.1:8480"//g' /var/lib/ragon-tunnel/.ssh/authorized_keys; fi
if has public_firewall=ufw; then
  ufw delete allow 80/tcp >/dev/null 2>&1
elif has public_firewall=firewalld; then
  firewall-cmd --quiet --permanent --remove-port=80/tcp
  firewall-cmd --quiet --reload
fi
if has public_only=yes; then
  if has public_firewall=ufw; then ufw delete allow 443/tcp >/dev/null 2>&1; fi
  if has public_firewall=firewalld; then firewall-cmd --quiet --permanent --remove-port=443/tcp; firewall-cmd --quiet --reload; fi
  if has rsyslog=installed; then
    systemctl disable --now rsyslog 2>/dev/null
    if command -v apt-get >/dev/null; then DEBIAN_FRONTEND=noninteractive apt-get purge -y -q rsyslog >/dev/null; else dnf remove -y -q rsyslog >/dev/null; fi
  fi
  if has haproxy=installed; then
    systemctl disable --now haproxy 2>/dev/null
    if command -v apt-get >/dev/null; then DEBIAN_FRONTEND=noninteractive apt-get purge -y -q haproxy >/dev/null; else dnf remove -y -q haproxy >/dev/null; fi
  fi
  if [ -f /etc/haproxy/haproxy.cfg.ragon-orig ]; then mv -f /etc/haproxy/haproxy.cfg.ragon-orig /etc/haproxy/haproxy.cfg; fi
  rm -f /etc/ssh/sshd_config.d/ragon-tunnel.conf
  sshd -t && { systemctl reload ssh 2>/dev/null || systemctl reload sshd; }
  pkill -u ragon-tunnel 2>/dev/null; userdel -r ragon-tunnel 2>/dev/null
  rm -rf /opt/ragon-relay
  systemctl restart haproxy 2>/dev/null
else
  if [ -f "$manifest" ]; then sed -i '/^public_firewall=/d' "$manifest"; fi
  systemctl restart haproxy 2>/dev/null
fi
systemctl restart rsyslog 2>/dev/null
echo ragon-public-route-removed
