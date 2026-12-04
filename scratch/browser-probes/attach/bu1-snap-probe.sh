#!/bin/sh
# Needs root (snap install). Run on a GB10 box (Ubuntu 24.04 arm64), then run the probe as the normal user.
sudo snap install chromium
# then, as the normal user, with a throwaway profile inside the snap's own area:
#   P=$HOME/snap/chromium/common/bu1-profile; mkdir -p $P
#   echo '{"devtools":{"remote_debugging":{"user-enabled":true}}}' > "$P/Local State"
#   snap run chromium --user-data-dir=$P about:blank &
#   cat $P/DevToolsActivePort; node connect.mjs $P 30   # a click on Allow is needed
