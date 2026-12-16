set -eu
stage=$(mktemp -d)
tar -xzf /tmp/ragon-remote-stage-00112233445566778899aabbccddeeff/stage.tgz -C "$stage" && rm -rf /tmp/ragon-remote-stage-00112233445566778899aabbccddeeff
install -m 0644 -o ragon-relay "$stage"/relay.crt /opt/ragon-relay/relay.crt
install -m 0600 -o ragon-relay "$stage"/relay.key /opt/ragon-relay/relay.key
install -m 0644 "$stage"/ragon-relay.service /etc/systemd/system/ragon-relay.service
systemctl daemon-reload
systemctl restart ragon-relay.service
sleep 3
systemctl is-active --quiet ragon-relay.service
rm -rf "$stage"
echo ragon-box-ready
