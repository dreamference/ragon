# Admin REST API

Use the Admin REST API to read node status or run an authorized administrative action from a script.

Use your node's Admin HTTPS origin and trust its certificate. Set `RAGON_ADMIN_URL` to that origin, without a trailing slash. Check which API your node serves:

```sh
curl --fail --silent --show-error "$RAGON_ADMIN_URL/api/admin/v1/openapi.json"
```

The description served by the node is authoritative for that installation. The v1 interface is still a preview. [Download the bundled OpenAPI description](admin-rest-v1.openapi.json).

## Read node health

Load an accounts-issued scoped Admin key into `RAGON_ADMIN_KEY` from your credential store. Use a key that grants `status` with at least the `read` scope. Set `NODE_ID` to the node ID from Admin inventory, URL-encoded if needed.

```sh
curl --fail --silent --show-error \
  -H "Authorization: Bearer $RAGON_ADMIN_KEY" \
  "$RAGON_ADMIN_URL/api/admin/v1/nodes/$NODE_ID/server"
```

The response describes server health. Unavailable counters can be null. An unauthorized caller can receive the same 404 as an unknown route.

## Choose a credential

Admin keys can have `read`, `operate` or `admin` scope. The key must also allow the action and the target. Find the required scope and inputs by operation ID in your node's OpenAPI description. For an interface that acts on a person's behalf, see [Calling the API as a signed-in person](admin-rest-browser.md).

## Run and follow a backup

Backups require a Linux node in this version. Use a scoped key that permits `backup.now` and a node with a backup destination set up. Download the [Python client](admin-client.py) to your working folder. Set `NODE_ID` to the literal node ID for the Python example. Save the request ID before sending the backup request.

```sh
REQUEST_ID=$(python3 -c 'import uuid; print(uuid.uuid4())')
python3 admin-client.py start-backup --node "$NODE_ID" --request-id "$REQUEST_ID"
```

Set `OPERATION_ID` to the operation ID from the response, then check its state:

```sh
python3 admin-client.py operation --node "$NODE_ID" --operation "$OPERATION_ID"
```

If the first request times out, repeat it with the same request ID and inputs to recover its receipt. A different input with the same ID returns 409. A cancellable operation can be cancelled by appending `:cancel` to its operation URL and sending a POST with an empty JSON object and a fresh idempotency key. A 202 acknowledges the request. Read the operation again to find its final state.

The [browser example](admin-client.html) works from your node's own approved HTTPS origin. Both clients also support a server health check, experiment listing and backup status.
