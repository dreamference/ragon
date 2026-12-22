FROM python:3.12-slim

# Prepared once before running the offline gate.
RUN apt-get update && apt-get install -y --no-install-recommends \
        avahi-daemon openssh-server rsync sudo \
    && rm -rf /var/lib/apt/lists/* /etc/ssh/ssh_host_*_key*
RUN pip install --no-cache-dir argon2-cffi beautifulsoup4 cryptography numpy pillow pyyaml requests rich toml
