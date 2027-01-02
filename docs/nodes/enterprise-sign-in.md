# Enterprise sign-in

Your people sign in to Ragon with the company account they already have (any OpenID Connect provider, such as Keycloak, Entra ID or Okta), and leaving the company ends their access.

It takes five steps in **Admin → Accounts → Enterprise sign-in**, below. The primary node keeps the accounts, the provider settings and the links between a Ragon account and a provider identity. This page is for the administrator who sets it up and for the security team that reviews it.

Companies that want help with roll-out and company sign-in can ask for it: see [Ragon for companies](https://ragon.dreamference.ai/#companies).

There is one provider per primary. It is off after an install or an upgrade, and every account, key, pairing and session keeps working on its original path until you change the mode.

## Set up one provider (Keycloak as the worked example)

You need a live Admin web session, the primary's HTTPS web address and a provider you administer. The examples use `https://ragon.example.com` for the primary and `https://sso.example.com/realms/company` for the provider.

1. **Register Ragon at the provider.** In Keycloak create an OpenID Connect client for a confidential web application: client authentication on, standard flow on, client secret as the credential. Set the valid redirect URI to the exact callback path `https://ragon.example.com/auth/enterprise/callback`. Assign the client only to the people who should sign in. Make sure the client may request `openid` and `offline_access`; the re-check below needs the offline token.
2. **Stage the settings.** Open **Admin → Accounts → Enterprise sign-in → Provider settings**. Enter a label, the exact issuer (`https://sso.example.com/realms/company`, with its path), the client ID and the primary's web origin, then choose **Stage settings**. Every change asks for your password again (the Admin second step).
3. **Enter the secret.** Type the client secret into the write-only field and choose **Replace secret**. The secret is never shown back; to change it, enter a new one.
4. **Review the endpoints.** Choose **Read endpoints from the issuer**. Ragon reads the discovery document and lists the authorization, token, userinfo and key endpoints it found. Check the origins and paths, then choose **Approve endpoints**. Nothing is contacted before you approve.
5. **Test.** Choose **Test sign-in** and open the one-time link in a browser as an assigned test person. A passing test saves the staged settings as the active revision and also checks one refresh for that person. A test cannot create an account, change a role or open a session. If a test fails, the active revision stays as it was.

A disconnected site uses the same steps with an internal provider and an imported provider CA. Only the approved endpoints are contacted.

### Entra ID and Okta

* **Entra ID.** Register a web application, add the redirect URI above, create a client secret, and use the tenant-specific issuer (`https://login.microsoftonline.com/<tenant id>/v2.0`). Under enterprise application properties require assignment, so only assigned people can sign in. Grant `openid`, `profile` and `offline_access`; no directory read permission is needed.
* **Okta.** Create an OIDC web application with the redirect URI above, assign it to the people or groups that should sign in, and use the authorization server's issuer (for example `https://company.example.com/oauth2/default`). Allow the refresh token grant and `offline_access`. The refresh-token lifetime and idle timeout must be longer than twice the re-check interval.

In both, the test sign-in and the first re-check show whether the provider issued a refresh token. If it did not, the person appears under **Unchecked links** until their next company sign-in.

## The modes

| Mode | What it does |
|---|---|
| **Off** | The default. Company sign-in is unavailable; local sign-in works as before. |
| **Optional** | Company sign-in is offered beside local sign-in. People assigned to the application become regular users at their first company sign-in; the admin role stays a local decision. |
| **Required** | New sign-ins by non-administrators must use the provider. The password grant, new password accounts, invite redemption into a password account, password-reset completion and device approval from a password session are refused for them. |

Before you can choose Required, the page shows the **activation preview**: local-only people with live sessions or keys, accounts with an empty or below-policy password, unchecked links, local administrators, and the fleet members that cannot enforce Required. Required is offered only when a tested provider revision exists, at least one person has signed in through the provider, one local administrator's password meets the password policy, and every member can enforce the policy.

**The web page.** When company sign-in is Optional or Required, Ragon's front page in the browser offers **Sign in with company account** beside the name and password. It opens only for the person whose web page the node serves. Anyone else is told so, and a new company identity gets an account but no web page. An administrator can open Admin this way; changes there still ask for the local password.

**The terminal.** From the username and password form, press Esc at **Esc: other ways to sign in**.
When the primary offers company sign-in, choose **Sign in with company account** and approve
the one-time code on the primary’s verification page using your company account.

**Switching to Required keeps everything.** No session, refresh token, key, pairing or pending approval is ended. Local administrators keep signing in with their password in every mode.

**Going back** to Optional or Off needs the second step and an acknowledgement that local sign-in becomes available again. Open company sign-ins are cancelled and the change is audited. A company-only person has no password fallback while the provider is down.

## Offboarding by the re-check

Ragon asks the provider about every linked person once per interval (4 hours by default; 1 to 24 hours). The question is a refresh with the person's stored provider token. There are three answers.

* **Yes.** The refresh works and names the same person. The time is recorded.
* **No.** The provider says the token is no longer valid (`invalid_grant`), or names another person. Ragon ends the person's sessions and refresh tokens, cancels pending device and pairing approvals, and suspends their keys and chat bindings. The account is marked as suspended by the provider and its data are kept. Until the suspension is lifted the person cannot sign in with a local password either, in any mode; only a local administrator can. A successful company sign-in within 30 days lifts the suspension, which is why a password reset at the provider does not destroy anyone's keys.
* **Unknown.** A network error, a timeout, a server error, a malformed answer, or an error that points at Ragon's own settings (a rotated client secret, a changed endpoint). Nothing is ended. A red line names the failing step and the round is tried again at the next interval.

**What counts as a "no" differs by provider, so always offboard by disabling the person in the directory.** With Keycloak, disabling the person, revoking their consent for the application or a realm-wide logout makes the refresh fail; removing an application role, resetting the password or logging out one person does not, because the offline token survives them. Other providers refuse the refresh after an unassignment or a password reset. Test one disabled test person at your provider before you rely on it; the test sign-in report tells you which action ended access.

A person the provider refuses loses access within one interval plus 60 seconds after the provider starts refusing, plus the provider's own propagation time.

On the page, **Re-check with the provider** shows the state, the last round and the people whose link is unchecked. There you set the interval (1 to 24 hours), run a check now, confirm or release a held round, and switch the re-check on or off (off needs a reason). **Signing key** shows the current, next and retiring keys and lets you rotate, rotate and retire, or set automatic rotation. **Password policy** shows the report of passwords below the policy. Each change asks for the second step. The same actions run from the command line (`ragon-admin node sso recheck`, `ragon-admin node signing-key`, `ragon-admin node sso password-policy`).

**Mass-refusal hold.** When one round says no for more than 20 % of the links and at least three people, the endings of that round are held and a red line asks an administrator to confirm them (second step) or to fix the provider application. A removed application assignment cannot then end everyone at once.

A linked administrator who is refused loses sessions, keys and bindings, but password sign-in stays; a red line stays until the person is demoted or removed locally.

## Links and accounts

Under **Links** the page lists each company link with a masked provider subject, its last re-check and its result. For one person you can set a one-time temporary password (shown once; their sessions end and they must choose a new password) or approve a link that waits for review. **Deny records** list removed people whose company sign-in is refused; clear one to allow them again. Each account's **Details** show the local ID, sign-in methods, masked external identity, last re-check, role and group, last sign-in, and the keys and bindings, with **Unlock account** for a locked account.

## What a security team should know

* Only the primary holds the links, the provider settings, the client secret and the stored provider tokens. The secret and the tokens are encrypted at rest and never appear in exports, diagnostics, logs or URLs.
* A leaver keeps access for up to one re-check interval (4 hours by default) after the provider stops them, and longer while the provider cannot be reached.
* Sessions and keys obtained with a local password before Required stay valid until they are revoked, the person is removed locally or, for linked people, the re-check refuses them.
* A local administrator's password works from any network location in every mode. It is protected by the lockout, the rate limits and the password policy, not by the provider's multifactor rules.
* Sensitive actions ask for the administrator's password again; they do not ask for a fresh provider sign-in. A stolen live session of a company-only person can pair a phone.
* With enterprise sign-in off, local passwords may still be empty. With it on, the password policy applies.
* There is no separate emergency console account. Last-administrator protections still apply.
* No SAML, LDAP or SCIM; one OpenID Connect provider per primary.
