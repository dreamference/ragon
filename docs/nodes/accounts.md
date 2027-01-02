# Accounts and signing in

Each person gets their own account. You sign in once per machine, and `ragon` remembers it. A program that sends the model a prompt with no sign-in is still answered, unless the node requires one ([how to require it](../reference/privacy.md#network-exposure)).

The first time, run `ragon` in a terminal on the node and create the account it asks for. That account is the admin. On other computers, run `ragon` and sign in, or `ragon login`.

If you have several nodes, one, the **primary**, keeps the accounts, and every other node, a **secondary**, asks it.

The primary is also the only node that serves the [web UI](../apps/web.md#several-nodes-the-page-is-on-the-primary):
a secondary's web address sends your browser on to the primary's page.

## First sign-in

- **Setting up the node's first account:** Run `ragon` in a terminal on that node. It opens the
  "Create an account" form directly. If you connect from another computer before the first account
  exists, Ragon tells you where to create it. See [The first account on a node](#the-first-account-on-a-node).
- **Connecting to a node that already has accounts:** On a fresh installation, Ragon opens the
  sign-in screen directly. If you used Ragon on this computer before accounts were added, you may
  first see an upgrade note. Your repositories and settings stay as they were, and phones need to
  pair again. Press Enter to open the sign-in screen.

The terminal shows the choices the primary offers:

| Choice | Use it when |
|---|---|
| Sign in to *node* | you have an account: type the username and the password |
| Create an account on *node* | the primary allows new password accounts, and you want to make one |
| Sign in with a device code | you want to approve a one-time code from another device |
| Provide your own API key | you hold an `sk-ragon-` key (see [API keys](#api-keys)) |
| Sign in with company account | your primary has [company sign-in](enterprise-sign-in.md) set up, and you want to approve the terminal’s code with that account |

On a computer that is not a node, Ragon opens the username and password form with
**Esc: other ways to sign in** below it. Press Esc to see the choices. Press Esc again
to return to the form with your username still filled in and the password cleared.
With `node_pairing_v2 = false` under `[features]` in `~/.config/dreamference/config.toml`,
Ragon opens the choices first.

A username is 1 to 32 characters using letters A-Z and a-z, digits, `.`, `_` or `-`. A password cannot be empty: creating an
account or changing a password with an empty one is refused, in the terminal as well. An account that
still has an empty password from an older version cannot sign in with it any more; its next sign-in,
on any surface, asks for a new password first, as after an admin reset. There is no email address and no
display name. The first account created on a primary is its admin and the screen says so.

If the node cannot reach its primary, the screen says so and offers `r` to retry.

### The first account on a node

A node that has no account yet, which is every new node on its first start,
asks for one the first time you run `ragon` in a terminal **on that node**. The screen opens at
"Create an account": a name, a password and the password again (an empty password is refused). That account is the node's admin. The node becomes the primary of your
network, you are signed in, and `ragon` starts as usual. Pair phones with `ragon chat pair telegram`, `discord` or `matrix`, or `ragon signal setup`.

`ragon-admin node user add <name>` on the node makes the first account too.

From any other machine, `ragon` says where the first account is made and starts without sign-in
until it exists:

```text
box has no accounts yet. Its first account is made on box itself: run ragon in a terminal there, or ragon-admin node user add <name>. Running without sign-in until then.
```

`ragon exec`, Night Shift and other runs without a terminal never ask.

## Signing in on the web

The web page opens only for the one account that this `ragon web` serves, with
its username and password or, where the administrator has set it up, with [company sign-in](enterprise-sign-in.md); another account is refused.
It can be asked from any address. Wrong passwords are slowed down in two ways. For one account and one address, each wrong password makes the next try wait twice
as long (1, 2, 4 seconds and so on); the tenth wrong password locks that account for that address
for 15 minutes. Another account, or the same account from another address, is not affected. On top
of that, more than 50 wrong passwords for one account within an hour, from all addresses other than
the node itself, lock web sign-in of that account for those addresses until the hour has passed.
Sign-in from the node itself is never locked by this second limit, so guessing from outside cannot
lock the owner out. Each wrong and each correct web sign-in leaves one line in the audit log with the
account name and the result, never a password. A browser that signed in stays signed in for 30 days
and every use renews it; a browser unused for 30 days asks for the password again. Signing out or
removing the session from the account's session list ends it at once.

## Sign in from the command line

On a client, the plain prompt says “Press Enter with no name for other ways to sign in”.

```bash
ragon login                                        # a plain prompt
printf '%s' "$PASSWORD" | ragon login --username alice --password-stdin
ragon login --device-auth                          # a one-time code, approved on another device
printf '%s' "$KEY" | ragon login --with-api-key    # an sk-ragon- key from stdin
```

The password goes through stdin, never the command line. After an admin has reset your password,
your next sign-in asks you to set a new one first.

## Checking what is signed in

```bash
ragon login status        # "Signed in as alice (user) at <node>", and the primary's fingerprint
ragon doctor              # adds the same line to its report
```

`ragon login status` exits 1 and says "Not signed in. Run ragon login." when there is no account.
In the terminal the status line shows `<user> @ <node>`.

## One primary per computer account

`ragon` holds one sign-in, for one primary. The terminal, the desktop app and the editor extension
share it: signing in or out in one of them does it in all. An API key takes the place of an account,
and an account the place of a key.

To use another cluster, sign in there instead:

```bash
ragon node list                    # the clusters on your network; the others are marked "another cluster"
ragon login --primary <name>       # sign in at that one; an address works too
```

`ragon` shows the new primary's name and fingerprint and says that this replaces your sign-in at the
old one. The old sign-in goes only when the new one has worked. In the desktop app the same is under
**Settings › Connections**: another cluster is greyed out, with **Sign in there instead**. In a script,
add `--replace` to say yes in advance.

After you replaced a sign-in:

- your conversations stay on this computer and stay readable;
- remote sessions, messenger bridges and sync that used the old primary stop, and `ragon` lists them
  once. Set them up again if you want them at the new one.

If your primary does not answer, `ragon` waits for it, says why and keeps your sign-in. The app and
the editor extension offer **Sign in at another primary** while they wait.

## Sessions and logging out

```bash
ragon login sessions                 # machines signed in as you, with the last use of each
ragon login sessions --revoke <id>   # sign one machine out from anywhere
ragon logout                         # this machine only
ragon logout --all                   # every machine; API keys stay until revoked by name
```

## A forgotten password

If you forget your password, ask the admin of your node. The admin resets it on the primary with
`ragon-admin node user reset <name>`, and you get a one-time password to replace at the next sign-in.
Dreamference and its support cannot reset it, because accounts exist only on your node.

* The reset ends every sign-in of your account, within a minute. API keys and chat pairings stay.
* An admin who forgot their own password runs the same command. It needs shell access on the primary,
  not a Ragon sign-in. Without that access, nobody can reset the password.
* An account that only uses [company sign-in](enterprise-sign-in.md) has no password on the node: ask your
  company's provider.
* When company sign-in is **Required**, someone who is not an admin cannot finish a password reset:
  sign in with the company account.

## A lost or stolen phone

**Do this first.** On a computer where you are signed in, run:

```bash
ragon logout --all
```

`ragon logout --all` ends every sign-in of your account, the web page on the phone and its
notifications included. Your computers are signed out too. Then sign in again with `ragon login` and change your password, because the
phone may have saved the old one: inside `ragon`, type `/password <current> <new>`. A password with spaces
is changed on the web page's **Account** page instead.

No such computer? If your node has a web page for your account, open it on any other computer, sign in,
and on the **Account** page use **Revoke all sessions**, then change your password there. If you cannot
sign in at all, ask your node's admin to run `ragon-admin node user reset <name>` on the primary.

Signing out does **not** end chat pairings, API keys, the web page's devices or remote access. End each one the
phone had.

### What you can do yourself

* **Chat pairing** (Telegram, Discord, Matrix and the other messengers): on the **Account** page, under
  **Phones and chats**, revoke it. Or, in another chat that is still paired, `/sessions` lists the
  pairings and `/sessions revoke <n>` removes one.
* **API key** kept on the phone: `/apikey` lists your keys and `/apikey revoke <name>` ends one. The
  **Account** page does the same.

### What needs your node's admin

Tell your admin what was on the phone. These commands run on the node:

* **A chat pairing you cannot reach:** `ragon-admin node user list --sessions` shows them and
  `ragon-admin node user unbind <name> <kind> <identity>` removes one.
* **Messenger groups:** unpairing does not take the phone's messenger account out of a group that uses the
  bot. Turn the bot off in that group with `ragon chat <messenger> group disallow <group>` (WeCom:
  `ragon chat wecom group remove <chatid>`). If that messenger account was a named member, also run
  `ragon chat <messenger> group members remove <group> <user id>`.
* **A chat connection that is already open:** after unpairing, restart the chat bridge with
  `ragon chat stop` and then `ragon chat start`. This ends an open connection at once on every version.
* **Signal:** the phone can still write to the bridge, both when it is linked to your Signal account
  (Note to Self) and when it has its own number. Run `ragon signal remove`, or, with more than one Signal
  bridge, `ragon signal remove --name <name>`. It asks for sudo.
* **Devices of the web page:** on the primary, `ragon web devices` lists them: sync agents (from
  `ragon sync enable`), phone bridges and `telegram-app`, which is made when a phone opens the Telegram
  Mini App. `ragon web revoke <device id or name>` ends one.
* **Remote access:** if the phone joined your node's [private network](remote.md), run
  `ragon-admin remote peers` and then `ragon-admin remote revoke <peer>`. If it reaches the node through
  Tailscale or another VPN, remove the phone there.

### What stays open, and how fast each step works

| Step | Takes effect |
|---|---|
| Sign out everywhere, or a password reset, for the web page | from the next request; an open page closes within 30 seconds, or 5 seconds when it is signed in over the internet |
| The same for a session token or API key at the model server or another node | within 60 seconds |
| Revoking a chat pairing | an open chat connection closes within 30 seconds; restart the bridge to be sure |
| Revoking a device of the web page | from its next request; an open connection closes within 30 seconds |
| Removing remote access or the Signal bridge | at once |

No command erases what is already on the phone, such as messenger history and pages it has shown. Use the
phone maker's lock or erase for that.

## Slash commands

These work in the terminal. The **Account** page of the desktop app and of `ragon web` covers your
password, API keys, sessions and pairings.

| Command | Does |
|---|---|
| `/whoami` | your user name, role and node |
| `/password <current> <new>` | changes your password; neither may contain spaces |
| `/apikey`, `/apikey new [name]`, `/apikey revoke <name>` | lists, mints and revokes your API keys |
| `/sessions`, `/sessions revoke <id>`, `/sessions revoke --all` | lists your signed-in sessions, ends one or all; phone and chat pairings are on the web [Account page](#a-lost-or-stolen-phone) |
| `/logout` | signs this machine out |
| `/users` | admins only: lists the accounts; `/users reset\|promote\|demote\|remove <name> <your password>` changes one and needs your own password again, after one blank and exactly as it is; a line queued while a task runs is not sent. `ragon-admin node user` on the primary changes accounts too |
| `/delete-account <your username>` | removes your account, the name confirming it; the last admin cannot |

In a Telegram, Discord, Matrix or other chat run by `ragon chat`, only `/whoami` and `/sessions` of these
exist. There `/sessions` lists your paired chats and `/sessions revoke <n>` unpairs one. Signal has neither.

## API keys

A key looks like `sk-ragon-…` and is shown once, when you mint it with `/apikey new` or an admin mints
it with `ragon-admin node user key <name>`. Ragon stores only a hash, so a lost key is replaced,
not recovered. You may hold several and revoke each by name. Use a key where a tool wants an API
key for an OpenAI-compatible server.

A key can do everything its user can do, so treat it like a password. After you revoke it, it stops
within a minute.

The address is your cluster's name, `ragon.local` unless you chose another. A node without that
address, such as a Mac, prints its own name and model port instead.

`ragon-admin node user key` ends by printing what each tool needs. For the OpenAI SDK, or any tool
that reads the same variables:

```bash
export OPENAI_BASE_URL=https://ragon.local/v1
export OPENAI_API_KEY=sk-ragon-…
```

```python
from openai import OpenAI

client = OpenAI()   # reads the two variables above
models = client.models.list().data   # what your node serves
if not models:
    raise SystemExit("The node lists no model yet.")
print(client.responses.create(model=models[0].id, input="Reply with: ready").output_text)
```

For an upstream Codex, the mint also prints a `config.toml` block that names the node as a
provider with `wire_api = "responses"`. Ragon's own `ragon` needs none of this: it reads the
stored sign-in.

## Trusting the node's certificate

The primary serves HTTPS with a certificate from its cluster's own authority. The first time you sign
in, `ragon` shows the cluster's name and a short fingerprint of that authority, such as
`BA78-16BF-8F01-CFEA-4141`, and asks once whether it is yours. The primary's **Admin** page shows the
same fingerprint: compare the two. From then on a machine must prove that authority before `ragon`
sends your sign-in to it. The terminal, the desktop app and the editor extension on your computer share
the answer. A certificate renewed by the same authority changes nothing.

If the primary was set up again, or another machine answers at its name, `ragon` stops, sends nothing
and says that the cluster's identity changed, with the new fingerprint. When you know why it changed,
sign in again:

```bash
ragon login --primary <name>
```

A script has nobody to ask: at a first sign-in give the fingerprint you expect with
`--fingerprint <fingerprint>`, or `ragon login` stops and changes nothing.

The installers and the pairing step also add
the authority to your own trust store, so a browser shows no warning.

### Trusting it in other tools

With an API key: `ragon-admin node user key` prints the lines to run on the computer that uses the key. They hold
the SHA-256 of your primary's authority, and your tools trust the file only if it matches. If the
check says `FAILED`, another machine answered at that name: do not use the key there.

```bash
curl -fsSk https://ragon.local/ragon/v1/ca.pem -o ragon-ca.pem.new &&
  echo '<SHA-256 from the printed lines>  ragon-ca.pem.new' |
  $(command -v sha256sum || echo shasum) -c - &&
  mv ragon-ca.pem.new ragon-ca.pem &&
  export SSL_CERT_FILE="$PWD/ragon-ca.pem" REQUESTS_CA_BUNDLE="$PWD/ragon-ca.pem" \
    NODE_EXTRA_CA_CERTS="$PWD/ragon-ca.pem"
```

Without a key: Admin mode's Nodes page offers the authority's certificate as a download (`ragon-ca.pem`), shows its
SHA-256 fingerprint and gives these lines with the primary's own network name filled in, whatever
address you opened the page with; when the primary does not report a name, a line says `PRIMARY-NAME`.
Through the cluster's name the download is the cluster's authority and the lines use that name. The same file is
served without a sign-in at `https://<node>.local:8443/ragon/v1/ca.pem`. Compare the fingerprint
with the `CA SHA-256` line that `ragon-admin node primary` prints on the primary before you trust the
file. Run the line for your tool in the folder the file is in. After a Python line, that shell trusts
only this certificate.

curl:

```bash
curl --cacert ragon-ca.pem https://<node>.local:8443/ragon/v1/ca.pem
```

Python (requests):

```bash
export REQUESTS_CA_BUNDLE="$PWD/ragon-ca.pem"
```

Other Python programs:

```bash
export SSL_CERT_FILE="$PWD/ragon-ca.pem"
```

Node:

```bash
export NODE_EXTRA_CA_CERTS="$PWD/ragon-ca.pem"
```

git:

```bash
git config --global http.https://<node>.local:8443/.sslCAInfo "$PWD/ragon-ca.pem"
```

Linux (Debian, Ubuntu):

```bash
sudo cp ragon-ca.pem /usr/local/share/ca-certificates/ragon-ca.crt && sudo update-ca-certificates
```

macOS:

```bash
sudo security add-trusted-cert -d -r trustRoot -k /Library/Keychains/System.keychain ragon-ca.pem
```

Windows (administrator prompt):

```bat
certutil -addstore -f Root ragon-ca.pem
```

## The primary and the secondaries

`ragon-admin init` asks whether this node keeps the accounts (primary) or asks another node
(secondary). A secondary pins its primary's node id, so another node cannot pose as it. It keeps
no passwords: it holds the primary's public key and a short in-memory cache of answers.

```bash
ragon-admin node primary               # show the choice
ragon-admin node primary <node id>     # a secondary changes its primary
ragon-admin node primary --self        # this node becomes the primary
```

### Changing a node’s primary

On the receiving node, run `ragon-admin node primary <new primary id>`. A former
primary stops using its own accounts. Export them first with `ragon-admin node user export`
if you need to keep them. Then run `ragon-admin node add <receiving node>` on the new
primary to install its Admin signing key. Changing primary (including `--self`) clears
the previous Admin pairing. Selecting the same primary again keeps it. For an older
pairing, repeat `node add` from the current primary to bind its ID to its key.

### Moving the primary to another machine

In this version, backing up or restoring from the Admin Backups page requires a Linux node.

The primary's backup holds the accounts, the settings, the users' folders (Ask and sessions), the
pairing with its nodes and the certificate authority. Restored on another machine, it makes that
machine the primary. The nodes accept it without being paired again. Each computer that signs in to it
[asks once](#trusting-the-nodes-certificate) whether to trust the new machine.

1. **On the primary**, open Backups in [Admin mode](../apps/admin.md). Choose the destination, set
   the passphrase and back up now. The result names anything that is not in the backup. A primary
   that was updated from an older version needs its passphrase set once more.
2. **Turn the old primary off.** When the new machine was never paired and receives a copied backup, the old primary has no authenticated peer to ask about the restore. Keep it off until it rejoins as a secondary.
3. **On the new machine** (Linux), install Ragon. Do not pair any node with it. Then run:

    ```bash
    sudo ragon-admin host root-helper install
    ragon-admin node primary --self
    ```

4. Copy the newest `.bak` file and the `.folders` file made with it into
   `~/.local/share/dreamference/backups/` on the new machine. The primary's own backups are in the
   same folder there, or on the share you chose.
5. Sign in on the new machine and open Backups. Set the destination `this-node` with the
   **same passphrase**: only then does the list show the backup. Pick it, enter the passphrase and
   restore. This revokes the old primary's certificate: the nodes no longer accept the old machine.
6. **Restart the new machine** so that every service reads what was restored.
7. Check the nodes: `ragon-admin node certificates --renew`. A node that was off gets the new
   revocation list on the next daily run.
8. Erase the old machine. Certificates that it or a node was given after the backup are not known
   to the new primary. They cannot be revoked and stay valid until they end, a node's also after the
   restore gave it a new one.
9. **Remove again every node that you removed after the backup was made.** The backup does not know
   about the removal, so the new primary accepts that node again.

What to know:

- **Company sign-in:** A current backup carries the provider setup with the accounts inside the
  encrypted backup. Admin confirms when the setup was carried over. If you restore an older backup
  that lacks the required key, Admin asks you to [set up company sign-in again](enterprise-sign-in.md).
- **If the restore stops halfway,** start it again with the same backup and passphrase. It finishes
  what is left.
- **The passphrase is the only way to the certificate authority.** Nothing on the primary can open
  it, and a lost passphrase cannot be replaced. Without the authority every node needs a new certificate.
- **After a change of passphrase** the authority is still sealed with the earlier one and is left
  out of new backups. The result says so, with the command that lets you set the new one.
- **A file that is already there is kept.** A restore never overwrites a session or an Ask result.
  On the same primary, its keys and its list of nodes stay too. On a new machine, the identity files it
  had are moved to `~/.local/share/dreamference/replaced/`.
- **Later changes are lost:** a node paired after the backup has to be paired again, and a node
  removed after it has to be removed again.
- **A machine that follows another primary, or has nodes of its own,** gets only the accounts, the
  settings and the folders.
- **Users with their own Linux account** (`node user home`): nothing in their home is in
  the backup, their sessions and Ask results included. The backup's result says so with their number.
  Copy those homes yourself.
- **Space:** each backup has its own copy of the users' folders, compressed, in a `.folders` file beside
  the `.bak` file. Both are needed for a restore. Ragon does not delete old backups.

## Admin commands

On the primary, `ragon-admin node user` manages accounts (the full list is in
[ragon-admin](../reference/admin.md#ragon-admin-node-user)):

| Command | Does |
|---|---|
| `list [--sessions]` | users, roles and last use; the sessions and pairings with the flag |
| `add <name>` | creates a user, the password read without echo |
| `reset <name>` | prints a one-time password and ends the user's sign-ins; API keys and pairings stay |
| `remove <name>` | removes the user with their sessions, keys and pairings |
| `promote <name>` / `demote <name>` | changes the role; the last admin cannot be demoted |
| `key <name>` | mints an API key for the user |
| `export` / `import <file>` | moves users, roles and key hashes, never sessions |
| `home <name> --port <n>` / `move-threads` | gives a second person on a shared node their own Linux user, folder and web page, and moves their bridge's threads there |
| `log [--admin]` | the audit lines; `--admin` filters them to [Admin mode](../apps/admin.md) actions |
| `usage [--days N]` | requests and tokens per user per day |

The data of a removed account is kept for 30 days. Then the accounts service erases the account and its
phone data; it looks for such accounts when it starts and every hour. This includes accounts that you
removed with an older release: their 30 days count from the day of removal, so an account removed longer
ago is erased when the service first starts after the update. Copy what you still need before you update.
`log` names the id of each erased account and the places that you must check yourself.

`move-threads --restore <manifest>` undoes a move. Keep both app servers stopped while it runs. It is
refused if a file in either home differs from what the move recorded. Older manifests with only
counts or row digests cannot prove that later work is safe. SQLite recovers an interrupted
transaction in a copy first; your databases are written only after every check has passed. If an undo stops, run it again with the same manifest.
A move and its undo are also refused if a database or an index file (`history.jsonl`,
`session_index.jsonl`) of either home is a symbolic link: put the file itself there first.
On refusal, the command names the file or manifest it could not verify and the backup folder.
Keep both homes and the backup, and recover the files you need by hand.

In [Admin mode](../apps/admin.md), the **Accounts** page makes an invite or a password reset link. The
person opens the link, chooses a password (and, for an invite, a name) and signs in with it. A link works
once: an invite lasts as long as the admin chose, a reset one hour, and a reset signs the person out everywhere.

The person sets a password behind the link, so it is an HTTPS address: the one Admin is open on, or the
node's own address on its network (turned on with `ragon web start --lan` and served with the node's
certificate). It opens on that network, not over the internet page. Without such an address (a Mac node
has no certificate until it has paired another node, for example) Admin makes no link and says why. A
proxy of your own in front of the node must send `X-Forwarded-Proto: https`; without it the page is
refused there. Over plain HTTP, `/invite` answers another machine with one sentence and no form; on the
node itself it works. A link from before 0.9.12 still opens over HTTPS; elsewhere, make a new one.

Each node has one account of its own for the unattended jobs (Night Shift, the benchmark harness,
the egress audit); its key sits in a file under `~/.config/dreamference/`, readable by you alone,
and it cannot sign in at the screen. `ragon-admin node migrate` sets the accounts up on a node
that has no accounts yet.

A node whose account was made by `node migrate` gets its key after an admin approves it. If
`ragon-admin node primary <primary-id>` says on that node that there is no service key, run
`ragon-admin node request` there (on macOS and Windows `ragon node request`), choose the same
primary, and approve the
[pairing request](connect.md#by-a-request-from-the-new-node) on the primary. Both nodes need the
[switch for pairing by request](connect.md#pairing-by-request).

Accounts with the `admin` role also unlock **Admin** (**Ask / Work / Admin**) in `ragon web` and the desktop app — see [Admin mode](../apps/admin.md).
