# Accounts and signing in

Every Ragon node asks you to sign in before it answers. One node of your network, the **primary**,
keeps the accounts; every other node, a **secondary**, asks the primary. You sign in once per
machine and `ragon` remembers it.

The primary is also the only node that serves the [web UI](../apps/web.md#several-nodes-the-page-is-on-the-primary):
a secondary's web address sends your browser on to the primary's page.

## First sign-in

On a node that has no account yet, `ragon` opens the "Create an account" form directly; see
[The first account on a node](#the-first-account-on-a-node). On a node that already runs and has just
gained accounts through an upgrade, a one-line note comes first: it says that Ragon uses accounts, that
your repositories and settings are unchanged and that phones need to pair again. Enter continues to the
sign-in screen, which has four choices:

| Choice | Use it when |
|---|---|
| Sign in to *node* | you have an account: type the username and the password |
| Create an account on *node* | you are new: username, password, and the password again |
| Sign in with a device code | the machine has no keyboard to hand: you approve a one-time code from another device |
| Provide your own API key | you hold an `sk-ragon-` key (see [API keys](#api-keys)) |

A username is 1 to 32 letters, digits, `.`, `_` or `-`. A password cannot be empty: creating an
account or changing a password with an empty one is refused, in the terminal as well. An account that
still has an empty password from an older version cannot sign in with it any more; its next sign-in,
on any surface, asks for a new password first, as after an admin reset. There is no email address and no
display name. The first account created on a primary is its admin and the screen says so.

If the node cannot reach its primary, the screen says so and offers `r` to retry. There is no
start without an account.

### The first account on a node

A node that has no account yet, which is every new node on its first start,
asks for one the first time you run `ragon` in a terminal **on that node**. The screen opens at
"Create an account": a name, a password and the password again (an empty password is refused). That account is the node's admin. The node becomes the primary of your
network, you are signed in, and `ragon` starts as usual. The same screen says that phones need to
pair again: the upgrade dropped every old phone pairing (a backup is kept). Pair each phone with
`ragon chat pair telegram`, `discord` or `matrix`, or `ragon signal setup`.

`ragon-admin node user add <name>` on the node makes the first account too.

From any other machine, `ragon` says where the first account is made and starts without sign-in
until it exists:

```text
box has no accounts yet. Its first account is made on box itself: run ragon in a terminal there, or ragon-admin node user add <name>. Running without sign-in until then.
```

`ragon exec`, Night Shift and other runs without a terminal never ask.

## Signing in on the web

The web page signs in with a username and a password, from any address. Wrong passwords are slowed
down in two ways. For one account and one address, each wrong password makes the next try wait twice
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

```bash
ragon login                                        # the same choices, as a plain prompt
printf '%s' "$PASSWORD" | ragon login --username alice --password-stdin
ragon login --device-auth                          # a one-time code, approved on another device
printf '%s' "$KEY" | ragon login --with-api-key    # an sk-ragon- key from stdin
```

The password goes through stdin, never the command line. After an admin has reset your password,
your next sign-in asks you to set a new one first.

## Checking what is signed in

```bash
ragon login status        # "Signed in as alice (user) at <node>"
ragon login status --all  # every primary this machine knows, the active one marked
ragon doctor              # adds the same line to its report
```

`ragon login status` exits 1 and says "Not signed in. Run ragon login." when there is no account.
In the terminal the status line shows `<user> @ <node>`.

If you use more than one primary, `~/.ragon/auth.json` keeps one entry per primary and `ragon`
switches to the one belonging to the node it finds.

## Sessions and logging out

```bash
ragon login sessions                 # machines signed in as you, with the last use of each
ragon login sessions --revoke <id>   # sign one machine out from anywhere
ragon logout                         # this machine only
ragon logout --all                   # every machine; API keys stay until revoked by name
```

## A forgotten password

If you forget your password, the admin of your node resets it with `ragon-admin node user reset <name>`,
run on the primary; admins also have `/users reset <name>`. You get a one-time password and set a new one
at the next sign-in. Dreamference and its support cannot reset it, because accounts exist only on your node.
An admin who forgot their own password runs the same `ragon-admin` command on the primary.
An account that only uses [company sign-in](enterprise-sign-in.md) has no password on the node: ask your
company's provider.

## A lost or stolen phone

**Do this first.** On a computer where you are signed in, run:

```bash
ragon logout --all
```

`ragon logout --all` ends every sign-in of your account, the web page on the phone and its notifications
included. Your computers are signed out too. Then sign in again with `ragon login` and change your password
with `/password` inside `ragon`, because the phone may have saved the old one.

No such computer? Open the web page on any other computer, sign in, and on the **Account** page use
**Revoke all sessions**, then change your password there. If you cannot sign in at all, ask your node's admin
to run `ragon-admin node user reset <name>` on the primary: it ends every sign-in and replaces your password.

None of these ends chat pairings, API keys, paired devices or remote access. End each one the phone had:

- **Chat pairing** (Telegram, Discord and the other messengers): on the **Account** page, under
  **Phones and chats**, revoke it. In another chat that is still paired, `/sessions` lists the pairings and
  `/sessions revoke <n>` removes one. An admin can use `ragon-admin node user list --sessions` to see them and
  `ragon-admin node user unbind <name> <kind> <identity>` to remove one.
- **Signal:** the bridge answers the Note to Self of your Signal account, which the phone can still write. On
  the node, run `ragon signal remove`.
- **API key** kept on the phone: `/apikey` lists your keys and `/apikey revoke <name>` ends one. An admin can run
  `ragon-admin node user key <name> --revoke <key name>`.
- **Paired device and sync** (only if you paired the phone with a code from `ragon web pair`): on the primary,
  `ragon web devices` lists them and `ragon web revoke <device id or name>` ends one.
- **Remote access**: if the phone joined your node's [private network](remote.md), run
  `ragon-admin remote peers` and then `ragon-admin remote revoke <peer>` on the node. If it reaches the node
  through Tailscale or another VPN, remove the phone there.

No command erases what is already on the phone, such as messenger history and pages it has shown. Use the
phone maker's lock or erase for that.

## Slash commands

These work in the terminal, and the desktop app and `ragon web` have the same actions in their
account menu and Account page.

| Command | Does |
|---|---|
| `/whoami` | user, role, node and primary, and today's usage |
| `/password` | changes your password: the current one, then the new one twice |
| `/apikey`, `/apikey new [name]`, `/apikey revoke <name>` | lists, mints and revokes your API keys |
| `/sessions` | lists and revokes your signed-in sessions; phone and chat pairings are on the web [Account page](#a-lost-or-stolen-phone) |
| `/logout` | signs this machine out |
| `/users` | admins only: list, reset, remove, promote, demote, and see everyone's sessions |
| `/delete-account` | removes your account after you type your username; the last admin cannot |

In a chat (Signal, Telegram, Matrix) only `/whoami` and `/sessions` exist. There `/sessions` lists your paired chats and
`/sessions revoke <n>` unpairs one.

## API keys

A key looks like `sk-ragon-…` and is shown once, when you mint it with `/apikey new` or an admin mints
it with `ragon-admin node user key <name>`. Ragon stores only a hash, so a lost key is replaced,
not recovered. You may hold several and revoke each by name. Use a key where a tool wants an API
key for an OpenAI-compatible server.

The mint ends by printing what each tool needs. For the OpenAI SDK, or any tool that reads the
same variables:

```bash
export OPENAI_BASE_URL=https://<node>.local:8000/v1
export OPENAI_API_KEY=sk-ragon-…
```

```python
from openai import OpenAI

client = OpenAI()   # reads the two variables above
print(client.responses.create(model="<served model>", input="Reply with: ready").output_text)
```

For an upstream Codex, the mint also prints a `config.toml` block that names the node as a
provider with `wire_api = "responses"`. Ragon's own `ragon` needs none of this: it reads the
stored sign-in.

## Trusting the node's certificate

The node serves HTTPS with a certificate from its own authority. `ragon` pins that authority the
first time it meets the node (the file is `~/.ragon/nodes/<node id>/ca.pem`) and refuses a node
that later presents a certificate from another one. The installers and the pairing step also add
the authority to your own trust store, so a browser shows no warning. For other tools, the mint's
last lines print the certificate path and the variables to set:

```bash
export SSL_CERT_FILE=<ca file>
export REQUESTS_CA_BUNDLE=<ca file>
export NODE_EXTRA_CA_CERTS=<ca file>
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

## Admin commands

On the primary, `ragon-admin node user` manages accounts (the full list is in
[ragon-admin](../reference/admin.md#ragon-admin-node-user)):

| Command | Does |
|---|---|
| `list [--sessions]` | users, roles and last use; the sessions and pairings with the flag |
| `add <name>` | creates a user, the password read without echo |
| `reset <name>` | prints a one-time password; the user sets a new one at the next sign-in |
| `remove <name>` | removes the user with their sessions, keys and pairings |
| `promote <name>` / `demote <name>` | changes the role; the last admin cannot be demoted |
| `key <name>` | mints an API key for the user |
| `export` / `import <file>` | moves users, roles and key hashes, never sessions |
| `home <name> --port <n>` / `move-threads` | gives a second person on a shared node their own Linux user, folder and web page, and moves their bridge's threads there |
| `log [--admin]` | the audit lines; `--admin` filters them to [Admin mode](../apps/admin.md) actions |
| `usage [--days N]` | requests and tokens per user per day |

Each node has one account of its own for the unattended jobs (Night Shift, the benchmark harness,
the egress audit); its key sits in a file under `~/.config/dreamference/`, readable by you alone,
and it cannot sign in at the screen. `ragon-admin node migrate` sets the accounts up on a node
that has no accounts yet.

Accounts with the `admin` role also unlock **Admin** (**Ask / Work / Admin**) in `ragon web` and the desktop app — see [Admin mode](../apps/admin.md).
