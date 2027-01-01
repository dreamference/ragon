# The two images of the public door's test rig (tests/public_door_rig.py): `authority` has Pebble and
# its keys, `machine` is every other part. `python tests/public_door_rig.py image` builds them before
# the tests; the tests pull nothing.

# The certificate authority: Pebble v2.10.3 with a check of the CAA records (caa.go), which every
# proven challenge passes through. Its dependencies are in its repository. The second change makes
# PEBBLE_AUTHZREUSE=0 mean never: as released, 1 order in 100 still takes an account's earlier proof,
# and so passes the records without a challenge.
FROM golang@sha256:3b4a11519ad929d1e1d261a12cff056f0c85b735253d7d861346b9c6f8b36437 AS pebble
WORKDIR /pebble
RUN git init -q \
    && git fetch -q --depth 1 https://github.com/letsencrypt/pebble 5caaab384f267491d407b1ecaf2286cb69078fc4 \
    && git checkout -q FETCH_HEAD
COPY caa.go caa_test.go va/
RUN sed -i -E 's/results <- (va\.validate\w+\(task\))/results <- va.withCAA(task, \1)/' va/va.go \
    && test "$(grep -c 'va.withCAA(task, ' va/va.go)" = 5 \
    && sed -i 's/rand.Intn(100) > wfe.authzReusePercent/rand.Intn(100) >= wfe.authzReusePercent/' wfe/wfe.go \
    && test "$(grep -c 'rand.Intn(100) >= wfe.authzReusePercent' wfe/wfe.go)" = 1 \
    && CGO_ENABLED=0 go test -mod=vendor -run TestCAA ./va \
    && CGO_ENABLED=0 go build -mod=vendor -o /pebble-caa ./cmd/pebble

FROM ubuntu@sha256:b70dd3c4c01054b2d52f59986b17a9b070612a0a8eee1bc8a8dde885bd120e18 AS machine
# The product needs cryptography 42 or newer; the distribution's package is older.
RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        bind9-dnsutils ca-certificates curl faketime haproxy iproute2 iptables nsd \
        openssh-client openssh-server procps python3 python3-pip socat tcpdump \
    && pip install --no-cache-dir --break-system-packages cryptography==50.0.2 \
    && rm -rf /var/lib/apt/lists/* /etc/ssh/ssh_host_* \
    && ln -s "$(dpkg -L libfaketime | grep -m1 'libfaketimeMT')" /usr/local/lib/rig-clock.so \
    && useradd --create-home --home-dir /srv/primary --shell /bin/bash primary \
    && useradd --system --create-home --home-dir /var/lib/ragon-tunnel --shell /usr/sbin/nologin ragon-tunnel \
    && mkdir -p /run/sshd /var/lib/ragon-relay-log/dev \
    && install -d -m 1777 /rig

FROM machine AS authority
COPY --from=pebble /pebble-caa /usr/local/bin/pebble
COPY --from=pebble /pebble/test/certs /opt/pebble/certs
