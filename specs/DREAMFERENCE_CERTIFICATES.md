# Certificates: every certificate renews itself

Status: *ruled by the owner 2027-01-01 (tracker #7206), a gate of 0.9.13; spec only, nothing of §5 is built.*
Code read at `next/0.9.13` 1dad677cc3. "Read, not run" marks a behaviour taken from the code and not yet seen on a machine.

This file is the one place for how long a certificate lives, who renews it, and what the user sees when renewal cannot work. Other specs keep what a certificate is *for*. Where their text says something else, §7 puts both texts side by side; none of them is changed here.

## 1. What is decided

1. Every certificate in the product renews itself before it ends, and no user is asked to act. All of it is in 0.9.13, as a gate.
2. The cluster authority of a new cluster lives 30 years. No rotation to a new key is built.
3. A law holds it: each certificate has a test that moves the clock past its end (§4).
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
| C-4 | **Node authority** ("Ragon node CA"): signs C-5 | itself | 3650 days (`dreamference/vllm_server/model_gate_tls.py:35`, `ragon-rs/web/src/node_tls.rs:31`) | **Nobody.** Made once, never again | No |
| C-5 | **Node's own HTTPS**: the model gate and the web page on the LAN | C-4 | 825 days (`model_gate_tls.py:36`, `node_tls.rs:32`) | Under 30 days (`model_gate_tls.py:38`, `node_tls.rs:34`), but **only when something starts**: the gate (`dreamference/vllm_server/model_gate.py:610`), `dreamference/node/node_admin_runtime.py:305`, remote setup, or `ragon web` (`ragon-rs/web/src/cli.rs:1503`). No timer | Gate: yes, once staged (`model_gate.py:984`). Web page: no, read once (`ragon-rs/web/src/tls.rs:41`, #5807) |
| C-6 | **Remote-access authority**: signs C-7 and C-8 | itself | 3650 days (`dreamference/remote/remote_certificate_authority.py:38`, `ragon-rs/remote-node/src/ca.rs:49`) | **Nobody.** `rotate` makes a new key, and every client must join again | No |
| C-7 | **Control plane**, private form | C-6 | 825 days (`remote_certificate_authority.py:40`, `ca.rs:51`) | **Nobody after setup** (`dreamference/remote/remote_access.py:461`, `ragon-rs/src/remote_setup.rs:273`). Status warns under 30 days (`remote_access.py:965`, `ragon-rs/remote-node/src/status.rs:22`) | No |
| C-8 | **Relay**, private form | C-6 | 825 days (as C-7) | **Nobody after setup** (`dreamference/remote/remote_relay_certificate.py:281`) | No |
| C-9 | **Matrix authority**: signs C-10; the phone installs it | itself | 3650 days, inherited from C-6's class (`dreamference/chat/matrix_certificate_authority.py:30`) | **Nobody** | No |
| C-10 | **Matrix homeserver** | C-9 | 825 days, inherited (`remote_certificate_authority.py:40`) | Linux: under 60 days, but only when the setup runs again (`dreamference/chat/matrix_homeserver.py:288`). Windows and macOS: the program expects `tls.crt` and `tls.key` (`ragon-rs/chat/src/matrix_node.rs:78`) and **no maker was found** | No: its TLS unit restarts |
| C-11 | **Control plane, public form** | public ACME authority | set by the authority, 90 days today | Linux: daily timer, under 30 days (`dreamference/remote/remote_public_certificate.py:483`, `dreamference/remote/remote_settings.py:76`). Windows and macOS: the code is there (`ragon-rs/remote-node/src/public_cert.rs:734`) but **no caller was found** (read, not run) | The control plane restarts; open tunnels carry on |
| C-12 | **Relay, public form** | public ACME authority | as C-11 | The same daily timer (`remote_relay_certificate.py:294`), then copied to the relay box (`:205`) | On the box, by its install step |
| C-13 | **Messenger hooks** | public ACME authority | as C-11 | The same daily timer (`dreamference/remote/remote_hooks.py:1463`) | Yes, `ragon-rs/chat/src/hooks.rs:332` |
| C-14 | **Public page and public door**, and, with #5399, one more for the Forge's own public name (the door's spec, PD-70: each name has its own) | public ACME authority | as C-11 | Every 6 hours (`dreamference/remote/remote_public_web_timer.py:75`), when a third of the life is left (`dreamference/remote/remote_public_web_rules.py:42`) | Yes, `ragon-rs/web/src/public_cert.rs:197` |
| C-15 | **Subdomain name service** | whoever runs the service supplies the pair | theirs | The operator. The service reads it once (`ragon-rs/names/src/tls.rs:18`); `docs/dev/names.md:28`: "A renewed certificate needs a restart" | No |
| C-16 | **Enrolment window**: one pairing | itself | minutes (`dreamference/remote/remote_enrolment.py:117`); Rust `ragon-rs/src/remote_enrol.rs:166` uses the library's dates, 1975 to 4096 | Not needed: a new one for each window | n/a |
| C-17 | **Desktop app's local address** | itself | 1975 to 4096, in memory (`ragon-rs/web/src/tls.rs:108`) | Not needed: a new one at each start | n/a |
| C-18 | **Advisor stages** of two nodes | itself | 2020 to 2120 (`dreamference/advisor/stage_hello.py:35`) | Not needed: only the key is compared | n/a |
| C-19 | **Backup opener**: what a backup is encrypted to | itself | 36500 days (`dreamference/admin/backup_authority.py:32`) | Not needed: made again with each passphrase | n/a |
| C-20 | **Sandbox network proxy's authority** (Codex) | itself | the library's dates; lives in the process (`codex-rs/network-proxy/src/certs.rs:784` at the pinned Codex 064c6b8c) | Not needed: a new one at each start | n/a |
| C-21 | **Sandbox network proxy, one for each host** (Codex) | C-20 | as C-20 (`certs.rs:222`) | Not needed | n/a |

Two things that are not certificates and follow the same law:

| Id | What | Life | Renewed by |
|---|---|---|---|
| R-1 | **Revocation list** of C-1 | 36500 days, on purpose: an outdated list would refuse every connection (`host_root_helper.py:436`) | A new one at each revocation |
| T-1 | **Management token** of remote access | 365 days (`dreamference/remote/remote_control_plane.py:56`, `ragon-rs/remote-node/src/management.rs:15`) | Nobody, unless setup runs again while it is still valid. Branch `r13/bg-ofix-rg-remote` changes that, see §3.6 |

### 2.2 Who trusts it, what the user sees, what is missing

"Clock test today" means a test that moves the clock past the end and shows the product still working. A test of a warning or a refusal is not one.

| Id | Who must trust a new one | The user today, when it is not renewed | Clock test today | Missing |
|---|---|---|---|---|
| C-1 | Nodes: sent to them. The launcher: `~/.ragon/nodes/<id>/ca.pem`, compared **as text** (`ragon-rs/src/auth/pin.rs:135`, `:354`; `dreamference/node/node_admin_runtime.py:397`), and a sign-in is bound to the SHA-256 of its text (`ragon-rs/src/auth/prove.rs:89`, `:110`). So the same authority with new dates reads as a replaced primary (#7209; read, not run). Outside our reach: files a user exported and environment lines (`desktop/ui/src/admin/pages/nodes/authority/trust-lines.json:3`, `dreamference/accounts/accounts_admin.py:632`), and user stores (`pin.rs:623`, `desktop/electron/windows/installer.nsi:165`) | The client asks whether to trust the primary again | `tests/test_cluster_certificates.py:681` covers what it signed, not clients | 30 years; comparison by key; a client test |
| C-2 | Nobody: C-1 is trusted | Door does not open | none | the test |
| C-3 | Nobody | That node's link stops; `ragon-admin node certificates` names it | `tests/test_cluster_certificates.py:726` covers renewal when due, not after the end | the test past the end |
| C-4 | Clients that pin it, user trust stores (`pin.rs:623`), the Forge's container (`dreamference/forge/forge_oauth_client.py:56`) | Tools that check an authority's own end refuse the node | none | renewal, 30 years (owner, §7.1), the test |
| C-5 | Nobody: C-4 is trusted | A node that runs for more than 825 days without a restart of the gate serves an ended certificate | `ragon-rs/web/src/node_tls.rs:288` covers "due", not a running node | a daily run, live reload of the page |
| C-6 | Every remote client's system store, written when it joined (`dreamference/remote/remote_join_script.py:126`, `dreamference/remote/remote_node_peer.py:152`, `ragon-rs/src/remote_ca_entry.rs:91`) | No remote client connects | none | renewal with the same key, the test |
| C-7, C-8 | Nobody: C-6 is trusted | Remote access stops after 825 days | none | a daily run |
| C-9 | The phone, by hand: it is given `ca.crt` (`matrix_certificate_authority.py`) | Element on the phone refuses the server | none | renewal with the same key |
| C-10 | Nobody | The same | none | a daily run; a maker on Windows and macOS |
| C-11, C-12, C-13 | Nobody: public authority | Remote access, relay or webhooks stop | none past the end; renewal itself is tested against a test authority (`tests/test_remote_public_certificate.py:1095`) | the warnings of §3.5; the Windows and macOS caller |
| C-14 | Nobody | The page keeps serving the ended certificate and says so (PUBLIC_WEB PW-24) | `tests/test_remote_public_web_certificate.py:363` covers serving and the notice, `:396` the recovery | the schedule of §3.5 |
| C-15 | Nobody | Names cannot be registered or changed | none | reload without a restart |
| C-16 to C-21 | The peer of that one moment | Nothing: it cannot end in use | none | one test each that opens it at a far date |
| R-1 | Nodes: sent to them | n/a | `tests/test_cluster_certificates.py:697` covers a clock that is behind | a far date |
| T-1 | The control plane | No device can be added or removed; tunnels that are up carry on | none | §3.6 |

Today a failed run tells its owner through a program named `owner-notify`, which Ragon does not install (`docs/dev/node.md:117`; called at `cluster_certificate_timer.py:41`, `remote_public_certificate.py:813`, `remote_public_web_timer.py:69`). On a customer's machine that message reaches nobody. §3.5 uses the product's own notices instead.

### 2.3 Certificates we only read

Not ours to renew: a company's authority for its sign-in provider (`dreamference/accounts/accounts_enterprise_http.py:45`) and for telemetry (`ragon-rs/telemetry-export/src/wire.rs:69`), and the systems' own stores. If one of them ends, the connection error names the file; nothing more is promised.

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

- **CR-1. Thirty years.** A new cluster authority ends 30 years after it was made. [CT-1]
- **CR-2. Same key, same name.** An authority that is issued again keeps its key and its name, so everything it signed and everybody who trusts it by key carries on. It is issued again while it still outlives the longest certificate it can sign. [CT-1, CT-2]
- **CR-3. Nothing outlives its signer.** A certificate never ends later than the authority above it. [CT-1]
- **CR-4. Something running renews it.** Every certificate with an end in §2.1 is looked at no less than once a day by something that runs by itself. Start, setup or a command typed by a person do not count. A machine that was off looks as soon as it is on again. [CT-3]
- **CR-5. Renewal does not depend on another feature.** The daily run of remote access is set up with remote access, also without a public name. [CT-4]
- **CR-6. No restart the user sees.** A new certificate is used for the next connection. Connections that are open stay open. Where a program can only restart (C-11, C-10), open tunnels and sessions survive it. [CT-5]
- **CR-7. Dates after 2049.** Every reader of ours and every system tool we call accepts an end after 2049, where the date format inside a certificate changes. Checked on each platform we ship, the oldest macOS included. [CT-6]

### 3.2 When things go wrong

- **CR-8. A node that was off past its certificate's end** is renewed at the primary's next daily run or at its first contact, whichever is first, with no command. The path must not need the ended certificate; the pairing's SSH does not. [CT-7]
- **CR-9. A primary that was off past its end** renews C-2 before the door opens, then its nodes. [CT-7]
- **CR-10. A member whose primary renewed** gets the new trust text at the next daily run. Until then the old one still works, because the key is the same. [CT-2]
- **CR-11. Two at once.** One lock for each certificate's folder, shared by the Python and the Rust maker: both use `.local/share/dreamference/tls`, and today only the Rust one takes the lock (`node_tls.rs:66`). The second one reads again after it has the lock and does nothing if the work is done. [CT-8]
- **CR-12. Half-written.** Key and certificate change as one: both are written beside the old ones, flushed, checked against each other, and then put in place. A stop at any point leaves a pair that fits. At the next look, a pair that does not fit counts as due. [CT-9]
- **CR-13. Full disk.** A renewal that cannot write leaves the certificate in use untouched, counts as failed (CR-19) and is tried again at the next look. A node that has a working certificate never goes back to serving without one because a renewal failed (`model_gate.py:984` removes the staged pair today). Clients do not follow it to plain HTTP (AUTH §6), so they are cut off. [CT-9]
- **CR-14. Wrong clock.** A certificate starts one day before it is made (C-1 to C-3 do). One whose start is in the future is due. If the clock reads earlier than the build date of the program, nothing is renewed and the warning names the clock, not the certificate. [CT-10]
- **CR-15. Restored backup.** After a restore every certificate in §2.1 is looked at before its service opens, and one that is ended, due or does not fit its authority is made again. Age is read from the certificate, never from the file's date: a restore gives old files a new date. [CT-11]
- **CR-16. Old versions in the cluster.** A node or client of an older version keeps working with a renewed certificate. Clients up to the version before CR-17 ask their user once if an authority is issued again; so issuing one again early (way B of §6) has that price while such clients are in use. [CT-12]

### 3.3 Pinned certificates

- **CR-17. An authority is its key.** A client that holds a pin compares name and public key and checks that the new certificate is signed with that key. Everything else in it must be equal too: that it is an authority, its path length, the names it is limited to, its key usage. Only the dates and the serial number may differ. A copy with a wider permission is another authority, whoever signed it; the remote-access authority is limited to its own names, and that limit must not be lost this way. If all of this holds, the client stores the new text and asks nothing. Another key is a replaced primary, and the client asks, as today. The same rule holds everywhere a pin is compared: `pin.rs`, `ragon-rs/src/auth/prove.rs`, `ragon-rs/src/auth/mod.rs`, `node_admin_runtime.py:397` (#7209). A sign-in that is bound to the old text's SHA-256 is bound again to the new one in the same step, so nobody signs in again. The short fingerprint a user sees is taken from the certificate and changes with it; the client says nothing about that, and Admin shows the new one (§7.1, Q-9). [CT-2]
- **CR-18. Copies we wrote, we replace.** Where Ragon put an authority into a user's or system's trust store, the client puts the new one there, after the same comparison as in CR-17. Where that needs an administrator's password, or where the user copied the file (a phone, another tool), the warning of §3.5 names the place, starting one year before the old copy ends. [CT-13]

### 3.4 No network, and air-gapped

- **CR-28. Private ones always, public ones as far as the mode allows.** C-1 to C-10 need no internet and renew in air-gapped mode as always. C-11 to C-14 need their authority; without network each look tries again and CR-20 warns. In air-gapped mode:
  - **The page (C-14)** sends no order, as today (`dreamference/remote/remote_public_web_certificate.py:88`), and its public listener is closed (PUBLIC_WEB PW-55). Admin says that the certificate is renewed when the mode is switched off. When it is, renewal comes before the listener opens.
  - **Remote access and hooks (C-11 to C-13)** stay open in that mode: "`/airgapped on` does nothing to the tunnel" (REMOTE_ACCESS line 173). Their renewal does not look at the mode today, so it goes on. Whether that is right is Q-10. [CT-14]

### 3.5 The warning

- **CR-19. A failed renewal is tried again the same day.** For a public certificate the second order is a fresh one, without the `replaces` hint. [CT-15]
- **CR-20. Who is told, and when.** If that fails too, Admin and the phone bridges say so once a day from 21 days before the end, and once an hour in the last 3 days. After the end it says once a day that the service has stopped (or, for the page, that it serves an ended certificate), as PW-24 does. After a success the warning goes away by itself. [CT-15]
- **CR-21. What it says.** Which service stops, on which day, why renewal failed, and what happens next by itself. If a person can help, the one thing to do. Example: "Remote access stops on 14 March. The certificate authority cannot be reached. Ragon tries again every day; check this machine's internet connection." [CT-15]
- **CR-22. Through the product.** The warning uses the node's notice store, which Admin and the bridges read (#6898), not a program that may not be there. [CT-15]
- **CR-23. Status lists all of them.** ADMIN_UI RQ-56.1 already asks for "every certificate with expiry and fingerprint". Every means each certificate of §2.1 that has an end, with its last failure; `ragon-admin` prints the same list. Today's list has five (`dreamference/remote/remote_certificate_inventory.py:21`). [CT-16]

### 3.6 The management token (T-1)

- **CR-24. Longest life allowed: 365 days.** The control plane we ship (NetBird 0.80.0) refuses more (`PATMaxExpireDays = 365` in its `management/server/account/pat.go`). Thirty years is not possible without changing that program. [CT-17]
- **CR-25. Renewed at 90 days left**, by the daily run of CR-5. The end is read from the control plane's answer (`expiration_date`) and kept beside the token, not taken from the file's date. [CT-17]
- **CR-26. Write, check, then delete.** The new token is on disk and has been used once before the older ones are deleted. Today `renew_token` deletes them before its caller has written the new one (`remote_control_plane.py:507`), so a full disk at that moment loses the only valid token. [CT-17]
- **CR-27. Recovery.** If the token has ended, was deleted or came back with an old backup, the node makes a new one by itself, and no device has to join again. The node has the owner's password saved for this (`remote_control_plane.py:483`), but no code reads it. Whether the control plane's own sign-in accepts it without a browser is **not proven**; step 12 starts with that proof. The fallback is in §7.1. [CT-17]

What branch `r13/bg-ofix-rg-remote` (#4893, head 3745e55d7e, in review) already does: it renews in the daily run once the file is older than 275 days, and setup says plainly that the token has ended. What it leaves: age comes from the file's date (CR-25), deletion before writing (CR-26), no recovery (CR-27), no run without a public certificate (CR-5), and on Windows and macOS only the message.

**Can it be split from #4894 and #4895?** Yes in substance: the relay's days in status (#4894) and the record kept by a purge (#4895) need nothing from the token. In files, no: all three change `remote_access.py` and its one test file, on one branch. So that branch lands as it is, and the rest of the token's work is step 12 on top of it.

### 3.7 Certificates that cannot end in use

- **CR-29.** C-16 to C-21 and R-1 need no renewal. They keep a row and a small test: opened at a date 40 years ahead, or made twice by two starts. A maker of this kind sets its dates itself and does not take a library's default, so that an update of the library cannot change them. [CT-18]

### 3.8 The tests

A **clock test** passes a later time to the maker or to the check; it never changes the machine's clock. Each maker and each "is it due" check therefore takes `now` as an argument (`ca.rs` and `node_tls.rs` already do). Names are proposals; the registry (§4) holds the real ones.

| Test | File | Shows |
|---|---|---|
| CT-1 | `tests/test_certificate_authority_life.py` | 30 years; issued again with the same key; what it signs never ends later |
| CT-2 | `ragon-rs/src/auth/pin.rs::a_reissued_authority_with_the_same_key_is_no_change`, `tests/test_certificate_same_key.py` | Same key and name: no question, new text stored. Same name, other key: question. An old leaf verifies under the new text |
| CT-3 | `tests/test_certificate_clock_node.py` (C-5), `_remote.py` (C-6 to C-8), `_matrix.py` (C-9, C-10), `_public.py` (C-11 to C-14), and a test in `ragon-rs/web/src/node_tls.rs` and `ragon-rs/remote-node/src/ca.rs` | Clock past the end, daily run, a connection works |
| CT-4 | `tests/test_certificate_remote_run.py` | Remote access without a public name has the timer |
| CT-5 | `tests/test_certificate_live_reload.py`, `ragon-rs/web/src/tls.rs` | A connection opened before the change still answers; a new one sees the new certificate |
| CT-6 | `tests/test_certificate_after_2049.py` and its run script | `openssl`, Python, rustls, the desktop app and macOS 12.3 read an end in 2057 |
| CT-7 | `tests/test_certificate_clock_cluster.py` | Node off for 900 days, then primary off for 900 days: linked again with no command |
| CT-8 | `tests/test_certificate_two_at_once.py`, `ragon-rs/web/src/node_tls.rs` | Python and Rust start together: one certificate, both use it |
| CT-9 | `tests/test_certificate_interrupted.py` (C-5), then one case for each other row in step 18 | A stop after each write, and a disk that refuses each write: the old pair still serves |
| CT-10 | `tests/test_certificate_wrong_clock.py` | Clock far ahead and then right again; clock before the build date |
| CT-11 | `tests/test_certificate_restore.py` | A backup of 900 days ago is restored: everything connects |
| CT-12 | `tests/test_certificate_old_versions.py` | A client and a node of the last release against a renewed primary |
| CT-13 | `ragon-rs/src/auth/pin.rs` | The store we wrote gets the new authority; a place we cannot write is named |
| CT-14 | `tests/test_certificate_airgapped.py` | No order is sent; private ones renew |
| CT-15 | `tests/test_certificate_warning.py` | With a stand-in authority that refuses: second order, 21 days, 3 days, success clears it |
| CT-16 | `tests/test_remote_certificate_inventory.py` | The list equals the registry's rows that have an end |
| CT-17 | `tests/test_certificate_clock_token.py`, `ragon-rs/remote-node/src/management.rs` | Renewed at 90 days; full disk keeps the old token; ended token recovered |
| CT-18 | `tests/test_certificate_endless.py` and one test beside each Rust maker | Opens 40 years ahead |
| CT-19 | `tests/test_certificate_registry.py` | §4 |

## 4. The law, and the test that holds it

Law 6.14 reads today:

> Every certificate in the product renews itself before it ends, and no user is asked to act. Each certificate has a test that moves the clock past its end and shows the product still works. A new certificate without such a test does not land. Where renewal cannot work (no network, air-gapped mode), the user is warned early and plainly.

Proposed addition, for the owner to accept or not:

> The list of certificates is the folder `tests/certificates/`, one file each. Code that makes a certificate and has no row there turns the suite red. A certificate that cannot end while it is in use has a row that says why, and a test that opens it at a far date. The management token of remote access follows this law; no other token does.

**The registry.** One small file for each row of §2.1, with R-1 and T-1. Separate files let two steps land side by side. `tests/certificates/C-05.toml`:

```toml
id = "C-5"
name = "Node's own HTTPS"
makers = ["dreamference/vllm_server/model_gate_tls.py", "ragon-rs/web/src/node_tls.rs"]
ends = true
renewed_by = "daily run"
clock_tests = ["tests/test_certificate_clock_node.py::test_the_node_certificate_past_its_end"]
```

**The test**, `tests/test_certificate_registry.py`, is red when:

1. a file matches the maker search of §2.4 and is neither a maker in the registry nor in `tests/certificates/fixtures.toml`. A fixture entry names the file and the reason; for Rust, the part of a file under `#[cfg(test)]` is skipped;
2. a maker in the registry no longer makes one;
3. an entry has no clock test, or the named test does not exist;
4. an entry that ends names nobody who renews it;
5. the ids differ from the ids in §2 of this file.

While the steps of §5 land, an entry may say `owed = "step 9"` in place of a test. Step 1 writes the ids that may do so into the test; no other id can, so a new certificate cannot owe its test. Step 18 removes that list and the word. The proof of the test itself: a maker added to a temporary copy of the tree turns it red.

Codex is a pinned checkout that is not in this repository, so C-20 and C-21 are checked when the pin moves, by the same search over the patched export.

## 5. Build steps

Each lands alone with its tests. Size: S under 150 lines, M under 500, L more. "After" exists because two steps share a file or a fact; steps without it can run side by side.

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
| 1 | Registry and its test, with `owed` entries | §4 | `tests/certificates/`, `tests/test_certificate_registry.py`, the CODEOWNERS lines for every new file of this list (`tests/certificates/`, `tests/test_certificate_*.py`, `dreamference/node/certificate_*.py`), so that no later step edits it | CT-19 | M | - |
| 2 | Pins compare keys, launcher (#7209) | CR-17, CR-18 | `ragon-rs/src/auth/pin.rs`, `prove.rs`, `mod.rs` | CT-2, CT-13 | M | - |
| 3 | Pins compare keys, node | CR-17 | `node_admin_runtime.py`, one shared comparison in `dreamference/node/certificate_identity.py` (new) | CT-2 | S | - |
| 4 | Cluster authority 30 years for new clusters; nothing outlives it | CR-1 to CR-3 | `host_root_helper.py` | CT-1 | S | - |
| 5 | Door and link past their end; clock argument | CR-4, CR-8 to CR-10, CR-14 | `node_certificate.py`, `node_certificate_receiver.py`, `cluster_door.py` | CT-7, CT-10 | M | - |
| 6 | Node authority and its certificate, Python: lock, pair as one, same key again, keep what works | CR-2, CR-3, CR-11 to CR-14 | `model_gate_tls.py`, `model_gate.py` | CT-8, CT-9 | M | - |
| 7 | The same in Rust, with a look every 12 hours inside `ragon web` | CR-2, CR-4, CR-11, CR-12 | `ragon-rs/web/src/node_tls.rs`, `cli.rs` | CT-3, CT-8 | M | 6, #5807 |
| 8 | One daily run on each Linux node for C-5 and C-10, with `ragon-admin certificates renew` | CR-4, CR-28 | `dreamference/node/certificate_run.py`, `certificate_run_timer.py` (new), `dreamference/cli/dreamference_cli_controller.py`, `specs/DREAMFERENCE_CLI.md` | CT-3, CT-14 | M | 6 |
| 9 | Remote access, Linux: C-6 again with the same key, C-7 and C-8 in the daily run, run without a public name | CR-2, CR-4, CR-5, CR-18 | `remote_certificate_authority.py`, `remote_relay_certificate.py`, `remote_access.py` | CT-3, CT-4 | M | #4893, #5708 |
| 10 | Remote access, Windows and macOS: the same, and a caller for the public renewal | CR-2, CR-4, CR-5, CR-18 | `ragon-rs/remote-node/src/ca.rs`, `public_cert_task.rs`, `status.rs`, `ragon-rs/src/remote_setup.rs` | CT-3, CT-4 | L | #4893 |
| 11 | Matrix: authority again with the same key, leaf in the daily run, a maker on Windows and macOS | CR-2, CR-4 | `matrix_certificate_authority.py`, `matrix_homeserver.py`, `ragon-rs/chat/src/matrix_node.rs` | CT-3 | M | 8, 9, #6898 |
| 12 | Token: end from the control plane, write before delete, recovery. Starts with the proof that recovery can work | CR-24 to CR-27 | `remote_control_plane.py`, `remote_access.py`, `ragon-rs/remote-node/src/management.rs` | CT-17 | M | 9 |
| 13 | One warning for all: schedule, text, notice store; the page's 14 days as the owner decides | CR-19 to CR-22 | `dreamference/node/certificate_notice.py` (new), `cluster_certificate_timer.py`, `remote_public_certificate.py`, `remote_public_web_rules.py`, `remote_public_web_timer.py` | CT-15 | M | 5, 8, #5708, #6898 |
| 14 | Name service reads a new pair without a restart | CR-6 | `ragon-rs/names/src/tls.rs`, `main.rs`, `docs/dev/names.md` | CT-5 | S | - |
| 15 | Status and Admin list every certificate | CR-23 | `remote_certificate_inventory.py`, `ragon-rs/remote-node/src/inventory.rs`, `dreamference/admin/runner.py` | CT-16 | M | 9, 11, 13 |
| 16 | Endless ones set their own dates; dates after 2049 | CR-7, CR-29 | `ragon-rs/src/remote_enrol.rs`, `ragon-rs/web/src/tls.rs`, tests for the rest | CT-6, CT-18 | S | #5807 |
| 17 | After a restore every certificate is looked at before its service opens | CR-15 | `dreamference/admin/backups.py`, `backup_authority.py` | CT-11 | S | 6, 8, 9, 11, 12 |
| 18 | The gate: old versions and interruption across the product; the `owed` list removed; user guide | CR-12, CR-13, CR-16, §4 | tests, `docs/` | CT-9, CT-12, CT-19 | M | all |

What needs a real machine: CT-6 on macOS 12.3 and Windows, CT-7 with two nodes, CT-12 with the last release. Everything else is an automated test. Nothing in this list needs the model.

## 6. Clusters that already have a ten-year authority

A cluster made with 0.9.12 has an authority that ends ten years after it was made. Nothing is urgent: the oldest ends in 2036. There are three ways.

| | What happens | What the user notices |
|---|---|---|
| **A. Leave it; it renews itself** | 1000 days before its end it is issued again with the same key, then for 30 years. This is today's code with step 4's number | Nothing, if the client has step 2 by then (about seven years from now). Tools outside Ragon that hold the old file need the new one before the old one ends; the warning starts a year before |
| **B. Issue it again at the update, same key** | After the update every cluster has 30 years | A client that is not yet updated asks once whether to trust the primary. Tools outside Ragon notice nothing until the old date, then need the new file |
| **C. New key at the update** | Old authority replaced, all nodes get new certificates | Every client asks, every tool outside Ragon stops until it has the new file, and a node that is off during the change has no link until the primary reaches it again. This is the rotation the owner ruled out |

**Recommendation: A.** It needs no extra code, asks nobody anything, and by the time it happens every supported client compares keys. B buys nothing for seven years and costs a question on each client that has not been updated. The owner decides.

Both A and B have one limit: the authority is made by a helper that belongs to root. An existing machine gets the 30-year number only when its helper is updated, and that is `sudo ragon-admin host root-helper install` (`dreamference/node/cluster_authority.py:25`). Without it the next one is for ten years again, which is safe but not 30.

## 7. For the owner

Nothing here is resolved. Each has a recommendation where there is one.

### 7.1 Questions

| | Question | Recommendation |
|---|---|---|
| Q-1 | Ten-year authorities that exist: A, B or C of §6? | A |
| Q-2 | The ruling names the *cluster* authority. Do the node's (C-4), remote access's (C-6) and the phone's Matrix authority (C-9) get 30 years too? | Yes, the same rule for all four |
| Q-3 | The 30-year number reaches an existing machine only with a `sudo` step. Ask for it at the update, or leave it until the helper is updated for another reason? | Leave it |
| Q-4 | The token cannot live longer than 365 days. Is one year with renewal at 90 days left what "longest life allowed" means? | Yes |
| Q-5 | If the saved password cannot make a new token (CR-27): may the node stop the control plane for a few seconds and add a token to its database, or is `remote remove --purge` and joining every device again acceptable? | The first, and only if the sign-in is proven impossible |
| Q-6 | One warning schedule for every certificate (21 days daily, 3 days hourly)? Today the page warns from 14 days, the cluster from 30, and monitoring from 60, 21 or 14 | One for all |
| Q-7 | Do certificates that cannot end in use need a test? The law says each certificate | A small one, as in §3.7 |
| Q-8 | The phone must install a new Matrix authority by hand once its old copy ends, and so must tools that hold an exported file. "No user is asked to act" cannot hold there. Accept a warning one year before? | Yes |
| Q-9 | The short fingerprint that a user confirms once is taken from the certificate, so it changes when the same authority is issued again, although nothing is wrong. Keep it, or take it from the key? | Keep it. The client compares keys; the text a user confirmed is not asked about again |
| Q-10 | In air-gapped mode remote access stays open. May its public certificates be renewed in that mode, as they are today, although that is a call to the internet? | Yes, for as long as the tunnel itself stays open in that mode |

### 7.2 Differences from other specs

| | The other text | This spec |
|---|---|---|
| D-1 | AUTH §1, ruling 9: "Key rotation, refresh-token rotation, rate limits, lockout, guessing limits for pairing and device codes, client registration and certificate rotation are on the 3.0 list" | Certificates renew themselves in 0.9.13. Rotation to a new key is still not built. The other items of the sentence are not touched |
| D-2 | AUTH (line 65): "TLS ships in 0.9.9; certificate rotation stays on the 3.0 list." | As D-1 |
| D-3 | AUTH (line 307): "the server certificate is valid 825 days; the CA ten years; rotation is a 3.0 item." | 825 days stays. The cluster authority: 30 years. The node's own: Q-2. Renewal is in 0.9.13 |
| D-4 | AUTH (line 934), list for 3.0: "certificate rotation and a PKI beyond each node's own CA." | Renewal leaves that list. The rest stays |
| D-5 | CLOUD_NODE (line 440): "Left in 3.0, stated in the user guide: disk encryption keyed from an owned side, confidential computing, certificate rotation of a cloud node's gate CA (the 3.0 PKI item)." | A cloud node's authority is C-4 and renews with the same key. The user guide's sentence changes too |
| D-6 | ENTERPRISE_AUTH (line 15): "Node certificate rotation, fleet PKI and smart cards stay in 3.0."; line 216: "Kept in 3.0: node certificate rotation, fleet PKI, smart cards." | Node certificates (C-3, C-5) renew in 0.9.13. Fleet PKI and smart cards stay |
| D-7 | PUBLIC_WEB W0.12: "**An expired certificate keeps serving** (the owner's choice), with a loud notice to the admin (PW-24)." The same in PW-24, PW-68, line 273 and P4 | Not changed: it keeps serving. But law 6.14's test must show "the product still works" past the end, and a returning visitor's browser does not let them through (PW-13). The test shows that renewal happens; what an ended page does stays W0.12 |
| D-8 | PUBLIC_WEB PW-24: "A failed renewal raises a warning in `ragon web public status` and in the page's admin banner 14 days before expiry", then a notice "once at expiry and once a day after" | 21 days daily, 3 days hourly, also to the phone bridges (Q-6) |
| D-9 | The public door's spec (branch `r13/public-door-spec`, 6c36a9721d), PD-11 and O-9: "An expired certificate closes the door, because programs refuse it anyway; the page keeps its own rule (W0.12)." | Two rules for one certificate (C-14): page open, door closed. Listed, not resolved |
| D-10 | The same, PD-11 and D15: when a certificate is renewed, tried again and warned about is "a row of the table of every certificate" and "specified once, for tracker #7206" | No difference: that place is C-14 and §3.5 here. An earlier draft's 14 days are gone |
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
