# Certificates: every certificate renews itself

Status: *ruled by the owner 2027-01-01 (tracker #7206), a gate of 0.9.13; spec only, nothing of §5 is built.*
Code read at `next/0.9.13` 1dad677cc3. "Read, not run" marks a behaviour taken from the code and not yet seen on a machine.

This file is the one place for how long a certificate lives, who renews it, and what the user sees when renewal cannot work. Other specs keep what a certificate is *for*. Where their text says something else, §7 puts both texts side by side; none of them is changed here.

## 1. What is decided

1. Every certificate in the product renews itself before it ends, and no user is asked to act. All of it is in 0.9.13, as a gate.
2. The cluster authority of a new cluster lives 30 years. No rotation to a new key is built.
3. A law holds it: each certificate has a test that moves the clock past its end (§3.8, §4).
4. Where renewal cannot work, the user is warned early and plainly.
5. A failed renewal of a public certificate is tried again the same day, as a fresh order without the `replaces` hint. If that fails too, Admin and the phone bridges warn once a day from 21 days before the end and once an hour in the last 3 days (#5708).
6. One token is in scope: the management token of remote access (#4893). It gets the longest life allowed, renews itself, can be recovered when it has run out, and has a clock test. Every other token and key keeps its own rules.

Out of scope: signing of installers and programs, and every key or token not named in 6.

## 2. The certificates

Two tables with the same ids. "None" and "nobody" are findings, not gaps in the search.

### 2.1 Who makes it, how long it lives, who renews it

| Id | Certificate and use | Signed by | Life | Renewed by, when | Taken into use without a restart |
|---|---|---|---|---|---|
| C-1 | **Cluster authority**: signs C-2 and C-3, and is what clients pin. Made by the root helper, `dreamference/vllm_server/host_root_helper.py:440` (`ca_init`); the key is readable by root only | itself | 3650 days (`host_root_helper.py:462`) | The same function issues it again **with the same key and name** when fewer than 1000 days are left (`host_root_helper.py:450`). Called from `NodeCertificate.ensure_primary` (`dreamference/node/node_certificate.py:320`) | Yes on nodes: a changed trust text is sent (`node_certificate.py:149`). Clients: see 2.2 |
| C-2 | **Primary's door**, `primary.pem` | C-1 | 825 days (`host_root_helper.py:580`) | The open door looks every 12 hours (`dreamference/node/cluster_door.py:89`), renews under 60 days (`node_certificate.py:355`) | Yes, `dreamference/node/cluster_tls.py:152` |
| C-3 | **Node link**, `node.pem` on each paired node | C-1 | 825 days (same line as C-2) | The primary, daily at 05:23 UTC (`dreamference/node/cluster_certificate_timer.py:45`), under 60 days (`node_certificate.py:277`), **over the pairing's SSH**, which does not need the old certificate. Installed by `dreamference/node/node_certificate_receiver.py:158`; on Windows and macOS `ragon-rs/remote-node/src/cluster_certificate.rs:359` | Yes, `cluster_tls.py:99`, `ragon-rs/remote-node/src/cluster_port.rs:45` |
| C-4 | **Node authority** ("Ragon node CA"): signs C-5 | itself | 3650 days (`dreamference/vllm_server/model_gate_tls.py:35`, `ragon-rs/web/src/node_tls.rs:31`) | **Nobody.** It is made again, **with a new key**, only when its file or key is missing or cannot be read (`node_tls.rs:88`) | No |
| C-5 | **Node's own HTTPS**: the model gate and the web page on the LAN | C-4 | 825 days (`model_gate_tls.py:36`, `node_tls.rs:32`) | Under 30 days (`model_gate_tls.py:38`, `node_tls.rs:34`), but **only when something starts**: the gate (`dreamference/vllm_server/model_gate.py:610`), `dreamference/node/node_admin_runtime.py:305`, remote setup, or `ragon web` (`ragon-rs/web/src/cli.rs:1503`). No timer | Gate: yes, once staged (`model_gate_tls.py:359`; `model_gate.py:984` stages it). Web page: no, read once (`ragon-rs/web/src/tls.rs:41`, #5807) |
| C-6 | **Remote-access authority**: signs C-7 and C-8 | itself | 3650 days (`dreamference/remote/remote_certificate_authority.py:38`, `ragon-rs/remote-node/src/ca.rs:49`) | **Nobody.** `rotate` makes a new key, and every client must join again | No |
| C-7 | **Control plane**, private form | C-6 | 825 days (`remote_certificate_authority.py:40`, `ca.rs:51`) | **Nobody after setup** (`dreamference/remote/remote_access.py:461`, `ragon-rs/src/remote_setup.rs:273`). Status warns under 30 days (`remote_access.py:965`, `ragon-rs/remote-node/src/status.rs:22`) | No |
| C-8 | **Relay**, private form | C-6 | 825 days (as C-7) | **Nobody after setup** (made at `dreamference/remote/remote_access.py:462`; again when the relay goes back to its private form, `dreamference/remote/remote_relay_certificate.py:281`) | No |
| C-9 | **Matrix authority**: signs C-10; the phone installs it | itself | 3650 days, inherited from C-6's class (`dreamference/chat/matrix_certificate_authority.py:30`) | **Nobody.** It is made again, **with a new key**, only when it is missing or the server's name changes (`:95`) | No |
| C-10 | **Matrix homeserver** | C-9 | 825 days, inherited (`remote_certificate_authority.py:40`) | Linux: under 60 days, but only when the setup runs again (`dreamference/chat/matrix_homeserver.py:288`). Windows and macOS: the program expects `tls.crt` and `tls.key` (`ragon-rs/chat/src/matrix_node.rs:78`) and **no maker was found** | No: its TLS unit restarts |
| C-11 | **Control plane, public form** | public ACME authority | read from the certificate; 90 days is common today and is never assumed | Linux: daily timer, under 30 days (`dreamference/remote/remote_public_certificate.py:482`, `dreamference/remote/remote_settings.py:76`). Windows and macOS: the code is there (`ragon-rs/remote-node/src/public_cert.rs:734`) but **no caller was found** (read, not run) | The control plane restarts; open tunnels carry on |
| C-12 | **Relay, public form** | public ACME authority | as C-11 | The same daily timer (`remote_relay_certificate.py:294`), then copied to the relay box (`:205`) | The relay alone restarts on the box, only for a new certificate (`remote_relay_certificate.py:302`) |
| C-13 | **Messenger hooks** | public ACME authority | as C-11 | The same daily timer (`dreamference/remote/remote_hooks.py:1463`) | Yes, `ragon-rs/chat/src/hooks.rs:332` |
| C-14 | **Public page and public door**, one certificate for the public name NAME (the door's spec, D11) | public ACME authority | as C-11 | Every 6 hours (`dreamference/remote/remote_public_web_timer.py:75`), when a third of the life is left (`dreamference/remote/remote_public_web_rules.py:42`) | Yes, `ragon-rs/web/src/public_cert.rs:197` |
| C-22 | **Forge's own public name**, `forge.NAME` (#5399; the door's spec, PD-70). Not built yet | public ACME authority, the same ACME account as C-14, **an order of its own** (an order carries one name, `dreamference/remote/remote_public_acme.py:248`) | as C-11 | As C-14, for each name by itself | As C-14: the listener picks the certificate by the name asked for (`ragon-rs/web/src/public_names.rs:1`) |
| C-15 | **Subdomain name service** | whoever runs the service supplies the pair | theirs | The operator. The service reads it once (`ragon-rs/names/src/tls.rs:18`); `docs/dev/names.md:28`: "A renewed certificate needs a restart" | No |
| C-16 | **Enrolment window**: one pairing | itself | minutes (`dreamference/remote/remote_enrolment.py:117`); Rust `ragon-rs/src/remote_enrol.rs:166` uses the library's dates, 1975 to 4096 | Not needed: a new one for each window | n/a |
| C-17 | **Desktop app's local address** | itself | 1975 to 4096, in memory (`ragon-rs/web/src/tls.rs:108`) | Not needed: a new one at each start | n/a |
| C-18 | **Advisor stages** of two nodes | itself | 2020 to 2120 (`dreamference/advisor/stage_hello.py:35`) | Not needed: only the key is compared | n/a |
| C-19 | **Backup opener**: what a backup is encrypted to | itself | 36500 days (`dreamference/admin/backup_authority.py:32`) | Not needed: made when there is none, then kept and used again (`backup_authority.py:57`) | n/a |
| C-20 | **Sandbox network proxy's authority** (Codex) | itself | the library's dates; lives in the process (`codex-rs/network-proxy/src/certs.rs:784` at the pinned Codex 064c6b8c) | Not needed: a new one at each start | n/a |
| C-21 | **Sandbox network proxy, one for each host** (Codex) | C-20 | as C-20 (`certs.rs:222`) | Not needed | n/a |

Two things that are not certificates and follow the same law:

| Id | What | Life | Renewed by |
|---|---|---|---|
| R-1 | **Revocation list** of C-1 | 36500 days (`host_root_helper.py:436`). Nodes check it at every connection, so a list past its end refuses **every** node | **Nobody at its end**: made when there is none and at each revocation (`host_root_helper.py:466`). CR-30 |
| T-1 | **Management token** of remote access. The first set-up starts from a token of one day (`remote_control_plane.py:493`) and trades it at once for the long one | 365 days (`dreamference/remote/remote_control_plane.py:56`, `ragon-rs/remote-node/src/management.rs:15`) | Nobody, unless setup runs again while it is still valid. Branch `r13/bg-ofix-rg-remote` changes that, see §3.6 |

### 2.2 Who trusts it, what the user sees, what is missing

"Clock test today" means a test that moves the clock past the end and shows the product still working. A test of a warning or a refusal is not one.

| Id | Who must trust a new one | The user today, when it is not renewed | Clock test today | Missing |
|---|---|---|---|---|
| C-1 | Nodes: sent to them. The launcher: `~/.ragon/nodes/<id>/ca.pem`, compared **as text** (`ragon-rs/src/auth/pin.rs:135`, `:354`; `dreamference/node/node_admin_runtime.py:397`); a sign-in is bound to the SHA-256 of the certificate's **DER bytes** (`pin.rs:416`, `ragon-rs/src/auth/prove.rs:89`, `:110`); and both pairing clients compare that digest with the one the primary states (`dreamference/node/secondary_pairing.py:374`, `ragon-rs/remote-node/src/pairing_wire.rs:523`). So the same authority with new dates reads as a replaced primary (#7209; read, not run). Outside our reach: files a user exported and environment lines (`desktop/ui/src/admin/pages/nodes/authority/trust-lines.json:3`, `dreamference/accounts/accounts_admin.py:632`), and user stores (`pin.rs:623`, `desktop/electron/windows/installer.nsi:165`) | The client asks whether to trust the primary again | `tests/test_cluster_certificates.py:681` covers what it signed, not clients | 30 years; comparison by key in all four places; the way a new text reaches a client; a client test |
| C-2 | Nobody: C-1 is trusted | Door does not open | none | the test |
| C-3 | Nobody | That node's link stops; `ragon-admin node certificates` names it | `tests/test_cluster_certificates.py:726` covers renewal when due, not after the end | the test past the end |
| C-4 | Clients that pin it, user trust stores (`pin.rs:623`), the Forge's container (`dreamference/forge/forge_oauth_client.py:56`) | Tools that check an authority's own end refuse the node | none | renewal, 30 years (owner, §7.1), the test |
| C-5 | Nobody: C-4 is trusted | A node that runs for more than 825 days without a restart of the gate serves an ended certificate | `ragon-rs/web/src/node_tls.rs:288` covers "due", not a running node | a daily run, live reload of the page |
| C-6 | Every remote client's system store, written when it joined (`dreamference/remote/remote_join_script.py:126`, `dreamference/remote/remote_node_peer.py:152`, `ragon-rs/src/remote_ca_entry.rs:91`) | No remote client connects | none | renewal with the same key, the test |
| C-7, C-8 | Nobody: C-6 is trusted | Remote access stops after 825 days | none | a daily run |
| C-9 | The phone, by hand: it is given `ca.crt` (`matrix_certificate_authority.py`) | Element on the phone refuses the server | none | renewal with the same key |
| C-10 | Nobody | The same | none | a daily run; a maker on Windows and macOS |
| C-11, C-12, C-13 | Nobody: public authority | Remote access, relay or webhooks stop | none past the end; renewal itself is tested against a test authority (`tests/test_remote_public_certificate.py:1095`) | the warnings of §3.5; the Windows and macOS caller |
| C-14 | Nobody | The page keeps serving the ended certificate and says so (PUBLIC_WEB PW-24); the door closes (the door's spec, PD-11) | `tests/test_remote_public_web_certificate.py:363` covers serving and the notice, `:396` the recovery | the schedule of §3.5 |
| C-22 | Nobody | Forge cannot be opened from the internet without a browser warning, while the page's certificate is good. After the end it follows the page's rule (PD-70) | none | all of it, as a row, an order and a test of its own |
| C-15 | Nobody | Names cannot be registered or changed | none | reload without a restart; who renews it is not named anywhere (Q-11) |
| C-16 to C-21 | The peer of that one moment | Nothing: it cannot end in use | none | one test each, of the form in CR-29 |
| R-1 | Nodes: sent to them | After its end no node connects | `tests/test_cluster_certificates.py:697` covers a clock that is behind | renewal before its end (CR-30), the test |
| T-1 | The control plane | No device can be added or removed; tunnels that are up carry on | none | §3.6 |

Today a failed run tells its owner through a program named `owner-notify`, which Ragon does not install (`docs/dev/node.md:117`; called at `cluster_certificate_timer.py:41`, `remote_public_certificate.py:813`, `remote_public_web_timer.py:69`). On a customer's machine that message reaches nobody. One certificate already does better: the public page puts its expiry notice into the node monitor's outbox (`dreamference/remote/remote_public_web_admin.py:358`). §3.5 makes that way the one for all.

### 2.3 Certificates we only read

Not ours to renew: a company's authority for its sign-in provider (`dreamference/accounts/accounts_enterprise_http.py:45`) and for telemetry (`ragon-rs/telemetry-export/src/wire.rs:69`), and the systems' own stores. If one of them ends, the connection fails and says that the certificate was refused (telemetry: `wire.rs:200`); it cannot name a file, because a provider's authority is kept as text, not as a file. Nothing more is promised.

One of this kind also signs: a company may give the sandbox proxy its own authority in place of C-20 (Codex, `codex-rs/network-proxy/src/certs.rs:99`). Its end is the company's; C-21 never ends later than it (CR-3).

### 2.4 How to repeat the search

From the root of the repository, without `codex/`, `node_modules`, lock files and translations. Every hit is a row above, a reader in 2.3, or test code.

```bash
SKIP=(-g '!codex/**' -g '!**/node_modules/**' -g '!*.lock' -g '!package-lock.json' -g '!**/i18n/**')
# who makes one
rg -n "${SKIP[@]}" -e "'req'|x509|-newkey|-days|-enddate|rcgen::|CertificateParams|CertificateBuilder" \
  -e 'not_after|not_valid_after|self_signed|generate_simple|signed_by|lego|New-SelfSigned|genpkey|KeyPair::generate'
# who reads or trusts one
rg -n "${SKIP[@]}" -e 'load_cert_chain|load_verify_locations|create_default_context|SSLContext\(' \
  -e 'with_single_cert|with_cert_resolver|ServerConfig::builder|ClientConfig::builder|RootCertStore|add_root_certificate|danger_accept' \
  -e 'NODE_EXTRA_CA_CERTS|SSL_CERT_FILE|REQUESTS_CA_BUNDLE|CODEX_CA_CERT|certutil|add-trusted-cert|update-ca-certificates|rejectUnauthorized'
```

The same two searches run in the pinned Codex checkout (C-20, C-21) and in the engine's repository (no hit).

## 3. Requirements

Each names its test (`CT-n`, §3.8).

### 3.1 Life and renewal

- **CR-1. Thirty years.** A new authority of ours (C-1, C-4, C-6 and C-9) ends 30 years after it was made, never earlier. It ends later in one case: a certificate that it signed while the clock was ahead, and that is not revoked, ends later. Then it ends with that certificate. [CT-1]
- **CR-2. Same key, same name.** An authority that is issued again keeps its key and its name, so everything it signed and everybody who trusts it by key carries on. It is issued again while it still outlives the longest certificate it can sign. [CT-1, CT-2]
- **CR-3. Nothing outlives its signer.** A certificate never ends later than the authority above it. [CT-1]
- **CR-4. Something running renews it.** Every certificate that Ragon issues or orders and that has an end in use (C-1 to C-14 and C-22, and R-1) is looked at no less than once a day by something that runs by itself. Start, setup or a command typed by a person do not count. A machine that was off looks as soon as it is on again, before the service opens. The test starts the installed timer or task, not the maker. Notices have a wake-up of their own (CR-20). [CT-3]
- **CR-5. Renewal does not depend on another feature.** The daily run of remote access is set up with remote access, also without a public name, and stays when the public certificate is switched off; today that removes it (`remote_access.py:1325`). [CT-4]
- **CR-6. No restart the user sees.** A new certificate is used for the next connection. Connections that are open stay open. Where a program can only restart (C-11, C-10), open tunnels and sessions survive it. The renewal is done when the **listener** shows the new serial number, not when a file is written; until then it counts as failed. A connection that arrives while another one reads the new files may still get the old pair, which is valid and of the same authority; the next one gets the new pair. For C-12 that means the relay on the box. [CT-5]
- **CR-7. Dates after 2049.** Every reader of ours and every system tool we call accepts an end after 2049, where the date format inside a certificate changes. Checked on each platform we ship, the oldest macOS included. [CT-6]

### 3.2 When things go wrong

- **CR-8. A node that was off past its certificate's end** is renewed at the primary's next daily run or at its first contact, whichever is first, with no command. The path must not need the ended certificate; the pairing's SSH does not. Limit: eight nodes are asked at once, for up to a minute each, so behind more than 128 paired nodes that accept the connection and then hang, a node may wait longer than a quarter of an hour. [CT-7]
- **CR-9. A primary that was off past its end** renews C-2 before the door opens, then its nodes. Until then a connection that asks for the cluster's certificate waits for that first look, for as long as the root helper may take; one that is shown the model port's certificate is answered. At most 100 connections wait; one more is closed at once. A look that has not ended after 130 seconds no longer holds the door, but a pair past its end is not served then either. [CT-7]
- **CR-10. A member whose primary renewed** gets the new trust text at the next daily run. Until the old text's own end it still works, because the key is the same. A member that comes back after that end is brought up to date first, in the way of CR-17. [CT-2]
- **CR-11. Two at once.** All writers of one identity, Python and Rust, take the same lock between processes, and look again after they have it; if the work is done they do nothing. For C-4 and C-5 both use `.local/share/dreamference/tls`, and today only the Rust one takes the lock (`node_tls.rs:66`). [CT-8]
- **CR-12. Half-written.** Two files put in place one after the other leave a moment in which a restart reads a key and a certificate that do not fit. So key, certificate and trust are written together as one **generation**, flushed and checked against each other, and one single step then makes it the current one. Readers load only a whole, checked generation, and the one before it is kept until the new one is in use, and longer where CR-14 says so. A stop at any write, flush or switch leaves a generation that works, also after a restart from disk. A pair that does not fit, left by an older version, counts as due. [CT-9]
- **CR-13. Full disk.** A renewal that cannot write leaves the certificate in use untouched, counts as failed (CR-19) and is tried again at the next look, and succeeds once there is room. A node that has a working certificate never goes back to serving without one because a renewal failed (`model_gate.py:984` removes the staged pair today). Clients do not follow it to plain HTTP (AUTH §6), so they are cut off. [CT-9]
- **CR-14. Wrong clock.** A certificate that Ragon issues starts one day before it is made (C-1 to C-3 do; `node_tls.rs:117` takes five minutes). The start of a public one is its authority's to choose. One of ours whose start is in the future is due; a public one is not ordered again for that reason alone. A clock can be wrong by a year and still be later than the program's build date, so that date alone is no proof. **Behind:** before the build date nothing is renewed. That date is a lower bound set by hand (`BUILT` in `cluster_certificate_timer.py`); the version commit of each release raises it. A clock that reads earlier than the last look written down holds renewal for that one look. One that reads at most one hour earlier is taken as right, since a clock that is set by the network moves back a little. In both cases the last working pair stays in use, and the warning names the clock, not the certificate. At the second look that again reads earlier than the same record, the record is taken as the wrong one and set to the time of now, and renewal goes on: a clock that fell back and a clock that was put right after running ahead look the same from inside. **Ahead:** this cannot be told apart from a machine that was off, so renewal goes on (CR-8, CR-9), but the pair before it is kept for as long as it is good itself. When the clock returns from a forward jump, a retained generation valid at the corrected time serves while the normal scheduler reconciles the future-dated generation and its last-look record. It serves with the newest revocation list, never with the one it was made with (CR-30): there is one list for all retained generations, the current one's, replaced in one step, and a pair that is on it is never selected. Nobody types a command. [CT-10]
- **CR-15. Restored backup.** After a restore every certificate in §2.1 is looked at before its service opens, and one of ours that is ended, due or does not fit its authority is made again. One that an outside authority issues may not be replaceable at that moment: then each surface keeps its own rule for an ended certificate (the page serves it, W0.12; the door stays closed, PD-11), and CR-20 warns. Age is read from the certificate, never from the file's date: a restore gives old files a new date. A restore never brings back an older revocation list (CR-30). [CT-11]
- **CR-16. Old versions in the cluster.** A node or client of an older version keeps working with a renewed certificate. Clients up to the version before CR-17 ask their user once if an authority is issued again; so issuing one again early (way B of §6) has that price while such clients are in use. [CT-12]
- **CR-30. The revocation list stays good and complete.** R-1 is made again and sent to the nodes before its end, also when nobody was removed since. Every revocation stays on it and its number only rises; a node already refuses an older one (`dreamference/node/node_certificate_receiver.py:214`). **Renewal never lets anybody back in:** a removed member, or a key that was marked as copied, gets no new certificate from any run, restore or catch-up. The commands for a copied key stay as they are (`dreamference/node/node_certificate.py:369`). If an authority's own key is marked as copied, it is not issued again by itself; the operator is told. No planned change of keys is added. [CT-21]

### 3.3 Pinned certificates

- **CR-17. An authority is its key.** A client that holds a pin compares name and public key and checks that the new certificate is signed with that key. Everything else in it must be equal too: that it is an authority, its path length, the names it is limited to, its key usage. Only the dates and the serial number may differ. A copy with a wider permission is another authority, whoever signed it; the remote-access authority is limited to its own names, and that limit must not be lost this way. If all of this holds, the client stores the new text and asks nothing. Another key is a replaced primary, and the client asks, as today. The same rule holds everywhere a pin is compared: `pin.rs`, `prove.rs` and `mod.rs` in `ragon-rs/src/auth/`, `node_admin_runtime.py:397`, `secondary_pairing.py:374`, `pairing_wire.rs:523` (#7209). Two checks there stay as they are: that the authority does not change between a pairing's question and its answer, and the primary's own signing key (`node_admin_runtime.py:399`).
  - **How the new text arrives.** Before the old one ends, and also when a client first comes back after that end, the client takes the text the primary shows, and trusts it only if it passes the comparison above against the pin it holds. Then it checks the connection with it. An ended pin is so still good for recognising its own successor, and for nothing else.
  - **What is stored.** The pin, the digests that a saved sign-in is bound to (the cluster's and the machine's), and the copies of CR-18 change together and survive a stop in between. The saved sign-in then connects, and connects again the next time. Nobody signs in again.
  - **Another key, name or limit** goes the way of a replaced primary, as today, and leaves the saved pin untouched.

  The short fingerprint a user sees is taken from the certificate and changes with it; the client says nothing about that, and Admin shows the new one (§7.1, Q-9). [CT-2]
- **CR-18. Copies we wrote, we replace.** Where Ragon put an authority into a user's or system's trust store, the client puts the new one there, after the same comparison as in CR-17. Where that needs an administrator's password, or where the user copied the file (a phone, another tool), the warning of §3.5 names the place, starting one year before the old copy ends (Q-8a; copies made by hand: Q-8b). The end is read from that copy, and a copy counts as replaced when it was read back from the store. [CT-13]

### 3.4 No network, and air-gapped

- **CR-28. Who can renew what, and in which mode.**
  - **Ours (C-1 to C-10, R-1):** no internet is needed, and they renew in air-gapped mode as always.
  - **From a public authority (C-11 to C-14, C-22):** without network each look tries again, the last certificate stays in use as far as its surface allows, and CR-20 warns.
  - **Supplied by somebody (C-15):** Ragon cannot renew it. Ragon takes a new pair into use without a restart and warns before the end as for the others. Q-11 adds one exception: with the named DNS provider configured, Ragon orders the replacement itself.
  - **Air-gapped mode, page, door and Forge (C-14, C-22):** no order, no CAA check and no name lookup for them, and their listeners are closed (PUBLIC_WEB PW-55; the door's spec, PD-53). Leaving the mode opens nothing and orders nothing. An admin runs `enable`, and that looks at the certificate before the listener opens. Admin says so while the mode is on.
  - **Air-gapped mode, remote access and hooks (C-11 to C-13):** they stay open in that mode: "`/airgapped on` does nothing to the tunnel" (REMOTE_ACCESS line 173). Their renewal does not look at the mode today, so it goes on. Whether that is right is Q-10; the test for them is separate and is written to the owner's answer. [CT-14]

### 3.5 The warning

- **CR-19. A failed renewal is tried again the same day.** For a public certificate the second order is a fresh one, without the `replaces` hint. If that fails too, the next order waits for the next look; there is no loop. [CT-15, CT-20]
- **CR-20. Who is told, and when.** If that fails too, Admin and the phone bridges say so once a day from 21 days before the end, and once an hour in the last 3 days. After the end it says once a day that the service has stopped (or, for the page and Forge, that it serves an ended certificate), as PW-24 does. The warning goes away by itself when the new certificate is **in use**, not when it is ordered. A daily or six-hour run cannot send an hourly notice: the state of a failure is kept on disk for each service and each name, and the next retry or notice has a wake-up of its own, apart from the run that renews. Over a restart, a missed wake-up or a bridge that did not answer, each due interval brings exactly one notice in Admin and in each bridge that is set up. [CT-15, CT-20]
- **CR-21. What it says.** Which service stops, on which day, why renewal failed, and what happens next by itself. If a person can help, the one thing to do. Example: "Remote access stops on 14 March. The certificate authority cannot be reached. Ragon tries again every day; check this machine's internet connection." [CT-15]
- **CR-22. Through the product.** The warning uses the node's notice store, which Admin and the bridges read (#6898), not a program that may not be there. The test reads what Admin and the bridge received, on a machine without `owner-notify`. [CT-15]
- **CR-23. Status lists all of them.** ADMIN_UI RQ-56.1 already asks for "every certificate with expiry and fingerprint". Every means each certificate of §2.1 that has an end, for each name and each service, with its end, its fingerprint and its last failure, and no failure once it is over; `ragon-admin` prints the same list. Today's list has five (`dreamference/remote/remote_certificate_inventory.py:21`). [CT-16]
- **CR-31. Two public names, two certificates.** NAME (C-14) and `forge.NAME` (C-22) are ordered, retried, warned about and renewed each by itself. A failure of one never stops or hides the other, and each notice names the one it is about. Each surface keeps its own rule for an ended certificate: page and Forge go on serving it, the door closes (PD-11, PD-70). Whether one certificate must carry both names is open in the door's spec (O-29); this row follows its text of today. [CT-20]

### 3.6 The management token (T-1)

- **CR-24. Longest life allowed: 365 days.** The control plane we ship (NetBird 0.80.0) refuses more (`PATMaxExpireDays = 365` in its `management/server/account/pat.go`). Thirty years is not possible without changing that program. [CT-17]
- **CR-25. Renewed at 90 days left** (the number is part of Q-4), by the daily run of CR-5, also on a node with no public name. The end is read from the control plane's answer (`expiration_date`) and written in one step with the token, not taken from the file's date. A state file from before that has no end in it: the end is then asked for, and if it cannot be, the token counts as due. The one-day token of the first set-up is the same T-1 in an early state: a set-up that stopped there is taken up again. [CT-17]
- **CR-26. Write, check, then delete.** The new token is on disk and has been used once before the older ones are deleted. On Linux today `renew_token` deletes them before its caller has written the new one (`remote_control_plane.py:544`), so a full disk at that moment loses the only valid token. On Windows and macOS the new one is written first (`ragon-rs/remote-node/src/setup.rs:282`), but it is not used once before the others go. Only tokens that Ragon made and has replaced are deleted. [CT-17]
- **CR-27. Recovery.** If the token has ended, was deleted or came back with an old backup, the node makes a new one by itself, and no device has to join again. The node has the owner's password saved for this (`remote_control_plane.py:483`), but no code reads it. Whether the control plane's own sign-in accepts it without a browser is **not proven**; step 12a is that proof, on the control plane we ship and with a device that has already joined. If it fails, Q-5 goes back to the owner before anything is built on it; a reset that makes devices join again does not count as this requirement. [CT-17]

What branch `r13/bg-ofix-rg-remote` (#4893, head 3745e55d7e, in review) already does: it renews in the daily run once the file is older than 275 days, and setup says plainly that the token has ended. What it leaves: age comes from the file's date (CR-25), deletion before writing (CR-26), no recovery (CR-27), no run without a public certificate (CR-5), and on Windows and macOS only the message.

**Can it be split from #4894 and #4895?** Yes in substance: the relay's days in status (#4894) and the record kept by a purge (#4895) need nothing from the token. In files, no: all three change `remote_access.py` and its one test file, on one branch. So that branch lands as it is, and the rest of the token's work is step 12b on top of it.

### 3.7 Certificates that cannot end in use

- **CR-29.** C-16 to C-21 need no renewal. They keep a row and a small test that fits how each one is used: one that is made anew each time (C-16, C-17, C-20, C-21) is shown to close or to be replaced before its end, also when its listener started late; one that is kept (C-18, C-19) is used again at a far date in its original form, which for C-19 is the restore of an old backup. A maker of this kind sets its dates itself and does not take a library's default, so that an update of the library cannot change them. [CT-18]

### 3.8 The tests

**The test clock.** One clock that belongs to the test drives all of it: the dates in what is issued, the check whether it is due, the installed timer or task and the first contact, the notices, and the other side's check of the certificate. Each clock test has the same form:

1. At the later time the **old** chain is refused. Without this step the test proves nothing.
2. The normal way in is started: the timer's own command, the task, the start of the machine, or a node's first contact. Never the maker by itself.
3. At **the same** later time the new chain is accepted by the real reader.

The end of the certificate and the end of its authority are two cases. Further cases: a machine that starts, where renewal comes before the service listens; first contact before the next timer; a clock one year behind the last look and one year ahead, both later than the build date, and right again afterwards; after the clock was ahead, the last look written down lies in the future and must not block a replacement (CR-14).

The machine's clock is never changed, and no released program takes a time from outside, least of all the helper that runs as root. That helper asks `date` and `openssl` (`host_root_helper.py:450`, `:461`, `:580`). The test runs its own copy of the helper's text with its own programs first on the path, as `tests/test_cluster_certificates.py:93` does; `-checkend`, which reads the machine's clock, becomes a comparison with `date` in step 4. Today only `ca.rs` takes the time everywhere (`issue_at`). `node_tls.rs` takes it for the check alone and reads the clock when it issues (`:116`, `:186`), and `model_gate_tls.py:239` reads the clock too; both change in steps 6 and 7. A signed request is checked against the node's clock (`node_certificate_receiver.py:323`), and that check is on the test clock as well.

Names are proposals; the registry (§4) holds the real ones.

| Test | File | Shows |
|---|---|---|
| CT-1 | `tests/test_certificate_authority_life.py` | For each of the four authorities: 30 years (Q-2) counted from the moment it was made; issued again inside its window with the same key, name and limits; an old leaf still connects; what it signs never ends later, also when little is left and under a company's short-lived authority (§2.3) |
| CT-2 | `ragon-rs/src/auth/pin.rs::a_reissued_authority_with_the_same_key_is_no_change`, `tests/test_certificate_same_key.py`, `ragon-rs/remote-node/src/pairing_wire.rs` | In the launcher and in both pairing clients: same key, name and limits: no question, new text and digests stored, the saved sign-in connects twice. Before the old text's end, and first contact after it. A stop in the middle. Another key, another name or a wider limit: question, old pin untouched. The daily run brings the text to a member |
| CT-3 | `tests/test_certificate_clock_node.py` (C-5), `_remote.py` (C-6 to C-8), `_matrix.py` (C-9, C-10), `_public.py` (C-11 to C-13; C-14 and C-22 in CT-20), and a test in `ragon-rs/web/src/node_tls.rs` and `ragon-rs/remote-node/src/ca.rs` | The three parts above for each row, started by the installed timer or task at its time, and once at the start of the machine; also that it renews **before** the end |
| CT-4 | `tests/test_certificate_remote_run.py` | The installed run's own command, on a machine set up without a public name and on one whose public certificate was switched off: the private leaf and the token are newer afterwards |
| CT-5 | `tests/test_certificate_live_reload.py`, `ragon-rs/web/src/tls.rs`, `ragon-rs/names/tests/tls.rs` | For each listener, Matrix and the relay on its box included: a stream opened before the change goes on sending; a new connection sees the new serial number. A copy to the box that fails stays a failure until the relay shows it |
| CT-6 | `tests/test_certificate_after_2049.py` and its run script | `openssl`, Python, rustls, the desktop app and macOS 12.3 check a signed chain with one end in 2049, one in 2050 and one in 2057, and connect with it |
| CT-7 | `tests/test_certificate_clock_cluster.py` | Node off for 900 days: linked again by the daily run alone, and in a second run by first contact alone. Primary off for 900 days: its first connection after the start already shows the new certificate. No command, no new pairing |
| CT-8 | `tests/test_certificate_two_at_once.py`, `ragon-rs/web/src/node_tls.rs` | The real Python and Rust writers start together: exactly one issues, both use it |
| CT-9 | `tests/test_certificate_interrupted.py` (C-5), then one case for each other row in the step that builds it | A stop, and a disk that refuses, at each write, flush and switch. Then a restart from disk: HTTPS works, never plain HTTP, the failure is reported, and the next look succeeds once there is room. A pair that does not fit is mended |
| CT-10 | `tests/test_certificate_wrong_clock.py` | Move the clock back one year from the persisted last look while both dates follow the build, then repeat with a date before the build. In each case verify the clock warning, the last working pair and unattended recovery after correction. After correcting a forward jump, run two scheduled looks and verify that the future last-look record does not block renewal. The kept pair serves until the future-dated one is replaced. No command in any |
| CT-11 | `tests/test_certificate_restore.py` | A backup of 900 days ago, its files with today's date: each service looks before it opens. One pair from another authority. A revocation made after the backup still holds. A public authority that cannot be reached: page, door and Forge each by their own rule |
| CT-12 | `tests/test_certificate_old_versions.py` | The last release as client, as member, and as primary of a new client and member. Where the old client asks once is written in the test |
| CT-13 | `ragon-rs/src/auth/pin.rs` | The stores we wrote are read back and hold the new authority, also after a stop in the middle; for a place we cannot write, the notice comes one year before the end of **that copy** |
| CT-14 | `tests/test_certificate_airgapped.py` | Mode on, over a restart: private ones renew; for page, door and Forge no order and no name lookup, listeners closed. Mode off: still closed, until `enable`. Remote access and hooks in a case of their own (Q-10). A network that is only down counts as a failure and not as the mode |
| CT-15 | `tests/test_certificate_warning.py` | With a stand-in authority that refuses: two different orders on one day, the second without `replaces`, and no third. The notices as Admin and the bridges received them, counted over several intervals just before and at 21 days, 3 days and the end; over a restart, a missed wake-up and a bridge that failed once. Each has service, name, day, cause and next step. Configure two bridges, interrupt one delivery, and count exactly one receipt per due interval in Admin and in each bridge after retry and restart. Include a remediable failure and check every receipt for the affected name, expiry, cause, next automated action and specific operator remedy. In use again: no more |
| CT-16 | `tests/test_remote_certificate_inventory.py` | `ragon-admin` and Admin show the same rows, one for each name; end, fingerprint and last failure match the file in use; a failure that is over is gone |
| CT-17 | `tests/test_certificate_clock_token.py`, `ragon-rs/remote-node/src/management.rs` | On the control plane we ship, Python and Rust: 365 days asked for and given. The installed run of a node without a public name does nothing just before 90 days and renews at 90 days, with a misleading file date and with a state file that has no end. A stop after making, storing, checking and deleting: a stored token works each time. Recovery from an ended, a deleted and a restored old token: a management call works and the same device is still joined. Interrupt first setup with only the one-day credential, resume through the installed private-only run and check a management operation. For both callers, read back the token and its issuer-returned expiration_date together after interruption, and verify that an independently created token still works after pruning |
| CT-18 | `tests/test_certificate_endless.py` and one test beside each Rust maker | As CR-29 says for each: the window closes in time; the kept one works at a far date |
| CT-19 | `tests/test_certificate_registry.py` | §4 |
| CT-20 | `tests/test_certificate_two_names.py`, with the stand-in authority of the door's step S-2 | The clock test for NAME and for `forge.NAME`, each in turn. **Run 1:** a stream is open; the renewal fails; the same day a second, fresh order without `replaces` succeeds; the next handshake shows the new serial number and the stream goes on. **Run 2:** one name keeps failing through the daily, the hourly and the after-the-end notices, which name it and no other, while the other name renews. With valid CAA throughout, when only C-22 expires, Forge presents its expired certificate and the page and API remain accessible on the renewed C-14. When only C-14 expires, the page presents its expired certificate, the API closes and Forge remains accessible on the renewed C-22. Verify each surface from a client in each run, then recover the failing name and verify its notices stop |
| CT-21 | `tests/test_certificate_revocations.py` | The clock past the old list's end: a member connects and a removed one is refused. The same after a renewal, a restore and for a node that was off. The number never falls. A key marked as copied gets no new certificate |

### 3.9 Known limits

- **A backup that is older than a removal does not know it.** Restored on another machine, such a backup brings the removed node back: its certificate is not on the revocation list there. The operator removes the node again; the restore and the user guide say so. On the machine that still has the authority's database the later revocations stay (CR-30).
- **An authority whose database is lost knows only what the backup knows.** Certificates and removals made after the backup are not in it. The number of the revocation list still does not fall below the one this machine holds. On another machine only the time keeps it above the old numbers, so the clock there has to be right.
- **A root helper of v0.9.12 dates a revocation list with the clock of that moment.** Made during a forward jump, the list is not valid yet when the clock returns, and the cluster's links are refused until the clock reaches that date or the present helper makes a new one. The present helper gives every list a start in 2020.

## 4. The law, and the test that holds it

Law 6.14 reads today:

> Every certificate in the product renews itself before it ends, and no user is asked to act. Each certificate has a test that moves the clock past its end and shows the product still works. A new certificate without such a test does not land. Where renewal cannot work (no network, air-gapped mode), the user is warned early and plainly.

Proposed addition, for the owner to accept or not:

> The list of certificates is the folder `tests/certificates/`, one file each. Code that makes a certificate and has no row there turns the suite red. A certificate that cannot end while it is in use has a row that says why, and a test that shows it. The management token of remote access follows this law; no other token does.

**The registry.** One small file for each row of §2.1, with R-1 and T-1. Separate files let two steps land side by side. `tests/certificates/C-05.toml`:

```toml
id = "C-5"
name = "Node's own HTTPS"
ends = true
renewed_by = "daily run"

[[maker]]
at = "dreamference/vllm_server/model_gate_tls.py::create_server_certificate"
role = "node leaf"
clock_test = "tests/test_certificate_clock_node.py::test_the_node_certificate_past_its_end"

[[maker]]
at = "ragon-rs/web/src/node_tls.rs::create_server_certificate"
role = "node leaf"
clock_test = "ragon-rs/web/src/node_tls.rs::the_certificate_past_its_end_is_renewed_while_serving"
```

A maker is a **call that issues, in a function, for one role**, not a file: `model_gate_tls.py` makes an authority (`create_ca`, C-4) and a leaf (C-5), and a third one added there must not pass as known. Python and Rust makers each have a test. Rows that exist once for each name (C-14 and C-22) may share a test with parameters, but each needs its own case.

**The test**, `tests/test_certificate_registry.py`, is red when:

1. a place that issues or orders a certificate is in no row. The test looks for the calls that sign or order (`self_signed`, `signed_by`, `CertificateBuilder`, `New-SelfSigned`, `openssl ca` with or without `-gencrl`, `openssl req -x509`, lego's `run`, a new ACME order) and names the function around each. Match each production issuing call site to its enclosing function and certificate role. In CT-19 also add a second issuing call for a distinct role inside an already registered maker function and require failure until its role and real-consumer case are registered. Words that readers also use (`x509`, `not_after`) belong to the search by hand in §2.4 and not to this test. Exceptions are in `tests/certificates/exceptions.toml`, each for one call in one function, with its kind (reader, test, outside provider) and the reason; for Rust, the part of a file under `#[cfg(test)]` is skipped;
2. a maker in the registry no longer makes one;
3. a maker has no clock test, or the named test does not exist, is skipped, or is expected to fail;
4. an entry that ends names nobody who renews it;
5. the ids differ from the ids in §2 of this file.

While the steps of §5 land, an entry may say `owed = "step 9"` in place of a test. Step 1 writes the ids that may do so into the test; no other id can, so a new certificate cannot owe its test. Step 18 removes that list and the word. The proof of the test itself, in a temporary copy of the tree, each turning it red: a maker in a new file; a second maker inside a file that is already registered; a second issuing call for another role inside a function that is already registered; the only clock test of a row removed; the same test skipped.

Codex is a pinned checkout that is not in this repository, so C-20 and C-21 are checked by the same test over the patched export, when the pin moves **and** when one of our patches to that part changes.

## 5. Build steps

Each lands alone with its tests, and green. Size: S under 150 lines, M under 500, L more; tests are counted. "After" exists because two steps share a file or a fact; steps without it can run side by side. A test that needs two steps is finished in the later one: that step is named in the table, and the earlier one brings only its own part.

**Already running, not to be started twice**

| Work | Where | Files it holds |
|---|---|---|
| #4893, #4894, #4895 | `r13/bg-ofix-rg-remote` | `remote_access.py`, `remote_control_plane.py`, `remote-node/src/setup.rs`, `ragon-rs/src/remote_primary.rs`, `remote_remove.rs`, `tests/test_remote_access.py` |
| #5708, second order and warning (CR-19, CR-20 for C-11 and C-12) | `r13/bg-ofix-certar`, `r13/fix-5708-warn` | `remote_public_certificate.py`, `tests/test_remote_public_certificate.py` |
| #7188, #5807 (live reload of the page, CR-6) | `r13/pubpage-7188` | `ragon-rs/web/src/tls.rs`, `ragon-rs/web/src/cli.rs`, `remote_public_web_domain.py`, `remote_public_web_enable.py` |
| #6898 (bridges read the notices, CR-22) | `r13/bg-ofix-monsp-rj` | `ragon-rs/signal`, `ragon-rs/chat`, `ragon-rs/web/src/monitor_status.rs`, `server.rs` |

**New steps**

| Step | What | Requirements | Files | Tests | Size | After |
|---|---|---|---|---|---|---|
| 1 | Registry and its test, with `owed` entries; the test clock of §3.8 as one shared fixture, with its three parts proven on a small stand-in, not on a product certificate | §3.8, §4 | `tests/certificates/`, `tests/certificate_clock.py`, `tests/test_certificate_registry.py`, the CODEOWNERS lines for every new file of this list, so that no later step edits it | CT-19 | M | - |
| 2 | Pins compare keys, launcher: bound sign-ins, trust stores, the new text before and after the old end (#7209) | CR-10, CR-17, CR-18 | `ragon-rs/src/auth/pin.rs`, `prove.rs`, `mod.rs` | CT-2 (launcher), CT-13 | L | 1; before the door's S-6 |
| 3 | Pins compare keys, node and both pairing clients | CR-10, CR-17 | `node_admin_runtime.py`, `secondary_pairing.py`, `ragon-rs/remote-node/src/pairing_wire.rs`, one shared comparison in `dreamference/node/certificate_identity.py` (new) | CT-2 (complete) | M | 2 |
| 4 | Root helper: 30 years for new clusters; nothing outlives the authority; the revocation list made again in time; `-checkend` replaced | CR-1 to CR-3, CR-30 | `host_root_helper.py` | CT-1 (C-1), CT-21 (the helper's part) | M | 1 |
| 5 | Door and link past their end, by timer, start and first contact; the list sent in time; also with a helper of the last release | CR-4, CR-8 to CR-10, CR-14, CR-30 | `node_certificate.py`, `node_certificate_receiver.py`, `cluster_generations.py`, `cluster_door.py`, `cluster_certificate_timer.py` | CT-7, CT-10, CT-21 | M | 4 |
| 6 | Node authority and its certificate, Python: the lock and the form of a generation, written down for step 7; same key again; keep what works | CR-2, CR-3, CR-11 to CR-14 | `model_gate_tls.py`, `model_gate.py` | CT-1 (C-4), CT-3 (C-5, the issuer), CT-9 (C-5) | M | 1 |
| 7 | The same in Rust, with a look every 12 hours inside `ragon web`. That look helps a machine with the web page; a node without it relies on 8 and 10 | CR-2, CR-4, CR-11, CR-12 | `ragon-rs/web/src/node_tls.rs`, `tls.rs`, `cli.rs` | CT-3 (Rust), CT-5 (web page), CT-8 | L | 6, #5807, #7188 |
| 8 | One daily run on each Linux node, for C-5 now and open for C-10, with `ragon-admin certificates renew` | CR-4, CR-28 | `dreamference/node/certificate_run.py`, `certificate_run_timer.py` (new), `dreamference/cli/dreamference_cli_controller.py`, `specs/DREAMFERENCE_CLI.md` | CT-3 (C-5, the installed trigger; complete on Linux), CT-14 (private ones) | M | 6 |
| 9 | Remote access, Linux: C-6 again with the same key, C-7 and C-8 in the daily run and in use on the relay's box, run without a public name | CR-2, CR-4 to CR-6, CR-18 | `remote_certificate_authority.py`, `remote_relay_certificate.py`, `remote_access.py` | CT-1 (C-6), CT-3, CT-4 (private certificate and scheduler), CT-5 (relay) | L | 1, #4893, #5708 |
| 10a | One daily run in Rust for every platform: clock, look, order of work | CR-4, CR-5 | `ragon-rs/remote-node/src/public_cert_task.rs`, a new module beside it | CT-3 (Rust) | M | 7, #4893 |
| 10b | It is installed as a task on Windows and as a launchd job on macOS, each proven on its own system, also after sleep; remote access uses it, public renewal included | CR-2, CR-4, CR-5, CR-18 | `ragon-rs/remote-node/src/ca.rs`, `status.rs`, `ragon-rs/src/remote_setup.rs` | CT-3, CT-4 (private certificate and scheduler) | L | 10a |
| 11 | Matrix: authority again with the same key, leaf in the daily run, a maker on Windows and macOS; open sessions survive | CR-2, CR-4, CR-6 | `matrix_certificate_authority.py`, `matrix_homeserver.py`, `ragon-rs/chat/src/matrix_node.rs` | CT-1 (C-9), CT-3 (C-9, C-10), CT-5 (Matrix) | L | 8, 9, 10b, #6898 |
| 12a | **Proof only:** can the saved password make a new token on the control plane we ship, with a joined device? If not, Q-5 goes to the owner | CR-27 | a run script, no product file | the first part of CT-17 | S | - |
| 12b | Token: end kept with it, write before delete, recovery; Python and Rust | CR-24 to CR-27 | `remote_control_plane.py`, `remote_access.py`, `ragon-rs/remote-node/src/management.rs`, `setup.rs` | CT-4 (complete), CT-17 (complete) | L | 9, 10b, 12a |
| 13a | One warning for all: state for each service and name, its own wake-up, text, notice store; second order for C-14 | CR-19 to CR-22 | `dreamference/node/certificate_notice.py` (new), `cluster_certificate_timer.py`, `remote_public_certificate.py`, `remote_public_web_rules.py`, `remote_public_web_timer.py`, `remote_public_web_certificate.py`, `remote_public_acme.py` | CT-15, CT-20 (one name: order and delivery) | L | 5, 8, #5708, #6898, the door's S-1 and S-2 |
| 13b | Forge's certificate as a row of its own | CR-31 | the files of 13a for the public page, `tests/certificates/C-22.toml` | CT-20 (independent orders, notices for each name) | M | 13a, the door's S-13; before its S-9 |
| 14 | Name service reads a new pair without a restart and warns before the end | CR-6, CR-28 | `ragon-rs/names/src/tls.rs`, `main.rs`, `docs/dev/names.md` | CT-5 (C-15). CT-5 also withholds the C-15 replacement, checks the warning and expiry behaviour, then supplies a valid pair and observes the served serial without restart. If the owner selects a provider in Q-11, drive that provider through failure and recovery. If the owner grants an exception, exercise the documented operator handoff. Keep the row owed pending that answer. | M | 1; Q-11 for who renews |
| 15 | Status and Admin list every certificate | CR-23 | `remote_certificate_inventory.py`, `ragon-rs/remote-node/src/inventory.rs`, `dreamference/admin/runner.py` | CT-16 | M | 9, 10b, 11, 12b, 13b |
| 16 | Endless ones set their own dates, the sandbox proxy's through a numbered patch; dates after 2049 | CR-7, CR-29 | `ragon-rs/src/remote_enrol.rs`, `ragon-rs/web/src/tls.rs`, `codex-patches/`, tests for the rest | CT-6, CT-18 | M | 7 |
| 17 | After a restore every certificate is looked at before its service opens, on each platform | CR-15, CR-30 | `dreamference/admin/backups.py`, `backup_authority.py` | CT-11 (the door's closing in 18) | M | 5, 6, 8, 9, 10b, 11, 12b, 13b |
| 18 | The gate: old versions, and every row by name, by platform and by version; the `owed` list removed; user guide | CR-16, CR-28, CR-31, §4 | tests, `docs/` | CT-9 (all rows), CT-11 (door), CT-12, CT-14 and CT-20 (all surfaces), CT-19 | L | all, the door's S-9 |

Step 1 proves the clock fixture contract and registers the owed integration cases. Steps 6 and 8 finish the C-5 issuer and installed-trigger proof. Steps 9 and 10b own the private certificate and scheduler parts of CT-4. Step 12b completes CT-4 and CT-17 on both callers after 12a. Step 13a owns the single-name order and delivery cases. Step 13b owns independent orders and per-name notices after S-13. Run the full CT-14 and CT-20 surface assertions in step 18 after door S-9, retaining the shared-file order in the first row of the next table.

**Files shared with the public door.** Its spec has the same kind of list (§13 there), and the order is one:

| Files | Order |
|---|---|
| `remote_public_web_domain.py`, `_timer.py`, `_enable.py`, `remote_public_acme.py` and their fixtures | the door's S-1, then 13a, then S-13, then 13b, then S-9 |
| `ragon-rs/src/auth/pin.rs`, `prove.rs` | 2, then the door's S-6, S-7, S-8 |
| `ragon-rs/web/src/public_names.rs`, `public_wiring.rs` | the door's S-3, S-13, S-9. No step here changes them; CT-20 uses that listener |
| `ragon-rs/web/src/admin/mod.rs`, if step 15 needs it | the door's S-3, S-4, S-9, then 15 |
| `ragon-rs/web/src/tls.rs`, `cli.rs` | #5807 and #7188, then 7, then 16 |

What needs a real machine: CT-3 once each on Windows and macOS (step 10b), CT-6 on macOS 12.3 and Windows, CT-7 with two nodes, CT-12 with the last release, CT-17 with the control plane we ship. Everything else is an automated test. Nothing in this list needs the model.

## 6. Clusters that already have a ten-year authority

A cluster made with 0.9.12 has an authority that ends ten years after it was made. Nothing is urgent, and the exact day is the one written in the certificate. There are three ways.

| | What happens | What the user notices |
|---|---|---|
| **A. Leave it; it renews itself** | 1000 days before its end it is issued again with the same key, then for 30 years. This is today's code with step 4's number | Nothing, if the client has step 2 by then (about seven years from now). Tools outside Ragon that hold the old file need the new one before the old one ends; the warning starts a year before |
| **B. Issue it again at the update, same key** | After the update every cluster has 30 years | A client that is not yet updated asks once whether to trust the primary. Tools outside Ragon notice nothing until the old date, then need the new file |
| **C. New key at the update** | Old authority replaced, all nodes get new certificates | Every client asks, every tool outside Ragon stops until it has the new file, and a node that is off during the change has no link until the primary reaches it again. This is the rotation the owner ruled out |

**Recommendation: A.** It needs no extra code, asks nobody anything, and by the time it happens every supported client compares keys. B buys nothing for seven years and costs a question on each client that has not been updated. Answered: A (§7, Q-1).

Both A and B have one limit: the authority is made by a helper that belongs to root. An existing machine gets the 30-year number only when its helper is updated, and that is `sudo ragon-admin host root-helper install` (`dreamference/node/cluster_authority.py:25`). Without it the next one is for ten years again, which is safe but not 30. A client or tool that holds an ended copy does not take part in "same key, nobody notices" by itself: Ragon's own clients catch up as CR-17 says, all others need the new file.

## 7. For the owner

Q-1, Q-2 and Q-11 are answered. Each other one has a recommendation where there is one. Where a ruling already answers a part, the row says so, and only the rest is asked.

### 7.1 Questions

| | Question | Recommendation |
|---|---|---|
| Q-1 | For existing ten-year authorities, A or B? (§6. C is a change of key, which the ruling excludes, #7206) | answered: A, existing authorities are left alone |
| Q-2 | The ruling names the *cluster* authority. Do the node's (C-4), remote access's (C-6) and the phone's Matrix authority (C-9) get 30 years too? | **Ruled by the owner on 2027-01-01: yes. All four long-lived authorities get 30 years** |
| Q-3 | The 30-year number reaches an existing machine only with a `sudo` step. Ask for it at the update, or leave it until the helper is updated for another reason? | Leave it |
| Q-4 | The token cannot live longer than 365 days. "Longest life allowed" is ruled (#7206), and 365 days is that. Open: is 90 days left the right moment to renew? | Yes |
| Q-5 | **Asked only when step 12a shows that unattended sign-in fails** (CR-27). Then: may the node stop the control plane for a few seconds and insert a token into its database, or is `remote remove --purge` with joining every device again acceptable? Insert/Purge. Purge would require changing CR-27 | Insert |
| Q-6 | For ordinary monitoring, keep the current service thresholds or adopt a common daily-at-21/hourly-at-3 schedule? Keep/Common. (D-16 to D-18. For a renewal that failed the schedule is ruled: the door's spec, D15) | Common |
| Q-7 | The law says each certificate has a test, so those that cannot end in use have one too. Open: is the form in CR-29 enough for them? | A small one, as in §3.7 |
| Q-8a | The phone and tools that hold an exported file must get a new authority by hand; an early, plain warning is ruled. Warn one year before expiry? | Yes |
| Q-8b | Include manually exported copies? | Yes |
| Q-9 | The short fingerprint that a user confirms once is taken from the certificate, so it changes when the same authority is issued again, although nothing is wrong. Keep it, or take it from the key? | Keep it. The client compares keys; the text a user confirmed is not asked about again |
| Q-10 | In air-gapped mode remote access and the messenger hooks stay open. May their public certificates (C-11 to C-13) be renewed in that mode, as they are today, although that is a call to the internet? Page, door and Forge are not part of the question: they are closed in that mode (PW-55, PD-53) | Yes, for as long as the tunnel itself stays open in that mode |
| Q-11 | C-15 renews automatically with one named DNS provider. All other operators get early warning and supply a replacement. | answered by the owner on 2027-01-01: Cloudflare, DNS only |

### 7.2 Differences from other specs

| | The other text | This spec |
|---|---|---|
| D-1 | AUTH §1, ruling 9: "Key rotation, refresh-token rotation, rate limits, lockout, guessing limits for pairing and device codes, client registration and certificate rotation are on the 3.0 list" | Certificates renew themselves in 0.9.13. Rotation to a new key is still not built. The other items of the sentence are not touched |
| D-2 | AUTH (line 65): "TLS ships in 0.9.9; certificate rotation stays on the 3.0 list." | As D-1 |
| D-3 | AUTH (line 307): "the server certificate is valid 825 days; the CA ten years; rotation is a 3.0 item." | 825 days stays. The cluster authority: 30 years. The node's own: 30 years too (Q-2). Renewal is in 0.9.13 |
| D-4 | AUTH (line 934), list for 3.0: "certificate rotation and a PKI beyond each node's own CA." | Renewal leaves that list. The rest stays |
| D-5 | CLOUD_NODE (line 440): "Left in 3.0, stated in the user guide: disk encryption keyed from an owned side, confidential computing, certificate rotation of a cloud node's gate CA (the 3.0 PKI item)." | A cloud node's authority is C-4 and renews with the same key. The user guide's sentence changes too |
| D-6 | ENTERPRISE_AUTH (line 15): "Node certificate rotation, fleet PKI and smart cards stay in 3.0."; line 216: "Kept in 3.0: node certificate rotation, fleet PKI, smart cards." | Node certificates (C-3, C-5) renew in 0.9.13. Fleet PKI and smart cards stay |
| D-7 | PUBLIC_WEB W0.12: "**An expired certificate keeps serving** (the owner's choice), with a loud notice to the admin (PW-24)." The same in PW-24, PW-68, line 273 and P4 | Not changed: it keeps serving. But law 6.14's test must show "the product still works" past the end, and a returning visitor's browser does not let them through (PW-13). The test shows that renewal happens; what an ended page does stays W0.12 |
| D-8 | PUBLIC_WEB PW-24: "A failed renewal raises a warning in `ragon web public status` and in the page's admin banner 14 days before expiry", then a notice "once at expiry and once a day after" | 21 days daily, 3 days hourly, also to the phone bridges (the door's spec, D15) |
| D-9 | The public door's spec (branch `r13/public-door-spec`, 6c36a9721d), PD-11 and O-9: "An expired certificate closes the door, because programs refuse it anyway; the page keeps its own rule (W0.12)." | Two rules for one certificate (C-14): page open, door closed. Forge's own (C-22) follows the page's rule. Listed, not resolved |
| D-10 | The same, PD-11 and D15: when a certificate is renewed, tried again and warned about is "a row of the table of every certificate" and "specified once, for tracker #7206" | No difference: that place is C-14, C-22, §3.5 and CT-20 here. An earlier draft's 14 days are gone |
| D-11 | The same, PD-11: "A renewal is not asked for while the records are wrong" (the two CAA records), and the door closes after 72 hours | A reason why renewal cannot work that only the user can mend at the DNS host. Law 6.14 says that no user is asked to act. The warning of CR-21 names the records; the door's own 72-hour rule is not changed |
| D-12 | REMOTE_ACCESS (line 353): "lego renews when fewer than 30 days remain or when the CA's renewal information says so, and the control plane is restarted only if the certificate changed." | Kept. CR-6 adds that open tunnels survive the restart. New: the run also covers C-6 to C-8 and T-1, and exists without a public name |
| D-13 | REMOTE_ACCESS (line 383): the renewal's alert "runs `owner-notify` (the Telegram path the acceptance run uses)" | The product's own notices (CR-22), because Ragon does not install that program |
| D-14 | AUTH (line 311): "A certificate renewed by the same authority is no change. Another authority stops the launcher, sends nothing and says that the cluster's identity changed, with the new fingerprint". The fingerprint is "the first ten bytes of its SHA-256", of the certificate | The same intent. New: "the same authority" means the same key and name, also when the authority's own certificate was issued again (CR-17). The fingerprint is Q-9 |
| D-15 | SECURITY_REVIEW (line 159), list for 3.0: "**Certificate rotation and PKI:** each node's self-signed CA and certificate are never rotated" | They renew with the same key in 0.9.13. Rotation to a new key stays out |
| D-16 | MONITORING (lines 247 to 249): the node's CA is a warning "within 60 days" and critical "within 14 days"; issued and public certificates "within 21 days" and "within 7 days". Line 474: "at 20 days it is in the digest only" | 21 days daily and 3 days hourly, for each of them; at 20 days it is a message, not only a line in the digest (Q-6) |
| D-17 | FLEET_MONITORING (5.6): critical "within 7 days of expiry, or expired", warning "within 14 days" | As D-16 |
| D-18 | ADMIN_UI (line 63): "certificate expiring within 14 days" | As D-16 |
| D-19 | REMOTE_ACCESS (lines 22 and 55): "The node makes a private CA once"; "made once by `remote setup`" | Issued again with the same key, name and limits before its end (CR-2, CR-17). `--narrow-ca` and `rotate`, which make another one, are not changed |
| D-20 | FRONTDOOR R35: "The primary issues the node's certificate at pairing."; R39: "Pairing also issues the certificate." | Kept. New: the primary also renews it, and nobody pairs again because of an ended certificate |
| D-21 | FRONTDOOR R37: "The certificate authority's key is on the primary in a file that only root can read. It is part of the backup." | Kept. New: after a restore old certificates are made again before the services open (CR-15) |
