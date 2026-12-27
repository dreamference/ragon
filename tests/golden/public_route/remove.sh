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
logfolder=/var/lib/ragon-relay-log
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
if [ -f "$state/original/fresh" ] && [ -f "$manifest" ]; then
    # Remote access was set up on this box after the public route: haproxy, the tunnel account and
    # port 443 are its own now. The node sends its configuration right after this.
    if [ -f "$state/package" ]; then
        sed -i 's/^haproxy=present$/haproxy=installed/' "$manifest"
        rm "$state/package"
    fi
    sed -i "\|AuthorizedKeysFile $keys|d" "$drop"
    sshd -t
    systemctl reload ssh 2>/dev/null || systemctl reload sshd
    rm -f "$keys" "$state/ufw-443" "$state/firewalld-443"
    rm -f "$state/original/new_user"
    if grep -Fq "ragon-public-route" "$cfg.ragon-orig" 2>/dev/null; then rm "$cfg.ragon-orig"; fi
elif [ -d "$state/original" ]; then
    restore cfg "$cfg"
    # Remote access, when it is set up here, still has its own lines to keep.
    if [ ! -f "$manifest" ]; then
        rm -f /etc/systemd/system/haproxy.service.d/ragon-ipv6.conf
        rmdir /etc/systemd/system/haproxy.service.d 2>/dev/null || true
        systemctl daemon-reload
    fi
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
fi
if [ -d "$state/original" ]; then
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
if [ -d "$state/original" ]; then
    restore rsyslog "$rsyslog"
    restore logrotate "$logrotate"
fi
if [ -f "$state/rsyslog-package" ] && command -v rsyslogd >/dev/null; then
    systemctl disable --now rsyslog
    if command -v apt-get >/dev/null; then
        DEBIAN_FRONTEND=noninteractive apt-get purge -y -q rsyslog
    else
        dnf remove -y -q rsyslog
    fi
elif [ -d "$logfolder" ] && command -v rsyslogd >/dev/null; then
    systemctl restart rsyslog
fi
rm -rf "$logfolder" "$logfile" "$logfile".*
rm -rf "$state"
echo ragon-public-route-removed
