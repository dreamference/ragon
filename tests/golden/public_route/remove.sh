set -eu
umask 077
state=/opt/ragon-public-route
manifest=/opt/ragon-relay/MANIFEST
cfg=/etc/haproxy/haproxy.cfg
drop=/etc/ssh/sshd_config.d/ragon-tunnel.conf
keys=/etc/ssh/ragon-public-authorized_keys
user=ragon-tunnel
rsyslog=/etc/rsyslog.d/48-ragon-relay-haproxy.conf
logrotate=/etc/logrotate.d/ragon-relay-haproxy
logfile=/var/log/ragon-relay-haproxy.log
exec 9</opt
flock -x 9
[ ! -L "$state" ]
publish() {
    tmp=$(mktemp "$2.XXXXXXXX")
    if install -m "$3" "$1" "$tmp" && mv -fT "$tmp" "$2"; then return 0; fi
    rm -f "$tmp"
    return 1
}
restore() {
    if [ -f "$state/original/$1" ]; then
        tmp=$(mktemp "$2.XXXXXXXX")
        if ! cp -p "$state/original/$1" "$tmp" || ! mv -fT "$tmp" "$2"; then rm -f "$tmp"; return 1; fi
    else
        rm -f "$2"
    fi
}

if [ ! -d "$state/original" ] && grep -Fq "ragon-public-route" "$cfg" 2>/dev/null; then exit 1; fi
if [ -d "$state/original" ]; then
    restore cfg "$cfg"
    if [ -f "$state/original/active" ]; then
        haproxy -c -q -f "$cfg"
        systemctl restart haproxy
    else
        systemctl stop haproxy
    fi
    if [ ! -f "$state/original/enabled" ]; then systemctl disable haproxy; fi
    restore drop "$drop"
    sshd -t
    systemctl reload ssh 2>/dev/null || systemctl reload sshd
    restore keys "$keys"
    restore rsyslog "$rsyslog"
    restore logrotate "$logrotate"
    rm -f "$logfile" "$logfile".*
    for port in 80 443; do
        if [ -f "$state/ufw-$port" ]; then
            rules=$(LC_ALL=C ufw show added)
            if echo "$rules" | grep -Eq "^ufw allow $port/tcp( comment |$)"; then ufw delete allow "$port/tcp"; fi
            rm "$state/ufw-$port"
        fi
        if [ -f "$state/firewalld-$port" ]; then
            if firewall-cmd --quiet --permanent --query-port="$port/tcp"; then
                firewall-cmd --quiet --permanent --remove-port="$port/tcp"
            else
                [ "$?" = 1 ]
            fi
            firewall-cmd --quiet --reload
            rm "$state/firewalld-$port"
        fi
    done
    if [ -f "$state/original/new_user" ] && id -u "$user" >/dev/null 2>&1; then userdel -r "$user"; fi
fi
if [ -f "$state/package" ] && command -v haproxy >/dev/null; then
    if command -v apt-get >/dev/null; then
        DEBIAN_FRONTEND=noninteractive apt-get purge -y -q haproxy
    else
        dnf remove -y -q haproxy
    fi
fi
if [ -f "$state/rsyslog-package" ] && command -v rsyslogd >/dev/null; then
    systemctl disable --now rsyslog
    if command -v apt-get >/dev/null; then
        DEBIAN_FRONTEND=noninteractive apt-get purge -y -q rsyslog
    else
        dnf remove -y -q rsyslog
    fi
elif command -v rsyslogd >/dev/null; then
    systemctl restart rsyslog
fi
rm -rf "$state"
echo ragon-public-route-removed
