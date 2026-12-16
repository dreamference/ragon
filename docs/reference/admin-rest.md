# Admin REST API

**0.9.11 design preview.** These examples describe the proposed v1 interface. The released node will serve its exact OpenAPI description at `GET /api/admin/v1/openapi.json`. The API is explicitly unstable until after 1.0. Use the description installed on the node you operate. The definition, reference and both examples ship in English and work offline. [Download the draft OpenAPI file](admin-rest-v1.openapi.json).

Use the HTTPS origin you already use for Admin. Trust the node certificate through your normal trust store. The primary supplies the fleet inventory. Choose a stable node ID, which can differ from its display name. Node resources live under `/api/admin/v1/nodes/{nodeId}/`. A capability response describes which operations this installation and credential can use.

Use an existing accounts-issued **scoped Admin key** in the `Authorization: Bearer` header. The three scopes are `read`, `operate` and `admin`. The scope, key’s allowed actions and permissions on its target must all admit a call. A personal model key, a device pairing cookie or a service credential does not grant administrator access. Destructive operations require the admin scope and a JSON `confirm` object naming the exact action, node and target. The node records the key name in its audit log. Human sessions use their usual confirmation and step-up.

### Resources and named actions

Read inventories with GET. The fleet inventory is `GET /api/admin/v1/nodes`. Under `/api/admin/v1/nodes/{nodeId}/`, the collections include `accounts`, `jobs`, `regular-keys`, `admin-keys`, `backups` and `models`. Use the separate `operations/{id}` resource to follow an Admin action’s receipt. Commands use catalogue-generated named actions. For example, `POST backups:now` starts a backup and `POST models:sync` requests a model sync. Look up the method, path and inputs by operation ID in the installed OpenAPI description.

### How a node executes a call

Each target uses one warm, read-only `ragon-admin` worker for eligible reads. Each change runs in a fresh local `ragon-admin` process. Both use the same command implementation. Windows and macOS nodes must pass the same Admin runner checks as Linux before 0.9.11 ships.

Every node-to-node command goes first to the target node’s Admin API using a node-to-node Admin key. An alternative UI continues to use its own scoped key or interactive session. Nodes retain SSH as a fallback when the API transport is unavailable before dispatch and the target can enforce the same authorization. An API refusal is final. If a connection drops after a write may have started, recover its receipt with the same request ID before considering another dispatch. The node records any use of SSH in the audit.

### 1. Read server health

Set `RAGON_ADMIN_URL` to the node origin, load `RAGON_ADMIN_KEY` from your credential store and set `NODE_ID` to the URL-encoded node ID. A read-scoped key with the `status` action can make this call.

```sh
curl --silent --show-error --fail-with-body \
  -H "Authorization: Bearer $RAGON_ADMIN_KEY" \
  "$RAGON_ADMIN_URL/api/admin/v1/nodes/$NODE_ID/server"
```

A successful response has HTTP status 200. For example, `health: "ok"`, `sessions: 2` and `queueDepth: 0` mean the server is healthy, two sessions are active and none are queued. Counters unavailable on a node are JSON null. A refused credential receives the same 404 as an unknown Admin route.

### 2. Start a backup and recover its receipt after a timeout

Use an operate-scoped key granted `backup.now`. Set `NODE_ID` to a simple fixture ID such as `node-a` for this example. Generate `REQUEST_ID` **once per intended backup** and keep it across retries. The one-element list limits the backup to the selected node.

```sh
REQUEST_ID=$(python3 -c 'import uuid; print(uuid.uuid4())')
curl --silent --show-error --fail-with-body \
  -H "Authorization: Bearer $RAGON_ADMIN_KEY" -H 'Content-Type: application/json' \
  -H "Idempotency-Key: $REQUEST_ID" --data "{\"nodes\":[\"$NODE_ID\"]}" \
  "$RAGON_ADMIN_URL/api/admin/v1/nodes/$NODE_ID/backups:now"
```

HTTP 202 returns an operation with `id`, `state` and `cancellable`. The `Location` header identifies its resource. If the connection drops, repeat the curl command with the saved request ID and identical input. The node returns the original receipt. Changing the input under the same ID returns 409. A missing destination or a policy refusal supplies an error code and a request ID.

### 3. Follow or cancel that backup

Read the operation using its returned ID. The key must still be valid for the originating action, node and receipt.

```sh
OP="$RAGON_ADMIN_URL/api/admin/v1/nodes/$NODE_ID/operations/$OPERATION_ID"
curl --silent --show-error --fail-with-body -H "Authorization: Bearer $RAGON_ADMIN_KEY" "$OP"
```

When `state` is `succeeded`, read `result`. On `failed`, inspect `error.code`. To stop a cancellable operation, POST `{}` to the same URL with `:cancel` appended, an authorization header, JSON content type and a **new** idempotency key. A 202 acknowledges the request. Poll until the operation reaches a terminal state. A completed or irreversible operation reports its current state. On 429, wait for the interval in `Retry-After`.

### Five calls without the shipped Admin UI

The one-file Python client and one-page browser client each read server health, list experiments, read backup status, start a backup on one selected node and read its operation. Run writes against a disposable configured backup destination. Both clients use only the public HTTP contract. The browser checks the description on its own HTTPS origin before it enables credential entry. It keeps the key in memory. Download the example page to serve on the node’s approved origin. [Python client](admin-client.py) · [One-page client](admin-client.html).

```sh
python3 admin-client.py server --node "$NODE_ID"
python3 admin-client.py experiments --node "$NODE_ID"
python3 admin-client.py backups --node "$NODE_ID"
python3 admin-client.py start-backup --node "$NODE_ID" --request-id "$REQUEST_ID"
python3 admin-client.py operation --node "$NODE_ID" --operation "$OPERATION_ID"
```

Grant `status`, `labs.list`, `backup.status` and `backup.now` to run the five examples. Collection reads accept `pageSize` (1–200, default 50) and `pageToken`. Pass the returned `nextPageToken` with the original filters until it is null. The operation log uses the same paging contract. No sign-in to an external service is required.
