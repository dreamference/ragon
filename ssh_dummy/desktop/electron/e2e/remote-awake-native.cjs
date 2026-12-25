// Run this in the Electron main process with the compiled remote-awake module as argv[2] and the
// compiled bridge module (it reads the switch) as argv[3].
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { setTimeout: delay } = require("node:timers/promises");
const { app, powerSaveBlocker } = require("electron");
const { RemoteAwake } = require(process.argv[2]);
const { remoteSessionsEnabled } = require(process.argv[3]);

const home = fs.mkdtempSync(path.join(os.tmpdir(), "remote-awake-"));
// The hosted runner owns the profile until Electron has finished shutting down.
const profile = process.env.RAGON_NATIVE_AWAKE_PROFILE || home;
fs.mkdirSync(profile, { recursive: true });
app.setPath("userData", profile);
// A disposable session-bus fixture can confirm that Electron reached the Linux backend.
async function assertNativeTrace(expected) {
  const trace = process.env.RAGON_NATIVE_INHIBIT_TRACE;
  if (!trace) return;
  const deadline = Date.now() + 3000;
  let actual;
  do {
    actual = fs.readFileSync(trace, "utf8").trim().split("\n").filter(Boolean);
    if (actual.length >= expected.length) break;
    await delay(20);
  } while (Date.now() < deadline);
  assert.deepEqual(actual, expected, "native Linux inhibit calls");
}

const originalStart = powerSaveBlocker.start;
app.whenReady().then(async () => {
  const starts = [];
  powerSaveBlocker.start = (type) => {
    assert.equal(type, "prevent-app-suspension");
    const id = originalStart.call(powerSaveBlocker, type);
    starts.push(id);
    return id;
  };
  for (const gate of [true, false]) {
    fs.writeFileSync(path.join(home, "config.toml"), `[features]\nremote_sessions = ${gate}\n`);
    starts.length = 0;
    let external;
    const awake = new RemoteAwake(() => remoteSessionsEnabled(home), (listener) => {
      external = listener;
      listener(true);
      return () => { external = undefined; };
    });
    try {
      awake.setPreference(false);
      assert.equal(starts.length, 0, "the off preference must acquire no blocker");
      awake.setPreference(true);
      assert.equal(starts.length, gate ? 1 : 0, "blocker acquisition must follow the release gate");
      if (gate) {
        assert.equal(powerSaveBlocker.isStarted(starts[0]), true, "idle blocker must be active on AC");
        await assertNativeTrace(["inhibit"]);
        external(false);
        assert.equal(powerSaveBlocker.isStarted(starts[0]), false, "unplugging must release the blocker");
        await assertNativeTrace(["inhibit", "uninhibit"]);
        external(true);
        assert.equal(powerSaveBlocker.isStarted(starts[1]), true, "plugging back in must acquire a new blocker");
        await assertNativeTrace(["inhibit", "uninhibit", "inhibit"]);
        awake.setPreference(false);
        assert.equal(powerSaveBlocker.isStarted(starts[1]), false, "turning off the setting must release the blocker");
        awake.setPreference(true);
        assert.equal(powerSaveBlocker.isStarted(starts[2]), true, "turning the setting on again must acquire a blocker");
        fs.writeFileSync(path.join(home, "config.toml"), "[features]\nremote_sessions = false\n");
        awake.followSwitch();
        assert.equal(powerSaveBlocker.isStarted(starts[2]), false, "the switch going off must release the blocker");
        awake.setPreference(true);
        assert.equal(starts.length, 3, "the setting must acquire nothing while the switch is off");
      }
      await assertNativeTrace(["inhibit", "uninhibit", "inhibit", "uninhibit", "inhibit", "uninhibit"]);
      console.log(`remote_sessions=${gate}: native Electron blocker assertions passed`);
    } finally {
      awake.setPreference(false);
    }
  }
}).finally(() => {
  powerSaveBlocker.start = originalStart;
  fs.rmSync(home, { recursive: true, force: true });
}).then(() => app.quit(), (error) => {
    console.error(error);
    app.exit(1);
  });
