// Tracker #28: the pull-request tab on the PACKAGED app with the REAL GitHub CLI. phase3.e2e.ts answers with
// a script that takes any flag. Here the machine's own `gh` parses the command, builds its request and decodes
// the answer; only GitHub is ours, on loopback: `gh` speaks plain HTTP to the host `github.localhost`, which
// HTTP_PROXY sends to this spec's server. Nothing reaches the network.
//   RAGON_REAL_E2E=1 npm run e2e -- real-app-pull-requests     (RAGON_REAL_GH names another `gh`)
import { expect, test } from "@playwright/test";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { programOnPath } from "../src/platform";
import { closeDriven, launchOverCdp, type DrivenApp } from "./debug-port";
import { appEnv, openWorkChat, packagedExe, welcomedWithChat, type SeededChat } from "./real-app-session";
import { startStub, type Stub } from "./real-stub";

test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

const TOKEN = "the-users-own-sign-in";
const DIFF = `diff --git a/greeting.txt b/greeting.txt
--- a/greeting.txt
+++ b/greeting.txt
@@ -1 +1,2 @@
 hello
+hello again
`;
const page = <T>(nodes: T[]) => ({ nodes, totalCount: nodes.length, pageInfo: { hasNextPage: false, endCursor: "" } });
const PULL = {
  id: "PR_12", number: 12, title: "Greet twice", body: "Says hello **again**.", state: "OPEN", isDraft: false,
  author: { login: "ada", id: "U_1", name: "Ada" }, headRefName: "greet-twice", baseRefName: "main",
  additions: 1, deletions: 0, changedFiles: 1, reviewDecision: "REVIEW_REQUIRED", updatedAt: "2015-10-18T09:00:00Z",
  url: "https://github.localhost/acme/fetcher/pull/12",
  statusCheckRollup: { nodes: [{ commit: { statusCheckRollup: { contexts: page([
    { __typename: "CheckRun", name: "unit tests", status: "COMPLETED", conclusion: "FAILURE" },
    { __typename: "CheckRun", name: "lint", status: "COMPLETED", conclusion: "SUCCESS" },
  ]) } } }] },
  comments: page([{ id: "C_1", author: { login: "brin" }, body: "Why twice?", createdAt: "2015-10-18T10:00:00Z", url: "" }]),
  reviews: page([{ id: "R_1", author: { login: "cleo" }, body: "Fine by me.", state: "APPROVED", submittedAt: "2015-10-18T11:00:00Z" }]),
};

interface Asked {
  query: string;
  variables: Record<string, unknown>;
  authorization: string;
}

/** GitHub's side of the calls the tab makes, and what `gh` asked it. */
async function startGitHub(): Promise<{ url: string; asked: Asked[]; others: string[]; close: () => Promise<void> }> {
  const asked: Asked[] = [];
  const others: string[] = [];
  const answer = (query: string): object => {
    // `gh` asks which kinds of search there are before it searches.
    if (query.includes('__type(name: "SearchType")')) return { SearchType: { enumValues: [{ name: "ISSUE" }, { name: "REPOSITORY" }] } };
    if (query.includes("addPullRequestReview")) return { addPullRequestReview: { clientMutationId: "" } };
    if (query.includes("createPullRequest")) return { createPullRequest: { pullRequest: { id: "PR_16", url: "https://github.localhost/acme/fetcher/pull/16" } } };
    if (query.includes("pullRequest(number:")) return { repository: { pullRequest: PULL } };
    const repository = {
      id: "REPO_1", databaseId: 1, name: "fetcher", owner: { login: "acme" }, viewerPermission: "WRITE", hasIssuesEnabled: true,
      defaultBranchRef: { name: "main", target: { oid: "" } }, parent: null, mergeCommitAllowed: true, rebaseMergeAllowed: true, squashMergeAllowed: true,
      pullRequests: page(query.includes("PullRequestForBranch") ? [] : [PULL]),
    };
    return { repository, search: { ...page([PULL]), issueCount: 1 }, viewer: { login: "ada" } };
  };
  const server = http.createServer((request, response) => {
    let body = "";
    request.on("data", (chunk) => (body += chunk));
    request.on("end", () => {
      const { pathname } = new URL(request.url ?? "/", "http://api.github.localhost");
      if (pathname === "/graphql") {
        const { query, variables } = JSON.parse(body) as Asked;
        asked.push({ query, variables: variables ?? {}, authorization: request.headers.authorization ?? "" });
        response.setHeader("Content-Type", "application/json");
        return response.end(JSON.stringify({ data: answer(query) }));
      }
      if (pathname === "/repos/acme/fetcher/pulls/12" && String(request.headers.accept).includes("diff")) return response.end(DIFF);
      others.push(`${request.method} ${request.url}`);
      response.statusCode = 404;
      response.end("{}");
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return { url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`, asked, others, close: () => new Promise((resolve) => server.close(() => resolve())) };
}

let app: DrivenApp | null = null;
let stub: Stub | null = null;
let github: Awaited<ReturnType<typeof startGitHub>> | null = null;
let bin = "";

test.afterEach(async () => {
  await closeDriven(app);
  await stub?.close();
  await github?.close();
  if (bin) fs.rmSync(bin, { recursive: true, force: true });
  [app, stub, github, bin] = [null, null, null, ""];
});

test("the pull-request tab lists, opens, reviews and creates through the machine's own gh", async () => {
  test.setTimeout(240_000);
  const gh = process.env.RAGON_REAL_GH || programOnPath("gh");
  if (!gh) throw new Error("no gh on PATH (RAGON_REAL_GH names one)");
  stub = await startStub("pong");
  github = await startGitHub();
  const { asked, others } = github;
  // The `gh` the app finds on PATH: the real one, signed in to our GitHub.
  bin = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-e2e-gh-"));
  fs.writeFileSync(path.join(bin, "gh"), `#!/bin/sh
export HTTP_PROXY=${github.url} GH_HOST=github.localhost GH_TOKEN=${TOKEN} GH_CONFIG_DIR=${bin}/config
exec "${gh}" "$@"
`, { mode: 0o755 });

  let chat!: SeededChat;
  const env = { ...appEnv(stub.url), PATH: `${bin}${path.delimiter}${process.env.PATH}` };
  app = await launchOverCdp(packagedExe(), env, 90_000, (home) => {
    chat = welcomedWithChat(home);
    const git = (...args: string[]) => execFileSync("git", ["-C", chat.repo, ...args], { stdio: "ignore" });
    git("remote", "add", "origin", "https://github.localhost/acme/fetcher.git");
    git("checkout", "-q", "-b", "greet-more");
    // Pushed, as far as this checkout knows: `gh pr create` refuses a branch it would have to push.
    git("update-ref", "refs/remotes/origin/greet-more", "HEAD");
    git("branch", "--set-upstream-to=origin/greet-more");
  });
  const window = app.page;
  await openWorkChat(window, stub.url, chat);
  await window.keyboard.press("ControlOrMeta+,");
  const settings = window.getByRole("region", { name: "Settings" });
  await settings.getByRole("button", { name: "Git" }).click();
  await settings.getByRole("checkbox", { name: /A pull-request tab/ }).check();
  await window.keyboard.press("Escape");
  await window.getByRole("button", { name: "Pull requests" }).click();
  const tab = window.getByRole("tabpanel", { name: "Pull requests" });

  // The inbox it opens on is a search as the signed-in user; All open is the repository's list.
  const row = tab.getByRole("list", { name: "Pull requests" }).getByRole("button", { name: /Greet twice/ });
  await expect(row).toContainText("#12");
  await expect(row).toContainText("ada · greet-twice · review required");
  expect(JSON.stringify(asked.map(({ variables }) => variables))).toMatch(/repo:acme\/fetcher.*review-requested:@me|review-requested:@me.*repo:acme\/fetcher/);
  await tab.getByRole("button", { name: "All open" }).click();
  await expect.poll(() => asked.some(({ query }) => query.includes("query PullRequestList("))).toBe(true);
  await row.click();

  const detail = tab.getByRole("region", { name: "Pull request #12" });
  await expect(detail.locator(".pr-body")).toHaveText("Says hello again.");
  await expect(detail.getByRole("list", { name: "Checks" }).getByRole("listitem")).toHaveText([/failed unit tests/, /passed lint/]);
  await expect(detail.getByRole("list", { name: "Comments and reviews" }).getByRole("listitem")).toHaveText([/brin commented.*Why twice\?/s, /cleo approved.*Fine by me\./s]);
  await expect(detail.locator(".review-file .file-name")).toHaveText("greeting.txt");
  await expect(detail.locator(".code.add")).toContainText("hello again");

  window.on("dialog", (dialog) => void dialog.accept());
  await detail.getByRole("textbox", { name: "Your review" }).fill("Once is enough.");
  await detail.getByRole("button", { name: "Request changes" }).click();
  const sent = (mutation: string) => asked.filter(({ query }) => query.includes(mutation)).map(({ variables }) => variables.input);
  await expect.poll(() => sent("addPullRequestReview")).toEqual([expect.objectContaining({ pullRequestId: "PR_12", event: "REQUEST_CHANGES", body: "Once is enough." })]);

  await tab.getByRole("button", { name: "Create pull request" }).click();
  const form = tab.getByRole("region", { name: "Create a pull request" });
  await form.getByRole("textbox", { name: "Title" }).fill("Greet more");
  await form.getByRole("textbox", { name: "Description" }).fill("A third hello.");
  await form.getByRole("textbox", { name: "Base branch" }).fill("main");
  await form.getByRole("checkbox", { name: "A draft" }).check();
  await form.getByRole("button", { name: "Create", exact: true }).click();
  await expect(window.getByText("Pull request created: https://github.localhost/acme/fetcher/pull/16")).toBeVisible({ timeout: 30_000 });
  expect(sent("createPullRequest")).toEqual([expect.objectContaining({ title: "Greet more", body: "A third hello.", baseRefName: "main", headRefName: "greet-more", draft: true })]);

  expect([...new Set(asked.map(({ authorization }) => authorization))]).toEqual([`token ${TOKEN}`]);
  expect(others, "calls this GitHub does not know").toEqual([]);
});
