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

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
tar -xzf /tmp/ragon-remote-stage-x/stage.tgz -C "$stage"
rm -rf /tmp/ragon-remote-stage-x
if [ ! -e /proc/net/if_inet6 ]; then sed -i '/^    bind :::/d' "$stage"/haproxy.cfg; echo ragon-box-no-ipv6; fi
if [ ! -d "$state" ]; then mkdir -m 0700 "$state"; fi
if ! command -v haproxy >/dev/null; then
    touch "$state/package"
    if command -v apt-get >/dev/null; then
        DEBIAN_FRONTEND=noninteractive apt-get update -q
        DEBIAN_FRONTEND=noninteractive apt-get install -y -q haproxy
    else
        dnf install -y -q haproxy
    fi
fi
if ! haproxy -c -q -f "$stage"/haproxy.cfg; then
    echo "The box's haproxy refuses the public route's configuration; the old one stays." >&2
    echo "The route needs HAProxy 2.2 or newer; the box has: $(haproxy -v 2>&1 | head -n 1)" >&2
    exit 1
fi
if [ ! -d "$state/original" ]; then
    if grep -Fq "ragon-public-route" "$cfg" 2>/dev/null; then exit 1; fi
    saved=$(mktemp -d "$state/snapshot.XXXXXXXX")
    for item in cfg drop keys rsyslog logrotate; do
        eval 'path=$'"$item"
        if [ -L "$path" ]; then exit 1; fi
        if [ -e "$path" ]; then
            [ -f "$path" ]
            cp -p "$path" "$saved/$item"
        fi
    done
    if [ ! -f "$manifest" ]; then touch "$saved/fresh"; fi
    if ! id -u "$user" >/dev/null 2>&1; then touch "$saved/new_user"; fi
    if systemctl is-active --quiet haproxy; then touch "$saved/active"; fi
    if systemctl is-enabled --quiet haproxy; then touch "$saved/enabled"; fi
    mv -T "$saved" "$state/original"
fi
if ! id -u "$user" >/dev/null 2>&1; then
    useradd --system --create-home --home-dir /var/lib/ragon-tunnel --shell /usr/sbin/nologin "$user"
fi
before=$(sshd -T -C user=root,host=localhost,addr=127.0.0.1)
if [ -f "$stage"/rsyslog.conf ]; then
    if ! command -v rsyslogd >/dev/null || ! command -v logrotate >/dev/null; then
        if ! command -v rsyslogd >/dev/null; then touch "$state/rsyslog-package"; fi
        if command -v apt-get >/dev/null; then
            DEBIAN_FRONTEND=noninteractive apt-get update -q
            DEBIAN_FRONTEND=noninteractive apt-get install -y -q rsyslog logrotate
        else
            dnf install -y -q rsyslog logrotate
        fi
    fi
    install -d -m 0755 "$logfolder" "$logfolder/dev"
    publish "$stage"/rsyslog.conf "$rsyslog" 0644
    publish "$stage"/logrotate.conf "$logrotate" 0644
    systemctl enable rsyslog >/dev/null 2>&1 || true
    if ! rsyslogd -N1 || ! logrotate -d "$logrotate" >/dev/null 2>&1 || ! systemctl restart rsyslog; then
        restore rsyslog "$rsyslog"
        restore logrotate "$logrotate"
        systemctl restart rsyslog || true
        echo "The box cannot keep the connection log for 7 days only: use --no-box-log." >&2
        exit 1
    fi
else
    restore rsyslog "$rsyslog"
    restore logrotate "$logrotate"
    if [ -d "$logfolder" ] && command -v rsyslogd >/dev/null; then systemctl restart rsyslog; fi
    rm -rf "$logfolder" "$logfile" "$logfile".*
fi
publish "$stage"/haproxy.cfg "$cfg" 0600
install -d -m 0755 /etc/systemd/system/haproxy.service.d
cat > /etc/systemd/system/haproxy.service.d/ragon-ipv6.conf <<'DROPIN'
# Written by the remote-access or public-page setup on the Ragon node (REMOTE_ACCESS §3).
[Service]
ExecStartPre=-+/bin/sh -c 'if [ -e /proc/net/if_inet6 ]; then sed -i "s/^    # no IPv6: bind :::/    bind :::/" /etc/haproxy/haproxy.cfg; else sed -i "s/^    bind :::/    # no IPv6: bind :::/" /etc/haproxy/haproxy.cfg; fi'
DROPIN
chmod 0644 /etc/systemd/system/haproxy.service.d/ragon-ipv6.conf
systemctl daemon-reload
systemctl enable haproxy
if ! systemctl restart haproxy; then
    restore cfg "$cfg"
    if [ -f "$state/original/active" ]; then systemctl restart haproxy; fi
    exit 1
fi
publish "$stage"/authorized_keys "$keys" 0644
echo "    AuthorizedKeysFile $keys" >> "$stage"/sshd-tunnel.conf
publish "$stage"/sshd-tunnel.conf "$drop" 0644
if ! sshd -t || ! after=$(sshd -T -C user=root,host=localhost,addr=127.0.0.1) || [ "$after" != "$before" ]; then
    restore drop "$drop"
    exit 1
fi
systemctl reload ssh 2>/dev/null || systemctl reload sshd
ports="80/tcp"
if [ -f "$state/original/fresh" ]; then ports="$ports 443/tcp"; fi
if command -v ufw >/dev/null; then fw_status=$(LC_ALL=C ufw status); else fw_status=; fi
if echo "$fw_status" | grep -qx 'Status: active'; then
    for rule in $ports; do
        rules=$(LC_ALL=C ufw show added)
        if echo "$rules" | grep -Eq "^ufw allow $rule( comment |$)"; then continue; fi
        touch "$state/ufw-${rule%/tcp}"
        ufw allow "$rule"
    done
elif command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null; then
    for rule in $ports; do
        if firewall-cmd --quiet --permanent --query-port="$rule"; then continue; else [ "$?" = 1 ]; fi
        touch "$state/firewalld-${rule%/tcp}"
        firewall-cmd --quiet --permanent --add-port="$rule"
    done
    firewall-cmd --quiet --reload
fi
echo ragon-public-route-ready
