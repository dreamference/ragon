// Watch a negative case for the full quiet window, including delayed notices.
export async function assertQuiet(read, pause, until, now = Date.now) {
  do {
    if (await read()) throw new Error("the update notice appeared during a quiet case");
    if (now() >= until) return;
    await pause();
  } while (true);
}
