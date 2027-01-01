## Ragon 0.9.12

**Ragon 0.9.12 don update how browser dey separate for node and di phone report wey scheduled task dey send.**

### Wetin You Go Get

- **When you sign out of di web page, you go remain signed out.** For 0.9.11, sign-in refresh wey still dey road fit bring di session back. Dem don fix di other sign-in refresh limit dem for 0.9.11 too: old copy of browser refresh token go stop to work about 30 seconds after dem replace am, and refresh wey answer for another account go end di session. If di accounts service go off small while di page dey renew your sign-in, e no go sign you out.

### Before and After You Update Am

- **Linux machine wey you add with `ragon-admin node add` now dey answer only im primary node and imself.** Before, e still dey answer everybody for your network. Im own web page, desktop app and `ragon` still dey work for di machine imself. If you add am with 0.9.11 or older version, run `ragon-admin node add` again for di primary node once di two machines get dis version.
- **Nobody go touch your personal browser for node.** Even when you dey work directly for node wey get screen, browser session for machine wey get `node-id` file now go always use Ragon clean browser instead make e join your own browser.
- **Scheduled task result go reach paired phone only when you turn am on for dat task.** Phone report from automations now dey off by default after you update; add `bridge = true` for top of `~/.ragon/ragon-automations/<id>/ragon.toml` (`ragon automations list` go show di id) for each task wey suppose send result to your phone.

### Wahala Wey Dem Don Sabi

- **Di advisor for two DGX Spark dey read long question slow.** E now dey hold im weights for 8 bits, wey dey write faster but dey read question about 1.8 times slower than 16 bits: 206 s against 116 s for 40,000 tokens (two DGX Spark, medians of ten questions; [all di numbers](https://github.com/dreamference/ragon/blob/v0.9.12/docs/dev/advisor.md)). Di next release go fix am. If na long question you dey ask pass, set `advisor_8bit_weights = false` under `[features]` for di Dreamference config for di two machines, then run `ragon-admin advisor setup` again for both.
- **No new desktop app for Windows on Arm.** Dis release no get desktop app for Windows computer wey get Arm processor; app wey you don already get go stay as e be, nobody go change am or remove am. Di `ragon` terminal program for these computers dey included.
