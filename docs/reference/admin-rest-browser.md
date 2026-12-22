# Calling the Admin REST API as a signed-in person

Use the Admin REST API to build a browser interface that acts for a signed-in node administrator.

Serve the page from your node's Admin HTTPS origin. Once you have a signed-in administrator's accounts session token, make a read-only request using the node ID from Admin inventory:

```javascript
async function readNodeHealth(nodeId, sessionToken) {
  const response = await fetch(
    `/api/admin/v1/nodes/${encodeURIComponent(nodeId)}/server`,
    { headers: { Authorization: `Bearer ${sessionToken}` } }
  );
  if (!response.ok) throw new Error(`Admin returned HTTP ${response.status}`);
  return response.json();
}
```

All paths below are relative to `/api/admin/v1`. Read the node's `/api/admin/v1/openapi.json` for current inputs and responses. For scripts with scoped Admin keys, see [Admin REST API](admin-rest.md).

## Session

Send the accounts session token as `Authorization: Bearer <token>`. A browser page is served by the node and calls its own origin. A request from another origin is refused.

After 30 minutes without admin activity the node answers 423. Unlock by sending `{"password": "..."}` to `POST /session:unlock`.

A caller the node does not admit gets a 404, the same as for a path that does not exist.

## Lists for a form

`GET /nodes/{nodeId}/choices/{list}` returns `{"items": [{"id": "...", "label": "..."}], "nextPageToken": ...}`, sorted by `id`. `pageSize` is 1 to 200 (default 50). Pass `nextPageToken` back as `pageToken` until it is null.

## Sending a command

- Use the method in the OpenAPI description. Some reads are `POST`, such as `main-model:inspect`, `mail:search` and `updates:check`.
- A `GET` takes its inputs in the query. A list input repeats its name.
- A `POST` command carries a JSON object of inputs with `Content-Type: application/json` (`fetch` sends `text/plain` unless you set it; the node answers 415) and an `Idempotency-Key` header with a new UUID. Send the same key again only to repeat the same request.
- Account and group operations are accepted only with the primary's id as `{nodeId}`.
- `diag.bundle`, `energy.show`, `backup.destinations`, `services.restart`, `storage.clean`, `storage.usage` and `quiet-hours.set` take a `node` input that must equal `{nodeId}`.

## Confirming a destructive command

A destructive command without confirmation can return 428 `confirmation_required`. Include a `confirm` field in the JSON body. For example, the confirmation for removing a node named `example-member` through a primary with ID `example-primary` would look like this:

```json
{
  "name": "example-member",
  "confirm": {
    "action": "node.remove",
    "nodeId": "example-primary",
    "target": "example-member"
  }
}
```

`target` depends on the operation. For the operations below, use the value of the named input, or the node ID when that input is absent. For every other operation it is the node id, whatever inputs it takes. A wrong value answers 400 `invalid_confirmation`.

| Operation | `target` is the input |
| --- | --- |
| `node.remove` | `name` |
| `node.reboot` | `name` |
| `node.shutdown` | `name` |
| `node.power-cycle` | `name` |
| `node.primary` | `primaryId` |
| `node.balancer.remove` | `name` |
| `node.promote` | `name` |
| `node.user.invite-revoke` | `invite` |
| `node.user.reset` | `name` |
| `node.user.remove` | `name` |
| `node.user.purge` | `name` |
| `node.group.remove` | `group` |
| `node.user.promote` | `name` |
| `node.user.demote` | `name` |
| `node.user.second-step.reset` | `name` |
| `node.user.key` | `name` |
| `remote.revoke` | `peer` |
| `signal.remove` | `name` |
| `chat.group.member-remove` | `group` |
| `chat.telegram.remove` | `id` |
| `forge.move` | `node` |
| `forge.promote` | `node` |
| `swe-bench.clean` | `run` |
| `adapter.remove` | `name` |
| `admin.key.mint` | `name` |
| `admin.key.revoke` | `key` |
| `backup.destination` | `destination` |
| `backup.restore` | `backup` |
| `storage.clean` | `node` |
| `cert.revoke` | `cert` |

Use the shipped Admin UI for confirming a migration with multiple nodes or a fleet action that needs a saved selection.

`DELETE` operations carry no body:

| Operation | `Admin-Confirm-Target` header |
| --- | --- |
| `DELETE /access/devices/{id}`, `/account/sessions/{id}`, `/account/keys/{id}`, `/account/bindings/{id}` | the `{id}` in the path |
| `DELETE /account` | your username |
| `DELETE /account/sessions` | `sessions` or your username |
| `DELETE /access/session` (sign out) | none |

Show the person what will be destroyed before you send it.

## Typing the password again

A destructive command from a signed-in session needs both the confirmation and the password. A command that needs the password answers 428 `step_up_required`. Then:

1. Build the inputs as one JSON object: keys sorted, no spaces, non-ASCII characters not escaped. Send every boolean input the operation's schema lists, `true` or `false`, and hash exactly what you send: the description does not say which omitted booleans the node fills in with `false`. `confirm` and `confirmPhrase` are not inputs and stay out of the hash.
2. `POST /session/step-ups` with `{"node": "...", "action": "<operation id>", "inputsHash": "<SHA-256 of that JSON, hex>", "password": "..."}`. The answer is `{"token": "...", "expiresIn": 120}`.
3. Send the command again with the header `Admin-Step-Up: <token>`. The token is good for that node, operation and inputs only.

## Reading the answer

- **202**: a job started. The body holds its `id` and `state`.
- **200**: the body has the operation's success schema. `Outcome` holds `summary`, `changed`, sometimes `restartRequired`, and `once` for a secret shown a single time. Other schemas hold their own typed fields. Read only what the schema declares.
- **4xx and 5xx** errors from admitted callers usually include an `error` object with a `code`, `message` and `requestId`. Use the HTTP status and code to decide how to respond.

Include the `requestId` when you report an error that provides one. The node records it in the audit log.
