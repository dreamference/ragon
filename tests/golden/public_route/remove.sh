set -u
manifest=/opt/ragon-relay/MANIFEST
has() { grep -qx "$1" "$manifest" 2>/dev/null; }
if [ -f /etc/haproxy/haproxy.cfg.ragon-prev ]; then mv -f /etc/haproxy/haproxy.cfg.ragon-prev /etc/haproxy/haproxy.cfg; fi
systemctl restart haproxy 2>/dev/null
if [ -f /var/lib/ragon-tunnel/.ssh/authorized_keys ]; then sed -i -E 's/,permitlisten="127\.0\.0\.1:8444"|,permitlisten="127\.0\.0\.1:8480"//g' /var/lib/ragon-tunnel/.ssh/authorized_keys; fi
if has public_firewall=ufw; then
  ufw delete allow 80/tcp >/dev/null 2>&1
elif has public_firewall=firewalld; then
  firewall-cmd --quiet --permanent --remove-port=80/tcp
  firewall-cmd --quiet --reload
fi
if [ -f "$manifest" ]; then sed -i '/^public_firewall=/d' "$manifest"; fi
echo ragon-public-route-removed
