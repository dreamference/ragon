"""The relay box keeps haproxy's connection log of the public route for seven days (PUBLIC_WEB PW-48).

haproxy writes to a socket of its own, not `/dev/log`: the box's journal reads that one and would keep
the visitors' addresses for as long as it likes. rsyslog puts the lines in one file and logrotate
deletes them after `LOG_DAYS` days. A box where that cannot be arranged is not set up; with
`--no-box-log` there is no log and no rule.
"""

from typing import Final

LOG_DAYS: Final[int] = 7
LOG_FILE: Final[str] = "/var/log/ragon-relay-haproxy.log"
# `/var/lib/<name>/dev/log` is where Ubuntu's AppArmor profile lets rsyslog open a second socket.
LOG_FOLDER: Final[str] = "/var/lib/ragon-relay-log"
LOG_SOCKET: Final[str] = f"{LOG_FOLDER}/dev/log"
RSYSLOG_RULES: Final[str] = "/etc/rsyslog.d/48-ragon-relay-haproxy.conf"
LOGROTATE_RULES: Final[str] = "/etc/logrotate.d/ragon-relay-haproxy"
RSYSLOG_FILE: Final[str] = "rsyslog.conf"
LOGROTATE_FILE: Final[str] = "logrotate.conf"


class PublicBoxLog:
    """The two rule files and the lines the box's scripts run for them."""

    @staticmethod
    def files() -> dict[str, bytes]:
        """The rule files to stage next to haproxy's configuration."""
        rsyslog = f"""# ragon-public-route: haproxy's connection log, kept {LOG_DAYS} days (logrotate).
input(type="imuxsock" Socket="{LOG_SOCKET}")
if $programname == "haproxy" then {{
    action(type="omfile" file="{LOG_FILE}" fileCreateMode="0640")
    stop
}}
"""
        # `ifempty`: `maxage` is judged only when a rotation runs, so a quiet day has to rotate too.
        logrotate = f"""# ragon-public-route: the connection log is kept {LOG_DAYS} days.
{LOG_FILE} {{
    daily
    rotate {LOG_DAYS - 1}
    maxage {LOG_DAYS}
    missingok
    ifempty
    compress
    delaycompress
    su root adm
    create
    postrotate
        systemctl kill -s HUP rsyslog.service >/dev/null 2>&1 || true
    endscript
}}
"""
        return {RSYSLOG_FILE: rsyslog.encode(), LOGROTATE_FILE: logrotate.encode()}

    @staticmethod
    def paths() -> str:
        """The shell names the other lines use."""
        return f"""rsyslog={RSYSLOG_RULES}
logrotate={LOGROTATE_RULES}
logfolder={LOG_FOLDER}
logfile={LOG_FILE}
"""

    @staticmethod
    def setup_lines() -> str:
        """Installs the staged rules before haproxy runs, or takes an earlier setup's rules away.

        They need the scripts' `publish` and `restore`. Rules that rsyslog or logrotate refuses are
        taken back and the script stops.
        """
        return f"""if [ -f "$stage"/{RSYSLOG_FILE} ]; then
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
    publish "$stage"/{RSYSLOG_FILE} "$rsyslog" 0644
    publish "$stage"/{LOGROTATE_FILE} "$logrotate" 0644
    systemctl enable rsyslog >/dev/null 2>&1 || true
    if ! rsyslogd -N1 || ! logrotate -d "$logrotate" >/dev/null 2>&1 || ! systemctl restart rsyslog; then
        restore rsyslog "$rsyslog"
        restore logrotate "$logrotate"
        systemctl restart rsyslog || true
        echo "The box cannot keep the connection log for {LOG_DAYS} days only: use --no-box-log." >&2
        exit 1
    fi
else
    restore rsyslog "$rsyslog"
    restore logrotate "$logrotate"
    if [ -d "$logfolder" ] && command -v rsyslogd >/dev/null; then systemctl restart rsyslog; fi
    rm -rf "$logfolder" "$logfile" "$logfile".*
fi
"""

    @staticmethod
    def remove_lines() -> str:
        """Takes the rules and the log away, and an rsyslog that the setup installed."""
        return """if [ -d "$state/original" ]; then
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
"""


__all__ = ["LOG_DAYS", "LOG_SOCKET", "PublicBoxLog"]
