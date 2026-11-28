# Ragon from outside the LAN: remote access (MVP)

**Status:** the user's design; **merged into main** as `remote/overlay`, with the fixes and the owner's decisions of that day (§14: one box name, `remote.dreamference.ai`, under a CA scoped to `dreamference.ai`; the store's encryption key fixed; no route out for the control plane; setup keys in files); Matrix on either overlay is §14.4; the open questions answered by the user the same evening (§11); **built** on branch `remote/vpn-mvp` (§13), tested offline and in a local rehearsal on Docker (§12.2). **Phase 0's first half is done on a real box** (§12.3): the box deployed by `remote setup --box-only` and its port 443 checked from the node. **Phase 0's second half is done on the node** (§12.4): control plane, tunnel and the node's peer up, `remote status` all green, the relay reachable. The live acceptance with a client (§9, §13.3 from step 2) waits for the laptop. **The control plane presents a public certificate** (the owner's decision, §15): Android's NetBird app cannot trust the node's CA, so the box's name gets a Let's Encrypt certificate, issued and renewed on the node; everything else keeps the node's CA (the relay, too, gets a public certificate, under a name of its own: §15.5). This document is the MVP: a client on a hotspot or a hotel network reaches its node by name, through an overlay the node runs itself and one rented machine that can see nothing. MVP clients are Linux, macOS, Windows and a phone (§4). **Release 0.9.10 makes Ragon work over the VPN** (§16): a client off the LAN but on the overlay finds its node with no command, the node is proven over TLS under the pinned CA in every session, and the desktop app offers "Connect through VPN"; §16.7 lists the work.

**Names:** post-rename (`ragon`, `ragon-admin`, `~/.ragon`, `ragon web` on port 3100).

**Builds on:**
- [RAGON_NODE](./DREAMFERENCE_RAGON_NODE.md): the node, its advertisement (§4), the locator's tiers (§6.1), `node.json` (§6.2) and the rule that a client remembers a node by id and resolves it at use time, never from a stored address.
- [RAGON_ASK](./DREAMFERENCE_RAGON_ASK.md) §18.2: pairing by QR code and the order in which addresses are offered.
- [RAGON_CHAT](./DREAMFERENCE_RAGON_CHAT.md) §2, §5: the Matrix homeserver that reaches the phone over Tailscale today.
- [RAGON_SIGNAL](./DREAMFERENCE_RAGON_SIGNAL.md) §10: the pattern of a declared exception in the egress audit.
- [RAGON_EGRESS](./DREAMFERENCE_RAGON_EGRESS.md) and [RAGON_AIRGAPPED](./DREAMFERENCE_RAGON_AIRGAPPED.md): what the audit promises and what `/airgapped on` closes.
- [RAGON_SWE_BENCH](./DREAMFERENCE_RAGON_SWE_BENCH.md) §18: the model gate and the networks it admits.
- [SECURITY_REVIEW](./DREAMFERENCE_SECURITY_REVIEW.md): a sandboxed command can read the user's home folder.

---

## 0. Decisions, stated first

1. **The node is the control plane.** NetBird's management service, its signal service and its private DNS run on the primary node, beside the model, as NetBird's combined `netbird-server` container. They hold the network map, the peers' public keys and the enrolment keys, and they never leave the user's machine. NetBird is used as it is (its own client, its own protocol, version 0.80.0 pinned); Ragon writes no VPN and no protocol of its own.
2. **One rented machine, and it is untrusted.** The only thing outside the user's walls is a small cloud box that does two jobs: it runs NetBird's relay with its embedded STUN, for the moments two peers cannot reach each other directly, and it passes the public port 443 through, as plain TCP routed by server name, to the node. It terminates no TLS, holds no key of the network, and is deployed and removed by one command (§3). If it is seized, wiped or replaced, the attacker gets ciphertext and a chance to cause an outage (§1).
3. **TLS ends on the node, under the node's own certificate authority, except the control plane's (§15).** The node makes a private CA once and issues the relay's certificate and every other one from it. **Now the control plane (management and signal) presents a public Let's Encrypt certificate for the box's name instead**, issued and renewed on the node by DNS-01, its key never leaving the node; until then no public CA was used, and a client trusted only the node's CA for the box's name (§15 says why that changed). **The CA is name-constrained** to the box's DNS name and the overlay's domain: installed as a root on every client, it can vouch for nothing else, so a stolen CA key cannot impersonate another site to an enrolled machine. **The relay's certificate is public too, under a second name of its own, so that the key on the box can vouch for the relay's name and for nothing else (§15.5).**
4. **Enrolment happens on the trusted LAN, or not at all.** A client is admitted to the overlay only while it stands next to the node: the node's enrolment listener refuses any address that is not on a private network or that is in the overlay's own range (§4.1). After enrolment the client's WireGuard key is its identity; nothing it types later lets a stranger in.
5. **A client finds its node by the overlay name, never by an address.** The node's peer name is `ragon-<node id>`, so its overlay name, `ragon-<node id>.netbird.selfhosted`, is the node's own and carries its id. The locator gains one tier (§5). No address is stored anywhere in this design. Two names, two jobs: the **box's public DNS name** is the control plane's (management and signal at `https://<dns-name>:443`, through the pass-through, before the overlay exists, and the relay at `rels://<dns-name>:33080`); the **node's overlay name** is the data path's (the model server, `ragon web`, Matrix, once the overlay is up).
6. **Nothing changes for a user who never runs the setup.** No installer step turns this on, no port opens, no unit, container or advertisement key appears, the audit's verdict is the same as today. `ragon-admin remote setup` is the only way in and it says what it changes before anything is done and before any sudo.
7. **Matrix rides the same overlay.** The phone messenger's Tailscale leg ([RAGON_CHAT](./DREAMFERENCE_RAGON_CHAT.md)) becomes the remote-access overlay, and `tailscale serve` is replaced by the node's own TLS (§8). One overlay, one trust root, one set of commands.

---

## 1. Threat model: what the box can see and do

The box is a rented virtual machine that someone else administers, images, snapshots and can be compelled to hand over. The design treats it as hostile from the first minute.

| | The box |
|---|---|
| **Sees** | Ciphertext: WireGuard packets between peers that could not connect directly (relayed), and TLS records between a peer and the node's management and signal (passed through). Byte counts, timing, and the TLS server name of each connection, which is the box's own name. The relay authenticates peers with a shared secret, so it also sees which peer public keys ask for relaying. |
| **Can do** | Drop or delay traffic: a denial of service that costs the user remote access until the box is replaced (`remote setup` on another box under the same name, §3). Count and time connections. |
| **Cannot do** | Read a prompt, a reply, a file or a message: WireGuard's keys are the peers', generated on each peer and never sent; the management and signal TLS sessions end on the node with a certificate the box never holds. Join the overlay: the box has no setup key and no WireGuard key the node knows; the relay's secret lets it relay, not peer. Impersonate the node: the box holds no certificate for the control plane and cannot sign with the node's CA; and although the box answers for its name on 443, it cannot get a public certificate for it either, because a CAA record lets only the node's ACME account issue for that name, and only by DNS-01, whose token stays on the node (§15). `remote status` also checks that 443 serves exactly the leaf the node installed. **One publicly trusted key is on the box: the relay's, for the relay's own name (`relay.<domain>`) only (§15.5).** It cannot vouch for the box's name or the control plane, whose certificate and key stay on the node; a CAA record on the relay's name lets only the node's relay ACME account issue for it, so no other public CA will issue for it to anyone who takes the box. Enrol a client: enrolment needs the LAN (§4). Reach the node's other services: the tunnel's account may only hold one loopback listener, which carries the control plane alone. |

What the design does **not** protect against: a compromised client (its WireGuard key is its identity; the node revokes it, §4.4); a compromised node (everything is there already); the metadata a network observer gets anyway (that this client talks to that box, when, and how much). Nor, on the node, an agent's sandboxed command: it can read the user's home ([SECURITY_REVIEW](./DREAMFERENCE_SECURITY_REVIEW.md)), so it can read the management token (`admin-token`, 0600) and reach the control plane on loopback, and could mint a setup key or delete a peer. That is the same class of exposure as the node's pairing key today, and closes with it.

---

## 2. Components and where each one runs

| Component | Where | Why |
|---|---|---|
| **Management and signal** (network map, peer keys, setup keys, DNS configuration; the rendezvous, end-to-end encrypted between peers) | The node: NetBird's combined server, container `dreamference-remote` (`netbirdio/netbird-server:0.80.0`, pinned by digest), published on `127.0.0.1:33443` only, memory capped at 512 MB. | The network's root of trust stays home. |
| **Private DNS** (each peer gets a name under `netbird.selfhosted`) | Management on the node; answered by every client's embedded resolver. | The locator's new tier resolves this name (§5). |
| **Relay and STUN** | The box: NetBird's relay binary, taken from the relay image's per-architecture manifest (pinned by digest, checked by SHA-256 on the node and again on the box), as the system unit `ragon-relay.service` under its own unprivileged account, on port 33080 (TCP for WebSocket, UDP for QUIC) and STUN on 3478/UDP. It also serves Prometheus metrics on 9090 on every interface (its flags choose that port, not the address): counts and byte totals, no key. The box's firewall must leave 9090 closed; `setup` opens only the four ports above in ufw or firewalld, and on a box with neither the provider's firewall is the only cover (§12.3). | It must be reachable from anywhere; it sees only ciphertext. |
| **TURN** (`coturn`) | Not deployed. | NetBird's relay alone (the user's decision); added only on evidence that a client of the user's fails without it. |
| **The pass-through** | The box: the distribution's haproxy (the only package added), dropping root after it binds, TCP mode on 443, routing a connection whose TLS server name is the box's own name to the reverse tunnel's loopback listener and refusing any other name. | Peers reach the control plane from anywhere while TLS still ends on the node. |
| **The reverse tunnel** | From the node to the box, over SSH, kept up by the user unit `ragon-remote-tunnel.service` (`ssh -N -R 127.0.0.1:8443:127.0.0.1:33443`, `ExitOnForwardFailure`, `Restart=always`). The box's account `ragon-tunnel` may only listen on `127.0.0.1:8443` (`restrict,port-forwarding,permitlisten=…` in `authorized_keys`, `AllowTcpForwarding remote` in an `sshd` drop-in). The tunnel has its own key, its own known-hosts file, filled from the box's host key read over the user's SSH at setup (never by a first-use scan), and no SSH configuration (`-F /dev/null`): it reaches the box **by its DNS name on port 22**, whatever alias the user's own configuration gives it. | The node has no public address and opens no port; it dials out. |
| **The node's own peer** | NetBird's client on the node (pinned archive, SHA-256), joined as `ragon-<node id>`. | Clients reach the node's services over the overlay. |
| **The CA** | The node: `~/.config/dreamference/remote/ca/`, EC P-256, key 0600 in a 0700 folder, made once by `remote setup` with `openssl`. Name-constrained (`permitted;DNS:<dns-name>`, `permitted;DNS:netbird.selfhosted`), `pathlen:0`. | Issues the relay's certificate (825 days), and the control plane's until recently; the control plane's is now public (§15). |

**Why the relay is not on 443.** haproxy routes by server name, and the control plane is the box's own name on 443. The relay would need a second DNS name to share the port; on its own port (33080) it needs none, and QUIC (UDP) never passes through haproxy anyway.

**TLS, once.** The combined server serves TLS itself (`server.tls.certFile/keyFile` in its `config.yaml`) with the certificate for `<dns-name>`: the public one (§15), the node CA's before or after `remote certificate off`. It reads the files once, at start, so a new certificate means a container restart. The box never speaks HTTP and never holds that certificate. NetBird's requirement that a proxy in front of management support HTTP/2 and gRPC does not apply, because no proxy terminates anything: gRPC and HTTP/2 pass through as TLS records (verified, §12.2).

**The management token.** The combined server's identity provider is configured (it is required) and never used: at the first start the node calls the unauthenticated `/api/setup` once (the server runs with `NB_SETUP_PAT_ENABLED=true`), which makes the owner with a random password (kept at `remote/owner-password`, 0600, the way back should the token be lost: §14.2) and a one-day token; that token makes the node a 365-day token, kept at `~/.config/dreamference/remote/admin-token` (0600). `remote setup` renews it when run again and deletes the node's older tokens and the setup token, so one is left. A second `/api/setup` is refused by the server, so the endpoint is open only for the minutes between the container's first start and the node's own call, on loopback.

**Naming.** The box has a public DNS name the user owns (`<dns-name>`, the argument of `remote setup`). The overlay's domain is NetBird's default, `netbird.selfhosted`. No address of any kind is written down by Ragon: not the box's, not the node's overlay address, not a client's.

---

## 3. `ragon-admin remote`: the commands on the node

The box is deployed and removed over the user's own SSH: `ssh <dns-name>` must log in with their key, as root or with passwordless sudo, on a box with apt or dnf, amd64 or arm64, and an ed25519 host key. When the user's SSH configuration knows the box by an alias instead, `--ssh <alias>` names it (remembered in `remote.json` as `ssh`, used by `status` and `remove`; an address is refused, since nothing here writes one down). The alias is only for the user's own connection: the tunnel still reaches the box by its DNS name with no SSH configuration (§2). The command never asks for a password and stores none.

- **`ragon-admin remote setup <dns-name> [--ssh <alias>] [--box-only] [--yes]`**
  1. **Says what it will do** on the node and on the box, then asks once (`--yes` for scripts).
  2. **Checks the box** over SSH (architecture, root, package manager, host key) and stops before changing anything if it will not do.
  3. **On the node:** makes the CA if absent (an existing CA that does not permit the new name is refused: a box under another name needs `remove --purge`); issues the control plane's and the relay's certificates; keeps or makes the relay's shared secret; writes the combined server's configuration and starts `dreamference-remote`; makes or renews the management token.
  4. **On the box,** in two SSH calls: one archive is copied (the relay binary, its certificate, key and `relay.env`, haproxy's configuration, the relay's unit, the tunnel's `authorized_keys` line and the `sshd` drop-in), then one root script installs it: it checks the binary's SHA-256, installs haproxy if absent (recording whether it did), saves the existing haproxy configuration once, adds the two accounts, validates `sshd` and haproxy's configurations before reloading, opens 443/tcp, 33080/tcp+udp and 3478/udp if ufw or firewalld runs, and writes `/opt/ragon-relay/MANIFEST`. **Nothing else is installed on the box.** No Docker, no dashboard, no identity provider.
  5. **The tunnel:** writes the box's host key to the tunnel's known-hosts file and starts `ragon-remote-tunnel.service`.
  6. **The node joins** the overlay as `ragon-<node id>` with a setup key it mints and spends: one root script, shown before sudo asks, installs NetBird's client if absent (pinned archive), the CA into the system trust store, starts the client's service and runs `netbird up --hostname ragon-<node id>`. Then management is asked which overlay name it gave the node; anything but `ragon-<node id>.netbird.selfhosted` (a suffix for a duplicate, say) fails the setup loudly, since clients find the node by that name alone.
  7. **Records** `remote.json` (the box's name, the node's overlay name, the domain; no address), adds the `remote` key to the advertisement (§7), and prints the two lines that enrol a laptop.
  Run again, `setup` keeps the CA, the secret, the token and the peers, reissues the certificates, redeploys the box, and does not rejoin the node: that is how a replaced box is set up.
  **`--box-only`** does steps 1 to 4 without anything that runs on the node: the CA, the certificates, the relay's secret and the tunnel's key are made (files under `~/.config/dreamference/remote/`), the box is deployed and the tunnel's known-hosts file written; no container, no tunnel unit, no NetBird client, no sudo on the node. `remote.json` records `box_only`, and `setup` without the flag finishes the rest. It lets the box be checked before the node is touched (§12.3). On a setup that already went further it only redeploys the box and keeps the record.
- **`ragon-admin remote status`:** the box's two units over SSH; **port 443 as a peer meets it**: a TLS handshake with the box's name must complete under the node's CA (the box passed it through the tunnel to the control plane) and one with another name must be closed by the box; the certificates' days left (a warning under 30); with the public certificate (§15), its issuer, its days left and the renewal timer's state, and the 443 handshake is verified against the system store and must present exactly the leaf the node installed; then the tunnel's state, the control plane's container, the peers enrolled and connected. After `--box-only` it says the node's half is missing and how to finish. Exit 0 only when all answer.
- **`ragon-admin remote code`:** prints an eight-digit code and waits, on the LAN, for one client (§4.1).
  **`--bundle-file <path>`** instead writes the bundle to a new 0600 file, with no code and no listener, its key minted for an **ephemeral** peer (one use, ten minutes; management deletes the peer ten minutes after it goes offline). It is for the off-LAN acceptance runner (§13.3); whoever can run it already holds the node's management token.
- **`ragon-admin remote certificate issue [--staging]|renew|off`:** the control plane's public certificate (§15). `issue` gets it (lego, DNS-01 in the owner's Cloudflare zone, the CAA record), installs it, restarts the control plane and arms the daily renewal timer; `--staging` only proves the flow against Let's Encrypt's staging CA and serves nothing. `renew` is the timer's command. `off` serves the node CA's certificate again and stops renewing.
- **`ragon-admin remote peers`:** every peer: name, overlay name, connected or last seen, system.
- **`ragon-admin remote revoke <peer>`:** deletes a peer by name or overlay name (an exact name wins over a prefix; an ambiguous prefix deletes nothing; the node itself is refused) (§4.4).
- **`ragon-admin remote remove [--purge] [--yes]`:** undoes the box from its manifest (units, haproxy's configuration restored and the package purged if setup installed it, firewall rules, `sshd` drop-in, both accounts, `/opt/ragon-relay`) and the tunnel unit. The control plane, the CA and the enrolments are kept, so a replacement box under the same name needs no re-enrolment. `--purge` also stops the control plane, takes the node out of the overlay and its CA out of its trust store, deletes `~/.config/dreamference/remote/` and the advertisement key.

---

## 4. Enrolment: on the LAN, by hand, once per client

### 4.1 Laptops and desktops: `ragon node remote join`

A launcher subcommand (`ragon node remote join --code <8 digits> [--node <name>]`, `ragon-rs/src/remote_join.rs`), run **on the client** while it is on the node's LAN, after `ragon-admin remote code` on the node:

1. **Finds the node by a browse** (NODE §4). Off the LAN nothing answers and it stops there. With several nodes it takes the remembered one, the one coding node, or `--node`.
2. **Proves the code, both ways, without sending it.** The node listens on port 3190 for ten minutes, for one client. The exchange:

   ```text
   POST /ragon/enrol  {"nonce": n, "proof": HMAC(code, "ragon-enrol-client|" + n), "client": host name}
   ← {"bundle": text, "mac": HMAC(code, "ragon-enrol-server|" + n + "|" + text)}
   ```

   HMAC-SHA256 keyed with the code's eight ASCII digits, lowercase hex, `n` 16 random bytes in hex. A wrong proof costs one of ten attempts; the tenth withdraws the code. The listener refuses an address that is not private, link-local or loopback, and any address in the overlay's range (RFC 6598), so enrolment cannot be done from outside or through the overlay. The client refuses a bundle whose proof is wrong (someone other than the node answered), that names another node than the one browsed, whose overlay name is not `ragon-<that id>.<domain>`, whose management URL is not HTTPS on a plain host name, whose CA is not exactly one certificate, whose setup key has odd characters, or whose CA could vouch for more than the node: the client reads the CA's DER itself (no `openssl`) and wants critical `basicConstraints` `CA:TRUE, pathlen:0` and critical `nameConstraints` that permit only DNS domains (none empty, none a bare top-level domain), exclude none, and cover the management URL's host.
   The bundle: the CA certificate, the management URL (`https://<dns-name>:443`), the relay's address, the overlay's domain, the node's overlay name and id, and a **one-time setup key** minted for this client (one use, ten minutes).
   **Stated plainly:** a device on the LAN that watches the exchange sees the setup key, which the client spends within seconds and which is worth nothing after ten minutes; it can learn the code from a proof only by trying all 10^8 codes, by which time the code is spent. That is the trusted-LAN assumption of decision 4, not a gap in it.
3. **Installs what the client needs,** each step printed before it runs:
   - the CA into the **system** trust store, the only one NetBird's client reads: Debian/Ubuntu `/usr/local/share/ca-certificates/ragon-node-<id8>.crt` + `update-ca-certificates`; Fedora `/etc/pki/ca-trust/source/anchors/` + `update-ca-trust extract`; macOS `security add-trusted-cert -d -r trustRoot -k /Library/Keychains/System.keychain`; Windows `certutil -addstore -f Root` (an administrator terminal);
   - NetBird's client when it is missing: the release archive for the system, pinned by SHA-256 (Linux, macOS and Windows, amd64 and arm64), installed root-owned (`/usr/local/bin/netbird`; `%ProgramFiles%\Ragon\NetBird\netbird.exe` on Windows), its service installed and started;
   - `netbird up --management-url https://<dns-name>:443 --setup-key <key>`; no sudo, the daemon's socket is open to local users.
4. **Records** the node's overlay name in `$CODEX_HOME/node.json` as `remote` (§5), never an address.

The client's WireGuard key, generated by NetBird's client and never leaving the machine, is its identity from then on.

### 4.2 Phones

The MVP's phone is NetBird's mobile app plus Element X for Matrix (§8), both over the overlay. Enrolment is by hand on the LAN for now: `ragon-admin remote code` serves the bundle, and the Devices page of `ragon web` shows it, without a terminal. On a node that is a remote-access peer, *Settings → Devices* has a *Phone on the overlay* section: the Matrix steps (install NetBird's app and Element X, enter the management URL and setup key, then the overlay name as Element X's account provider), and a button that runs `ragon-admin remote code --bundle-file` into a private file in the server's state folder, reads it once, removes it, and shows the management URL and one-use setup key as a QR code (ASK §18.2's pattern) with the node's CA in a fold when the control plane uses it. Only this machine's own session may press it (a paired device is refused, like pairing); the key is in no URL, log or later page. The phone's OS installs the CA by hand:

- **iOS:** the CA as a configuration profile, then *Settings → General → About → Certificate Trust Settings → full trust*. NetBird's client is Go, whose verifier on Apple systems is the platform's, which honours a fully trusted profile root. To be confirmed on a device (§13.3).
- **Android: settled, a user CA is not enough (emulator test).** On an Android 14 emulator (API 34, x86_64) on a GitHub-hosted runner, NetBird's official app v0.6.2 (the release APK, checksum pinned) was driven through its own *Add profile → Self-hosted → setup key* flow by adb, with the node's CA installed as a **user** certificate (the file *Settings → Security → Install a certificate → CA certificate* writes, `/data/misc/user/0/cacerts-added/`). Enrolment failed: the Go core logged `failed to create auth client: create connection: dial context: context deadline exceeded` (gRPC's blocking dial reports the refused handshake as a deadline), and the app's own Java reachability probe `SSLHandshakeException: … Trust anchor for certification path not found`. In the same job a control arm put the same CA into `/system/etc/security/cacerts`, the store Go's `x509.SystemCertPool()` reads on Android (with the legacy `/data/misc/keychain/certs-added`), restarted the app, and enrolled with the same unspent key: the app reported Connected and pinged the node by its overlay name (5/5). So the failure is the certificate and nothing else, as predicted: user CAs on current Android are not in any store the Go client reads, and a system CA needs a rooted phone. The emulator's peer was revoked afterwards. **The owner's answer (§15): the control plane gets a public certificate**, so the app needs no CA of ours at all for management and signal. The same emulator test with no CA installed enrolled and connected (§15.3). The relay keeps the node CA's certificate, so an Android phone has no relayed path and reaches the node only peer to peer; on the emulator that gave no data path (§15.4).

### 4.5 A machine at another site, with no `ragon` yet (added)

New GB10s and a laptop at the owner's second house are not on the node's LAN and have no launcher, so §4.1 cannot reach them, and the "LAN only" rule of decision 4 would keep them out. They enrol by **a one-line join** minted on the node: `ragon-admin remote code --bundle-file <path> --join [--ttl 12h] [--name <label>] [--ssh-user <account>]`.

- **The key:** one use, an ordinary (not ephemeral) peer, valid `--ttl` (2 hours by default with `--join`, at most 24); management refuses it after that, spent or not, so an unused key is revoked by expiry and nothing needs a sweeper. One key per device.
- **The line:** ` printf %s '<base64 script>' | base64 -d | sudo bash -s`, in a 0600 file (the script reaches `sudo bash` on a pipe, never as an argument, so the key is not in sudo's log or `/proc/<pid>/cmdline`). The script (`RemoteJoinScript`) installs NetBird's client from the pinned release archive after checking its SHA-256 (amd64 and arm64), makes sure `sshd` and `curl` exist, installs the node's CA only while the control plane has no public certificate (§15), runs `netbird up --setup-key-file` (never `--setup-key`), waits for management to show connected and adds an `ssh` alias for the node (`gx10-remote`) to the invoking user's `~/.ssh/config`.
- **The channel:** the line reaches the owner over an end-to-end encrypted channel the owner controls (Signal's Note to Self), is pasted into a local terminal and deleted. It is never a URL (the script fetches only NetBird's archive), never a log line (the CLI prints neither the line nor the key), and secret until its key is spent or expires. This widens the threat of §4.1 from "a device on the LAN sees a key for ten minutes" to "whoever reads the owner's Signal sees a key for at most its lifetime", which is the owner's own account.
- **Afterwards** the node manages a GB10 over the overlay by name: `ragon-admin node provision <name> --user <user> --role night` resolves `<name>.netbird.selfhosted`, records it as the node's `overlay_name`, and every later connection resolves that name instead of browsing mDNS (node.md, remote-access.md).

---

### 4.3 What a client does afterwards

Nothing. NetBird's client keeps the overlay up as a service; `ragon` resolves the node by its overlay name (§5); `ragon web`, paired as before, is reached at the node's overlay name over port 3100 with the same device cookie.

### 4.4 Revoking a client

`ragon-admin remote revoke <peer>` deletes the peer in management: its WireGuard key is forgotten and its overlay address released at once; its name stops resolving; its daemon falls back to "needs login" (verified, §12.2). It can be enrolled again only on the LAN.

---

## 5. The locator: one more tier, by name

NODE §6.1's order of resolution becomes:

1. `DREAMFERENCE_VLLM_HOST`, then `vllm_host` in a configuration file.
2. `RAGON_NODE=<name>`.
3. This machine is a node: `localhost`.
4. **New: the remembered node's overlay name.** `node.json`'s `remote` is used when it is that node's own name (`ragon-<its id>.` followed by a domain; anything else in the field is ignored, in the file and in an advert), NetBird's client reports management connected (`netbird status --json`; the daemon's socket is open to local users), and the name resolves. NetBird is asked first so that, with the overlay down, the name is never sent to the system's DNS servers. Nothing is browsed and nothing is written: the address NetBird returns is used for that run.
5. The remembered node by id, found on the LAN.
6. A browse.

The name carries the id, so the tier needs no separate identity check: a name that resolves in the overlay is that node's. When both the overlay and the LAN would answer they lead to the same node.

The other programs that read `node.json` (`ragon-search`, `ragon-fetch`, the indexes; the `ragon-node-locator` crate and its byte-identical copy in `ragon-web-rs/src/node_locator.rs`) use the LAN address and switch to the overlay name when it does not accept a connection within 300 ms **and** NetBird reports management connected; so for them too the name never reaches the system's resolver while the overlay is down. The launcher adds the overlay name to `NO_PROXY` beside the LAN address.

**`node.json`** gains one string field, `remote`, written only when there is one. **`ragon node list`** shows "off the LAN: <name> (remote access)" under a node that advertises one, and "over the overlay" for the remembered node when only the overlay reaches it; `ragon node forget` drops both.

---

## 6. The gate, the audit and the air gap

- **The model gate** (SWE_BENCH §18) does not change. The overlay is one more interface the model server already listens on, and the gate's refusal covers it: a remote client during a benchmark gets the same 503 with `Retry-After` as a LAN client, and `ragon-admin night pause` lets it through like the others.
- **The egress audit** gains a **declared exception** in the SIGNAL §10 pattern: when `ragon-remote-tunnel.service` is enabled, the verdict adds "Remote access enabled: the node keeps an SSH tunnel to `<dns-name>`, and NetBird's client reaches its relay and the overlay's peers, outside this trace" (built). The ordinary `ragon exec` trace still passes with no connection beyond loopback: the agent itself never touches the overlay. `audit egress --remote`, a one-minute trace of the tunnel and the client that passes only if every connection is the box on 22, 443, 33080 or 3478 or a peer's WireGuard endpoint, belongs with the Rust `ragon audit egress` and is not built yet (§13.2).
- **`/airgapped on`** does nothing to the tunnel. The air gap closes the agent's commands' network, not the node's services; a remote client at `/airgapped on` still reaches the node (the model server is exempt at every level, AIRGAPPED spec).

---

## 7. The advertisement

The node's `_ragon-node._tcp` record (NODE §4) gains one TXT key, `remote`, the node's overlay name, present only while remote access is set up (`remote setup` adds it, `remove --purge` drops it; a state change or `node enable` keeps it). A LAN client reads it and stores it in `node.json`, so a client enrolled on an earlier visit keeps the name across re-pairing. The record carries a name, never an address, like every other key; a client ignores a value that is not `ragon-<the advert's id>.…`.

---

## 8. Matrix moves onto the overlay

CHAT §2 and §5 are rewritten when this is built: `ragon-admin matrix start` uses the overlay when remote access is set up, the homeserver's server name is the node's overlay name, and `tailscale serve` is replaced by the node's own TLS from the same CA (a certificate for the overlay name; the CA's constraints permit `netbird.selfhosted`), terminating in front of the loopback proxy unit the homeserver already has. The phone, enrolled as in §4.2, signs in to `https://<overlay name>` in Element X, which must then trust the node's CA on the phone (the same per-OS question as §4.2). Tailscale stays as the path for a node without remote access. **Not built in this branch** (§13.2): the server name is permanent once chosen, so the switch for an existing homeserver needs the user's word.

---

## 9. Acceptance

1. **By name, from outside.** A laptop on a phone hotspot, enrolled on the LAN the day before, runs `ragon exec "Reply with exactly one word: pong"` with nothing configured and gets `pong`; `ragon node list` shows the node reached over the overlay; `node.json` holds no address but the LAN one it had.
2. **The box reads nothing.** A packet capture on the box during that session shows only TLS records on 443 (the server name being the box's name), relay traffic on 33080 and STUN on 3478 if the connection was relayed, and SSH on the tunnel; no plaintext HTTP, no DNS query for a peer name, and no connection from the box to anywhere but the node's tunnel.
3. **Revocation cuts.** `ragon-admin remote revoke <laptop>` on the node; the laptop's next `ragon exec` fails to resolve or connect, and `ragon node remote join` from off the LAN is refused.
4. **The audit passes.** `ragon-admin audit egress` on the node passes with the declared exception named; the ordinary `ragon exec` trace shows no connection beyond loopback.
5. **The suite stays offline.** Tests mock SSH, Docker, systemd, sudo and HTTP through each class's seam (the existing guards refuse the real ones); no test opens a port beyond a scratch loopback listener or resolves a name. Met: `tests/test_remote_access.py` (62), the audit's test, the launcher's and the locator's tests.
6. **Nothing for the others.** A machine that never ran `remote setup` shows no new unit, no container, no TXT key, the same audit verdict, and `ragon node list` unchanged.
7. **Each client kind,** Linux, macOS, Windows and a phone (§4.2), enrolled and reaching the node from outside, with the node's CA trusted by that system's own store.

---

## 10. Non-goals

- **No VPN or protocol of Ragon's own.** NetBird's client and services are used unmodified; this document only places them.
- **No public CA, except for two names.** The node's CA signs everything else. The control plane's public certificate (§15) and the relay's, under a second name (§15.5), are the owner's decisions. The box never holds the control plane's key; it holds the relay's, which vouches for the relay's name only.
- **No identity provider in use.** Enrolment is by setup key on the LAN; NetBird's dashboard and OIDC login are not deployed (the combined server's built-in provider is configured because it must be, and nobody signs in through it).
- **No node-to-node jobs over the overlay.** The MVP is clients to the node; jobs between nodes stay on the SSH pairing of NODE §9.
- **No access policy beyond NetBird's default** (every peer may reach every peer). Clients-to-node only is a later refinement.
- **No change to what the agent may reach:** the overlay is the node's and the clients'; a sandboxed command on the node is not on it.

---

## 11. Decisions on the open questions (the user)

1. **The pass-through on the box:** the distribution's haproxy in TCP mode, routing by server name; the only package added to the box. Built (§2, §3); verified with haproxy 2.8 in the rehearsal (§12.2).
2. **Management and signal:** the combined `netbird-server` on the node, serving its own TLS behind the pass-through, to be confirmed in Phase 0; if it could not, the separate services under two names at the box (`mgmt.<box>`, `signal.<box>`; the CA's constraint on `<box>` already permits names under it). **Confirmed locally** (§12.2); Phase 0 on the real box repeats it across the internet.
3. **The relay's certificate:** from the node's CA. A public certificate for the relay only if a phone client provably cannot trust a private CA; the control plane never gets one. **Open point raised by the build:** on Android the control plane needs the same trust as the relay, and NetBird's Go client probably cannot use a user-installed CA there (§4.2). If Phase 0 confirms it, Android phones need the user's next decision; iOS is expected to work. **Confirmed on an emulator, and decided: the control plane gets a public certificate after all (§15)**, reversing "the control plane never gets one". **Decided (§15.5): the relay gets a public certificate too, under a second name**, because NetBird's Android app trusts only the system store for the relay as well.
4. **TURN:** NetBird's relay alone; coturn only on evidence that one of the user's clients fails without it.
5. **The overlay's DNS domain:** NetBird's default, `netbird.selfhosted`.
6. **Node-to-node jobs over the overlay:** out of the MVP.
7. **MVP clients:** Linux (the Ubuntu laptop), macOS, a phone (NetBird's mobile app plus Element X over the overlay) and Windows; the node-CA trust specified for each (§4.1, §4.2) and tested on each (§13.3).
8. **The test box:** the user provides one with a public address and SSH and gives its SSH name later. Until then everything is built and tested offline; Phase 0 and the live acceptance run once the box exists.

---

## 12. Verified

### 12.1 Against NetBird's documentation and source

- **Components:** client, management, signal and relay; recent releases embed STUN in the relay and offer the combined `netbird-server` (management, signal, relay, STUN) configured by one `config.yaml` (`combined/config.yaml.example` at v0.80.0): `server.tls.certFile/keyFile` for its own TLS; `relays` and `stuns` naming external ones switch the embedded ones off.
- **Setup without a sign-in:** `/api/setup` creates the owner and, with `NB_SETUP_PAT_ENABLED=true`, a personal access token of 1 to 365 days; a second call is refused (`management/server/instance/setup_service.go`, `e2e/harness/bootstrap.go`).
- **The relay:** flags `--listen-address`, `--exposed-address`, `--tls-cert-file`, `--tls-key-file`, `--auth-secret` (or `NB_AUTH_SECRET`), `--enable-stun`, `--stun-ports`, `--health-listen-address` (`relay/cmd/root.go`); a static binary at `/go/bin/netbird-relay` in `netbirdio/relay` for amd64 and arm64.
- **The client's trust store:** `x509.SystemCertPool()`, falling back to embedded roots only when there is no system pool (`client/grpc/dialer.go`); the daemon's socket is mode 0666 (`client/cmd/service_socket.go`).
- **The client's command line and status:** `--hostname` (`-n`) is a persistent flag that sets the device's name (`client/cmd/root.go`, `up.go`); `netbird status --json` holds `management.connected`, a boolean, beside the peers' own `connected` count (`client/status/status.go`).
- **The address range:** NetBird allocates peer addresses from the carrier-grade NAT block (RFC 6598). Not written here as digits, by this document's rule.
- **Signal's privacy:** messages through signal are end-to-end encrypted between the peers.

### 12.2 The local rehearsal (Docker on the node, no box)

One Docker network: `netbird-server` 0.80.0 with a certificate from a private CA for a test box name; a "box" container running the relay with STUN on 33080 and a certificate from the same CA, and in its network namespace first `socat` (a plain TCP forward) and then haproxy 2.8 with the configuration of §3 (the box's name to the server, any other name refused); two client containers with the CA added to their system store and `NB_FORCE_RELAY=true`. Results:

- Management and signal **connected through the plain TCP forward and through haproxy**, TLS served by the combined server from the private CA, on one name (question 2 confirmed; gRPC and HTTP through one port).
- `/api/setup` with a token, then one-off setup keys through the API; both clients enrolled; their names were `<host>.netbird.selfhosted`.
- A ping by overlay name went **relayed** (`rels://<box>:33080`, WebSocket), the relay's certificate from the private CA accepted.
- A request with another server name was refused by haproxy.
- Deleting a peer through the API: its name stopped resolving at the other peer within twenty seconds and its daemon fell back to "needs login".

A lesson from it: NetBird's client image runs `netbird up` from its entrypoint whatever command it is given, and with no management URL that is NetBird's public cloud; one container did so for seconds before it was removed (nothing was registered). The implementation never runs that image; the node's client is the release binary.

Not verified, and Phase 0's: the same across the internet with the real box and the SSH tunnel; the name-constrained CA in NetBird's client (Go enforces name constraints; the rehearsal's CA had none); macOS, Windows, iOS and Android trust (§4).

### 12.3 Phase 0, first half: the real box

The box: a 1 GB amd64 Debian 12 cloud VM with a static address and the provider's own DNS name for it, reached by the user's SSH alias, with services of its owner already running (a SOCKS proxy, a mail transfer agent, a service under another account). The provider's firewall opened 22 and 443 only. `ragon-admin remote setup <name> --ssh <alias> --box-only --yes`, run from the node:

- **Deployed in one run, unchanged code paths:** the amd64 relay pulled by its manifest digest on the arm64 node, the binary's SHA-256 equal to the pin on the node and on the box; haproxy 2.6 (Debian 12's) installed and recorded in the manifest as `haproxy=installed`; both accounts; the `sshd` drop-in (the effective settings for other accounts unchanged: forwarding stays `yes`, a TTY stays allowed; for `ragon-tunnel`, `AllowTcpForwarding remote`, no TTY); no ufw or firewalld, so no rule was added. Listening afterwards: haproxy on 443/tcp, the relay on 33080 tcp+udp, STUN on 3478/udp, the relay's health on loopback 9000 and its metrics on 9090. The owner's services kept running, their ports untouched. Resident memory: relay about 22 MB, haproxy about 19 MB.
- **Port 443 from the node, through the provider's firewall:** with the box's name the connection was passed on (haproxy's log: backend `node/tunnel`, and with nothing on the tunnel's port yet, `SC`, closed); with another name, with no server name at all, and with plain HTTP, closed by haproxy (backend `refuse`, `PR`). With a throwaway TLS listener started for the test on the box's loopback 8443 (where the tunnel will land), a handshake with the box's name completed with **that listener's** certificate and an HTTPS request got its page: the TLS was passed through unopened. The listener and its files were removed after.
- **The tunnel account:** the node's tunnel key, with the tunnel's own known-hosts file (filled from the probe, never a first-use scan) and no SSH configuration, logged in to `ragon-tunnel` by the box's DNS name and got `This account is currently not available` (the forced `nologin`, no shell); the same key was refused for the user's account. No forwarding was attempted from the node.
- **`remote status`** showed the two units active, 443 "takes the connection and nothing answers behind it (the tunnel is not up); other names refused", the certificates' 824 days, and the missing node half; exit 1, as it should be.
- **Found:** the relay's metrics port (9090, every interface; §2). The provider's firewall closes it here; from the node 33080, 3478, 8443, 9000 and 9090 took no connection. **The relay is therefore unreachable from outside until the provider's firewall opens 33080/tcp+udp and 3478/udp**, a step in the provider's console that `setup` cannot do. The relay logged that the kernel's UDP receive buffer is below QUIC's wish (416 KiB of 7 MiB); harmless at this scale.
- **Not yet:** everything on the node (§13.3, step 1's second half), and `remote remove` against the real box.

Caveat of this box's name: it is the provider's name for the address, not one the user owns, and the node's CA is now constrained to it. Moving to an owned name later means `remote remove --purge` and enrolling the clients again (decision 3); before any client is enrolled that costs nothing.

### 12.4 Phase 0, second half: the node

The provider's firewall now opens 33080/tcp+udp and 3478/udp. The owner ran `ragon-admin remote setup <box> --ssh <alias>` on the node (gx10-1a2b) from the branch, while a SWE-bench run held the model server; nothing of that run, the model gate or the model server was touched. Checked from the node and the box, with no client:

- **Setup:** one run; the container `dreamference-remote` (86 MB of its 512 MB cap), the user unit `ragon-remote-tunnel.service` (active, no restart), NetBird's client 0.80.0 joined under exactly `ragon-<node id>.netbird.selfhosted`.
- **`remote status`:** exit 0. Box units active; port 443 "the box's name reaches this node's control plane (TLS under the node's CA); other names refused"; certificates 824 days; tunnel active; control plane running; peers 1 enrolled, 1 connected (the node).
- **From the node, by `openssl s_client` with the node's CA:** 443 with the box's name gives the control plane's certificate, verified; 443 with another name, no certificate (haproxy closes it); **33080/tcp gives the relay's certificate, verified**. NetBird's client on the node reports management and signal connected, `rels://<box>:33080` available **via QUIC** and STUN on 3478 available: the relay is reachable across the internet over UDP and TCP.
- **The overlay name resolves on the node** through NetBird's resolver on its interface (IPv4 and IPv6), not through the system's DNS servers.
- **On the box:** the tunnel lands on loopback 8443 only; relay and haproxy active, resident memory about 24 MB and 20 MB, about 490 MB of the box's 1 GB free.
- **Found and fixed:** the install script rewrote the box's `MANIFEST` on every run, so this second run recorded the haproxy that the first run had installed as `haproxy=present`, and `remote remove` would have left the package behind. A rerun now keeps `haproxy=installed` (test `test_a_rerun_keeps_haproxy_recorded_as_installed_by_us`); the box's manifest was corrected by hand, `dpkg.log` confirming the earlier install.
- **Not yet, waiting for the laptop** (not on the LAN): enrolment, the overlay name and the model server from a client, the relay forced, and §9.1 to §9.3. The model server over the overlay was not probed from the node either: during the run only the gate answers, and the check belongs to the client. **§9.4 waits for the run to end:** `audit egress` runs a real `ragon exec` against the model server, which would need `night pause`.

---

## 13. Implementation

### 13.1 Built (branch `remote/vpn-mvp`)

- **Node** (`dreamference/remote/`): `RemoteSettings` (paths, pins, `remote.json`), `RemoteCertificateAuthority` (the constrained CA, `openssl`), `RemoteControlPlane` (the container, `config.yaml`, the API: setup, tokens, setup keys, peers), `RemoteBox` (probe, relay extraction and check, the staged archive, the install and remove scripts, unit states, the check of port 443 from the node), `RemoteTunnel` (key, known hosts, user unit), `RemoteNodePeer` (the node's client, CA, `netbird up`, leave), `RemoteEnrolment` (code, proofs, the LAN listener), `BundleOptions` and `RemoteJoinScript` (`remote code --bundle-file [--ttl] [--join]`), `RemotePublicCertificate` (§15.2) and `RemoteRelayCertificate` (§15.5), `RemoteAccess` (the six commands — `setup --ssh` and `--box-only`, — plus `remote certificate {issue,relay,renew,off,relay-off}`). The advertisement's `remote` key (`NodeServiceFile`, `NodeAdvertiser`), the audit's declared exception, `ragon-admin remote …` in the CLI.
- **Launcher** (`ragon-rs/`): `remote_join.rs` (`ragon node remote join`), the overlay tier and listing in `node.rs`, the overlay name in `NO_PROXY` (`proxy.rs`), the audit's host for an overlay resolution (`audit.rs`), and in `ragon-node-locator` (with its copy in `ragon-web-rs`) the `remote` field, the own-name rule and the LAN-or-overlay choice.
- **Tests:** HMAC vectors shared by the Python and Rust halves (and RFC 4231 case 2), the CA's constraints with real `openssl`, the box's scripts through `bash -n`, the enrolment listener on a scratch loopback port, the 443 handshake's verdicts against scratch loopback TLS listeners (the node's CA, a stranger's certificate, a bare close, nothing), the commands with every seam faked.

### 13.2 Not built yet

- Matrix on the overlay (§8) and the `ragon web` Devices page with the phone's QR code (§4.2).
- `audit egress --remote` (§6), with the Rust audit.
- A `ragon-admin remote` line in `ragon-admin status`, and docs on the user site.
- Ragon over the VPN for 0.9.10: §16, rows R1 to R15 (§16.7).
- ~~A relayed path for Android: the relay's certificate is the node CA's, which the app cannot trust (§15.4).~~ **Built** (§15.5, `dreamference/remote/remote_relay_certificate.py`, `ragon-admin remote certificate relay`).

### 13.3 Phase 0, then the live acceptance

0. **Done (§12.3):** `ragon-admin remote setup <box> --ssh <alias> --box-only`; the box's units active, 443 passing the box's name and refusing others.
1. **Done (§12.4):** the provider's firewall opens 33080/tcp+udp and 3478/udp; `ragon-admin remote setup <box> --ssh <alias>` on the node; `remote status` all green, its 443 line saying the box's name reaches the control plane under the node's CA.
2. From the Ubuntu laptop on the LAN: `ragon` built from the branch, then `ragon-admin remote code` / `ragon node remote join --code …`; on the laptop the node's overlay name resolves, the model server answers over the overlay (a 503 with `Retry-After` from the gate counts during a benchmark night), and again with `NB_FORCE_RELAY=true` on the laptop's NetBird service, which proves the box's relay since the LAN would otherwise win; then on a hotspot, §9.1.
   **Acceptance 1, on the LAN: passed.** The Ubuntu desktop (amd64), enrolled with `remote code` / `ragon node remote join`, ran `ragon exec "Reply with exactly one word: pong"` through the overlay: `pong`, 8.3 s cold and 1.75 s warm; `/v1/models` by the overlay name 200 in 0.02 to 0.04 s; P2P (host/host), about 11 ms; `ragon node list` names the node off the LAN by its overlay name. Two fixes came out of it: the node's root script resets a running NetBird client when the CA changed, and `ragon web --lan` accepts the node's overlay name as a Host (it answered 421 before).
   **Acceptance 2, off the LAN: passed, from a cloud runner, not a phone.** A GitHub-hosted runner (ubuntu-latest, x64, on GitHub's network) in a private repository joins the overlay as an **ephemeral** peer with a bundle from `ragon-admin remote code --bundle-file` (one-use key, ten minutes), installs the pinned NetBird 0.80.0 and the CA as `ragon node remote join` does, and checks the node by its overlay name: the name resolves, `/v1/models` 200 (about 1.1 s), a completion answers `pong` (about 1 s), `ragon web` answers 401 on `/` and 200 on `/pair`. Left to itself the connection was P2P (server-reflexive candidates on both sides) at about 152 ms; with `NB_FORCE_RELAY=true` on the runner's service it went through the box's relay, all checks passing, ping about 164 ms, which proves the relay path from outside. The runner's peer is revoked after each run and the secret deleted once the job has read it; nothing stays enrolled. The log prints pass/fail lines and numbers only, every name, address and key masked. It runs daily from a user timer on the node, alerting the owner only on failure (`scripts/remote_acceptance/run.sh`, docs/dev/remote-access.md). The phone-hotspot run of §9.1 with `ragon exec` on a real laptop is still open; this covers its network half.
3. On the box during that: `tcpdump` for §9.2.
4. `remote revoke` for §9.3; `audit egress` for §9.4.
5. A Mac and a Windows machine as in step 2; an iPhone by hand (§4.2), recording whether it trusts the CA. **Android: done on an emulator, a user CA is not enough** (§4.2); the owner's answer is the public certificate (§15).
6. `remote remove`, then `setup` again: no client re-enrols; `remove --purge` leaves the node and the box as before setup.

---

## 14. Reconciled with main

Once a second build of this design was started on main without knowing of `remote/vpn-mvp` (its Phase 0 and 1, then reverted). The owner's decision that day: the branches are the base, rebased onto main as `remote/overlay`, with the second build's fixes ported in; the deployed box layout stays (haproxy on 443 by server name, the relay on 33080 TCP and UDP, STUN on 3478, the provider's firewall).

### 14.1 Found on the live node

The control plane's container restarted with the node. Its configuration had no `server.store.encryptionKey`, so the server made a new key at that start (its log says so), and since then management answers the saved administrator token with `401 token invalid`: `remote status` shows "management did not answer", and `peers`, `revoke` and `code` cannot work. The owner's password had been discarded, so there was no way back into the API. The overlay itself kept running (the node's client: management and signal connected, relays 2/2).

### 14.2 Ported fixes

1. **The store's key** is made once (`remote/store-key`, 0600) and written into `config.yaml` before every start.
2. **`NB_SETUP_PAT_ENABLED`** only for the one start that creates the owner: started plainly; if management needs its first setup, restarted with it for `/api/setup` on loopback, with a running tunnel stopped first (the tunnel stage starts it again), then plainly again. A wiped store behind a live tunnel can no longer hand the world an owner's token.
3. **The owner's password** is kept beside the token (`remote/owner-password`, 0600), the way back if a token is lost.
4. **No route out:** the container is on the internal Docker network `dreamference-remote`, reached through a loopback proxy (`ragon-remote-control.socket`, `systemd-socket-proxyd`) on the port the tunnel already forwards to, `127.0.0.1:33443`; the tunnel unit is unchanged. Except once: NetBird's server will not start without its two geolocation databases, so when they are missing the first start runs on Docker's default bridge (no port published, no setup token) until NetBird has fetched and checked them, and is then replaced (found in the migration).
5. **Setup keys in files:** `netbird up --setup-key-file` on the node and on clients (0600, deleted after), never `--setup-key` on a command line. `--setup-key-file` is in 0.80.0's client (`client/cmd/root.go`), read by the CLI as the user who runs it.
6. **The CA scope is a setting:** `remote setup --ca-scope <domain>`, by default the parent of the box's name for a name of three labels or more; the CA is constrained to the scope and `netbird.selfhosted`, and the scope is recorded in `remote.json`.

The helpers report failures through their module loggers (the bare line on standard error), so that only the console-facing `RemoteAccess` prints (`T201`, the Python quality ratchet).

### 14.3 The owner's decisions

- **One name:** `remote.dreamference.ai`, a Cloudflare A record to the box, DNS only. The control plane at `https://remote.dreamference.ai:443`, the relay at `rels://remote.dreamference.ai:33080`. CA scope `dreamference.ai`.
- **Pins stay 0.80.0** for the first live acceptance. For the next bump, read from NetBird's published checksums and Docker Hub: 0.81.3 client archives (linux amd64 `cbdea310…b63b1`, linux arm64 `980eef93…c22d`, darwin amd64 `95ef6a3f…cac1f`, darwin arm64 `bc37108e…e71`), `netbirdio/netbird-server:0.81.3` index `sha256:541ecef7…7f1d`, `netbirdio/relay:0.81.3` amd64 `sha256:de516151…0324`, arm64 `sha256:f5f7bba0…41c7`; the relay binary's SHA-256 needs one extraction on the node.
- **The box stays the one already set up**, with its other services untouched.

### 14.4 Matrix on either overlay

The last phase (owner's decision): the homeserver reachable by name on this overlay, the default for a new homeserver once it exists, Tailscale kept as the option for a user who already has it. A homeserver's server name is permanent, so an existing Tailscale homeserver keeps its name and its overlay until `matrix remove`. §8 is rewritten when it is built.


---

## 15. The control plane's public certificate (the owner's decision)

### 15.1 The decision and its reason

Android phones cannot use the node's CA: NetBird's app trusts only the system store, a user-installed CA is not in any store its Go core reads, and a system CA needs a rooted phone (§4.2, proven on an emulator). So the owner decided that **the control plane presents a public Let's Encrypt certificate for the box's public name, `remote.dreamference.ai`**. This reverses §11.3's "the control plane never gets one" and the old non-goal "no public CA" (§10). The trade-off the owner accepted: the name appears in the Certificate Transparency logs, but it is public in DNS already.

What does not change: the overlay's internal names, `ragon web` over the overlay and the CA's name constraints stay under the node's CA, and clients still get the CA in their bundle (§4.1). The box holds neither the public certificate nor its key, and goes on passing 443 through by server name.

### 15.2 How it is built

- **On the node, as the user:** lego, the ACME client, pinned by release and SHA-256 (5.5.2, the release's checksum file), downloaded once into `~/.config/dreamference/remote/acme/bin/`. It runs DNS-01 against the owner's Cloudflare zone with the token in `~/.config/dreamference/cloudflare-token` (DNS edit on the zone; refused when group or others may read it), passed by file (`CF_DNS_API_TOKEN_FILE`) and never printed. Its account (no e-mail) and the certificate are kept in `~/.config/dreamference/remote/acme/`, files 0600 in 0700 folders; EC P-256. `dreamference/remote/remote_public_certificate.py`.
- **The CAA record.** The box answers for its name on 443, so without one it could prove control of the name to any public CA and serve a trusted certificate of its own. Before issuing, the node writes on the box's name, and only there: `issue "letsencrypt.org; validationmethods=dns-01; accounturi=<the node's account>"` (RFC 8657) and `issuewild ";"`. Only the node's ACME account can then issue, and only by DNS-01, whose token never leaves the node. The staging account's URL is listed too while it exists.
- **Into the control plane:** the certificate with its chain and its key are copied into `server/tls.crt` and `server/tls.key`, which the container mounts, and the container is restarted (`docker restart`, the same configuration, still no setup token and no route out), because NetBird's combined server reads its certificate once, at start (0.80.0, `encryption.LoadTLSConfig`). The command waits until the control plane presents the new leaf on loopback. `remote setup` run again keeps the public certificate in front.
- **Renewal:** the user units `ragon-remote-certificate.timer` (daily, randomised by up to 45 minutes) and `.service` (`ragon-batch.slice`, `Nice=10`) run `ragon-admin remote certificate renew`: lego renews when fewer than 30 days remain or when the CA's renewal information says so, and the control plane is restarted only if the certificate changed. `remote remove --purge` disables the timer.
- **Verification:** the node's own calls to management verify against the system store and the node's CA. `remote status` verifies 443 against the system store and requires exactly the leaf the node installed, so a public certificate the box got some other way still shows as foreign; it adds the public certificate's issuer, its days left and the timer's state.
- **Commands:** `ragon-admin remote certificate issue [--staging]`, `renew`, `off` (§3).

### 15.3 Verified

- **Staging first:** `remote certificate issue --staging` got a certificate from Let's Encrypt's staging CA under the CAA record; the record was propagated in about a minute; nothing was served.
- **Production:** a 90-day certificate, `Let's Encrypt YE2`, chained `YE2 → Root YE → ISRG Root X2 → ISRG Root X1`, so a store that has X1 alone validates it. `openssl verify` against the system store passed on the node and on the Ubuntu desktop.
- **The switch (13:04 UTC):** the control plane was restarted with it while the node pinged the desktop over the overlay every 0.2 s: **no packet was lost** across the restart, since the WireGuard sessions are peer to peer. Afterwards the node's and the desktop's NetBird clients reported management and signal connected and relays 2/2. Neither daemon needed a restart, because the system store they loaded at start already holds Let's Encrypt's roots. `openssl s_client` from the node to the box's 443 verified the public chain. `remote status` was all green, its 443 line "the box's name reaches this node's control plane (its public certificate)".
- **The daily off-LAN acceptance** (13:20 UTC, the Linux runner, which still installs the CA as `ragon node remote join` does) passed against the public certificate: management and signal connected in 5 s, the node's overlay name, `/v1/models`, `pong` and `ragon web` all answered.
- **Android, with no CA of ours on the emulator:** **management and signal pass, the data path does not.** On the same Android 14 emulator on a GitHub-hosted runner, with no CA of ours in the user store or the system store, NetBird's app v0.6.2 enrolled with a one-use key and reported Connected: the public certificate is accepted. A ping by the node's overlay name got 0/5 replies. The Go core logged the relay refused on both transports, `failed to dial via quic: … x509: certificate signed by unknown authority` and the same over WebSocket on 33080, so the emulator had no relayed path, and peer to peer did not come up from behind the emulator's own NAT. The earlier control arm, with the node's CA in the system store, pinged 5/5 because it trusted the relay as well. So Android now needs nothing installed to join, but to reach the node it needs either a peer-to-peer path (a real phone on a network that allows one; not yet tried) or a relay certificate it trusts (§15.4). The emulator's peer was revoked after the run.

### 15.4 What is left

- **The relay for Android: decided, §15.5.** A public certificate for the relay under a second name, `relay.<domain>`.
- **iOS** is unchanged (a configuration profile, §4.2), and now probably not needed for management.
- Let's Encrypt is shortening certificate lifetimes. The renewal follows its renewal information, and the 30-day threshold still applies to shorter certificates.

### 15.5 The relay's own public certificate (the owner's decision)

**Why.** NetBird's relay client verifies the relay against the system store (§15.4), so an Android phone had management and signal but no relayed path; behind carrier NAT that means no data path. The owner decided to give the relay a public certificate.

**The design: the box's key can never vouch for the control plane.**

- **A second name.** The relay is reached at `relay.<the box's parent domain>` (`relay.dreamference.ai` for `remote.dreamference.ai`; `--name` overrides). The control plane's name, its certificate and its key are untouched and never leave the node. Management and signal stay at the box's name on 443; only `relays.addresses` in the control plane's configuration, the relay's `--exposed-address` and the bundle's `relay` field change, to `rels://<the relay's name>:33080`. STUN stays at the box's name (UDP, no TLS).
- **DNS.** The relay's name gets the box's own A and AAAA records, copied through Cloudflare's API, **unproxied** (the relay speaks UDP). They are made before the first challenge, even in a staging run: for a name that does not exist yet the resolvers answer NXDOMAIN for `_acme-challenge.<name>` from their cache and lego's propagation check times out (seen).
- **A second ACME account.** lego's account `ragon-relay` (in `remote/acme/`, beside the control plane's `ragon-node`) issues for the relay's name only.
- **A second CAA record set** on the relay's name, written like the first (§15.2): `issue "letsencrypt.org; validationmethods=dns-01; accounturi=<the relay's account>"` (and the staging account's while it exists) and `issuewild ";"`. The control plane's account is not in it and the relay's account is not in the control plane's, so neither name can be issued for under the other's account, and no other CA will issue for either name to the box.
- **Issued on the node, pushed to the box.** The same pinned lego and Cloudflare token (passed as a file, **never copied to the box**); DNS-01 only. What goes to the box, over the user's own SSH, is the relay's certificate with its chain, its key and its systemd unit (`RemoteBox.update_relay`). The root script installs those three and restarts `ragon-relay.service` and nothing else, then checks it is active: it names no other unit, package, file or firewall rule, and none of the box owner's other services. The 443 passthrough by server name is in haproxy's configuration, which is not touched, and keeps passing the box's name.
- **Renewal.** The existing daily timer: `remote certificate renew` renews the control plane's certificate and the relay's, each only when lego says it is due, restarts the control plane only for its own new leaf, and pushes the relay's certificate only when lego's leaf differs from the one last pushed (`relay_pushed` in `remote.json`), restarting the relay alone. One failing does not stop the other.
- **The alert.** The renewal service has `OnFailure=ragon-remote-certificate-alert.service`, which runs `owner-notify` (the Telegram path the acceptance run uses). Earlier, a failed renewal was silent.
- **Status.** `remote status` adds "Relay cert: <issuer>, valid N more days, presented by the box": a handshake with the relay's port, verified against the system store, that must present lego's current leaf.
- **Commands.** `ragon-admin remote certificate relay [--staging] [--name N]` and `relay-off` (`dreamference/remote/remote_relay_certificate.py`).

**The switch and its window.** The order is: DNS and certificate; the relay on the box (new certificate, new exposed address), checked from the node against the system store for exactly the new leaf; then the control plane's configuration and a restart of its container. Between the relay's restart and the peers' next management sync, a peer that still holds the old relay address cannot use the relay (the certificate no longer matches the old name); peer-to-peer sessions are unaffected. If the box does not present the new leaf, or management cannot be restarted, the node CA's relay certificate and the old address are put back (`relay-off` does the same by hand).

**What a peer does.** Management hands the relay's address to a peer in its sync response, so existing peers learn the new address without re-enrolment; what each client did is recorded under Verified below. The bundle for a new client carries the new address; the Rust side treats it as an opaque string.

---

## 16. Ragon over the VPN, for release 0.9.10 (the owner's request)

### 16.0 The owner's words and the scope

The owner (2026-11-28): "It needs to work over our vpn"; "when I run the Mac app, if it can't connect there has to be a button to connect through VPN"; "once the updated VPN spec is ready make it part of 0.9.10". "The VPN" is this document's overlay: NetBird, with the control plane on the node (§0).

This section is the specification for 0.9.10. It builds on three branches: `fix/overlay-legacy-prefix` (the old peer-name prefix, accepted in review for 0.9.9; called **A** below), `fix/remote-overlay-autofind` (NetBird's peer list as a source of candidates and `ragon node use <overlay name>`; **B**, rejected in its second review until findings B-1 and B-2 are fixed) and `feat/app-connect-through-vpn` (the desktop app's recovery screen; **D**). Where this section and §5 or §7 disagree, this section wins, and §5 and §7 are rewritten to match when the rows of §16.7 land.

What "works over the VPN" means here, in one sentence: **a client that is off the node's LAN but on the node's overlay reaches its own node, proven to be that node in every session, without the user typing a command; when it cannot, it says why in one line and, in the desktop app, offers a button.**

Terms used below:
- **Client:** any of the five ways a user reaches a node: the terminal agent (`ragon`), `ragon web` in a browser, the desktop app (Mac, Windows, Linux), and the helper programs that read `node.json` (`ragon-search`, `ragon-fetch`, `ragon sync`). Windows and Mac clients run the same launcher code as Linux (AUTH spec, target line).
- **Overlay name:** the node's peer name under the overlay's domain, `ragon-<node id>.netbird.selfhosted` (or the legacy `mightling-<node id>.…`, §16.2).
- **Pin:** the node's gate CA, stored by the launcher at `~/.ragon/nodes/<node id>/ca.pem` ([AUTH](./DREAMFERENCE_AUTH.md) §6). Not the remote-access CA of §2, which only the overlay's own TLS uses.
- **Trusted source of an overlay name:** the HMAC-checked join bundle (§4.1), the node's own LAN advertisement (§7), or the machine-wide join record written by the one-line join (§16.1.3). NetBird's peer list is **not** a trusted source: any peer chooses its own label (review findings F1, F2, B-3).

### 16.1 A client off the LAN finds its node with no command

#### 16.1.1 The order, for every client

The locator's tiers (§5) stay; what changes is where a name may come from and how the first contact is made.

1. **The name is already known** from a trusted source (`node.json`'s `remote`, the join record of §16.1.3): tier 4 of §5. NetBird is asked first (`netbird status --json`, bounded to 2 s), the name is resolved only while management is connected, and the session runs over TLS under the pin (§16.4). Nothing to type.
2. **The node is remembered by id, the name is not known** (a client that paired on the LAN before remote access was set up, or before the advert carried the name): the launcher reads NetBird's peer list. If **exactly one** listed peer carries that id under a node-shaped name and this machine holds a **pin** for the id, the launcher proves the node over TLS under the pin (§16.4) and, when the proof passes, remembers the name in `node.json` and uses it, printing one line: "Reached <node> over the VPN as <name> (identity checked)." Nothing to type. A proof that fails is a refusal (§16.5), never a fallback.
3. **Nothing is remembered, or no pin:** the peer list only *names* candidates (B as reviewed): the terminal prints "NetBird lists a Ragon node peer <name>. Ragon does not use it by itself; to use it: ragon node use <name>", the desktop app shows its button (§16.3). Adoption is the user's choice, with the warning of §16.3.3.

Step 2 is new against B (where every peer-list name needs `ragon node use`): it is safe because the pin, not the label, decides, and the pin was taken on the LAN or from the bundle (§16.4.2), never over the overlay.

#### 16.1.2 Per client

| Client | Finds its node by | Where it differs |
|---|---|---|
| Terminal agent, Linux | §16.1.1 in the launcher | NetBird at `/usr/local/bin/netbird` (§4.1) or on `PATH`. |
| Terminal agent, Mac | the same code | NetBird at §4.1's path, then the location NetBird's own Mac installer uses; the launcher looks in fixed paths, not only on `PATH`, since a desktop app started from the Dock has a short `PATH`. |
| Terminal agent, Windows | the same code | `%ProgramFiles%\Ragon\NetBird\netbird.exe` (§4.1), then NetBird's own installer's location. The daemon is a Windows service; `netbird status --json` needs no administrator. |
| Desktop app (Mac, Windows, Linux) | it starts the launcher's app-server, which runs §16.1.1; the app never resolves a node itself and **never passes an overlay address as a model-host override** (D does today, through `DREAMFERENCE_VLLM_HOST`; that skips the proof and is removed, row R9). | The button of §16.3 when start-up fails. |
| `ragon web` in a browser | the browser goes to `https://<overlay name>:3100`; the address is shown on the node's Devices page and by `ragon node list` ("off the LAN: <name>") | The browser cannot run the locator; it trusts the overlay name's certificate through the system store, where the join installed the remote-access CA (§4.1). The pairing cookie is the same as on the LAN (§4.3). |
| `ragon-search`, `ragon-fetch`, `ragon sync` | the locator crate (`reachable()`) and `node.json` | An overlay-only node is used only while NetBird reports management connected (review B-4); otherwise they report "the VPN is not connected" and send no name to the system resolver. They use the pinned TLS URL like the launcher (§16.4). |

#### 16.1.3 Machines that joined without the launcher

A machine enrolled by the one-line join of §4.5, or by hand in NetBird's own app with a setup key, has no `node.json`. In 0.9.10 the one-line join also writes a **machine-wide join record**, root-owned and world-readable: the node's id, its overlay name, the management URL's host name and the node's gate CA (Linux `/etc/dreamference/remote-node.json`, Mac `/Library/Application Support/Ragon/remote-node.json`, Windows `%ProgramData%\Ragon\remote-node.json`). It came from the owner's own channel and was installed by root, so the launcher treats it like the bundle: it fills `node.json` and the pin on the first run. A machine enrolled by hand in NetBird's app gets no record and falls under step 3 of §16.1.1.

#### 16.1.4 The bundle grows two fields

The join bundle (§4.1, and `--bundle-file` of §3) also carries, under the same HMAC: the node's **gate CA** (AUTH §6), which `ragon node remote join` stores as the pin; and nothing new beyond that. `node.json` also records the **management host name** from the bundle (`remote_management`, a name, never an address). The launcher compares it with the management URL NetBird reports; when they differ, the machine's NetBird is connected to another network and the overlay tier is skipped with the message of §16.5 (this also closes review P-1, a name whose domain is not this NetBird's).

### 16.2 The old and the new peer-name prefix

- **Accepted:** `ragon-<id>.<domain>` and the legacy `mightling-<id>.<domain>`, both with the id of the node they are checked against, a non-empty domain and the character check before the prefix (A, `overlay_name_is_its_own` in both copies of the locator). Accepted **only** where a name comes from a trusted source (§16.0) or from a peer-list entry that then passes the TLS proof (§16.1.1 step 2). The desktop app's own check (`vpnRoute` in `desktop/electron/src/nodes.ts`) accepts both prefixes too (row R9).
- **Why both is a risk, and how it is covered:** a node holds one of the two labels; the other is free, and any peer can take it (review F2). A free label never wins: a name from the peer list is used only with a passing proof under the pin or with the user's explicit consent, a name already in `node.json` is never replaced by a peer-list name (`ragon node forget` first), and two listed peers with the same id are a refusal naming both. On the node, `ragon-admin remote status` and `remote peers` mark any **other** peer holding either label with the node's id ("<peer> claims this node's name; revoke it: ragon-admin remote revoke <peer>"), and `status` exits 1 while one does (row R7).
- **The migration.** Nothing moves on its own. A node that enrolled before the rename keeps `mightling-<id>` and works as it is. `ragon-admin remote rename-peer` (new, row R7) moves it to `ragon-<id>`: it says what it will do, runs `netbird up --hostname ragon-<id>` on the node, checks with management that the node now holds exactly `ragon-<id>.netbird.selfhosted` (a suffix fails loudly and puts the old name back), updates `remote.json` and the advertisement. Clients follow without a command: a client that holds the old name finds it no longer resolves, finds the new one in the peer list under the same id, proves it under the pin (§16.1.1 step 2), and only then replaces the held name (the one case where a held name is replaced: the proof says it is the same node). A client without a pin is told "Your node now appears as <new name>. Run: ragon node forget, then ragon node use <new name>" or picks it up on its next LAN visit through the advert.
- **When the legacy prefix goes:** not in 0.9.x (open question 1).

### 16.3 The desktop app's "Connect through VPN" button

#### 16.3.1 When it shows

On the start-up failure screen (D's recovery view), beside "Start again", whenever the agent could not start because **no node was found or the remembered node did not answer**. It shows on every platform, whether or not NetBird is installed: what it does then depends on the state it finds. It does not show for other start-up failures (a broken install, a refused sign-in). After the user has used it once, the app remembers the choice and, the next time the LAN finds no node, tries the VPN route once by itself before showing the screen (D's persisted preference).

#### 16.3.2 What it does

The button runs one check ("Checking the VPN connection…") and lands in one state:

| NetBird on this machine | The app shows | Next step offered |
|---|---|---|
| Not found (fixed paths of §16.1.2) | "NetBird is not installed. Enrol this computer once at home, on your node's network." | The user guide's join page; "Node address" field |
| Installed, needs login (never enrolled, or revoked) | "This computer is not enrolled for remote access, or its access was revoked. Join once on your node's home network." | The guide; "Node address" |
| Installed, management not connected | "NetBird is disconnected. Connect it, then retry." | "Retry VPN connection" |
| Connected to another network (§16.1.4) | "NetBird is connected to a different network than your node's." | "Retry VPN connection" |
| Connected, the node's name known (§16.1.1 step 1 or 2) | "Connecting to your node through VPN…", then the agent starts | none |
| Connected, name unknown, candidates listed | the dialog of §16.3.3 | the dialog |
| Connected, no node-shaped peer | "The VPN is connected, but no Ragon node is on it. Check that the node is on, or enter its address." | "Retry VPN connection"; "Node address" |
| Connected, name known, node does not answer | "The VPN is connected, but the node did not answer. Check the node and retry, or enter its address." | "Retry VPN connection" |

To start the agent the app restarts the launcher's app-server with no host override; the launcher's locator does the work and the proof (§16.4). The candidates come from `ragon node peers --json`; the app offers only entries with `unique: true` and lists the others greyed with "two peers claim this node; ask the node's owner".

#### 16.3.3 The dialog

Title: "Connect to <overlay name>?". Body, always: the node's name and id as the peer list gives them, and one of two texts:

- **The machine holds a pin for that id:** "Ragon will check that this is your node by its certificate before sending anything." The button "Connect" runs `ragon node use <name>`. A failed proof shows the launcher's refusal (§16.5) and adopts nothing; the dialog offers no way round it.
- **No pin:** "Ragon cannot check that this is your node. Any computer on this VPN can give itself this name. If it is not your node, it will receive your prompts, your code and your keys. Connect only if you know this VPN contains only your own machines." The button reads "Connect anyway" and is not the default; "Cancel" is. Only then does the app run `ragon node use <name> --yes`.

If `node.json` holds another node, the dialog adds: "This replaces <other node>, which this computer uses now." (review B-6). Exit code 1 from `ragon node use` shows its standard error text unchanged.

### 16.4 The node's identity is proven in every session

#### 16.4.1 The rule

Every session to a node over the overlay (the model gate on port 8000; `ragon sync` to `ragon web`; the helper programs) is **TLS under the pin**, never plain HTTP:

- The launcher resolves the overlay name through NetBird (only while management is connected), and connects to `https://<node name>.local:<port>` with that name pinned to the overlay addresses, **only the pinned CA trusted and built-in roots off**, redirects off (review B-7). This is the client B's `prove_overlay_node` already builds; `resolve_host` returns that URL for `Resolution::Overlay` instead of the plain one (review B-2, P-2). Codex's HTTP clients get the pinned CA as they do on the LAN (AUTH §6).
- The certificate must chain to the pin and name the node; the node id in `/ragon/v1/info` read over that connection must be the remembered id. Anything else ends the session before a prompt is sent.
- The check runs at every launcher start and every app-server start. A cached "proven" is never carried across sessions.

**Why a relaying or name-squatting peer is refused.** A peer that took the node's name but is not the node has no certificate under the pin: the handshake fails. A peer that only relays TCP to the real node (review B-2) passes the handshake, but the TLS session ends at the real node, so the relay sees only ciphertext and can neither read nor change the prompts, the code or the answers; it can only drop traffic, which the user sees as "the node did not answer". Sign-in over the overlay works as on the LAN, because the gate is reached over the TLS it requires (AUTH's invariant "a pinned node is never used over plain HTTP again" holds on the overlay too).

#### 16.4.2 Where a pin may come from

- On the LAN, at the first contact with a node found by a browse (AUTH §6, unchanged).
- From the join bundle (§16.1.4) or the machine-wide join record (§16.1.3).
- **Never over the overlay.** The launcher does not fetch `/ragon/v1/ca.pem` from an overlay name. A first contact over the overlay without a pin is the "no pin" case of §16.3.3 and step 3 of §16.1.1.
- A failed proof never advises resetting the pin (review B-1): the text is "A machine that is not your node may hold this name. Reset the pin (ragon login --reset-pin) only if you set the node up again, and do it on its home network."

#### 16.4.3 Clients without a pin

A client enrolled before 0.9.10 whose name came from a trusted source but which never met the gate on the LAN has no pin. It keeps working as in 0.9.9 (plain HTTP to its own label, which the node holds) and prints once per day "This node's identity is not checked over the VPN. Visit the node's home network once, or join again, to fix this." A name adopted from the peer list with `--yes` and no pin is treated the same way, with the warning repeated in `ragon node list`. Whether to refuse these after a grace period is open question 2.

### 16.5 What the user sees when it fails

One line in the terminal (the launcher's note), the same text in the desktop app's recovery screen, then the next step. Nothing is sent to the node in any of these cases.

| Failure | Message | Next step |
|---|---|---|
| NetBird not installed | "No Ragon node found on this network, and NetBird is not installed on this computer." | Join on the LAN (§4.1) |
| NetBird needs login | "This computer is not enrolled for remote access, or its access was revoked." | Join on the LAN |
| Management not connected | "This machine is enrolled for remote access to <node> (<name>), but the VPN is not connected." | Connect NetBird |
| NetBird of another network (§16.1.4) | "NetBird is connected to <host>, not to your node's network (<host>)." | Switch NetBird's profile |
| Name does not resolve | "…, but its name does not resolve on the VPN (the node may be off, or its VPN peer was removed)." | Check the node; `ragon-admin remote peers` on it |
| Name resolves, no answer | "Reached <name> on the VPN, but the node did not answer on port <port>." | Check the node's server |
| Node busy (model gate, benchmark night) | the gate's 503 with its `Retry-After`, as on the LAN (§6) | wait |
| Proof fails: wrong certificate or wrong id | "Refused <name>: it did not prove it is <node>. A machine that is not your node may hold this name." | Tell the node's owner; `remote status` on the node names the squatter (§16.2) |
| Two peers claim the id | "Two VPN peers claim node <id>: <a>, <b>. Ragon uses neither." | The node's owner revokes the wrong one |
| Name not the node's own (prefix, id or domain) | "Ignored <name>: it is not node <id>'s name on this VPN." | none |
| Candidate listed, name unknown | "NetBird lists a Ragon node peer <name>. Ragon does not use it by itself; to use it: ragon node use <name>" | the command, or the app's button |
| No pin (adopting, or a pre-0.9.10 client) | the warning of §16.3.3 or §16.4.3 | proceed knowingly, or visit the LAN |
| Would replace another node | "This replaces <other node>. Run ragon node forget first, or confirm." | confirm |

The desktop app never shows the raw NetBird JSON; its diagnostic log keeps NetBird's state names (`NeedsLogin`, `management.connected`) for support.

### 16.6 Acceptance tests, per platform, without the real network

Every test runs offline under the suite's existing guards (§9.5): no real NetBird, no real DNS, no port beyond a scratch loopback listener. Three shared fixtures:

- **A fake NetBird:** a stand-in program at the fixed path (a shell script on Linux and Mac, a `.cmd` on Windows) that prints a chosen `status --json` (daemon state, `management.connected`, the management URL, `peers.details[].fqdn`, the top-level own name) and can hang, to test the 2 s bound.
- **A fake node:** a scratch loopback TLS listener with a certificate from a test gate CA, serving `/ragon/v1/info` and `/v1/models`, with the overlay name pinned to its loopback address through the client's resolver override (`resolve_to_addrs`), so no DNS is used.
- **Two impostors:** a listener under another CA claiming the same id (squatter), and a plain TCP forwarder to the fake node (relay). A test asserts that, through the relay, the bytes seen by the forwarder never contain the prompt's text.

| # | Test | Linux | Mac | Windows |
|---|---|---|---|---|
| T1 | Name from `node.json`, NetBird connected: the session goes to `https://…` under the pin, never plain HTTP | launcher, CI | launcher, Mac runner | launcher, Windows runner |
| T2 | Remembered id, no name, one listed peer, pin present: proven, remembered, used; the one line printed | ✓ | ✓ | ✓ |
| T3 | The same with the squatter: refused, nothing written, the refusal text of §16.5 | ✓ | ✓ | ✓ |
| T4 | The same with the relay: the session completes, the forwarder sees no plaintext | ✓ | ✓ | ✓ |
| T5 | Nothing remembered, one peer: only the hint; no request reaches either listener | ✓ | ✓ | ✓ |
| T6 | `mightling-<id>` and `ragon-<id>` both accepted from the bundle and the advert; the free one from the peer list refused without proof; two claims refused | ✓ | ✓ | ✓ |
| T7 | Rename: held legacy name stops resolving, new name proven, replaced; without a pin, not replaced | ✓ | ✓ | ✓ |
| T8 | Each row of §16.5 gives its exact message (one test per row, the fake NetBird's state chosen) | ✓ | ✓ | ✓ |
| T9 | Overlay down: no overlay name reaches the system resolver (a resolver stand-in that fails the test if asked), launcher and `reachable()` | ✓ | ✓ | ✓ |
| T10 | NetBird found at the fixed paths when `PATH` is empty | `/usr/local/bin` | §4.1's and NetBird's installer's | `%ProgramFiles%` both |
| T11 | Bundle with the gate CA: `remote join` stores the pin and `remote_management`; another management URL skips the overlay tier | ✓ | ✓ | ✓ |
| T12 | Join record (§16.1.3) read once into `node.json` and the pin; a record not owned by root (or SYSTEM) ignored | ✓ | ✓ | ✓ |
| T13 | Desktop app: each state of §16.3.2 from CLI stand-ins (Electron tests); the dialog's two texts and the "replaces" line (UI tests); "Connect anyway" not the default; no host override passed to the app-server | ✓ | ✓ | ✓ |
| T14 | Node side: `remote status` and `peers` flag another peer holding either label (faked management API); `rename-peer` restores the old name on a suffix | ✓ (Python suite) | – | – |
| T15 | `ragon web` answers with the overlay name as Host and its certificate verifies under the remote-access CA (ragon-web-rs, scratch listener) | ✓ | ✓ | ✓ |

CI runs T1–T13 and T15 on the Linux, Mac and Windows runners the release build already uses; T14 in the Python suite. The live check by hand (a Mac off the LAN, the button pressed, a Windows laptop on a hotspot) is §13.3 step 5 and row R15; it does not gate the suite.

### 16.7 Implementation rows for 0.9.10

Size in agent-days; tier 1 is the strongest model (security-sensitive code and reviews), tier 2 a mid model (ordinary features and tests), tier 3 the local model through Ragon's `task` (mechanical edits with one clear test).

| Row | Work | Size | Tier | Depends on | Builds on |
|---|---|---|---|---|---|
| R1 | Land A (legacy prefix, enrolled-but-silent note, `NO_PROXY`) if 0.9.9 did not take it | 0.25 | 2 | – | `fix/overlay-legacy-prefix` |
| R2 | Per-session TLS under the pin over the overlay (§16.4.1): `resolve_host` returns the pinned `https://<node>.local` URL for `Resolution::Overlay`; Codex pointed at the pin; sign-in over the overlay | 1.5 | 1 | R1 | `fix/remote-overlay-autofind` |
| R3 | Review fixes B-1 (refusal text), B-5 (hint only after the last address fails), B-6 ("replaces" in question and refusal), B-7 (no redirects) | 0.5 | 2 | R2 | `fix/remote-overlay-autofind` |
| R4 | Automatic adoption with a pin (§16.1.1 step 2) and the rename follow (§16.2), both only after a passing proof | 1 | 1 | R2 | `fix/remote-overlay-autofind` |
| R5 | Locator crate, both copies: overlay-only node only while NetBird is connected (B-4); pinned TLS for `ragon-search`, `ragon-fetch`; `ragon sync` over the same rule | 1 | 2 | R2 | `fix/remote-overlay-autofind` |
| R6 | Bundle carries the gate CA; `node.json` gets `remote_management`; management-URL check and the "another network" message (§16.1.4, P-1); pin never taken over the overlay (§16.4.2) | 1.5 | 1 | R2 | `fix/remote-overlay-autofind` (Rust) and main (`RemoteEnrolment`, Python) |
| R7 | Node side: squat flag in `remote status` and `remote peers`; `ragon-admin remote rename-peer` | 1.5 | 2 | – | main |
| R8 | One-line join writes the machine-wide join record; the launcher reads it once (§16.1.3) | 1 | 2 | R6 | main (`RemoteJoinScript`) and `fix/remote-overlay-autofind` |
| R9 | Desktop app: states of §16.3.2 with `ragon node peers --json` and `ragon node use`, the dialog of §16.3.3, both prefixes in `vpnRoute`, the `DREAMFERENCE_VLLM_HOST` route removed | 2 | 2 | R2, R3, R6 | `feat/app-connect-through-vpn` |
| R10 | NetBird found at fixed paths on Mac and Windows, including NetBird's own installer's locations (launcher and app share the list) | 0.5 | 3 | – | `fix/remote-overlay-autofind`, `feat/app-connect-through-vpn` |
| R11 | Messages of §16.5, one place, the same strings in the launcher and the app | 0.5 | 3 | R2–R6 | `fix/remote-overlay-autofind` |
| R12 | Offline fixtures (fake NetBird, fake node, squatter, relay) and T1–T15 on the Linux, Mac and Windows CI runners | 2 | 2 | R2–R11 | all three |
| R13 | Docs: §5 and §7 rewritten to this section; user guide's remote page; `docs/desktop.md`; `docs/dev/remote-access.md` | 0.5 | 3 | R2–R9 | main |
| R14 | Security review of R2–R9 together (relay, squat, pin source, app consent) and one re-review of its fixes | 1.5 | 1 | R2–R9 | – |
| R15 | Live check by hand: a Mac and a Windows laptop off the LAN, enrolled, pressing the button; a revoked client; the legacy-named node before and after `rename-peer` | 0.5 | 2 | R14 | – |
| | **Total** | **15.75** | | | |

The critical path is R1 → R2 → R6 → R9 → R12 → R14 → R15, about 9.25 agent-days; R4, R5, R7, R8, R10, R11 and R13 run beside it.

### 16.8 Open questions, each with a recommended default

1. **How long should Ragon keep accepting the old peer-name prefix `mightling-`?** Recommended default: through every 0.9.x release, and drop it in 1.0 only after `ragon-admin remote rename-peer` has run on every node the owner has; until then, the node's `remote status` flags any other peer that takes either name.
2. **Should a client with no pin still be allowed to use its node over the VPN over plain HTTP (clients enrolled before 0.9.10 that never met the node on its home network)?** Recommended default: yes in 0.9.10, with a daily one-line warning; refuse it from 0.9.11, by which time a LAN visit or a fresh join has given every such client a pin.
3. **Should the node restrict the VPN so that clients can reach only the node, not each other?** Today every peer may reach every peer (§10), which is what lets one client squat a name the others look for. Recommended default: yes, add a "clients reach the node only" access rule in NetBird's management on the node in 0.9.11; it is not needed for 0.9.10 because the pin already refuses a squatter.
4. **Should the desktop app show "Connect through VPN" on a computer that has never had NetBird installed?** Recommended default: yes; pressing it explains the one-time join at home and opens the guide, so a user who does not know about the VPN learns that it exists.
5. **Should the app try the VPN by itself on the first start, before the user has ever pressed the button?** Recommended default: only when this computer was enrolled with `ragon node remote join` or the one-line join (the name and the pin are already trusted); otherwise wait for the button.
6. **Should the one-line join's machine-wide record (§16.1.3) be written on machines that already have the launcher?** Recommended default: yes; the launcher reads it once into the user's `node.json` and leaves it, so every account on that machine finds the node.
7. **What happens to a computer whose NetBird is connected to a different VPN than the node's (an employer's network)?** Recommended default: Ragon skips the VPN path and says which network NetBird is on; it never reads that network's peer list for candidates, so a machine there named like a Ragon node is never offered.
8. **Should `ragon web` in a browser on Linux also install the remote-access CA into the browser's own certificate store, which some Linux browsers read instead of the system store?** Recommended default: no; the guide shows the one import step, since the browser stores differ by distribution and the join already runs with the rights it needs only for the system store.
