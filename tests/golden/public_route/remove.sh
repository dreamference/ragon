set -uo pipefail
manifest=/opt/ragon-relay/MANIFEST
records=''
if [ -e "$manifest" ] || [ -L "$manifest" ]; then
  [ -f "$manifest" ] && records=$(cat "$manifest") || exit 1
fi
has() { [[ $'\n'"$records"$'\n' == *$'\n'"$1"$'\n'* ]]; }
failed=0
must() { "$@" || { echo "failed: $*" >&2; failed=1; }; }
if [ -f /etc/haproxy/haproxy.cfg.ragon-prev ]; then must mv -f /etc/haproxy/haproxy.cfg.ragon-prev /etc/haproxy/haproxy.cfg; fi
must rm -f /etc/rsyslog.d/48-ragon-relay-haproxy.conf /etc/logrotate.d/ragon-relay-haproxy /var/log/ragon-relay-haproxy.log /var/log/ragon-relay-haproxy.log.*
if [ -f /var/lib/ragon-tunnel/.ssh/authorized_keys ]; then must sed -i -E 's/,permitlisten="127\.0\.0\.1:8444"|,permitlisten="127\.0\.0\.1:8480"//g' /var/lib/ragon-tunnel/.ssh/authorized_keys; fi
if has public_firewall=ufw; then
  must ufw delete allow 80/tcp
elif has public_firewall=firewalld; then
  must firewall-cmd --quiet --permanent --remove-port=80/tcp
  must firewall-cmd --quiet --reload
fi
if has public_only=yes; then
  if has public_firewall=ufw; then must ufw delete allow 443/tcp; fi
  if has public_firewall=firewalld; then must firewall-cmd --quiet --permanent --remove-port=443/tcp; must firewall-cmd --quiet --reload; fi
  purge_owned() {
    local pkg="$1" state
    if command -v apt-get >/dev/null; then
      state=$(dpkg-query -W -f='${Package} ${db:Status-Status}\n' |
        awk -v p="$pkg" '$1 == p {print $2}') || return 1
    else
      state=$(rpm -qa --qf '%{NAME} installed\n' |
        awk -v p="$pkg" '$1 == p {print $2}') || return 1
    fi
    case "$state" in
      ''|not-installed) ;;
      installed|config-files)
        if [ "$state" = installed ]; then systemctl disable --now "$pkg" || return 1; fi
        if command -v apt-get >/dev/null; then
          DEBIAN_FRONTEND=noninteractive apt-get purge -y -q "$pkg" || return 1
        else dnf remove -y -q "$pkg" || return 1; fi ;;
      *) echo "unexpected package state for $pkg: $state" >&2; return 1 ;;
    esac
    sed -i "/^${pkg}=installed$/d" "$manifest"
  }
  if has rsyslog=installed; then must purge_owned rsyslog; fi
  if has haproxy=installed; then must purge_owned haproxy; fi
  if [ -f /etc/haproxy/haproxy.cfg.ragon-orig ]; then must mv -f /etc/haproxy/haproxy.cfg.ragon-orig /etc/haproxy/haproxy.cfg; fi
  must rm -f /etc/ssh/sshd_config.d/ragon-tunnel.conf
  if sshd -t; then systemctl reload ssh 2>/dev/null || must systemctl reload sshd; else echo 'sshd -t refused the configuration' >&2; failed=1; fi
  pkill -u ragon-tunnel 2>/dev/null
  if id -u ragon-tunnel >/dev/null 2>&1; then must userdel -r ragon-tunnel; fi
fi
if command -v haproxy >/dev/null; then must systemctl restart haproxy; fi
if command -v rsyslogd >/dev/null; then must systemctl restart rsyslog; fi
if [ "$failed" = 0 ]; then
  if has public_only=yes; then
    must rm -rf /opt/ragon-relay
  elif [ -f "$manifest" ]; then must sed -i '/^public_firewall=/d' "$manifest"; fi
fi
if [ "$failed" != 0 ]; then
  echo 'some required steps failed; the route is not removed' >&2; exit 1; fi
echo ragon-public-route-removed
