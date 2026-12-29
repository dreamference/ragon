# shellcheck shell=bash
# Sets `apart`, the words to put before a command of a case so that it runs as on a Mac without a node.
# A Mac with an installed node is such a node for every account: its programs read the service's plist
# and id file, then sign in only at the node's primary and pair under the node's id. Behind `apart`
# they cannot read those files. The node is not touched. Elsewhere `apart` changes nothing.

apart=(env)
if [[ $(uname -s) == Darwin ]] && { [[ -e '/Library/Application Support/Ragon' ]] ||
    compgen -G '/Library/Launch*/ai.dreamference.ragon-*.plist' > /dev/null; }; then
    apart=(/usr/bin/sandbox-exec -p '(version 1)(allow default)(deny file-read*
        (subpath "/Library/Application Support/Ragon")
        (subpath "/Library/LaunchDaemons")
        (regex #"^/Library/LaunchAgents/ai\.dreamference\.ragon"))')
    echo 'This Mac has an installed node: the cases run where they cannot read it.'
fi
