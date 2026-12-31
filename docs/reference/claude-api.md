# Claude API

A Ragon node can answer Claude's Messages API, so that a client written for that API can use the
node's model. This page says what works. It is made from the same case table the conformance tests
run, so it claims no more than they check.

## What compatibility means

Compatibility here is the protocol: every route, field, event, header and error that a client of Claude's API or of the node's `/v1` API sends or reads is served in the documented shape; a feature the node lacks is ignored or mapped and named in a response header (C0.7), and a whole route §12 puts out of scope is answered with the documented not-found error. It is **not** the model: the node serves its own model (Qwen3.8-27B by default), so answers, quality and speed are the node's; token counts come from the node's tokenizer and differ from Claude's; a thinking block's signature is the node's own; prompt caching has no price; and the routes §12 lists (batches, files and others) are not served. The Claude desktop, web and mobile apps talk only to the vendor's service and are outside the claim (C0.5). The docs page, the public conformance table and `ragon claude` say all of this in these words. A client that works only with Claude's own models' behaviour (a fixed context window, a specific tokenizer) is outside the claim.

The paragraph above is the design's aim, word for word; "C0.7" and "§12" point into the design
document. Where the table below says **Not yet**, this build does not do it.

## Turning it on

The API is off by default. Add this to `~/.config/dreamference/config.toml` on the node, then
restart the node's model server:

```toml
[features]
claude_api = true
```

For Claude Code, `ragon claude` starts a session against your node with the address and a key set;
see [Commands](../terminal/commands.md).

For any other client, use the address you already use for the node's `/v1` API, without `/v1` at
the end, and one of the node's `sk-ragon-` keys. The key can go in `x-api-key`, where
Claude's own SDKs put it, or in `Authorization: Bearer`. From another computer the address must
start with `https://`: the node refuses a key sent over plain HTTP.

## How to read the table

| Status | Meaning |
|---|---|
| Works | Answered in the documented way. |
| Partly | Answered; some of it is mapped, ignored or left out. |
| Not yet | Meant to work or partly work; this build does not do it. |
| Not supported | The node does not offer it. |

The statuses are checked on Linux against a stand-in engine, over plain HTTP. They are not a run
with a real model, with the official SDKs or on each node platform.

A field marked **Partly** or **Not supported** does not make a request fail by itself in most
cases: the node ignores or maps it and names it in the `ragon-compat` response header.

An image can be a JPEG, a PNG or a WebP. A GIF is refused with HTTP 400 (`invalid_request_error`),
sent as data or by URL: send the frame you mean as a PNG. A GIF, or any other picture, in a web
fetch result that the client sends back does not fail the request. The node reads only text there,
so the model does not see the picture, and `ragon-compat` names what was left out: `document`, or
`web_fetch_tool_result` when the block stands in a user turn.

Every endpoint and field, nested fields included, is in
[the full list](claude-api-fields.tsv) (tab-separated). The Proven columns here and in the full list name the node platforms
where a release run observed the listed status for every case grouped into that row. A dash means
that no such run is recorded for the row.

<!-- table: begin -->

## Endpoints

| Served route | Status | Proven |
|---|---|---|
| `POST /v1/messages` | Partly | - |
| `POST /v1/messages/count_tokens` | Partly | - |
| `GET /v1/models` | Partly | - |
| `GET /v1/models/{model_id}` | Partly | - |

??? note "The 407 other endpoints of the reference"

    | Endpoint | Status | Proven |
    |---|---|---|
    | `DELETE /anthropic/v1/memory_stores/{memory_store_id}` | Not supported | - |
    | `DELETE /anthropic/v1/memory_stores/{memory_store_id}/memories/{memory_id}` | Not supported | - |
    | `DELETE /anthropic/v1/sessions/{session_id}` | Not supported | - |
    | `DELETE /v1/compliance/apps/chats/files/{claude_file_id}` | Not supported | - |
    | `DELETE /v1/compliance/apps/chats/{claude_chat_id}` | Not supported | - |
    | `DELETE /v1/compliance/apps/code/artifacts/{artifact_id}` | Not supported | - |
    | `DELETE /v1/compliance/apps/projects/documents/{document_id}` | Not supported | - |
    | `DELETE /v1/compliance/apps/projects/{project_id}` | Not supported | - |
    | `DELETE /v1/environments/{environment_id}` | Not supported | - |
    | `DELETE /v1/files/{file_id}` | Not supported | - |
    | `DELETE /v1/memory_stores/{memory_store_id}` | Not supported | - |
    | `DELETE /v1/memory_stores/{memory_store_id}/memories/{memory_id}` | Not supported | - |
    | `DELETE /v1/messages/batches/{message_batch_id}` | Not supported | - |
    | `DELETE /v1/organizations/claude_code/managed_settings/rbac_groups/{rbac_group_id}` | Not supported | - |
    | `DELETE /v1/organizations/claude_tag/bundles/{bundle_id}/credentials/{credential_id}` | Not supported | - |
    | `DELETE /v1/organizations/claude_tag/bundles/{bundle_id}/domains/{domain_id}` | Not supported | - |
    | `DELETE /v1/organizations/claude_tag/bundles/{bundle_id}/targets/{target_id}` | Not supported | - |
    | `DELETE /v1/organizations/claude_tag/slack_channels/{id}` | Not supported | - |
    | `DELETE /v1/organizations/connector_request_blocks/{directory_connector_id}` | Not supported | - |
    | `DELETE /v1/organizations/external_keys/{external_key_id}` | Not supported | - |
    | `DELETE /v1/organizations/external_storage/{external_storage_id}` | Not supported | - |
    | `DELETE /v1/organizations/federation_rules/{federation_rule_id}/workspaces/{workspace_id}` | Not supported | - |
    | `DELETE /v1/organizations/invites/{invite_id}` | Not supported | - |
    | `DELETE /v1/organizations/plugins/{plugin_id}` | Not supported | - |
    | `DELETE /v1/organizations/plugins/{plugin_id}/installation_settings/{target}` | Not supported | - |
    | `DELETE /v1/organizations/rbac_groups/{rbac_group_id}` | Not supported | - |
    | `DELETE /v1/organizations/rbac_groups/{rbac_group_id}/members/{user_id}` | Not supported | - |
    | `DELETE /v1/organizations/service_accounts/{service_account_id}/workspaces/{workspace_id}` | Not supported | - |
    | `DELETE /v1/organizations/spend_limits/{spend_limit_id}` | Not supported | - |
    | `DELETE /v1/organizations/telemetry_destinations/{destination_id}` | Not supported | - |
    | `DELETE /v1/organizations/telemetry_destinations/{destination_id}/workspaces/{workspace_id}` | Not supported | - |
    | `DELETE /v1/organizations/users/{user_id}` | Not supported | - |
    | `DELETE /v1/organizations/webhooks/{webhook_endpoint_id}` | Not supported | - |
    | `DELETE /v1/organizations/workspaces/{workspace_id}/members/{user_id}` | Not supported | - |
    | `DELETE /v1/organizations/workspaces/{workspace_id}/service_accounts/{service_account_id}` | Not supported | - |
    | `DELETE /v1/sessions/{session_id}` | Not supported | - |
    | `DELETE /v1/sessions/{session_id}/resources/{resource_id}` | Not supported | - |
    | `DELETE /v1/skills/{skill_id}` | Not supported | - |
    | `DELETE /v1/skills/{skill_id}/versions/{version}` | Not supported | - |
    | `DELETE /v1/user_profiles/{user_profile_id}` | Not supported | - |
    | `DELETE /v1/vaults/{vault_id}` | Not supported | - |
    | `DELETE /v1/vaults/{vault_id}/credentials/{credential_id}` | Not supported | - |
    | `GET /anthropic/v1/agents` | Not supported | - |
    | `GET /anthropic/v1/agents/{agent_id}` | Not supported | - |
    | `GET /anthropic/v1/agents/{agent_id}/versions` | Not supported | - |
    | `GET /anthropic/v1/memory_stores` | Not supported | - |
    | `GET /anthropic/v1/memory_stores/{memory_store_id}` | Not supported | - |
    | `GET /anthropic/v1/memory_stores/{memory_store_id}/memories` | Not supported | - |
    | `GET /anthropic/v1/memory_stores/{memory_store_id}/memories/{memory_id}` | Not supported | - |
    | `GET /anthropic/v1/memory_stores/{memory_store_id}/memory_versions` | Not supported | - |
    | `GET /anthropic/v1/memory_stores/{memory_store_id}/memory_versions/{memory_version_id}` | Not supported | - |
    | `GET /anthropic/v1/sessions` | Not supported | - |
    | `GET /anthropic/v1/sessions/{session_id}` | Not supported | - |
    | `GET /anthropic/v1/sessions/{session_id}/events` | Not supported | - |
    | `GET /anthropic/v1/sessions/{session_id}/events/stream` | Not supported | - |
    | `GET /anthropic/v1/sessions/{session_id}/threads` | Not supported | - |
    | `GET /anthropic/v1/sessions/{session_id}/threads/{thread_id}` | Not supported | - |
    | `GET /anthropic/v1/sessions/{session_id}/threads/{thread_id}/events` | Not supported | - |
    | `GET /anthropic/v1/sessions/{session_id}/threads/{thread_id}/stream` | Not supported | - |
    | `GET /v1/agents` | Not supported | - |
    | `GET /v1/agents/{agent_id}` | Not supported | - |
    | `GET /v1/agents/{agent_id}/versions` | Not supported | - |
    | `GET /v1/compliance/activities` | Not supported | - |
    | `GET /v1/compliance/apps/artifacts/{artifact_version_id}` | Not supported | - |
    | `GET /v1/compliance/apps/artifacts/{artifact_version_id}/content` | Not supported | - |
    | `GET /v1/compliance/apps/chats` | Not supported | - |
    | `GET /v1/compliance/apps/chats/files/{claude_file_id}` | Not supported | - |
    | `GET /v1/compliance/apps/chats/files/{claude_file_id}/content` | Not supported | - |
    | `GET /v1/compliance/apps/chats/generated-files/{claude_gen_file_id}` | Not supported | - |
    | `GET /v1/compliance/apps/chats/generated-files/{claude_gen_file_id}/content` | Not supported | - |
    | `GET /v1/compliance/apps/chats/{claude_chat_id}/messages` | Not supported | - |
    | `GET /v1/compliance/apps/code/artifacts` | Not supported | - |
    | `GET /v1/compliance/apps/code/artifacts/{artifact_id}/content` | Not supported | - |
    | `GET /v1/compliance/apps/code/artifacts/{artifact_id}/versions/{version_id}` | Not supported | - |
    | `GET /v1/compliance/apps/projects` | Not supported | - |
    | `GET /v1/compliance/apps/projects/documents/{document_id}` | Not supported | - |
    | `GET /v1/compliance/apps/projects/documents/{document_id}/metadata` | Not supported | - |
    | `GET /v1/compliance/apps/projects/{project_id}` | Not supported | - |
    | `GET /v1/compliance/apps/projects/{project_id}/attachments` | Not supported | - |
    | `GET /v1/compliance/apps/projects/{project_id}/collaborators` | Not supported | - |
    | `GET /v1/compliance/apps/sessions/local` | Not supported | - |
    | `GET /v1/compliance/apps/sessions/local/{local_session_id}` | Not supported | - |
    | `GET /v1/compliance/apps/sessions/local/{local_session_id}/messages` | Not supported | - |
    | `GET /v1/compliance/apps/sessions/remote` | Not supported | - |
    | `GET /v1/compliance/apps/sessions/remote/{claude_remote_session_id}/messages` | Not supported | - |
    | `GET /v1/compliance/groups` | Not supported | - |
    | `GET /v1/compliance/groups/{group_id}` | Not supported | - |
    | `GET /v1/compliance/groups/{group_id}/members` | Not supported | - |
    | `GET /v1/compliance/organizations` | Not supported | - |
    | `GET /v1/compliance/organizations/{org_uuid}/roles` | Not supported | - |
    | `GET /v1/compliance/organizations/{org_uuid}/roles/{role_id}` | Not supported | - |
    | `GET /v1/compliance/organizations/{org_uuid}/roles/{role_id}/permissions` | Not supported | - |
    | `GET /v1/compliance/organizations/{org_uuid}/user_preferences` | Not supported | - |
    | `GET /v1/compliance/organizations/{org_uuid}/users` | Not supported | - |
    | `GET /v1/compliance/organizations/{organization_id}/security_posture` | Not supported | - |
    | `GET /v1/compliance/organizations/{organization_id}/settings` | Not supported | - |
    | `GET /v1/compliance/review/cases` | Not supported | - |
    | `GET /v1/compliance/review/cases/{case_id}` | Not supported | - |
    | `GET /v1/compliance/review/items/{item_id}` | Not supported | - |
    | `GET /v1/compliance/review/notices` | Not supported | - |
    | `GET /v1/deployment_runs` | Not supported | - |
    | `GET /v1/deployment_runs/{deployment_run_id}` | Not supported | - |
    | `GET /v1/deployments` | Not supported | - |
    | `GET /v1/deployments/{deployment_id}` | Not supported | - |
    | `GET /v1/dreams` | Not supported | - |
    | `GET /v1/dreams/{dream_id}` | Not supported | - |
    | `GET /v1/environments` | Not supported | - |
    | `GET /v1/environments/{environment_id}` | Not supported | - |
    | `GET /v1/environments/{environment_id}/work` | Not supported | - |
    | `GET /v1/environments/{environment_id}/work/poll` | Not supported | - |
    | `GET /v1/environments/{environment_id}/work/stats` | Not supported | - |
    | `GET /v1/environments/{environment_id}/work/{work_id}` | Not supported | - |
    | `GET /v1/files` | Not supported | - |
    | `GET /v1/files/{file_id}` | Not supported | - |
    | `GET /v1/files/{file_id}/content` | Not supported | - |
    | `GET /v1/memory_stores` | Not supported | - |
    | `GET /v1/memory_stores/{memory_store_id}` | Not supported | - |
    | `GET /v1/memory_stores/{memory_store_id}/memories` | Not supported | - |
    | `GET /v1/memory_stores/{memory_store_id}/memories/{memory_id}` | Not supported | - |
    | `GET /v1/memory_stores/{memory_store_id}/memory_versions` | Not supported | - |
    | `GET /v1/memory_stores/{memory_store_id}/memory_versions/{memory_version_id}` | Not supported | - |
    | `GET /v1/messages/batches` | Not supported | - |
    | `GET /v1/messages/batches/{message_batch_id}` | Not supported | - |
    | `GET /v1/messages/batches/{message_batch_id}/results` | Not supported | - |
    | `GET /v1/organizations/academy/enrollments` | Not supported | - |
    | `GET /v1/organizations/analytics/apps/chat/projects` | Not supported | - |
    | `GET /v1/organizations/analytics/artifacts` | Not supported | - |
    | `GET /v1/organizations/analytics/connectors` | Not supported | - |
    | `GET /v1/organizations/analytics/cost` | Not supported | - |
    | `GET /v1/organizations/analytics/cost_report` | Not supported | - |
    | `GET /v1/organizations/analytics/plugins` | Not supported | - |
    | `GET /v1/organizations/analytics/projects` | Not supported | - |
    | `GET /v1/organizations/analytics/skills` | Not supported | - |
    | `GET /v1/organizations/analytics/summaries` | Not supported | - |
    | `GET /v1/organizations/analytics/usage` | Not supported | - |
    | `GET /v1/organizations/analytics/usage_report` | Not supported | - |
    | `GET /v1/organizations/analytics/user_cost_report` | Not supported | - |
    | `GET /v1/organizations/analytics/user_usage_report` | Not supported | - |
    | `GET /v1/organizations/analytics/users` | Not supported | - |
    | `GET /v1/organizations/api_keys` | Not supported | - |
    | `GET /v1/organizations/api_keys/{api_key_id}` | Not supported | - |
    | `GET /v1/organizations/apps/project_tag_keys` | Not supported | - |
    | `GET /v1/organizations/apps/project_tag_keys/{project_tag_key_id}` | Not supported | - |
    | `GET /v1/organizations/apps/project_tag_keys/{project_tag_key_id}/values` | Not supported | - |
    | `GET /v1/organizations/apps/projects/{claude_project_id}/tags` | Not supported | - |
    | `GET /v1/organizations/claude_code/managed_settings/configuration` | Not supported | - |
    | `GET /v1/organizations/claude_code/managed_settings/rbac_group_default` | Not supported | - |
    | `GET /v1/organizations/claude_code/managed_settings/rbac_groups` | Not supported | - |
    | `GET /v1/organizations/claude_code/managed_settings/rbac_groups/{rbac_group_id}` | Not supported | - |
    | `GET /v1/organizations/claude_tag/bundles` | Not supported | - |
    | `GET /v1/organizations/claude_tag/bundles/{bundle_id}` | Not supported | - |
    | `GET /v1/organizations/claude_tag/bundles/{bundle_id}/credentials` | Not supported | - |
    | `GET /v1/organizations/claude_tag/bundles/{bundle_id}/credentials/{credential_id}` | Not supported | - |
    | `GET /v1/organizations/claude_tag/bundles/{bundle_id}/domains` | Not supported | - |
    | `GET /v1/organizations/claude_tag/bundles/{bundle_id}/domains/{domain_id}` | Not supported | - |
    | `GET /v1/organizations/claude_tag/bundles/{bundle_id}/plugins` | Not supported | - |
    | `GET /v1/organizations/claude_tag/bundles/{bundle_id}/repositories` | Not supported | - |
    | `GET /v1/organizations/claude_tag/bundles/{bundle_id}/targets` | Not supported | - |
    | `GET /v1/organizations/claude_tag/bundles/{bundle_id}/targets/{target_id}` | Not supported | - |
    | `GET /v1/organizations/claude_tag/slack_channels` | Not supported | - |
    | `GET /v1/organizations/claude_tag/slack_channels/{id}` | Not supported | - |
    | `GET /v1/organizations/claude_tag/slack_workspaces` | Not supported | - |
    | `GET /v1/organizations/claude_tag/slack_workspaces/{id}` | Not supported | - |
    | `GET /v1/organizations/compliance_settings` | Not supported | - |
    | `GET /v1/organizations/connector_request_blocks` | Not supported | - |
    | `GET /v1/organizations/connector_request_blocks/{directory_connector_id}` | Not supported | - |
    | `GET /v1/organizations/connector_requests` | Not supported | - |
    | `GET /v1/organizations/connector_requests/{directory_connector_id}` | Not supported | - |
    | `GET /v1/organizations/connector_requests/{directory_connector_id}/requesters` | Not supported | - |
    | `GET /v1/organizations/connectors` | Not supported | - |
    | `GET /v1/organizations/connectors/{connector_id}` | Not supported | - |
    | `GET /v1/organizations/connectors/{connector_id}/rbac_roles` | Not supported | - |
    | `GET /v1/organizations/cost_report` | Not supported | - |
    | `GET /v1/organizations/external_keys` | Not supported | - |
    | `GET /v1/organizations/external_keys/{external_key_id}` | Not supported | - |
    | `GET /v1/organizations/external_storage` | Not supported | - |
    | `GET /v1/organizations/external_storage/{external_storage_id}` | Not supported | - |
    | `GET /v1/organizations/federation_issuers` | Not supported | - |
    | `GET /v1/organizations/federation_issuers/{federation_issuer_id}` | Not supported | - |
    | `GET /v1/organizations/federation_rules` | Not supported | - |
    | `GET /v1/organizations/federation_rules/{federation_rule_id}` | Not supported | - |
    | `GET /v1/organizations/federation_rules/{federation_rule_id}/workspaces` | Not supported | - |
    | `GET /v1/organizations/invites` | Not supported | - |
    | `GET /v1/organizations/invites/{invite_id}` | Not supported | - |
    | `GET /v1/organizations/ip_allowlist` | Not supported | - |
    | `GET /v1/organizations/me` | Not supported | - |
    | `GET /v1/organizations/plugin_marketplaces` | Not supported | - |
    | `GET /v1/organizations/plugin_marketplaces/{marketplace_id}` | Not supported | - |
    | `GET /v1/organizations/plugins` | Not supported | - |
    | `GET /v1/organizations/plugins/{plugin_id}` | Not supported | - |
    | `GET /v1/organizations/plugins/{plugin_id}/installation_settings` | Not supported | - |
    | `GET /v1/organizations/plugins/{plugin_id}/shares` | Not supported | - |
    | `GET /v1/organizations/plugins/{plugin_id}/versions` | Not supported | - |
    | `GET /v1/organizations/plugins/{plugin_id}/versions/{version}` | Not supported | - |
    | `GET /v1/organizations/plugins/{plugin_id}/versions/{version}/content` | Not supported | - |
    | `GET /v1/organizations/providers/google/projects/{project_number}/data_controls` | Not supported | - |
    | `GET /v1/organizations/rate_limits` | Not supported | - |
    | `GET /v1/organizations/rbac_groups` | Not supported | - |
    | `GET /v1/organizations/rbac_groups/{rbac_group_id}` | Not supported | - |
    | `GET /v1/organizations/rbac_groups/{rbac_group_id}/members` | Not supported | - |
    | `GET /v1/organizations/rbac_roles` | Not supported | - |
    | `GET /v1/organizations/rbac_roles/{rbac_role_id}` | Not supported | - |
    | `GET /v1/organizations/rbac_roles/{rbac_role_id}/permissions` | Not supported | - |
    | `GET /v1/organizations/service_accounts` | Not supported | - |
    | `GET /v1/organizations/service_accounts/{service_account_id}` | Not supported | - |
    | `GET /v1/organizations/service_accounts/{service_account_id}/workspaces` | Not supported | - |
    | `GET /v1/organizations/spend_limit_increase_requests` | Not supported | - |
    | `GET /v1/organizations/spend_limit_increase_requests/{spend_limit_increase_request_id}` | Not supported | - |
    | `GET /v1/organizations/spend_limits` | Not supported | - |
    | `GET /v1/organizations/spend_limits/effective` | Not supported | - |
    | `GET /v1/organizations/spend_limits/{spend_limit_id}` | Not supported | - |
    | `GET /v1/organizations/telemetry_destinations` | Not supported | - |
    | `GET /v1/organizations/telemetry_destinations/{destination_id}` | Not supported | - |
    | `GET /v1/organizations/telemetry_destinations/{destination_id}/workspaces` | Not supported | - |
    | `GET /v1/organizations/tunnels` | Not supported | - |
    | `GET /v1/organizations/tunnels/{tunnel_id}` | Not supported | - |
    | `GET /v1/organizations/tunnels/{tunnel_id}/certificates` | Not supported | - |
    | `GET /v1/organizations/tunnels/{tunnel_id}/certificates/{certificate_id}` | Not supported | - |
    | `GET /v1/organizations/usage_report/claude_code` | Not supported | - |
    | `GET /v1/organizations/usage_report/messages` | Not supported | - |
    | `GET /v1/organizations/users` | Not supported | - |
    | `GET /v1/organizations/users/{user_id}` | Not supported | - |
    | `GET /v1/organizations/webhooks` | Not supported | - |
    | `GET /v1/organizations/webhooks/{webhook_endpoint_id}` | Not supported | - |
    | `GET /v1/organizations/workspaces` | Not supported | - |
    | `GET /v1/organizations/workspaces/{workspace_id}` | Not supported | - |
    | `GET /v1/organizations/workspaces/{workspace_id}/members` | Not supported | - |
    | `GET /v1/organizations/workspaces/{workspace_id}/members/{user_id}` | Not supported | - |
    | `GET /v1/organizations/workspaces/{workspace_id}/rate_limits` | Not supported | - |
    | `GET /v1/organizations/workspaces/{workspace_id}/service_accounts` | Not supported | - |
    | `GET /v1/organizations/workspaces/{workspace_id}/service_accounts/{service_account_id}` | Not supported | - |
    | `GET /v1/sessions` | Not supported | - |
    | `GET /v1/sessions/{session_id}` | Not supported | - |
    | `GET /v1/sessions/{session_id}/events` | Not supported | - |
    | `GET /v1/sessions/{session_id}/events/stream` | Not supported | - |
    | `GET /v1/sessions/{session_id}/resources` | Not supported | - |
    | `GET /v1/sessions/{session_id}/resources/{resource_id}` | Not supported | - |
    | `GET /v1/sessions/{session_id}/threads` | Not supported | - |
    | `GET /v1/sessions/{session_id}/threads/{thread_id}` | Not supported | - |
    | `GET /v1/sessions/{session_id}/threads/{thread_id}/events` | Not supported | - |
    | `GET /v1/sessions/{session_id}/threads/{thread_id}/stream` | Not supported | - |
    | `GET /v1/skills` | Not supported | - |
    | `GET /v1/skills/{skill_id}` | Not supported | - |
    | `GET /v1/skills/{skill_id}/versions` | Not supported | - |
    | `GET /v1/skills/{skill_id}/versions/{version}` | Not supported | - |
    | `GET /v1/skills/{skill_id}/versions/{version}/content` | Not supported | - |
    | `GET /v1/tunnels` | Not supported | - |
    | `GET /v1/tunnels/{tunnel_id}` | Not supported | - |
    | `GET /v1/tunnels/{tunnel_id}/certificates` | Not supported | - |
    | `GET /v1/tunnels/{tunnel_id}/certificates/{certificate_id}` | Not supported | - |
    | `GET /v1/user_profiles` | Not supported | - |
    | `GET /v1/user_profiles/eligibility_lists` | Not supported | - |
    | `GET /v1/user_profiles/eligibility_lists/{eligibility_list_id}` | Not supported | - |
    | `GET /v1/user_profiles/eligibility_lists/{eligibility_list_id}/content` | Not supported | - |
    | `GET /v1/user_profiles/{user_profile_id}` | Not supported | - |
    | `GET /v1/user_profiles/{user_profile_id}/providers/google/data_controls` | Not supported | - |
    | `GET /v1/vaults` | Not supported | - |
    | `GET /v1/vaults/{vault_id}` | Not supported | - |
    | `GET /v1/vaults/{vault_id}/credentials` | Not supported | - |
    | `GET /v1/vaults/{vault_id}/credentials/{credential_id}` | Not supported | - |
    | `POST /anthropic/v1/agents` | Not supported | - |
    | `POST /anthropic/v1/agents/{agent_id}` | Not supported | - |
    | `POST /anthropic/v1/agents/{agent_id}/archive` | Not supported | - |
    | `POST /anthropic/v1/memory_stores` | Not supported | - |
    | `POST /anthropic/v1/memory_stores/{memory_store_id}` | Not supported | - |
    | `POST /anthropic/v1/memory_stores/{memory_store_id}/archive` | Not supported | - |
    | `POST /anthropic/v1/memory_stores/{memory_store_id}/memories` | Not supported | - |
    | `POST /anthropic/v1/memory_stores/{memory_store_id}/memories/{memory_id}` | Not supported | - |
    | `POST /anthropic/v1/memory_stores/{memory_store_id}/memory_versions/{memory_version_id}/redact` | Not supported | - |
    | `POST /anthropic/v1/sessions` | Not supported | - |
    | `POST /anthropic/v1/sessions/{session_id}` | Not supported | - |
    | `POST /anthropic/v1/sessions/{session_id}/archive` | Not supported | - |
    | `POST /anthropic/v1/sessions/{session_id}/events` | Not supported | - |
    | `POST /anthropic/v1/sessions/{session_id}/threads/{thread_id}/archive` | Not supported | - |
    | `POST /v1/agents` | Not supported | - |
    | `POST /v1/agents/{agent_id}` | Not supported | - |
    | `POST /v1/agents/{agent_id}/archive` | Not supported | - |
    | `POST /v1/compliance/review/cases/{case_id}/respond` | Not supported | - |
    | `POST /v1/deployments` | Not supported | - |
    | `POST /v1/deployments/{deployment_id}` | Not supported | - |
    | `POST /v1/deployments/{deployment_id}/archive` | Not supported | - |
    | `POST /v1/deployments/{deployment_id}/pause` | Not supported | - |
    | `POST /v1/deployments/{deployment_id}/run` | Not supported | - |
    | `POST /v1/deployments/{deployment_id}/unpause` | Not supported | - |
    | `POST /v1/dreams` | Not supported | - |
    | `POST /v1/dreams/{dream_id}/archive` | Not supported | - |
    | `POST /v1/dreams/{dream_id}/cancel` | Not supported | - |
    | `POST /v1/environments` | Not supported | - |
    | `POST /v1/environments/{environment_id}` | Not supported | - |
    | `POST /v1/environments/{environment_id}/archive` | Not supported | - |
    | `POST /v1/environments/{environment_id}/work/{work_id}` | Not supported | - |
    | `POST /v1/environments/{environment_id}/work/{work_id}/ack` | Not supported | - |
    | `POST /v1/environments/{environment_id}/work/{work_id}/heartbeat` | Not supported | - |
    | `POST /v1/environments/{environment_id}/work/{work_id}/stop` | Not supported | - |
    | `POST /v1/files` | Not supported | - |
    | `POST /v1/memory_stores` | Not supported | - |
    | `POST /v1/memory_stores/{memory_store_id}` | Not supported | - |
    | `POST /v1/memory_stores/{memory_store_id}/archive` | Not supported | - |
    | `POST /v1/memory_stores/{memory_store_id}/memories` | Not supported | - |
    | `POST /v1/memory_stores/{memory_store_id}/memories/{memory_id}` | Not supported | - |
    | `POST /v1/memory_stores/{memory_store_id}/memory_versions/{memory_version_id}/redact` | Not supported | - |
    | `POST /v1/messages/batches` | Not supported | - |
    | `POST /v1/messages/batches/{message_batch_id}/cancel` | Not supported | - |
    | `POST /v1/organizations/api_keys/{api_key_id}` | Not supported | - |
    | `POST /v1/organizations/apps/project_tag_keys/{project_tag_key_id}/values` | Not supported | - |
    | `POST /v1/organizations/apps/projects/{claude_project_id}/tags` | Not supported | - |
    | `POST /v1/organizations/claude_code/managed_settings/configuration` | Not supported | - |
    | `POST /v1/organizations/claude_code/managed_settings/rbac_group_default` | Not supported | - |
    | `POST /v1/organizations/claude_code/managed_settings/rbac_groups/{rbac_group_id}` | Not supported | - |
    | `POST /v1/organizations/claude_tag/bundles` | Not supported | - |
    | `POST /v1/organizations/claude_tag/bundles/{bundle_id}` | Not supported | - |
    | `POST /v1/organizations/claude_tag/bundles/{bundle_id}/credentials` | Not supported | - |
    | `POST /v1/organizations/claude_tag/bundles/{bundle_id}/credentials/{credential_id}` | Not supported | - |
    | `POST /v1/organizations/claude_tag/bundles/{bundle_id}/domains` | Not supported | - |
    | `POST /v1/organizations/claude_tag/bundles/{bundle_id}/domains/{domain_id}` | Not supported | - |
    | `POST /v1/organizations/claude_tag/bundles/{bundle_id}/plugins` | Not supported | - |
    | `POST /v1/organizations/claude_tag/bundles/{bundle_id}/repositories` | Not supported | - |
    | `POST /v1/organizations/claude_tag/bundles/{bundle_id}/targets` | Not supported | - |
    | `POST /v1/organizations/claude_tag/slack_channels` | Not supported | - |
    | `POST /v1/organizations/claude_tag/slack_channels/{id}` | Not supported | - |
    | `POST /v1/organizations/claude_tag/slack_workspaces/{id}` | Not supported | - |
    | `POST /v1/organizations/compliance_settings` | Not supported | - |
    | `POST /v1/organizations/connector_request_blocks/{directory_connector_id}` | Not supported | - |
    | `POST /v1/organizations/connector_requests/{directory_connector_id}/approve` | Not supported | - |
    | `POST /v1/organizations/connector_requests/{directory_connector_id}/deny` | Not supported | - |
    | `POST /v1/organizations/external_keys` | Not supported | - |
    | `POST /v1/organizations/external_keys/{external_key_id}` | Not supported | - |
    | `POST /v1/organizations/external_keys/{external_key_id}/validate` | Not supported | - |
    | `POST /v1/organizations/external_storage` | Not supported | - |
    | `POST /v1/organizations/external_storage/{external_storage_id}` | Not supported | - |
    | `POST /v1/organizations/external_storage/{external_storage_id}/activate` | Not supported | - |
    | `POST /v1/organizations/federation_issuers` | Not supported | - |
    | `POST /v1/organizations/federation_issuers/{federation_issuer_id}` | Not supported | - |
    | `POST /v1/organizations/federation_issuers/{federation_issuer_id}/archive` | Not supported | - |
    | `POST /v1/organizations/federation_rules` | Not supported | - |
    | `POST /v1/organizations/federation_rules/{federation_rule_id}` | Not supported | - |
    | `POST /v1/organizations/federation_rules/{federation_rule_id}/archive` | Not supported | - |
    | `POST /v1/organizations/federation_rules/{federation_rule_id}/workspaces` | Not supported | - |
    | `POST /v1/organizations/invites` | Not supported | - |
    | `POST /v1/organizations/ip_allowlist` | Not supported | - |
    | `POST /v1/organizations/plugin_marketplaces/validate_archive` | Not supported | - |
    | `POST /v1/organizations/plugin_marketplaces/validate_repository` | Not supported | - |
    | `POST /v1/organizations/plugin_marketplaces/{marketplace_id}` | Not supported | - |
    | `POST /v1/organizations/plugins` | Not supported | - |
    | `POST /v1/organizations/plugins/{plugin_id}` | Not supported | - |
    | `POST /v1/organizations/plugins/{plugin_id}/installation_settings/{target}` | Not supported | - |
    | `POST /v1/organizations/plugins/{plugin_id}/versions` | Not supported | - |
    | `POST /v1/organizations/providers/google/projects/{project_number}/data_controls` | Not supported | - |
    | `POST /v1/organizations/rbac_groups` | Not supported | - |
    | `POST /v1/organizations/rbac_groups/{rbac_group_id}` | Not supported | - |
    | `POST /v1/organizations/rbac_groups/{rbac_group_id}/members` | Not supported | - |
    | `POST /v1/organizations/service_accounts` | Not supported | - |
    | `POST /v1/organizations/service_accounts/{service_account_id}` | Not supported | - |
    | `POST /v1/organizations/service_accounts/{service_account_id}/archive` | Not supported | - |
    | `POST /v1/organizations/service_accounts/{service_account_id}/workspaces` | Not supported | - |
    | `POST /v1/organizations/spend_limit_increase_requests/{spend_limit_increase_request_id}/approve` | Not supported | - |
    | `POST /v1/organizations/spend_limit_increase_requests/{spend_limit_increase_request_id}/deny` | Not supported | - |
    | `POST /v1/organizations/spend_limits` | Not supported | - |
    | `POST /v1/organizations/telemetry_destinations` | Not supported | - |
    | `POST /v1/organizations/telemetry_destinations/{destination_id}` | Not supported | - |
    | `POST /v1/organizations/telemetry_destinations/{destination_id}/test` | Not supported | - |
    | `POST /v1/organizations/telemetry_destinations/{destination_id}/workspaces/{workspace_id}` | Not supported | - |
    | `POST /v1/organizations/tunnels/{tunnel_id}/archive` | Not supported | - |
    | `POST /v1/organizations/tunnels/{tunnel_id}/certificates` | Not supported | - |
    | `POST /v1/organizations/tunnels/{tunnel_id}/certificates/{certificate_id}/archive` | Not supported | - |
    | `POST /v1/organizations/tunnels/{tunnel_id}/reveal_token` | Not supported | - |
    | `POST /v1/organizations/tunnels/{tunnel_id}/rotate_token` | Not supported | - |
    | `POST /v1/organizations/users/{user_id}` | Not supported | - |
    | `POST /v1/organizations/users/{user_id}/sign_out` | Not supported | - |
    | `POST /v1/organizations/webhooks` | Not supported | - |
    | `POST /v1/organizations/webhooks/{webhook_endpoint_id}` | Not supported | - |
    | `POST /v1/organizations/webhooks/{webhook_endpoint_id}/regenerate_signing_secret` | Not supported | - |
    | `POST /v1/organizations/workspaces` | Not supported | - |
    | `POST /v1/organizations/workspaces/{workspace_id}` | Not supported | - |
    | `POST /v1/organizations/workspaces/{workspace_id}/archive` | Not supported | - |
    | `POST /v1/organizations/workspaces/{workspace_id}/members` | Not supported | - |
    | `POST /v1/organizations/workspaces/{workspace_id}/members/{user_id}` | Not supported | - |
    | `POST /v1/organizations/workspaces/{workspace_id}/rate_limits/{rate_limit_id}` | Not supported | - |
    | `POST /v1/organizations/workspaces/{workspace_id}/service_accounts` | Not supported | - |
    | `POST /v1/organizations/workspaces/{workspace_id}/service_accounts/{service_account_id}` | Not supported | - |
    | `POST /v1/sessions` | Not supported | - |
    | `POST /v1/sessions/{session_id}` | Not supported | - |
    | `POST /v1/sessions/{session_id}/archive` | Not supported | - |
    | `POST /v1/sessions/{session_id}/events` | Not supported | - |
    | `POST /v1/sessions/{session_id}/resources` | Not supported | - |
    | `POST /v1/sessions/{session_id}/resources/{resource_id}` | Not supported | - |
    | `POST /v1/sessions/{session_id}/threads/{thread_id}/archive` | Not supported | - |
    | `POST /v1/skills` | Not supported | - |
    | `POST /v1/skills/{skill_id}/versions` | Not supported | - |
    | `POST /v1/tunnels` | Not supported | - |
    | `POST /v1/tunnels/{tunnel_id}/archive` | Not supported | - |
    | `POST /v1/tunnels/{tunnel_id}/certificates` | Not supported | - |
    | `POST /v1/tunnels/{tunnel_id}/certificates/{certificate_id}/archive` | Not supported | - |
    | `POST /v1/tunnels/{tunnel_id}/reveal_token` | Not supported | - |
    | `POST /v1/tunnels/{tunnel_id}/rotate_token` | Not supported | - |
    | `POST /v1/user_profiles` | Not supported | - |
    | `POST /v1/user_profiles/{user_profile_id}` | Not supported | - |
    | `POST /v1/user_profiles/{user_profile_id}/action_urls` | Not supported | - |
    | `POST /v1/user_profiles/{user_profile_id}/enrollment_url` | Not supported | - |
    | `POST /v1/user_profiles/{user_profile_id}/providers/google/data_controls` | Not supported | - |
    | `POST /v1/vaults` | Not supported | - |
    | `POST /v1/vaults/{vault_id}` | Not supported | - |
    | `POST /v1/vaults/{vault_id}/archive` | Not supported | - |
    | `POST /v1/vaults/{vault_id}/credentials` | Not supported | - |
    | `POST /v1/vaults/{vault_id}/credentials/{credential_id}` | Not supported | - |
    | `POST /v1/vaults/{vault_id}/credentials/{credential_id}/archive` | Not supported | - |
    | `POST /v1/vaults/{vault_id}/credentials/{credential_id}/mcp_oauth_validate` | Not supported | - |

## Messages: request fields

| Field | Status | Proven |
|---|---|---|
| `billing_policy` | Not supported | - |
| `cache_control` | Not supported | - |
| `compaction` | Not supported | - |
| `container` | Not supported | - |
| `context_management` | Not supported | - |
| `diagnostics` | Not supported | - |
| `fallback_credit_token` | Not supported | - |
| `fallbacks` | Not supported | - |
| `inference_geo` | Not supported | - |
| `max_tokens` | Partly | - |
| `mcp_servers` | Not supported | - |
| `messages` | Partly | - |
| `metadata` | Not yet | - |
| `model` | Partly | - |
| `output_config` | Partly | - |
| `output_format` | Not supported | - |
| `service_tier` | Partly | - |
| `speed` | Not supported | - |
| `stop_sequences` | Works | - |
| `stream` | Works | - |
| `system` | Partly | - |
| `thinking` | Partly | - |
| `thread` | Not supported | - |
| `tool_choice` | Partly | - |
| `tools` | Partly | - |

## Token counting: request fields

| Field | Status | Proven |
|---|---|---|
| `billing_policy` | Not supported | - |
| `cache_control` | Not supported | - |
| `compaction` | Not supported | - |
| `context_management` | Not supported | - |
| `mcp_servers` | Not supported | - |
| `messages` | Partly | - |
| `model` | Partly | - |
| `output_config` | Partly | - |
| `output_format` | Not supported | - |
| `speed` | Not supported | - |
| `system` | Partly | - |
| `thinking` | Partly | - |
| `tool_choice` | Partly | - |
| `tools` | Partly | - |

## Stream events

| Name | Status | Proven |
|---|---|---|
| `citations_delta` | Not supported | - |
| `content_block_delta` | Works | - |
| `content_block_start` | Works | - |
| `content_block_stop` | Works | - |
| `error` | Works | - |
| `input_json_delta` | Works | - |
| `message_delta` | Works | - |
| `message_start` | Works | - |
| `message_stop` | Works | - |
| `ping` | Works | - |
| `signature_delta` | Partly | - |
| `text_delta` | Works | - |
| `thinking_delta` | Partly | - |

## Stop reasons

| Name | Status | Proven |
|---|---|---|
| `compaction` | Not supported | - |
| `end_turn` | Works | - |
| `max_tokens` | Works | - |
| `model_context_window_exceeded` | Partly | - |
| `pause_turn` | Not yet | - |
| `refusal` | Not supported | - |
| `schema_enforcement_failed` | Not supported | - |
| `stop_sequence` | Works | - |
| `tool_use` | Works | - |

## Request headers

| Name | Status | Proven |
|---|---|---|
| `accept` | Partly | - |
| `accept-encoding` | Not supported | - |
| `accept-language` | Not supported | - |
| `anthropic-beta` | Partly | - |
| `anthropic-dangerous-direct-browser-access` | Not supported | - |
| `anthropic-user-profile-id` | Not supported | - |
| `anthropic-version` | Works | - |
| `anthropic-workspace-id` | Not supported | - |
| `authorization` | Works | - |
| `connection` | Not supported | - |
| `content-length` | Not supported | - |
| `content-type` | Partly | - |
| `host` | Not supported | - |
| `sec-fetch-mode` | Not supported | - |
| `user-agent` | Not supported | - |
| `x-api-key` | Works | - |
| `x-app` | Not supported | - |
| `x-claude-code-session-id` | Partly | - |
| `x-stainless-arch` | Not supported | - |
| `x-stainless-async` | Not supported | - |
| `x-stainless-lang` | Not supported | - |
| `x-stainless-os` | Not supported | - |
| `x-stainless-package-version` | Not supported | - |
| `x-stainless-read-timeout` | Not supported | - |
| `x-stainless-retry-count` | Not supported | - |
| `x-stainless-runtime` | Not supported | - |
| `x-stainless-runtime-version` | Not supported | - |
| `x-stainless-timeout` | Not supported | - |

## Response headers

| Name | Status | Proven |
|---|---|---|
| `anthropic-organization-id` | Not supported | - |
| `anthropic-ratelimit-input-tokens-limit` | Not supported | - |
| `anthropic-ratelimit-input-tokens-remaining` | Not supported | - |
| `anthropic-ratelimit-input-tokens-reset` | Not supported | - |
| `anthropic-ratelimit-output-tokens-limit` | Not supported | - |
| `anthropic-ratelimit-output-tokens-remaining` | Not supported | - |
| `anthropic-ratelimit-output-tokens-reset` | Not supported | - |
| `anthropic-ratelimit-requests-limit` | Not supported | - |
| `anthropic-ratelimit-requests-remaining` | Not supported | - |
| `anthropic-ratelimit-requests-reset` | Not supported | - |
| `anthropic-ratelimit-tokens` | Not supported | - |
| `anthropic-ratelimit-tokens-limit` | Not supported | - |
| `anthropic-ratelimit-tokens-remaining` | Not supported | - |
| `anthropic-ratelimit-tokens-reset` | Not supported | - |
| `anthropic-workspace-id` | Not supported | - |
| `request-id` | Works | - |
| `retry-after` | Partly | - |
| `x-should-retry` | Partly | - |

## Error types

| Name | Status | Proven |
|---|---|---|
| `api_error` | Works | - |
| `authentication_error` | Works | - |
| `billing_error` | Not supported | - |
| `conflict_error` | Not supported | - |
| `invalid_request_error` | Works | - |
| `memory_path_conflict_error` | Not supported | - |
| `memory_precondition_failed_error` | Not supported | - |
| `not_found_error` | Works | - |
| `overloaded_error` | Works | - |
| `permission_error` | Works | - |
| `rate_limit_error` | Works | - |
| `timeout_error` | Partly | - |

## API versions

| Name | Status | Proven |
|---|---|---|
| `2023-01-01` | Not supported | - |
| `2023-06-01` | Works | - |
| `2026-10-21` | Works | - |

## Beta names

| Name | Status | Proven |
|---|---|---|
| `admin-ip-allowlist-2026-10-22` | Not supported | - |
| `admin-user-sign-out-2026-10-08` | Not supported | - |
| `advanced-tool-use-2025-11-20` | Not supported | - |
| `advisor-tool-2026-03-01` | Not supported | - |
| `agent-memory-2026-07-22` | Not supported | - |
| `analytics-usage-cost-2026-08-24` | Not supported | - |
| `ce-claude-code-managed-settings-2026-10-06` | Not supported | - |
| `ce-connectors-2026-09-16` | Not supported | - |
| `ce-plugins-2026-09-01` | Not supported | - |
| `ce-project-tags-2026-10-09` | Not supported | - |
| `code-execution-2025-05-22` | Not supported | - |
| `compact-2026-01-12` | Not supported | - |
| `compact-2026-09-04` | Not supported | - |
| `computer-use-2024-10-22` | Not supported | - |
| `computer-use-2025-01-24` | Not supported | - |
| `computer-use-2025-11-24` | Not supported | - |
| `context-1m-2025-08-07` | Partly | - |
| `context-management-2025-06-27` | Not supported | - |
| `dev-full-thinking-2025-05-14` | Not supported | - |
| `dreaming-2026-04-21` | Not supported | - |
| `effort-2025-11-24` | Partly | - |
| `efs-2026-10-01` | Not supported | - |
| `experimental-cc-routine-2026-04-01` | Not supported | - |
| `experimental-claude-tag-2026-10-21` | Not supported | - |
| `fallback-credit-2026-06-01` | Not supported | - |
| `fallback-credit-2026-07-01` | Not supported | - |
| `fast-mode-2026-02-01` | Not supported | - |
| `google-managed-data-controls-2026-09-01` | Not supported | - |
| `inline-tools-2026-09-15` | Not supported | - |
| `interleaved-thinking-2025-05-14` | Partly | - |
| `managed-agents-2026-04-01` | Not supported | - |
| `mcp-client-2025-04-04` | Not supported | - |
| `mcp-client-2025-11-20` | Not supported | - |
| `mcp-client-2026-09-15` | Not supported | - |
| `mcp-client-2026-11-21` | Not supported | - |
| `mcp-tunnels-2026-05-19` | Not supported | - |
| `mcp-tunnels-2026-06-22` | Not supported | - |
| `message-threads-2026-08-12` | Not supported | - |
| `mid-conversation-output-config-2026-07-01` | Not supported | - |
| `mid-conversation-system-clear-at-2026-08-21` | Partly | - |
| `mid-conversation-tool-changes-2026-07-01` | Not supported | - |
| `model-context-window-exceeded-2025-08-26` | Not supported | - |
| `output-128k-2025-02-19` | Not supported | - |
| `output-300k-2026-03-24` | Partly | - |
| `platform-efs-attestation-2026-11-05` | Not supported | - |
| `server-side-fallback-2026-06-01` | Not supported | - |
| `server-side-fallback-2026-07-01` | Not supported | - |
| `spend-limit-reads-2026-09-26` | Not supported | - |
| `structured-outputs-2025-11-13` | Partly | - |
| `task-budgets-2026-03-13` | Not supported | - |
| `telemetry-destinations-2026-08-11` | Not supported | - |
| `thinking-binding-controls-2026-08-01` | Not supported | - |
| `thinking-display-titles-2026-12-01` | Not supported | - |
| `thinking-display-updates-2026-08-18` | Not supported | - |
| `thinking-token-count-2026-05-13` | Not supported | - |
| `user-profiles-2026-03-24` | Not supported | - |
| `user-profiles-2026-08-18` | Not supported | - |
| `user-profiles-2026-09-04` | Not supported | - |
| `user-profiles-billing-2026-10-01` | Not supported | - |
| `webhooks-2026-10-07` | Not supported | - |

<!-- table: end -->

## The node's `/v1` API

A Ragon node also answers its own `/v1` API, so that a client written for that API can use the
node's model. The table below says what works there, in the words of
[How to read the table](#how-to-read-the-table): the word in brackets after a route is its status.
A row lists only what its test or its code shows. The tests run the node's gate over a stand-in
engine that plays recorded answers. Some send their requests through the official Python and
TypeScript SDKs of that API, unmodified, where a machine has them.

`openai_api_gaps` is a second switch in the same file as `claude_api`, and it is off by default.
While it is on, the gate leaves out or maps what the node lacks on `chat/completions` and
`responses` and names it in the `ragon-compat` response header, as it does for Claude's API. While
it is off, a request goes on to the engine as the client sent it, except that the gate takes out
`store`, `metadata`, `service_tier`, `user`, `safety_identifier`, `previous_response_id`, `include`
and `reasoning.summary` on both routes, and on `completions`, and writes their names only to its own log.

| Endpoint | What works | What does not | Shown by |
|---|---|---|---|
| `POST /v1/chat/completions` (Partly) | A text answer, streamed or not, and a function tool call. An image and a JSON schema in `response_format` reach the engine. With the switch on, the older `functions` are sent as tools and the call comes back as `function_call`. | With the switch on, `user`, `audio`, `logit_bias`, `web_search_options` and the other fields the node lacks are left out and named in `ragon-compat`, and so are the message parts `input_audio` and `file`. With the switch off, only the fields listed above this table are taken out, and no header names them. | `tests/test_gate_sdk_compat.py` (`exercise`, `check_what_was_read`); `tests/test_model_gate_openai.py` (`test_with_the_switch_off_a_request_goes_on_as_before`, `test_each_ignored_field_is_left_out_and_named`, `test_message_parts_the_model_cannot_read_are_named`, `test_functions_are_sent_as_tools_and_answered_as_function_call`); `IGNORED` and `PART_TYPES` in `dreamference/vllm_server/model_gate_openai.py` |
| `POST /v1/responses` (Partly) | A function call, and a streamed answer that ends with `response.completed`. An image and a JSON schema in `text.format` reach the engine. | With the switch on, `truncation`, `previous_response_id`, `conversation` and the other fields the node lacks are left out and named in `ragon-compat`, and so are the hosted tools `web_search` and `mcp` and the input items `web_search_call` and `item_reference`. With the switch off, only the fields listed above this table are taken out, and no header names them. | `tests/test_gate_sdk_compat.py` (`check_what_was_read`); `tests/test_model_gate_openai.py` (`test_input_items_the_node_cannot_read_are_named`, `test_hosted_tools_are_left_out_and_named`); `IGNORED`, `ITEM_TYPES` and `TOOL_TYPES` in `dreamference/vllm_server/model_gate_openai.py` |
| `GET /v1/models` and `GET /v1/models/{model_id}` (Works) | The list holds the model the node serves and its aliases. One model's entry comes back by id, an alias included. | The list does not ask for a key: it is answered without one, even while the gate refuses a generation request that has none. | `tests/test_gate_vendor_sdks.py` (`test_the_openai_python_sdk`, `test_openai_models_retrieve_returns_an_advertised_alias`); `tests/test_gate_sdk_compat.py` (`test_the_sdk_with_no_key_is_refused_when_enforcing`); `respond_models` in `dreamference/vllm_server/model_gate_service.py` |
| `POST /v1/embeddings` (Partly) | While `claude_api` is on and the node has an embedding service, that service answers, and the official SDKs read the vector. Linux nodes have the service, the DGX Spark among them. | The `model` asked for is replaced by the service's own. `input` cannot hold token numbers. A node with no embedding service answers 503 `service_unavailable`; on a platform other than Linux, macOS among them, the node has none yet. With `claude_api` off, the engine answers the route itself. | `tests/test_gate_vendor_sdks.py` (`test_the_openai_python_sdk_uses_the_services`, `test_the_openai_python_sdk_names_a_missing_service_and_a_revoked_key`, `test_the_openai_typescript_sdk_uses_the_services`); `tests/test_gate_api_services.py` (`test_the_embedding_service_itself_answers_behind_the_gate`, `test_a_platform_without_the_service_is_named`, `test_with_the_switch_off_no_service_is_asked`); `SERVICES`, `staged` and `with_model` in `dreamference/vllm_server/model_gate_api_services.py` |
| `POST /v1/audio/transcriptions` and `POST /v1/audio/speech` (Partly) | While `claude_api` is on and the node has the service, speech to text answers with the text of the sound and text to speech with the sound itself, and both SDKs read them. Speech to text is the node's own; text to speech is, like embeddings, a Linux node's. | A node with no such service answers 503 `service_unavailable`; for text to speech, a macOS node has none yet. With `claude_api` off, both answer the documented 404 (`unknown_url`) and the engine is not asked. | `tests/test_gate_vendor_sdks.py` (`test_the_openai_python_sdk_uses_the_services`, `test_the_openai_python_sdk_names_a_missing_service_and_a_revoked_key`, `test_the_openai_typescript_sdk_uses_the_services`); `tests/test_gate_api_services.py` (`test_a_missing_service_is_a_typed_error`, `test_a_platform_without_the_service_is_named`, `test_with_the_switch_off_no_service_is_asked`); `SERVICES` and `staged` in `dreamference/vllm_server/model_gate_api_services.py`; `api_services` in `dreamference/node/node_settings.py` |
| Every other route of that API, but `completions` (Not supported) | Nothing. | Files, images, moderations, a stored response read or cancelled by id, and every other route of the reference but `completions` and the two audio routes answer the documented 404 (`invalid_request_error`, `unknown_url`) and never reach the engine, with `openai_api_gaps` off or on. `completions` goes on to the engine, and the gate takes out only the fields listed above this table there and names nothing in a header, with the switch on or off. | `tests/test_model_gate_openai.py` (`test_a_route_the_node_lacks_answers_the_vendors_404`, `test_with_the_switch_off_a_request_goes_on_as_before`, `test_the_routes_a_node_has_are_not_taken`); `tests/test_gate_sdk_compat.py` (`test_the_python_sdk_names_what_the_node_lacks`); `UNSERVED`, `unserved` and `plan` in `dreamference/vllm_server/model_gate_openai.py`; `ENGINE_PATHS` and `refuse_route` in `dreamference/vllm_server/model_gate_service.py` |
