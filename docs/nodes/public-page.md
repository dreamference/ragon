# The page on the internet

!!! note "Planned for 0.9.11"
    This page describes a feature that is not in 0.9.10. It is written ahead of the release so that the
    words an admin reads before turning it on are fixed first.

`ragon web` can be put on the internet under a name of the project's subdomain service, like a hosted chat
site, so that signed-in people reach the node's chat and work threads from any browser. It is off by
default and only an admin of the node turns it on.

## What it exposes

To anyone who knows or guesses the address and a password:

- the sign-in page,
- the node's chat and work threads,
- the admin pages and Full Access.

## The risk, in the words of the notice

With password-only sign-in and nothing refused from the internet, anyone who learns or guesses one admin's password from anywhere on the internet gets the admin pages and Full Access on the node (arbitrary commands as the node's user, the user's files and connected Apps). The only guards are the password length, the rate limits and lockout of §8, the logging, and the hard security review gate row; there is no second factor.

An expired certificate keeps serving: every visitor's browser warns, a returning visitor cannot click through because of HSTS, and nothing forces a lapsed renewal to be fixed.

The admin gets a loud notice, repeated until a valid certificate is in use, in `ragon-admin web public status`, in the page's admin banner and in the node's notice channel.

## Who sees what

The relay box sees the connection (time, source address, bytes each way, duration) and the TLS server
name, and nothing inside it. The project and the certificate authority see only the name's DNS queries and
the certificate request; the project sees no password, thread or file.

## Turning it on and off

Before `enable` shows the notice, it checks that the page can work, and refuses otherwise:

- the relay box's half of the page is set up (its route and units on the relay box) and remote access to the relay box is
  configured,
- at least one account has a password that passes the internet sign-in rule (at least 12 characters, not
  a common one),
- `/airgapped` is off.

```bash
name="your-claimed-name.example.net"  # your fully qualified public DNS name
ragon-admin web public enable --name "$name"
ragon web start
ragon-admin web public status
ragon-admin web public renew
ragon-admin web public disable
```

The first `enable` prints the notice above and opens the page only after the exact confirmation phrase is
typed at a terminal; a pipe or a script cannot confirm for you. `enable` gets the certificate and
installs the route and the renewal timer, but it does not start the listener: run `ragon web start`
afterwards (it restarts the web server so it serves the public address). Once you have confirmed, the node keeps
the acceptance, and a later `enable` does not ask again, as long as the risk text is unchanged. If the
text of either risk paragraph changes in a new version, the next `enable` shows the notice and asks again.
While the page is on, the admin banner repeats the notice. `/airgapped on` closes the page at once, and it
stays closed until you enable it again.

`disable --forget` deletes the certificate and key of the name. It does not remove the acceptance, so the
next `enable` does not ask again. To be asked again, also delete the file
`~/.config/dreamference/web-public-accepted`.
