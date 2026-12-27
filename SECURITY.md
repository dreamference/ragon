# Security

Ragon runs an agent with a shell on your machine, close to your code and, if you connect them,
your mail, files and calendar. Reports about anything that weakens that are welcome.

## Reporting a vulnerability

Please report privately, through GitHub: the repository's **Security** tab → **Report a
vulnerability**. If you cannot use GitHub, email **security@dreamference.ai** instead. Do not open a
public issue for a vulnerability.

Include what you ran, what you expected and what happened, and the output of `ragon --version`
and `ragon-admin status`. You will get an answer within a week.

## Disclosure

Disclosure is coordinated, with a window of **90 days** from your report. Please keep the details
private until a fixed release is out or the 90 days have passed, whichever comes first; if a fix
needs longer, we will say why and agree a later date with you.

## What is in scope

- **The air gap.** Any way for a command in a session at `/airgapped on` to reach a network other
  than the model server, or to lower the level without you typing `/airgapped off`.
- **Phone-home channels.** Any network connection `ragon` makes that the
  [privacy page](docs/reference/privacy.md) does not list. `ragon-admin audit egress` traces one session and
  is a good way to show one.
- **The sandbox.** A sandboxed command writing outside the folders it was given, or starting
  outside the sandbox without an approval.
- **Untrusted input.** Email, Drive or Calendar content, a web page, a skill or a repository that
  gets the agent to act without your approval in a way the sandbox should have stopped.
- **Node pairing and jobs.** Anything a paired node can make another node do beyond the operations
  `ragon-admin node serve-job` lists.
- **Host safety.** A model load that freezes the host despite `ragon-admin server start`'s checks.

## Known and accepted

- **The model server listens on every interface, without a key** (port 8000), because image search
  and OpenHands run in Docker containers and reach it through the Docker bridge. Ragon assumes a
  trusted local network; see [Privacy & security](docs/reference/privacy.md) for how to restrict it.
- **Full Access has no sandbox.** That is what it means, and why it cannot be combined with
  `/airgapped on`.
