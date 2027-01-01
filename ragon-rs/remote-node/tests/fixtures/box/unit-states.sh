systemctl is-active haproxy ragon-relay.service
if ! systemctl is-active --quiet ragon-relay.service; then
former=
for unit in /etc/systemd/system/*.service; do
  folder=$(sed -n 's|^ExecStart=\(/opt/[a-z-]*\)/netbird-relay --listen-address :33080 .*|\1|p' "$unit" | head -n 1)
  if [ -n "$folder" ] && [ "$folder" != /opt/ragon-relay ] && [ -f "$folder"/MANIFEST ]; then
    former=${unit##*/} former_folder=$folder
  fi
done
if [ -n "$former" ]; then echo "$former $(systemctl is-active "$former")"; fi
fi