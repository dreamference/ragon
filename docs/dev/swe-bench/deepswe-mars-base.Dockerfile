# Reconstructed from the published amd64 base image's layer history (arm64-capable); see docs/dev/swe-bench-second-benchmarks.md
FROM python:3.12-slim-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends     bash     curl     wget     git     jq     ca-certificates=20250419~deb12u2     openssh-client     gnupg     lsb-release         procps     coreutils     findutils     grep     sed     gawk         make     gcc     g++     build-essential     libffi-dev     libssl-dev     zlib1g-dev     libbz2-dev     libreadline-dev     libsqlite3-dev     libncurses5-dev     libncursesw5-dev     xz-utils     tk-dev     liblzma-dev         tar     gzip     bzip2     xz-utils     unzip     zip     && rm -rf /var/lib/apt/lists/*
RUN apt-get update && apt-get install -y --no-install-recommends     python3.11     python3.11-dev     python3.11-venv     && rm -rf /var/lib/apt/lists/*
RUN python3 -m pip install --upgrade pip==26.2.2 certifi==2026.10.19 setuptools wheel
ENV PIP_BREAK_SYSTEM_PACKAGES=1
RUN curl -fsSL https://deb.nodesource.com/setup_24.x | bash -     && apt-get install -y --no-install-recommends nodejs=24.22.1-1nodesource1     && rm -rf /var/lib/apt/lists/*
RUN ARCH="$(dpkg --print-architecture)"     && case "$ARCH" in     amd64) GO_ARCH="amd64"; GO_SHA256="ccfe7ae822d2c2f41f4fe7c956199967a4dac22d0ee0d2b2bfdb440aab3b20c5" ;;     arm64) GO_ARCH="arm64"; GO_SHA256="3f4227ce7b206a513e794f1393adb473a07b46e94d18bd15d1c684bbb7319797" ;;     *) echo "Unsupported architecture: $ARCH" && exit 1 ;;     esac     && curl -fsSL "https://go.dev/dl/go1.26.10.linux-${GO_ARCH}.tar.gz" -o /tmp/go.tar.gz     && echo "${GO_SHA256}  /tmp/go.tar.gz" | sha256sum -c -     && tar -C /usr/local -xzf /tmp/go.tar.gz     && rm /tmp/go.tar.gz     && ln -s /usr/local/go/bin/go /usr/local/bin/go     && ln -s /usr/local/go/bin/gofmt /usr/local/bin/gofmt
ENV CARGO_HOME=/opt/cargo
ENV RUSTUP_HOME=/opt/rustup
RUN mkdir -p /opt/cargo /opt/rustup     && curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs         | sh -s -- -y --default-toolchain 1.93.1 --no-modify-path     && mkdir -p /opt/cargo/registry /opt/cargo/git     && chmod -R go-w /opt/rustup /opt/cargo     && chmod 1777 /opt/cargo/registry /opt/cargo/git     && touch /opt/cargo/.package-cache /opt/cargo/.package-cache-mutate     && chmod 666 /opt/cargo/.package-cache /opt/cargo/.package-cache-mutate
ENV PIPX_HOME=/opt/pipx PIPX_BIN_DIR=/usr/local/bin
RUN python3 -m pip install --no-cache-dir         pip==26.2.2 certifi==2026.10.19         poetry==2.5.1 poetry-plugin-export==1.10.1         pdm==2.29.3 pipx==1.18.4 virtualenv==21.14.13     && python3 -m pip check     && poetry config virtualenvs.create false     && pipx ensurepath
ENV VIRTUALENV_PIP=26.2.2
RUN curl -LsSf https://astral.sh/uv/0.13.4/install.sh     | UV_INSTALL_DIR=/usr/local/bin UV_NO_MODIFY_PATH=1 sh
RUN pip install --no-cache-dir     hatchling     flit-core     setuptools-scm     poetry-core
RUN npm install -g pnpm@latest
RUN npm install -g yarn@latest
RUN curl -fsSL https://bun.sh/install | BUN_INSTALL=/opt/bun bash -s "bun-v1.4.4" &&     chmod -R go-w /opt/bun &&     ln -s /opt/bun/bin/bun /usr/local/bin/bun
RUN ln -s /opt/cargo /root/.cargo && ln -s /opt/rustup /root/.rustup && ln -s /opt/bun /root/.bun &&     mkdir -p /root/.local/bin && ln -s /usr/local/bin/uv /root/.local/bin/uv && ln -s /usr/local/bin/uvx /root/.local/bin/uvx &&     chmod 755 /root
ENV PATH=/opt/cargo/bin:/opt/bun/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
ENV PYTHONUNBUFFERED=1
ENV NODE_ENV=production
ENV LANG=C.UTF-8
ENV LC_ALL=C.UTF-8
WORKDIR /app
RUN mkdir -p /app /tmp/build &&     chmod -R 777 /app /tmp/build
CMD ["/bin/bash"]
WORKDIR /app
