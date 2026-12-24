FROM ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive container=docker
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates dbus-user-session docker.io git iproute2 iptables libpam-systemd \
      nginx-light openssh-server \
      openssl python3-venv systemd-sysv \
 && rm -rf /var/lib/apt/lists/* \
 && systemctl mask ssh.service ssh.socket nginx.service apt-daily.timer apt-daily-upgrade.timer \
 && useradd --create-home --home-dir /rig/account --uid 2000 --groups docker --password '*' rig \
 && mkdir -p /rig/account/.config/systemd /rig/state /var/lib/systemd/linger \
 && ln -s /rig/state/node/.config/systemd/user /rig/account/.config/systemd/user \
 && touch /var/lib/systemd/linger/rig \
 && chown -R rig:rig /rig/account/.config /rig/state \
 && python3 -m venv /opt/rig \
 && /opt/rig/bin/pip install --no-cache-dir argon2-cffi beautifulsoup4 cryptography pillow \
      pyyaml requests rich sqlite-vec toml

VOLUME ["/var/lib/docker", "/var/lib/containerd"]
STOPSIGNAL SIGRTMIN+3
CMD ["/sbin/init"]
