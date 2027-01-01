set -eu
stage=$(mktemp -d)
tar -xzf /tmp/ragon-remote-stage-00112233445566778899aabbccddeeff/stage.tgz -C "$stage" && rm -rf /tmp/ragon-remote-stage-00112233445566778899aabbccddeeff
former=
for unit in /etc/systemd/system/*.service; do
  folder=$(sed -n 's|^ExecStart=\(/opt/[a-z-]*\)/netbird-relay --listen-address :33080 .*|\1|p' "$unit" | head -n 1)
  if [ -n "$folder" ] && [ "$folder" != /opt/ragon-relay ] && [ -f "$folder"/MANIFEST ]; then
    former=${unit##*/} former_folder=$folder
  fi
done
if [ -n "$former" ]; then
  install -d -m 0755 /opt/ragon-relay
  id -u ragon-relay >/dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin ragon-relay
  for file in netbird-relay relay.env MANIFEST; do
    if [ ! -f /opt/ragon-relay/"$file" ]; then
      cp -p "$former_folder/$file" /opt/ragon-relay/"$file".part
      mv /opt/ragon-relay/"$file".part /opt/ragon-relay/"$file"
    fi
  done
fi
install -m 0644 -o ragon-relay "$stage"/relay.crt /opt/ragon-relay/relay.crt
install -m 0600 -o ragon-relay "$stage"/relay.key /opt/ragon-relay/relay.key
install -m 0644 "$stage"/ragon-relay.service /etc/systemd/system/ragon-relay.service
systemctl daemon-reload
if [ -n "$former" ]; then
  systemctl enable ragon-relay.service
  systemctl stop "$former"
  systemctl restart ragon-relay.service || true
  sleep 3
  if ! systemctl is-active --quiet ragon-relay.service; then
    systemctl disable --now ragon-relay.service
    systemctl start "$former"
    echo "ragon-relay.service did not start; $former runs again" >&2
    exit 1
  fi
  systemctl disable "$former"
  rm -f "/etc/systemd/system/${former:?}"
  for file in netbird-relay relay.crt relay.key relay.env MANIFEST; do rm -f "${former_folder:?}/$file"; done
  rmdir "$former_folder" 2>/dev/null || true
  if [ "${former_folder##*/}" = "${former%.service}" ]; then userdel "${former%.service}" 2>/dev/null || true; fi
  systemctl daemon-reload
fi
systemctl restart ragon-relay.service
sleep 3
systemctl is-active --quiet ragon-relay.service
rm -rf "$stage"
echo ragon-box-ready
