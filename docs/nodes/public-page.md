# The page on the internet

Your node's Ragon page can be put on the internet, at a name of your own, through a relay box you
run. It is off unless switched on.

!!! danger "Read this first"
    With password-only sign-in and nothing refused from the internet, anyone who learns or guesses one admin's password from anywhere on the internet gets the admin pages and Full Access on the node (arbitrary commands as the node's user, the user's files and connected Apps). The only guards are the password length, the rate limits and lockout of §8, the logging, and the hard security review gate row; there is no second factor.

    An expired certificate keeps serving: every visitor's browser warns, a returning visitor cannot click through, and nothing forces a lapsed renewal to be fixed.

`§8` is a section of the specification, `specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md`.

## What it exposes

To anyone who knows or guesses the address and a password:

- the sign-in page,
- the node's chat and work threads,
- the admin pages and Full Access.

## Who sees what

- The relay box sees each connection (time, source address, bytes each way, duration) and the name it
  asks for, and nothing inside it.
- The name's DNS servers and the certificate authority see the name. Certificates are public, so
  anyone can find it.

## Before you start

- **A node that runs Linux.** It must be the primary node. Public-page setup on macOS comes later with
  `ragon web public` commands.
- **The switch.** Add `public_web = true` under `[features]` in `~/.config/dreamference/config.toml`:

    ```toml
    [features]
    public_web = true
    ```

- **A relay box you can reach over SSH.** It needs `root` or passwordless `sudo`, `apt` or `dnf`, and
  an `ssh-ed25519` host key. If [remote access](remote.md) is set up, it is the same box. If not,
  name the box with `--box`. If you log in to it under another address, add `--ssh`.
- **A name of your own.** A full DNS name in lower case, such as `chat.example.net`: at least two
  labels; only letters, digits, hyphens and dots; no dot at the end; not an IP address. It must
  differ from the relay box's own name.
- **DNS and ports.** The name must point to the relay box with an address record (A or AAAA, not a
  CNAME), with ports 80 and 443 open there. The node must reach the name's DNS servers on TCP port 53.
- **A DNS host that offers CAA records.** The name needs exactly two: they let only this node's account
  at the certificate authority get a certificate for it, so the relay box cannot get one. `enable`
  prints both for you to add, and does not open the page before every DNS server of the name has them.
- **The account that `ragon web` serves, with a password of 12 characters or more.** Only this one
  account can sign in from the internet; every other account is refused, even with the right
  password. It is the account signed in on this node. If there is none yet, run `ragon login` on the
  node first. It must not be a service account, be barred from the internet or be waiting for a
  password change.
- **`/airgapped` is off.**

If you want the web page on your LAN or on another port, run `ragon web start` with those options
before `enable`. `enable` restarts the installed web service and keeps its options. With no service
yet, it starts one with the defaults.

## Turn it on

Run these on the node, at a terminal. Put your own name in the first line:

```bash
name="chat.example.net"
ragon-admin web public setup --name "$name"    # sets up the relay box over your SSH
ragon-admin web public enable --name "$name"   # asks before it opens the page
```

If remote access is not set up, add `--box` and the relay box's name to `setup`.

`enable` does this:

1. Asks for one account and its password. Give the account that `ragon web` serves: only that one
   can sign in from the internet. `enable` also accepts another account here, which cannot then sign
   in from the internet.
2. Shows the two risks above and asks you to type `I accept this risk`. A script cannot answer: it
   is read from a terminal only.
3. Checks the two CAA records. If they are missing or different, it prints them and stops: add them at
   your DNS host and run `enable` again. A page that is already on stays on.
4. Writes the setting, starts the tunnel to the relay box, restarts the web server, gets the
   certificate, restarts the web server again and installs the renewal timer.

There is nothing else to run. Your acceptance is saved in `~/.config/dreamference/web-public-accepted`.
Later runs of `enable` still ask for an account, but do not show the risks again. A change to either
risk text asks again.

## While it is on

Every Admin page shows a banner with the public address, what it exposes and the command that closes
it. It also warns when the certificate has expired, or when its renewal has failed and 14 days or
fewer are left.

```bash
ragon-admin web public status        # the certificate, the setting, the timer
ragon-admin web public renew         # what the renewal timer runs
ragon-admin web public deny alice    # this account may not sign in from the internet
ragon-admin web public allow alice   # lift that again
ragon-admin web public unlock alice  # lift a lockout after too many wrong passwords
ragon-admin web public log           # who came from the internet, and what they asked for
```

`log` never shows records older than 30 days. On Linux and macOS, older days are deleted while the web
server runs, also when nobody visits or the page is off, and each time you run `log`. On Windows, Ragon does not delete
them: the files stay in `~/.local/state/dreamference/web-public` until you delete them.

`renew` renews the certificate once a third of its lifetime or less is left. The timer runs it
every six hours. If a renewal fails, the old certificate stays in use and the next run tries again.

Each run, and each `status`, also checks the two CAA records. While they are missing or different, the page stays on but
its certificate is not renewed: `status` warns and shows the records to add, and the admins get a
notice in the node monitor at once and then once a day. This also applies to a page that was turned
on before Ragon asked for these records. Add them, then run `ragon-admin web public renew`.
If a name server does not answer, the admins get a notice too, and the certificate is not renewed until
the records can be checked.

What you are told while renewal keeps failing for another reason:

- With more than 14 days left, Ragon announces nothing, and `status` still shows the certificate as
  valid. Once renewal is due, `renew` run by hand says whether it worked.
- With 14 days or fewer left, the Admin banner and `status` warn that renewal has failed.
- After the certificate has expired, the banner and `status` say so. The next timer run also puts a
  notice for the admins in the node monitor, and the notice repeats once a day until a valid
  certificate is in use.

`deny` ends the account's internet sessions at their next request. The account still works on your
LAN. `allow` lets it sign in again; it does not bring back the ended sessions.

`unlock` takes effect at the account's next sign-in. It does not lift the refusal of an address
that guessed too often.

`log` shows the newest 100 records (`--lines` for more, `--failures` for the refused ones only), one
JSON object a line: time, address, kind of page, status, the account and the result of each sign-in,
and each Full Access or "never ask" choice. Requests that repeat within a second are one record with a
count. It never holds a password, a prompt or a reply. The node keeps it for 30 days in
`~/.local/state/dreamference/web-public/`.

## Turn it off

```bash
ragon-admin web public disable            # close the page and end every internet session
ragon-admin web public disable --forget   # also delete the certificate and key
```

!!! warning
    Setting `public_web = false` again does not close a page that is on. Run `disable`.

`disable --forget` keeps your acceptance. To be shown the risks and asked again, delete
`~/.config/dreamference/web-public-accepted`.

Turning on the [air gap](air-gap.md) closes the page. It stays off until you run `enable` again.

To take the page's route off the relay box:

```bash
ragon-admin web public remove
```

It closes the page first, and gives a box that also serves remote access its remote access back. If
the box no longer exists, add `--box-gone`.
