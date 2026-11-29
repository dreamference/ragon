#!/usr/bin/env bash
# The one-time owner step for the release gate's E11 (scripts/auth_e2e.sh, scripts/auth_e2e_discord.py):
# saves the Discord TEST bot's token (typed with echo off, never printed) and the test server's ids
# under ~/.config/dreamference/secrets/ (mode 600), on the machine that runs the gate.
#
# Before running it, in the Discord developer portal and the Discord app:
#   1. Create an application "Ragon gate test" with a bot; on its Bot page turn ON the Message
#      Content intent (the test bot reads the bridge's answers) and copy its token (Reset Token).
#   2. Make a private test server; invite the test bot and the test node's bridge bot to it (OAuth2
#      URL generator, scope "bot", permissions View Channel, Send Messages, Read Message History).
#      Make one text channel for the gate. Turn on Developer Mode (User Settings > Advanced) to copy
#      ids: right-click the server, the channel, and each bot > Copy ID.
#   3. On the test node whose bridge the gate talks to (never the fleet primary), with its bridge
#      set up (`ragon chat discord setup`), add to the [chat] section of the bridge user's
#      ~/.config/dreamference/config.toml the three lines this script prints, and restart `ragon chat`.
#
#   scripts/discord_gate_setup.sh
set -euo pipefail
dir="$HOME/.config/dreamference/secrets"
umask 077
mkdir -p "$dir" && chmod 700 "$dir"
ask_id() { local v; read -r -p "$1: " v; [[ "$v" =~ ^[0-9]{5,20}$ ]] || { echo "not an id: digits only" >&2; exit 2; }; printf '%s' "$v"; }
read -r -s -p "Test bot token (hidden): " token; echo
[ -n "$token" ] || { echo "no token given" >&2; exit 2; }
printf '%s\n' "$token" > "$dir/discord-test-bot-token"; unset token
guild=$(ask_id "Test server id"); channel=$(ask_id "Gate channel id"); bridge=$(ask_id "Bridge bot's user id"); peer=$(ask_id "Test bot's user id")
printf '{"guild": "%s", "channel": "%s", "bridge_bot": "%s", "test_bot": "%s"}\n' "$guild" "$channel" "$bridge" "$peer" > "$dir/discord-test.json"
chmod 600 "$dir/discord-test-bot-token" "$dir/discord-test.json"
echo "Saved (mode 600) in $dir. On the test node, in [chat] of the bridge user's config.toml:"
printf '  discord_home_server = "%s"\n  discord_test_peer = "%s"\n  discord_test_channel = "%s"\n' "$guild" "$peer" "$channel"
