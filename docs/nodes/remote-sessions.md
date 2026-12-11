# Remote sessions, the phone page and cloud tasks

!!! note "Planned for 0.9.11, not in 0.9.10"
    This page describes the planned 0.9.11 behaviour. In 0.9.10, `ragon --remote` attaches directly to a
    node over its certificate; the relay, the phone page's internet route and cloud tasks are not there yet.

A remote session lets a client on another machine drive a session that runs on one of your nodes.
Everything goes through your **primary node**, which decides where the work runs. Nothing goes to a
vendor's servers.

## Attaching

`ragon --remote` opens a secure WebSocket to the primary with your Ragon account's token. The primary
places the session on a node and passes the traffic through unchanged. Several clients may attach to
one session; when the last one leaves, the work keeps running. Across machines only `wss://` with the
node's certificate is used; `ws://` works on the same machine only. If the primary is down, the plain
command waits and says so; an explicit address of a secondary node attaches with cached keys.

## The phone page

Your phone can use the node's web page to list sessions, attach, approve and start a cloud task. It
is reachable on your local network, on your private overlay and, through your own relay box, from the
internet, always with sign-in. The relay box only forwards: the connection ends on the node, the node
opens no port at home, and a request without a signed-in account is refused before any session opens.
From the internet the page refuses nothing a signed-in person may do on the local network:
approvals, Full Access and pairing included.

!!! warning "Risk of turning on the internet route"
    With password-only sign-in and nothing refused from the internet, anyone who learns or guesses one admin's password from anywhere on the internet gets the admin pages and Full Access on the node (arbitrary commands as the node's user, the user's files and connected Apps). The guards are the password length, the sign-in rate limits and lockout, the logging and a hard security review before release; there is no second factor.

## Cloud tasks

`ragon cloud` lists, starts, follows and applies tasks the way Codex's cloud does, but a task is a job
on **your own nodes**. The primary places it. On Linux nodes it runs in a fresh container; on macOS
and Windows nodes it runs in the node's own sandbox. Two tasks never share a worktree, a home directory
or a network namespace. An environment is a named repository plus a setup script, kept on the primary.
The vendor's internet settings and container images do not exist; those fields show "node default".
There is no per-user quota: the primary places by load.
