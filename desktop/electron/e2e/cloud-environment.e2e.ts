// Tracker #896 end-to-end proof on a real Electron desktop window:
//   Desktop new chat > run location > cloud environment
// Exercises a real HTTPS primary cloud-tasks endpoint pinned under `$CODEX_HOME/nodes/<id>/ca.pem`,
// real isolated remote `git clone --branch <selected>` execution, live status transitions and diff
// inspection in the desktop window, untouched local working copy verification, and the switch-off
// regression against the exact same release head (`[features] remote_sessions`).

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import https from "node:https";
import os from "node:os";
import path from "node:path";
import { expect, test, type ElectronApplication, type Page } from "@playwright/test";

import { closeApp, closeLeftovers, launch, mode } from "./apps";
import { homeEnv } from "./node-bin";
import { projectFolders, received, workIn, writeStandIn } from "./stand-in";
import { writeSignIn } from "../src/test-sign-in";

const main = path.join(__dirname, "..", ".vite", "build", "early-bootstrap.cjs");

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

interface ExecutedRemoteJob {
  taskId: string;
  environmentId: string;
  environmentLabel: string;
  branch: string;
  prompt: string;
  remoteWorkDir: string;
  branchMarker: string;
  diff: string;
}

interface CloudFixture {
  port: number;
  caPem: string;
  localRepo: string;
  initialHead: string;
  requests: { method: string; url: string }[];
  executedJobs: ExecutedRemoteJob[];
  releaseJobExecution: () => void;
  sawRunningPoll: () => boolean;
  /** Puts `count` finished tasks at the primary, "Newer task 1" the oldest of them. */
  addFinishedTasks: (count: number) => void;
  /** Answers every request with this error from now on; null: works again. */
  refuse: (message: string | null) => void;
  close: () => Promise<void>;
}

const LOG = Array.from({ length: 60 }, (_, index) => `2015-10-21 12:${String(index).padStart(2, "0")} fetch retry ${index}`).join("\n");

/** Pastes text, or an image file, into the composer. */
const paste = (page: Page, what: { text?: string; image?: string }) => page.locator(".composer textarea").evaluate((field, value) => {
  const data = new DataTransfer();
  if (value.text) data.setData("text/plain", value.text);
  if (value.image) data.items.add(new File([new Uint8Array([0x89, 0x50, 0x4e, 0x47])], value.image, { type: "image/png" }));
  field.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
}, what);

function gitIn(cwd: string, env: NodeJS.ProcessEnv, ...args: string[]): string {
  return execFileSync("git", args, { cwd, env, encoding: "utf8" }).trim();
}

async function createCloudFixture(scratchRoot: string): Promise<CloudFixture> {
  const gitEnv: NodeJS.ProcessEnv = {
    ...process.env,
    HOME: scratchRoot,
    GIT_CONFIG_NOSYSTEM: "1",
    GIT_AUTHOR_NAME: "dgxcoder",
    GIT_AUTHOR_EMAIL: "dgxcoder@dreamference.ai",
    GIT_COMMITTER_NAME: "dgxcoder",
    GIT_COMMITTER_EMAIL: "dgxcoder@dreamference.ai",
  };

  // Two distinct bare origins for two cloud environments (`Alpha Cloud` vs `Beta Cloud`).
  const alphaBare = path.join(scratchRoot, "remotes", "alpha.git");
  const betaBare = path.join(scratchRoot, "remotes", "beta.git");
  fs.mkdirSync(alphaBare, { recursive: true });
  fs.mkdirSync(betaBare, { recursive: true });
  gitIn(alphaBare, gitEnv, "init", "--bare", "-q");
  gitIn(betaBare, gitEnv, "init", "--bare", "-q");

  // Local working copy pushed against betaBare: has `main` only.
  const localRepo = path.join(scratchRoot, "workspace", "sample-project");
  fs.mkdirSync(localRepo, { recursive: true });
  gitIn(localRepo, gitEnv, "init", "-q", "-b", "main");
  // The app snapshots uncommitted changes with its own environment, so the repository names the identity.
  gitIn(localRepo, gitEnv, "config", "user.name", "fixture");
  gitIn(localRepo, gitEnv, "config", "user.email", "fixture@example.invalid");
  fs.writeFileSync(path.join(localRepo, "README.md"), "local main untouched\n");
  fs.writeFileSync(path.join(localRepo, "BRANCH_MARKER.txt"), "branch:main\n");
  gitIn(localRepo, gitEnv, "add", "-A");
  gitIn(localRepo, gitEnv, "commit", "-q", "-m", "Initial main commit");
  gitIn(localRepo, gitEnv, "remote", "add", "origin", betaBare);
  gitIn(localRepo, gitEnv, "push", "-q", "origin", "main");

  // `cloud-feature` exists only in the environment's repository: it is made in another clone, and the
  // local working copy never has a ref for it.
  const betaSeed = path.join(scratchRoot, "remotes", "beta-seed");
  gitIn(scratchRoot, gitEnv, "clone", "-q", "--branch", "main", betaBare, betaSeed);
  gitIn(betaSeed, gitEnv, "checkout", "-q", "-b", "cloud-feature");
  fs.writeFileSync(path.join(betaSeed, "BRANCH_MARKER.txt"), "branch:cloud-feature\n");
  gitIn(betaSeed, gitEnv, "add", "BRANCH_MARKER.txt");
  gitIn(betaSeed, gitEnv, "commit", "-q", "-m", "Cloud feature branch marker");
  gitIn(betaSeed, gitEnv, "push", "-q", "origin", "cloud-feature");
  const initialHead = gitIn(localRepo, gitEnv, "rev-parse", "HEAD");

  // Seed alphaBare too so any misrouted run would hit a completely different repository.
  const alphaSeed = path.join(scratchRoot, "remotes", "alpha-seed");
  fs.mkdirSync(alphaSeed, { recursive: true });
  gitIn(alphaSeed, gitEnv, "init", "-q", "-b", "main");
  fs.writeFileSync(path.join(alphaSeed, "BRANCH_MARKER.txt"), "branch:alpha-wrong-env\n");
  gitIn(alphaSeed, gitEnv, "add", "-A");
  gitIn(alphaSeed, gitEnv, "commit", "-q", "-m", "Alpha seed");
  gitIn(alphaSeed, gitEnv, "remote", "add", "origin", alphaBare);
  gitIn(alphaSeed, gitEnv, "push", "-q", "origin", "main");

  // Generate a disposable self-signed CA/leaf certificate with SAN IP:127.0.0.1 for pinnedHttps.
  const tlsDir = path.join(scratchRoot, "tls");
  fs.mkdirSync(tlsDir, { recursive: true });
  const keyPath = path.join(tlsDir, "key.pem");
  const certPath = path.join(tlsDir, "cert.pem");
  execFileSync(
    "openssl",
    [
      "req",
      "-x509",
      "-newkey",
      "rsa:2048",
      "-nodes",
      "-keyout",
      keyPath,
      "-out",
      certPath,
      "-days",
      "1",
      "-subj",
      "/CN=127.0.0.1",
      "-addext",
      "subjectAltName=IP:127.0.0.1,DNS:localhost",
    ],
    { stdio: "ignore" },
  );
  const caPem = fs.readFileSync(certPath, "utf8");
  const keyPem = fs.readFileSync(keyPath, "utf8");

  const environments = new Map([
    ["env_alpha", { id: "env_alpha", label: "Alpha Cloud", repoUrl: alphaBare }],
    ["env_beta", { id: "env_beta", label: "Beta Cloud", repoUrl: betaBare }],
  ]);

  const requests: { method: string; url: string }[] = [];
  const executedJobs: ExecutedRemoteJob[] = [];
  let runningPolled = false;
  let refusal: string | null = null;
  let releaseGate!: () => void;
  const gatePromise = new Promise<void>((resolve) => {
    releaseGate = resolve;
  });

  interface StoredTask {
    id: string;
    environmentId: string;
    environmentLabel: string;
    branch: string;
    prompt: string;
    status: "pending" | "in_progress" | "completed" | "failed";
    assistantText: string;
    diff: string;
  }
  const tasks = new Map<string, StoredTask>();
  let seq = 0;

  const runRemoteNodeJob = async (task: StoredTask, repoUrl: string) => {
    task.status = "in_progress";
    await gatePromise;
    const remoteWorkDir = path.join(scratchRoot, "remote-jobs", task.id);
    fs.mkdirSync(path.dirname(remoteWorkDir), { recursive: true });
    gitIn(scratchRoot, gitEnv, "clone", "-q", "--branch", task.branch, repoUrl, remoteWorkDir);
    const branchMarker = fs.readFileSync(path.join(remoteWorkDir, "BRANCH_MARKER.txt"), "utf8").trim();
    fs.writeFileSync(
      path.join(remoteWorkDir, "CLOUD_PROOF.txt"),
      `executed in ${task.environmentLabel} on ${task.branch} (${branchMarker})\n`,
    );
    gitIn(remoteWorkDir, gitEnv, "add", "-N", "CLOUD_PROOF.txt");
    const diff = gitIn(remoteWorkDir, gitEnv, "diff") + "\n";
    task.diff = diff;
    task.assistantText = `Completed in ${task.environmentLabel} on ${task.branch}.`;
    task.status = "completed";
    executedJobs.push({
      taskId: task.id,
      environmentId: task.environmentId,
      environmentLabel: task.environmentLabel,
      branch: task.branch,
      prompt: task.prompt,
      remoteWorkDir,
      branchMarker,
      diff,
    });
  };

  const server = https.createServer({ key: keyPem, cert: caPem }, (req, res) => {
    const method = req.method ?? "GET";
    const url = req.url ?? "/";
    requests.push({ method, url });
    if (req.headers.authorization !== "Bearer cloud-e2e-token") {
      res.writeHead(401, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ error: { message: "Unauthorized", code: "unauthorized" } }));
      return;
    }
    if (refusal !== null) {
      res.writeHead(503, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ error: { message: refusal, code: "unavailable" } }));
      return;
    }
    const listing = new URL(url, "https://primary.invalid");
    if (method === "GET" && listing.pathname === "/backend-api/wham/tasks/list") {
      // As model_gate_cloud.py `listing`: newest first, no environment id and no branch, an offset cursor.
      const limit = Number(listing.searchParams.get("limit") ?? "20");
      const start = Number(listing.searchParams.get("cursor") ?? "0");
      const items = [...tasks.values()].reverse().slice(start, start + limit).map((task) => ({
        id: task.id,
        title: task.prompt.split("\n")[0].slice(0, 80),
        archived: false,
        task_status_display: { environment_label: task.environmentLabel, latest_turn_status_display: { turn_status: task.status } },
      }));
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ items, cursor: start + limit < tasks.size ? String(start + limit) : null }));
      return;
    }
    if (method === "GET" && url === "/backend-api/wham/environments") {
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(
        JSON.stringify(
          [...environments.values()].map((env) => ({
            id: env.id,
            label: env.label,
            is_pinned: false,
            task_count: 0,
            internet_access: "node default",
            container_image: "node default",
          })),
        ),
      );
      return;
    }
    if (method === "POST" && url === "/backend-api/wham/tasks") {
      const chunks: Buffer[] = [];
      req.on("data", (chunk: Buffer) => chunks.push(chunk));
      req.on("end", () => {
        const body = JSON.parse(Buffer.concat(chunks).toString("utf8")) as {
          new_task?: { environment_id?: string; branch?: string };
          input_items?: { content?: { text?: string }[] }[];
        };
        const envId = body.new_task?.environment_id ?? "";
        const env = environments.get(envId);
        const branch = body.new_task?.branch ?? "main";
        const prompt = body.input_items?.[0]?.content?.[0]?.text ?? "";
        if (!env || !prompt) {
          res.writeHead(400, { "Content-Type": "application/json" });
          res.end(JSON.stringify({ error: { message: "Unknown environment or missing prompt." } }));
          return;
        }
        const id = `task_e2e_${++seq}`;
        const stored: StoredTask = {
          id,
          environmentId: env.id,
          environmentLabel: env.label,
          branch,
          prompt,
          status: "pending",
          assistantText: "",
          diff: "",
        };
        tasks.set(id, stored);
        void runRemoteNodeJob(stored, env.repoUrl);
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ task: { id }, id }));
      });
      return;
    }
    const taskMatch = /^\/backend-api\/wham\/tasks\/(task_e2e_\d+)$/.exec(url);
    if (method === "GET" && taskMatch) {
      const task = tasks.get(taskMatch[1]);
      if (!task) {
        res.writeHead(404, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ error: { message: "Not found", code: "not_found" } }));
        return;
      }
      if (task.status === "pending" || task.status === "in_progress") runningPolled = true;
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(
        JSON.stringify({
          current_user_turn: {
            id: `${task.id}_u`,
            turn_status: "completed",
            input_items: [
              { type: "message", role: "user", content: [{ content_type: "text", text: task.prompt }] },
            ],
            output_items: [],
          },
          current_assistant_turn: {
            id: `${task.id}_a`,
            turn_status: task.status,
            input_items: [],
            output_items: task.assistantText
              ? [{ type: "message", role: "assistant", content: [{ content_type: "text", text: task.assistantText }] }]
              : [],
          },
          current_diff_task_turn: task.diff
            ? {
                id: `${task.id}_d`,
                turn_status: task.status,
                output_items: [{ type: "pr", output_diff: { diff: task.diff } }],
              }
            : null,
        }),
      );
      return;
    }
    res.writeHead(404);
    res.end();
  });

  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", () => resolve()));
  const address = server.address();
  const port = typeof address === "object" && address ? address.port : 0;

  return {
    port,
    caPem,
    localRepo,
    initialHead,
    requests,
    executedJobs,
    releaseJobExecution: releaseGate,
    sawRunningPoll: () => runningPolled,
    addFinishedTasks: (count) => {
      for (let n = 1; n <= count; n++) {
        tasks.set(`task_newer_${n}`, {
          id: `task_newer_${n}`, environmentId: "env_beta", environmentLabel: "Beta Cloud", branch: "main",
          prompt: `Newer task ${n}`, status: "completed", assistantText: "Done.", diff: "",
        });
      }
    },
    refuse: (message) => { refusal = message; },
    close: () => new Promise<void>((resolve) => server.close(() => resolve())),
  };
}

async function openDesktop(
  port: number,
  caPem: string,
  remoteSessionsSwitch: "on" | "off" | "omitted",
  /** The home of an earlier window, to open the app again as after a restart. */
  earlierHome?: string,
): Promise<{ app: ElectronApplication; page: Page; home: string; close: (keepHome?: boolean) => Promise<void> }> {
  const home = earlierHome ?? fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-896-"));
  const codexHome = path.join(home, ".ragon");
  const askRoot = path.join(codexHome, "ask");
  const { fetcher, website } = projectFolders(home);
  for (const folder of [path.join(askRoot, "q-1a2b3c"), fetcher, website]) {
    fs.mkdirSync(folder, { recursive: true });
  }

  const ragon = writeStandIn(home, askRoot);
  const featureBlock =
    remoteSessionsSwitch === "on"
      ? "\n[features]\nremote_sessions = true\n"
      : remoteSessionsSwitch === "off"
        ? "\n[features]\nremote_sessions = false\n"
        : "\n";
  fs.writeFileSync(
    path.join(codexHome, "config.toml"),
    `chatgpt_base_url = "https://127.0.0.1:${port}/backend-api/"${featureBlock}`,
  );
  writeSignIn(codexHome, { primary: "primary-node", authority: caPem, accessToken: "cloud-e2e-token" });

  const app = await launch({
    args: [main],
    env: {
      ...process.env,
      ...homeEnv(home),
      CODEX_HOME: codexHome,
      RAGON_BIN: ragon,
      RAGON_ADMIN: ragon,
      RAGON_HIDDEN: "1",
    },
  });
  const page = await app.firstWindow();
  await page.waitForLoadState("domcontentloaded");
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.locator(".thread", { hasText: "GB10" }).waitFor({ timeout: 30_000 });
  return {
    app,
    page,
    home,
    close: async (keepHome = false) => {
      await closeApp(app);
      if (!keepHome) fs.rmSync(home, { recursive: true, force: true });
    },
  };
}

/** Nothing is sent before the folder's branches and environments are read (#4122); a worktree's base list is the sign of it. */
async function folderRead(page: Page): Promise<void> {
  await page.locator(".location-chip").click();
  await page.getByRole("menu", { name: "Work in" }).getByRole("menuitemradio", { name: "Worktree" }).click();
  await expect(page.getByRole("combobox", { name: "Base branch" })).toBeVisible();
}

test("896 switch on: choose cloud environment and branch in a real desktop window, follow status, inspect diff, local working copy untouched", async () => {
  const scratchRoot = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-896-fixture-"));
  const fixture = await createCloudFixture(scratchRoot);
  const session = await openDesktop(fixture.port, fixture.caPem, "on");
  const gitEnv = { ...process.env, HOME: scratchRoot, GIT_CONFIG_NOSYSTEM: "1" };

  try {
    await mode(session.page, "Work");
    await workIn(session.app, session.page, fixture.localRepo);
    await folderRead(session.page);

    // Desktop new chat > run location > cloud environment
    await session.page.locator(".location-chip").click();
    const locationMenu = session.page.getByRole("menu", { name: "Work in" });
    await expect(locationMenu.getByRole("menuitemradio", { name: "Cloud: Alpha Cloud" })).toBeVisible();
    await expect(locationMenu.getByRole("menuitemradio", { name: "Cloud: Beta Cloud" })).toBeVisible();
    await locationMenu.getByRole("menuitemradio", { name: "Cloud: Beta Cloud" }).click();

    await expect(session.page.locator(".location-chip")).toContainText("Cloud: Beta Cloud");
    const options = session.page.getByLabel("Where the new chat works");
    await expect(options).toBeVisible();
    expect(gitIn(fixture.localRepo, gitEnv, "for-each-ref", "--format=%(refname)")).not.toContain("cloud-feature");
    await options.getByRole("textbox", { name: "Branch" }).fill("cloud-feature");

    // Submit the task from the real desktop composer.
    const composer = session.page.getByRole("textbox", { name: "Message", exact: true });
    await composer.fill("Add CLOUD_PROOF.txt on the selected cloud branch");

    // An image cannot go along: the message stays in the composer and nothing is submitted.
    await paste(session.page, { image: "shot.png" });
    await expect(session.page.locator(".attachment", { hasText: "shot.png" })).toBeVisible();
    await composer.press("Enter");
    await expect(session.page.getByText("A cloud task takes text only. Remove the image to send it.")).toBeVisible();
    await expect(composer).toHaveValue("Add CLOUD_PROOF.txt on the selected cloud branch");
    expect(fixture.requests.filter((request) => request.method === "POST")).toEqual([]);
    await session.page.locator(".attachment", { hasText: "shot.png" }).getByRole("button").click();

    // A long paste goes into the prompt, and a second Enter does not submit a second task.
    await paste(session.page, { text: LOG });
    await expect(session.page.locator(".attachment", { hasText: "Pasted text · 60 lines" })).toBeVisible();
    await composer.press("Enter");
    await session.page.keyboard.press("Enter");

    // Follow status: observe Pending / Running while the remote job is held, then release and watch it reach Completed.
    const statusBadge = session.page.getByRole("status", { name: "Cloud task status" });
    await expect(statusBadge).toHaveText(/Pending|Running/);
    await expect.poll(() => fixture.sawRunningPoll()).toBe(true);
    fixture.releaseJobExecution();
    await expect(statusBadge).toHaveText("Completed", { timeout: 15_000 });

    // Inspect the resulting diff in the desktop window.
    const cloudView = session.page.getByRole("region", { name: "Cloud task" });
    await expect(cloudView).toContainText("Cloud: Beta Cloud");
    await expect(cloudView).toContainText("cloud-feature");
    await expect(cloudView).toContainText("Completed in Beta Cloud on cloud-feature.");

    const diffPanel = session.page.getByRole("region", { name: "Resulting diff" });
    await expect(diffPanel).toContainText("1 file · +1 −0");
    await expect(diffPanel).toContainText("CLOUD_PROOF.txt");
    await expect(diffPanel).toContainText("+executed in Beta Cloud on cloud-feature (branch:cloud-feature)");

    // Verify the task ran in the selected remote environment (`env_beta`) on branch `cloud-feature`.
    expect(fixture.executedJobs).toHaveLength(1);
    expect(fixture.executedJobs[0]).toMatchObject({
      environmentId: "env_beta",
      environmentLabel: "Beta Cloud",
      branch: "cloud-feature",
      prompt: expect.stringMatching(/^Add CLOUD_PROOF\.txt on the selected cloud branch\n[^]*fetch retry 59/),
      branchMarker: "branch:cloud-feature",
    });
    expect(fs.existsSync(path.join(fixture.executedJobs[0].remoteWorkDir, "CLOUD_PROOF.txt"))).toBe(true);

    // Verify the local working copy and local app-server threads/worktrees were completely untouched.
    expect(gitIn(fixture.localRepo, gitEnv, "rev-parse", "--abbrev-ref", "HEAD")).toBe("main");
    expect(gitIn(fixture.localRepo, gitEnv, "rev-parse", "HEAD")).toBe(fixture.initialHead);
    expect(gitIn(fixture.localRepo, gitEnv, "status", "--porcelain")).toBe("");
    expect(fs.existsSync(path.join(fixture.localRepo, "CLOUD_PROOF.txt"))).toBe(false);
    expect(fs.readFileSync(path.join(fixture.localRepo, "README.md"), "utf8")).toBe("local main untouched\n");
    expect(fs.existsSync(path.join(session.home, ".ragon", "worktrees"))).toBe(false);
    expect(received(session.home).filter((m) => m.method === "thread/start" && !m.params?.ephemeral)).toEqual([]);
    expect(received(session.home).filter((m) => m.method === "turn/start")).toEqual([]);
  } finally {
    fixture.releaseJobExecution();
    await session.close();
    await fixture.close();
    fs.rmSync(scratchRoot, { recursive: true, force: true });
  }
});

test("1162 a started cloud task opens again after New chat and a restart, and a lost primary is named in the view and the menu", async () => {
  const scratchRoot = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-1162-fixture-"));
  const fixture = await createCloudFixture(scratchRoot);
  let session = await openDesktop(fixture.port, fixture.caPem, "on");
  const view = () => session.page.getByRole("region", { name: "Cloud task" });
  const status = () => session.page.getByRole("status", { name: "Cloud task status" });
  const menu = () => session.page.getByRole("menu", { name: "Work in" });
  const openMenu = () => session.page.locator(".location-chip").click();
  try {
    await mode(session.page, "Work");
    await workIn(session.app, session.page, fixture.localRepo);
    await folderRead(session.page);
    await openMenu();
    await expect(menu().getByRole("menuitemradio", { name: "Cloud: Beta Cloud" })).toBeVisible();
    await expect(menu()).not.toContainText("Cloud tasks");
    await menu().getByRole("menuitemradio", { name: "Cloud: Beta Cloud" }).click();
    const composer = session.page.getByRole("textbox", { name: "Message", exact: true });
    await composer.fill("Keep this task in reach");
    await composer.press("Enter");
    await expect(status()).toHaveText(/Pending|Running/);

    // The primary goes away: the view says so, and stops once it is back.
    fixture.refuse("Cloud tasks are unavailable.");
    const refresh = session.page.getByRole("status", { name: "Cloud task refresh" });
    await expect(refresh).toContainText("Could not refresh this task: Cloud tasks are unavailable.");
    await expect(status()).toHaveText(/Pending|Running/);
    fixture.refuse(null);
    await expect(refresh).toHaveCount(0);

    // Another chat drops the view; the location menu brings the task back while it still runs.
    await view().getByRole("button", { name: "New chat" }).click();
    await expect(view()).toHaveCount(0);
    await openMenu();
    await menu().getByRole("menuitem", { name: "Keep this task in reach" }).click();
    await expect(view()).toContainText("Cloud: Beta Cloud");
    await expect(status()).toHaveText(/Pending|Running/);
    fixture.releaseJobExecution();
    await expect(status()).toHaveText("Completed", { timeout: 15_000 });

    // The app is closed and opened again.
    await session.close(true);
    session = await openDesktop(fixture.port, fixture.caPem, "on", session.home);
    await mode(session.page, "Work");
    fixture.refuse("Cloud tasks are unavailable.");
    await openMenu();
    await expect(menu().getByRole("status")).toHaveText("Cloud is not available: Cloud tasks are unavailable.");
    await expect(menu().getByRole("menuitemradio", { name: /^Cloud:/ })).toHaveCount(0);
    fixture.refuse(null);
    await openMenu(); // closes it
    await openMenu();
    await expect(menu().getByRole("menuitem", { name: "Keep this task in reach" })).toContainText("Beta Cloud · Completed");
    await expect(menu().getByRole("status")).toHaveCount(0);
    await menu().getByRole("menuitem", { name: "Keep this task in reach" }).click();
    await expect(view()).toContainText("Completed in Beta Cloud on main.");
    await expect(session.page.getByRole("region", { name: "Resulting diff" })).toContainText("+executed in Beta Cloud on main (branch:main)");
    expect(fixture.executedJobs).toHaveLength(1);
  } finally {
    fixture.releaseJobExecution();
    await session.close();
    await fixture.close();
    fs.rmSync(scratchRoot, { recursive: true, force: true });
  }
});

test("1162 a cloud task older than the newest twenty is found in the menu and opens", async () => {
  const scratchRoot = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-1162-pages-"));
  const fixture = await createCloudFixture(scratchRoot);
  const session = await openDesktop(fixture.port, fixture.caPem, "on");
  const { page } = session;
  const view = page.getByRole("region", { name: "Cloud task" });
  const menu = page.getByRole("menu", { name: "Work in" });
  const tasks = menu.getByRole("menuitem", { name: /task/ });
  const older = menu.getByRole("menuitem", { name: "Show older cloud tasks" });
  try {
    await mode(page, "Work");
    await workIn(session.app, page, fixture.localRepo);
    await folderRead(page);
    await page.locator(".location-chip").click();
    await menu.getByRole("menuitemradio", { name: "Cloud: Beta Cloud" }).click();
    const composer = page.getByRole("textbox", { name: "Message", exact: true });
    await composer.fill("The first task of all");
    await composer.press("Enter");
    fixture.releaseJobExecution();
    await expect(page.getByRole("status", { name: "Cloud task status" })).toHaveText("Completed", { timeout: 15_000 });
    await view.getByRole("button", { name: "New chat" }).click();

    // 44 newer tasks: the first one is on the third page.
    fixture.addFinishedTasks(44);
    await page.locator(".location-chip").click();
    await expect(menu.getByRole("menuitem", { name: "Newer task 44" })).toBeVisible();
    await expect(tasks).toHaveCount(21); // twenty and the row for the older ones
    // A primary that is away for a moment keeps what is shown, and the row to ask again.
    fixture.refuse("Cloud tasks are unavailable.");
    await older.click();
    await expect(menu.getByRole("status")).toHaveText("Earlier cloud tasks could not be read: Cloud tasks are unavailable.");
    await expect(tasks).toHaveCount(21);
    fixture.refuse(null);
    await older.click();
    await expect(tasks).toHaveCount(41);
    await expect(menu.getByRole("status")).toHaveCount(0);
    await older.click();
    await expect(tasks).toHaveCount(45);
    await expect(older).toHaveCount(0);
    await menu.getByRole("menuitem", { name: "The first task of all" }).click();
    await expect(view).toContainText("Completed in Beta Cloud on main.");
  } finally {
    fixture.releaseJobExecution();
    await session.close();
    await fixture.close();
    fs.rmSync(scratchRoot, { recursive: true, force: true });
  }
});

test("896 Cloud then Worktree: the worktree keeps its base and takes the uncommitted changes", async () => {
  const scratchRoot = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-896-wt-"));
  const fixture = await createCloudFixture(scratchRoot);
  const session = await openDesktop(fixture.port, fixture.caPem, "on");

  try {
    await mode(session.page, "Work");
    await workIn(session.app, session.page, fixture.localRepo);
    fs.writeFileSync(path.join(fixture.localRepo, "README.md"), "uncommitted local work\n");

    const chip = session.page.locator(".location-chip");
    const menu = session.page.getByRole("menu", { name: "Work in" });
    const options = session.page.getByLabel("Where the new chat works");
    await chip.click();
    await menu.getByRole("menuitemradio", { name: "Worktree" }).click();
    const base = options.getByRole("combobox", { name: "Base branch" });
    const changes = options.getByRole("checkbox", { name: "uncommitted changes" });
    await expect(base).toHaveValue("");
    await expect(changes).toBeChecked();

    // Look at a cloud choice, name a branch there, and go back without sending.
    await chip.click();
    await menu.getByRole("menuitemradio", { name: "Cloud: Beta Cloud" }).click();
    await options.getByRole("textbox", { name: "Branch" }).fill("cloud-feature");
    await chip.click();
    await menu.getByRole("menuitemradio", { name: "Worktree" }).click();
    await expect(base).toHaveValue("");
    await expect(changes).toBeChecked();

    // The worktree made by the first message is on `main` and carries the uncommitted edit.
    const composer = session.page.getByRole("textbox", { name: "Message", exact: true });
    await composer.fill("Read the README.");
    await composer.press("Enter");
    await expect.poll(() => received(session.home).find((m) => m.method === "thread/start" && !m.params?.ephemeral)?.params?.cwd as string | undefined)
      .toMatch(/[\\/]\.ragon[\\/]worktrees[\\/]/);
    const checkout = received(session.home).find((m) => m.method === "thread/start" && !m.params?.ephemeral)!.params!.cwd as string;
    // Git for Windows checks files out with CRLF line ends by default.
    const inCheckout = (name: string) => fs.readFileSync(path.join(checkout, name), "utf8").replaceAll("\r\n", "\n");
    expect(inCheckout("README.md")).toBe("uncommitted local work\n");
    expect(inCheckout("BRANCH_MARKER.txt")).toBe("branch:main\n");
    expect(fixture.executedJobs).toEqual([]);
  } finally {
    fixture.releaseJobExecution();
    await session.close();
    await fixture.close();
    fs.rmSync(scratchRoot, { recursive: true, force: true });
  }
});

test("896 switch off regression: cloud environments stay absent and cloud submission is refused when remote_sessions is omitted or false", async () => {
  const scratchRoot = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-896-off-"));
  const fixture = await createCloudFixture(scratchRoot);

  try {
    for (const state of ["omitted", "off"] as const) {
      const session = await openDesktop(fixture.port, fixture.caPem, state);
      try {
        await mode(session.page, "Work");
        await workIn(session.app, session.page, fixture.localRepo);

        await session.page.locator(".location-chip").click();
        const locationMenu = session.page.getByRole("menu", { name: "Work in" });
        await expect(locationMenu.getByRole("menuitemradio", { name: "Local" })).toBeVisible();
        await expect(locationMenu.getByRole("menuitemradio", { name: "Worktree" })).toBeVisible();
        await expect(locationMenu.getByRole("menuitemradio", { name: /^Cloud:/ })).toHaveCount(0);

        const refusal = await session.page.evaluate(async () => {
          const bridge = (window as unknown as { electronBridge: { sendMessageFromView: (msg: unknown) => Promise<unknown> } }).electronBridge;
          try {
            await bridge.sendMessageFromView({
              type: "cloud/create",
              environmentId: "env_beta",
              environmentLabel: "Beta Cloud",
              branch: "main",
              prompt: "must be refused",
            });
            return "unexpectedly-allowed";
          } catch (error) {
            return error instanceof Error ? error.message : String(error);
          }
        });
        expect(refusal).toContain("Remote sessions are switched off.");
        expect(fixture.requests).toEqual([]);
        expect(fixture.executedJobs).toEqual([]);
      } finally {
        await session.close();
      }
    }
  } finally {
    fixture.releaseJobExecution();
    await fixture.close();
    fs.rmSync(scratchRoot, { recursive: true, force: true });
  }
});
