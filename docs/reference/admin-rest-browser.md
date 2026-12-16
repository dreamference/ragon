# Calling the Admin REST API as a signed-in person

This page is for an Admin interface of your own that acts for a signed-in administrator, the way the shipped web page does. For scoped Admin keys and scripts, see [admin-rest.md](admin-rest.md) and its example client, [admin-client.py](admin-client.py). The API is unstable until after 1.0.

Every path below starts with `/api/admin/v1`. The exact method, path, inputs and success schema of each operation are in [admin-rest-v1.openapi.json](admin-rest-v1.openapi.json).

## Session

Send the accounts session token as `Authorization: Bearer <token>`. A browser page is served by the node and calls its own origin. A request from another origin is refused.

After 30 minutes without admin activity the node answers 423. Unlock by sending `{"password": "..."}` to `POST /session:unlock`.

A caller the node does not admit gets a 404, the same as for a path that does not exist.

## Lists for a form

`GET /nodes/{nodeId}/choices/{list}` returns `{"items": [{"id": "...", "label": "..."}], "nextPageToken": ...}`, sorted by `id`. `pageSize` is 1 to 200 (default 50). Pass `nextPageToken` back as `pageToken` until it is null.

## Sending a command

- A read is a `GET` with its inputs in the query. A list input repeats its name.
- A change carries a JSON object of inputs and an `Idempotency-Key` header holding a new UUID. Send the same key again only to repeat the same request.
- Account and group operations are accepted only with the primary's id as `{nodeId}`.
- `diag.bundle`, `energy.show`, `backup.destinations`, `services.restart`, `storage.clean`, `storage.usage` and `quiet-hours.set` take a `node` input that must equal `{nodeId}`.

## Confirming a destructive command

Without a confirmation the node answers 428 `confirmation_required`. Add to the body:

```json
"confirm": {"action": "node.remove", "nodeId": "<nodeId>", "target": "<name of what is destroyed>"}
```

`target` is the value of the operation's target input, or the node id when it has none. A wrong value answers 400 `invalid_confirmation`. `DELETE` operations take the target in the `Admin-Confirm-Target` header. Show the person what will be destroyed before you send it.

## Typing the password again

A destructive command from a signed-in session needs both the confirmation and the password. A command that needs the password answers 428 `step_up_required`. Then:

1. Build the inputs as one JSON object: keys sorted, no spaces, non-ASCII characters not escaped, holding the inputs you send, plus `false` for every required boolean input you left out (an optional one stays out).
2. `POST /session/step-ups` with `{"node": "...", "action": "<operation id>", "inputsHash": "<SHA-256 of that JSON, hex>", "password": "..."}`. The answer is `{"token": "...", "expiresIn": 120}`.
3. Send the command again with the header `Admin-Step-Up: <token>`. The token is good for that node, operation and inputs only.

## Reading the answer

- **202**: a job started. The body holds its `id` and `state`.
- **200**: the body has the operation's success schema. `Outcome` holds `summary`, `changed`, sometimes `restartRequired`, and `once` for a secret shown a single time. Other schemas hold their own typed fields. Read only what the schema declares.
- **4xx and 5xx**: `{"error": {"code": "...", "message": "...", "requestId": "..."}}`. Show `message`; decide by status and `code`. A command this platform cannot carry out answers 503 and `message` says why.

Quote `requestId` when you report a problem: the node's audit log records it.
