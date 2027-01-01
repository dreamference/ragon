// A test that fails is tried again up to two times (`retry: 2` in the three vitest configurations: desktop/ui,
// desktop/electron, ide/vscode). Vitest's own reporters do not name such a test when its file passes in the end,
// so this one does: one line `RETRIED <file> > <test> (<n>)`, with what the first try said. Not part of the app.

type Retried = {
  fullName: string;
  module: { moduleId: string };
  diagnostic(): { retryCount: number } | undefined;
  result(): { state: string; errors?: readonly { message: string }[] };
};

export const retriedTests = {
  onTestCaseResult(test: Retried): void {
    const times = test.diagnostic()?.retryCount ?? 0;
    if (!times) return;
    const file = test.module.moduleId.replaceAll("\\", "/").replace(/^.*\/(?=(?:desktop\/(?:ui|electron)|ide\/vscode)\/)/, "");
    const { state, errors } = test.result();
    const first = errors?.[0]?.message.split("\n")[0].slice(0, 200) ?? "";
    console.log(`RETRIED ${file} > ${test.fullName} (${times})${state === "failed" ? " and failed every time" : ""}: ${first}`);
  },
};
