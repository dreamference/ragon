# The Admin API

Every Admin page action is a typed call to one endpoint. The reference below is generated from
the catalogue (`ragon-rs/web/policy.json`, `adminActions`); a test (`every_catalogue_action_is_in_the_reference`
in `ragon-rs/web/src/admin/keys.rs`) fails when an action is missing from it.

## Calls

All paths are under `/api/admin/` on the primary, HTTPS, JSON, with the page's own `Origin`.

| Call | Meaning |
|---|---|
| `GET catalogue` | the actions and messages (a signed-in admin only) |
| `GET nodes` | the nodes of the group and who is here |
| `POST run` | `{ "node": id, "action": name, "inputs": {...}, "nonce": uuid, "stepUp": token? }` |

A request that fails the credential check returns HTTP status 404 Not Found.
A repeated `nonce` returns the first answer instead of running the action again.

## Admin API keys

An Admin API key is a scoped accounts credential that authenticates only for Admin.
The accounts service enforces its expiry, and `ragon web` (`admin/keys.rs`) enforces its action set.

- It reaches `POST run` and nothing else.
- Minting (`admin.key.mint`) is a `danger` action: it needs step-up and, over the overlay, the second step.
- The set holds only actions marked key-eligible below: never a `noKey` action, never one that can
  resolve to danger (a `danger` class, a `when` rule or an `inherit`), so never the pair codes,
  `node.user.invite`, `node.user.key`, `node.join-code`, `remote.code`, `backup.destination` or `fleet.run`.
- A key lives at most 90 days (`expires`, a duration up to `90d`).
- A call whose resolved risk is danger is refused for a key even for an action in its set; a `risky`
  call is refused over the overlay (a key has no password for step-up); on the LAN and at the node it runs.
- The accounts service revokes scoped keys when their minting admin is demoted or disabled, including
  changes through the CLI. Promoting or restoring that account cannot reactivate those keys.
- Rules bind to the SHA-256 hash of the key and its minting account. A replacement with the same
  name gets only its own rules. A refused Admin request leaves ordinary and service keys alone.
- `admin.key.mint` returns the secret in `result.once.key` on the first successful response.
  A nonce replay returns the prior result without `once`. `admin.key.list` returns names, sets,
  expiry and last use. `admin.key.revoke` revokes the exact scoped credential and removes its
  rules. An expired or revoked name is available for reuse.
- The same checks, locks, nonces and audit lines as the page; the audit line says `via: apiKey` and names the key.

## Actions

Risk is the class before any `when` rule raises it. Inputs show the field kinds of section 4.2 of the spec.

| Action | Risk | Key | Inputs |
|---|---|---|---|
| `status` | read | yes | none |
| `endpoints` | read | yes | none |
| `server.options` | read | yes | none |
| `server.start` | risky | yes | `model`: `model?`; `port`: `port?`; `engine`: `pick:server.engines?`; `noGate`: `bool`; `draftModel`: `model?`; `numSpeculativeTokens`: `int:1..16?`; `hfToken`: `secret?`; `apiKey`: `secret?`; `tensorize`: `bool`; `dockerImage`: `pick:server.images?`; `diffusionModel`: `model?`; `diffusionPort`: `port?`; `noDiffusion`: `bool`; `quantization`: `pick:server.quantization?`; `attentionBackend`: `pick:server.attention-backend?`; `kvCacheDtype`: `pick:server.kv-cache-dtype?`; `moeBackend`: `pick:server.moe-backend?`; `toolCallParser`: `pick:server.tool-call-parser?`; `reasoningParser`: `pick:server.reasoning-parser?`; `guidedDecodingBackend`: `pick:server.guided-decoding-backend?`; `numSchedulerSteps`: `int:1..64?`; `maxNumBatchedTokens`: `int:256..1048576?`; `enableAutoToolChoice`: `bool` |
| `server.stop` | risky | yes | `port`: `port?`; `diffusionPort`: `port?` |
| `server.remove` | risky | yes | `port`: `port?`; `diffusionPort`: `port?` |
| `server.logs` | read | yes | `port`: `port?`; `lines`: `int:10..5000` |
| `logs` | read | yes | `which`: `server|mcp`; `port`: `port?`; `lines`: `int:10..5000` |
| `model.list` | read | yes | none |
| `model.download` | change | yes | `model`: `model?`; `all`: `bool`; `tensorize`: `bool` |
| `main-model.set` | change | yes | `modelName`: `pick:model.list` |
| `main-model.inspect` | read | no (can resolve to danger) | `deep`: `bool` |
| `diffusion-model.set` | change | yes | `name`: `pick:model.list` |
| `clear.model-cache` | danger | no (danger) | none |
| `clear.tensorize-cache` | risky | yes | none |
| `node.list` | read | yes | none |
| `node.status` | read | yes | `name`: `pick:node.list?` |
| `node.id` | read | yes | none |
| `node.enable` | risky | yes | `noWeb`: `bool`; `noForge`: `bool` |
| `node.disable` | danger | no (danger) | none |
| `node.join-code` | danger | no (`noKey`) | `ttl`: `duration:1h`; `model`: `pick:model.list?` |
| `node.add` | change | yes | none |
| `node.remove` | danger | no (danger) | `name`: `pick:node.list`; `wipe`: `bool` |
| `node.reboot` | danger | no (danger) | `name`: `pick:node.list`; `force`: `bool` |
| `node.shutdown` | danger | no (danger) | `name`: `pick:node.list`; `force`: `bool` |
| `node.set` | change | yes | `name`: `pick:node.list`; `model`: `model` |
| `node.start` | risky | yes | `name`: `pick:node.list` |
| `node.stop` | risky | yes | `name`: `pick:node.list` |
| `node.jobs` | read | yes | `name`: `pick:node.list?` |
| `node.logs` | read | yes | `job`: `pick:node.jobs` |
| `node.cancel` | risky | yes | `job`: `pick:node.jobs` |
| `node.fetch` | read | yes | `job`: `pick:node.jobs` |
| `node.sync-model` | change | yes | `name`: `pick:node.list`; `model`: `pick:model.list` |
| `node.power-cycle` | risky | no (can resolve to danger) | `name`: `pick:node.list`; `offSeconds`: `int:5..300`; `waitMinutes`: `int:1..60`; `force`: `bool` |
| `node.power-config.plug` | change | yes | `plug`: `name`; `host`: `pick:power.plugs`; `kind`: `shelly`; `channel`: `int:0..7`; `generation`: `int:1..3` |
| `node.power-config.node` | change | yes | `name`: `pick:node.list`; `plug`: `pick:power.plugs`; `via`: `pick:node.list?` |
| `node.power-config.show` | read | yes | none |
| `node.provision` | read | yes | `nodes`: `list:pick:node.list?`; `all`: `bool`; `model`: `model?`; `role`: `one:night|engine?`; `modelSource`: `one:copy|hf?`; `restart`: `bool`; `osUpdate`: `bool`; `noStart`: `bool`; `noForge`: `bool`; `web`: `bool`; `mesh`: `bool`; `dryRun`: `bool` |
| `node.prepare` | read | yes | none |
| `node.primary` | danger | no (danger) | `primaryId`: `pick:node.list?`; `self`: `bool` |
| `node.migrate` | danger | no (danger) | `secondary`: `list:pick:node.list` |
| `node.balancer.add` | risky | yes | `name`: `pick:node.list` |
| `node.balancer.remove` | risky | yes | `name`: `pick:node.list` |
| `node.balancer.status` | read | yes | none |
| `node.balancer.sessions` | read | yes | none |
| `node.drain` | risky | yes | `name`: `pick:node.list` |
| `node.undrain` | risky | yes | `name`: `pick:node.list` |
| `node.service-key.rotate` | danger | no (danger) | none |
| `node.promote` | danger | no (danger) | `name`: `pick:node.list` |
| `node.user.list` | read | yes | `sessions`: `bool` |
| `node.user.invite` | change | no (`noKey`) | `role`: `user|admin`; `expires`: `duration`; `group`: `pick:node.group.list?`; `note`: `text?` |
| `node.user.invites` | read | yes | none |
| `node.user.invite-revoke` | change | yes | `invite`: `pick:node.user.invites` |
| `node.user.reset` | danger | no (danger) | `name`: `pick:node.user.list`; `channel`: `pick:node.user.channels?`; `handOver`: `bool?` |
| `node.user.channels` | read | yes | `name`: `pick:node.user.list` |
| `node.user.remove` | danger | no (danger) | `name`: `pick:node.user.list` |
| `node.user.restore` | risky | yes | `name`: `pick:node.user.removed` |
| `node.user.purge` | danger | no (danger) | `name`: `pick:node.user.removed` |
| `node.user.stop` | risky | yes | `name`: `pick:node.user.list`; `device`: `pick:node.user.devices?`; `key`: `pick:node.user.keys?`; `session`: `pick:node.user.sessions?` |
| `node.user.limits` | change | yes | `name`: `pick:node.user.list`; `sessions`: `int:0..64?`; `tokensPerDay`: `int:0..100000000?` |
| `node.group.list` | read | yes | none |
| `node.group.set` | change | yes | `group`: `name`; `members`: `list:pick:node.user.list?`; `sessions`: `int:0..64?`; `tokensPerDay`: `int:0..100000000?` |
| `node.group.remove` | risky | yes | `group`: `pick:node.group.list` |
| `node.user.promote` | danger | no (danger) | `name`: `pick:node.user.list` |
| `node.user.demote` | danger | no (danger) | `name`: `pick:node.user.list` |
| `second-step.status` | read | yes | none |
| `second-step.enrol` | change | no (`noKey`) | none |
| `second-step.confirm` | change | no (`noKey`) | `code`: `secret` |
| `second-step.remove` | danger | no (`noKey`) | none |
| `node.user.second-step.reset` | danger | no (`noKey`) | `name`: `pick:node.user.list` |
| `node.user.key` | risky | no (`noKey`) | `name`: `pick:node.user.list`; `keyName`: `name?`; `revoke`: `pick:node.user.keys?` |
| `node.user.log` | read | yes | `days`: `int:1..90` |
| `node.user.usage` | read | yes | `from`: `date`; `to`: `date`; `by`: `user|group|day` |
| `node.user.export` | risky | yes | none |
| `node.user.import` | danger | no (danger) | `file`: `upload:json:1048576` |
| `remote.setup` | risky | yes | `dnsName`: `hostname`; `relayAddress`: `hostPort?`; `relayKey`: `secret?`; `staging`: `bool` |
| `remote.status` | read | yes | none |
| `remote.peers` | read | yes | none |
| `remote.code` | danger | no (`noKey`) | `ttl`: `duration`; `join`: `bool`; `name`: `name?`; `sshUser`: `username?` |
| `remote.revoke` | danger | no (danger) | `peer`: `pick:remote.peers` |
| `remote.remove` | danger | no (danger) | `purge`: `bool` |
| `remote.certificate.issue` | change | yes | `staging`: `bool` |
| `remote.certificate.relay` | change | yes | `staging`: `bool`; `name`: `name?` |
| `remote.certificate.relay-off` | risky | yes | none |
| `remote.certificate.renew` | change | yes | none |
| `remote.certificate.off` | risky | yes | none |
| `signal.status` | read | yes | none |
| `signal.setup` | change | yes | `name`: `name?`; `number`: `phone?`; `voice`: `bool`; `refresh`: `bool`; `dryRun`: `bool` |
| `signal.start` | change | yes | `name`: `pick:signal.instances?` |
| `signal.stop` | risky | yes | `name`: `pick:signal.instances?` |
| `signal.trust` | risky | yes | `name`: `pick:signal.instances?`; `identity`: `pick:signal.untrusted` |
| `signal.remove` | danger | no (danger) | `name`: `pick:signal.instances?` |
| `signal.delivery` | change | yes | `name`: `pick:signal.instances?`; `mode`: `edit|messages` |
| `chat.status` | read | yes | none |
| `chat.start` | change | yes | none |
| `chat.stop` | risky | yes | none |
| `chat.telegram.setup` | change | yes | `botToken`: `secret` |
| `chat.telegram.off` | risky | yes | none |
| `chat.telegram.users` | read | yes | none |
| `chat.telegram.pair` | change | no (`noKey`) | none |
| `signal.pair-code` | risky | no (`noKey`) | `user`: `pick:node.user.list`; `ttl`: `duration:1h` |
| `chat.pair-code` | risky | no (`noKey`) | `user`: `pick:node.user.list`; `ttl`: `duration:1h` |
| `chat.telegram.remove` | danger | no (danger) | `id`: `pick:chat.telegram.users` |
| `chat.discord.setup` | change | yes | `botToken`: `secret` |
| `chat.discord.off` | risky | yes | none |
| `chat.repos.full-access` | risky | yes | `on`: `bool` |
| `chat.group.list` | read | yes | `messenger`: `telegram|discord` |
| `chat.group.folder` | risky | yes | `messenger`: `telegram|discord`; `group`: `pick:chat.group.list`; `folder`: `text:512` |
| `chat.group.folder-clear` | change | yes | `messenger`: `telegram|discord`; `group`: `pick:chat.group.list` |
| `matrix.status` | read | yes | none |
| `matrix.start` | change | yes | `network`: `overlay|tailscale` |
| `matrix.stop` | risky | yes | none |
| `matrix.add-user` | change | yes | `user`: `pick:node.user.list` |
| `matrix.push` | change | yes | `on`: `bool` |
| `matrix.remove` | danger | no (danger) | none |
| `update.check` | read | yes | none |
| `update.run` | risky | yes | none |
| `update.restart` | risky | no (can resolve to danger) | `which`: `server|web|bridges` |
| `update.roll` | risky | yes | `nodes`: `list:pick:node.list?` |
| `update.rollback` | risky | yes | `nodes`: `list:pick:node.list?` |
| `update.full` | read | yes | `nodes`: `list:pick:node.list?`; `all`: `bool` |
| `host.check` | read | yes | none |
| `host.setup` | risky | yes | none |
| `host.root-helper.status` | read | yes | none |
| `host.root-helper.install` | read | no (`noKey`) | none |
| `host.root-helper.remove` | read | no (`noKey`) | none |
| `night.status` | read | yes | none |
| `night.enable` | change | yes | `window`: `timeRange?` |
| `night.disable` | change | yes | none |
| `night.run` | risky | yes | `until`: `time?`; `minutes`: `int:1..720?`; `idleMinutes`: `int:0..120?`; `ignoreOpenSessions`: `bool` |
| `night.every.add` | change | yes | `daily`: `bool`; `weekly`: `one:mon|tue|wed|thu|fri|sat|sun?`; `days`: `list:one:mon|tue|wed|thu|fri|sat|sun?`; `every`: `int:1..365?`; `monthly`: `int:1..28?`; `test`: `bool`; `task`: `text:4000` |
| `night.every.list` | read | yes | none |
| `night.every.drop` | risky | yes | `id`: `pick:night.every.list` |
| `night.archive` | risky | yes | `weeks`: `int:1..520` |
| `night.autofill` | change | yes | `dryRun`: `bool`; `max`: `int:1..5` |
| `night.pause` | change | yes | `for`: `duration` |
| `night.resume` | change | yes | none |
| `forge.status` | read | yes | none |
| `forge.on` | change | yes | none |
| `forge.off` | risky | yes | none |
| `forge.move` | danger | no (danger) | `node`: `pick:node.list?`; `back`: `bool` |
| `forge.promote` | danger | no (danger) | `node`: `pick:node.list?` |
| `forge.backup` | change | yes | none |
| `forge.restore` | danger | no (danger) | `check`: `bool` |
| `forge.password` | danger | no (danger) | none |
| `forge.storage` | read | yes | none |
| `monitor.status` | read | yes | none |
| `monitor.history` | read | yes | `window`: `duration`; `item`: `pick:monitor.items?` |
| `audit.egress` | read | yes | `surface`: `tui|app|web|compat|docs|sync`; `prompt`: `text?` |
| `airgap.status` | read | yes | none |
| `airgap.set` | change | no (`noKey`) | `level`: `off|on` |
| `searxng.start` | change | yes | none |
| `searxng.status` | read | yes | none |
| `google.start` | change | yes | none |
| `google.stop` | risky | yes | none |
| `google.status` | read | yes | none |
| `images.start` | change | yes | `noSiglip`: `bool` |
| `images.stop` | risky | yes | none |
| `images.status` | read | yes | none |
| `voice.start` | change | yes | none |
| `voice.stop` | risky | yes | none |
| `voice.status` | read | yes | none |
| `codex.build` | change | yes | `force`: `bool`; `noAudit`: `bool` |
| `codex.start` | change | yes | none |
| `codex.stop` | risky | yes | none |
| `codex.test` | change | yes | `filter`: `text?`; `testThreads`: `int:1..64?`; `jobs`: `int:1..64?`; `memoryMax`: `memory?`; `acceptSnapshots`: `bool` |
| `code.setup` | change | yes | none |
| `docs.setup` | change | yes | none |
| `desktop.status` | read | yes | none |
| `desktop.install` | change | yes | none |
| `desktop.build` | change | yes | none |
| `swe-bench.status` | read | yes | none |
| `swe-bench.setup` | change | yes | `dataset`: `one:verified|lite|full|multilingual?`; `validate`: `bool`; `instances`: `list:sweInstance?`; `limit`: `int:1..5000?`; `force`: `bool` |
| `swe-bench.build-images` | change | yes | `dataset`: `one:verified|lite|full|multilingual?`; `instances`: `list:sweInstance?`; `subset`: `pick:swe-bench.lists?`; `languages`: `list:one:c|cpp|rust|go|java|js|ruby|php?`; `limit`: `int:1..5000?`; `force`: `bool`; `validate`: `bool` |
| `swe-bench.smoke` | risky | yes | `idleMinutes`: `int:0..120?`; `ignoreOpenSessions`: `bool` |
| `swe-bench.run` | risky | yes | `dataset`: `one:verified|lite|full|multilingual?`; `instances`: `list:sweInstance?`; `subset`: `pick:swe-bench.lists?`; `limit`: `int:1..5000?`; `name`: `name?`; `eval`: `bool`; `codeIndex`: `one:off|universal|exact?`; `prompt`: `pick:swe-bench.files?`; `mask`: `one:off|on?`; `stripNames`: `bool`; `refine`: `bool`; `refineVersion`: `one:v1|v2?`; `taskRules`: `pick:swe-bench.files?`; `hooks`: `pick:swe-bench.files?`; `until`: `time?`; `idleMinutes`: `int:0..120?`; `ignoreOpenSessions`: `bool`; `label`: `name?`; `restartAfterCompactions`: `int:0..20?`; `turnEndCompaction`: `one:on|off?`; `applyPatch`: `one:off|freeform?`; `execTool`: `one:function|freeform?`; `compat`: `bool`; `dropOldOutputs`: `bool`; `digestInside`: `bool`; `hideOld`: `bool`; `loopGuard`: `bool`; `outputBudget`: `int:256..1000000?`; `sampling`: `one:default|nonthinking?`; `testGuard`: `bool`; `finishCheck`: `bool`; `reviewTurn`: `bool`; `strategyHint`: `int:0..16?`; `removeImages`: `bool`; `imageChunk`: `int:1..500?`; `shard`: `shard?` |
| `swe-bench.eval` | change | yes | `run`: `pick:swe-bench.runs`; `dropTestHunks`: `bool`; `removeImages`: `bool`; `imageChunk`: `int:1..500?` |
| `swe-bench.report` | read | yes | `run`: `pick:swe-bench.runs`; `against`: `pick:swe-bench.runs?`; `dropTestHunks`: `bool` |
| `swe-bench.clean` | risky | no (can resolve to danger) | `run`: `pick:swe-bench.runs?`; `images`: `bool` |
| `swe-bench.pin-images` | risky | yes | `accept`: `list:pick:swe-bench.images?`; `new`: `bool` |
| `swe-bench.shard` | change | yes | `list`: `pick:swe-bench.lists`; `shards`: `int:2..64`; `dataset`: `one:verified|lite|full|multilingual?`; `balanceBy`: `list:pick:swe-bench.lists?` |
| `swe-bench.merge` | change | yes | `name`: `name`; `runs`: `list:pick:swe-bench.runs` |
| `adapter.list` | read | no (can resolve to danger) | `available`: `bool` |
| `adapter.install` | change | no (can resolve to danger) | `name`: `pick:adapter.available?`; `repo`: `repo?`; `thirdParty`: `bool`; `hfToken`: `secret?` |
| `adapter.remove` | risky | yes | `name`: `pick:adapter.list` |
| `adapter.verify` | read | yes | `name`: `pick:adapter.list?` |
| `adapter.train` | risky | yes | `name`: `name`; `repo`: `pick:forge.local-repos`; `language`: `one:python|rust|go|c|cpp|java|js|ts|ruby|php?`; `trainer`: `pick:adapter.trainers?`; `budgetHours`: `int:1..72?`; `rank`: `int:1..256?`; `epochs`: `int:1..20?`; `stage`: `one:data|generate|train|eval|install?`; `resume`: `bool`; `dryRun`: `bool` |
| `gmail.status` | read | yes | none |
| `gmail.search` | read | yes | `query`: `text`; `n`: `int:1..100?` |
| `gmail.read` | read | yes | `id`: `id`; `maxChars`: `int:100..50000?` |
| `index.status` | read | yes | none |
| `index` | change | yes | `dir`: `pick:index.dirs?`; `force`: `bool` |
| `index.pause` | change | yes | none |
| `index.resume` | change | yes | none |
| `index.budget` | change | yes | `memory`: `int:256..65536?` |
| `init` | change | yes | none |
| `dashboard.summary` | read | yes | none |
| `metrics.history` | read | yes | `node`: `pick:node.list`; `period`: `duration`; `kinds`: `list:one:sessions|speed|memory|temperature|disk|watts?` |
| `alerts.list` | read | yes | none |
| `alerts.set` | change | yes | `nodeDown`: `one:dashboard|dashboardAndPhone?`; `diskFull`: `one:dashboard|dashboardAndPhone?`; `memoryPressure`: `one:dashboard|dashboardAndPhone?`; `backupFailed`: `one:dashboard|dashboardAndPhone?`; `updateFailed`: `one:dashboard|dashboardAndPhone?`; `quietFrom`: `time?`; `quietTo`: `time?` |
| `fleet.tag.set` | change | yes | `node`: `pick:node.list`; `tag`: `name` |
| `fleet.tag.remove` | change | yes | `node`: `pick:node.list`; `tag`: `name` |
| `fleet.run` | read | no (can resolve to danger) | `action`: `action:fleet`; `inputs`: `inputs`; `tag`: `name?`; `nodes`: `list:pick:node.list?` |
| `placement.show` | read | yes | none |
| `placement.set` | change | yes | `node`: `pick:node.list`; `accepts`: `bool`; `reservedGroup`: `pick:node.group.list?`; `reservedUser`: `username?` |
| `maintenance.on` | risky | yes | `message`: `text`; `countdown`: `duration:1d?` |
| `maintenance.off` | change | yes | none |
| `audit.search` | read | yes | `who`: `username?`; `action`: `action?`; `node`: `pick:node.list?`; `from`: `date`; `to`: `date`; `result`: `ok|failed|refused|any` |
| `audit.export` | read | yes | `from`: `date`; `to`: `date` |
| `admin.key.mint` | danger | no (`noKey`) | `name`: `name`; `actions`: `list:action:safe`; `expires`: `duration:90d` |
| `admin.key.list` | read | no (`noKey`) | none |
| `admin.key.revoke` | change | no (`noKey`) | `key`: `pick:admin.keys` |
| `backup.status` | read | yes | none |
| `backup.destinations` | read | yes | `node`: `pick:node.list` |
| `backup.destination` | danger | no (`noKey`) | `destination`: `pick:backup.destinations`; `passphrase`: `secret` |
| `backup.set` | change | yes | `every`: `day|week`; `at`: `time` |
| `backup.now` | change | yes | `nodes`: `list:pick:node.list?` |
| `backup.restore` | danger | no (danger) | `backup`: `pick:backup.list`; `passphrase`: `secret?` |
| `storage.usage` | read | yes | `node`: `pick:node.list` |
| `storage.clean` | change | yes | `node`: `pick:node.list`; `kind`: `caches|rotatedLogs|unusedImages` |
| `settings.get` | read | yes | `section`: `server|web|nightShift|indexes|sidecars` |
| `settings.set` | change | yes | `section`: `server|web|nightShift|indexes|sidecars`; `values`: `settings` |
| `cert.list` | read | yes | none |
| `cert.renew` | change | yes | `cert`: `pick:cert.list` |
| `cert.revoke` | risky | yes | `cert`: `pick:cert.list` |
| `labs.list` | read | yes | none |
| `labs.set` | change | yes | `switch`: `pick:labs.list`; `on`: `bool` |
| `energy.show` | read | yes | `node`: `pick:node.list`; `period`: `duration` |
| `quiet-hours.set` | change | yes | `node`: `pick:node.list`; `from`: `time`; `to`: `time` |
| `services.restart` | risky | yes | `node`: `pick:node.list`; `service`: `pick:node.services` |
| `diag.bundle` | read | yes | `node`: `pick:node.list` |
| `fleet.export` | risky | no (can resolve to danger) | `passphrase`: `secret`; `accounts`: `bool` |
| `fleet.import` | danger | no (danger) | `file`: `upload:json:16777216`; `passphrase`: `secret` |
