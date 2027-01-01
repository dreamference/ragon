/** The little of IndexedDB that prefs.ts uses, as one origin's pages share it: read-write transactions take turns. */
export function fakeIndexedDb(scheduleOpen = (open: () => void) => { setTimeout(open); }) {
  const data = new Map<string, unknown>();
  let turn: Promise<unknown> = Promise.resolve();
  let created = false;
  type Request = { result?: unknown; onsuccess?: () => void; onupgradeneeded?: () => void };

  function transaction() {
    const steps: (() => void)[] = [];
    const step = (act: () => unknown) => {
      const request: Request = {};
      steps.push(() => {
        request.result = act();
        request.onsuccess?.();
      });
      return request;
    };
    const running: { oncomplete?: () => void; objectStore: (name: string) => object } = {
      objectStore: (name) => ({
        get: (key: string) => step(() => data.get(`${name}/${key}`)),
        put: (value: unknown, key: string) => step(() => void data.set(`${name}/${key}`, value)),
      }),
    };
    turn = turn.then(() => new Promise<void>((done) => setTimeout(() => {
      for (let i = 0; i < steps.length; i += 1) steps[i]();
      running.oncomplete?.();
      done();
    })));
    return running;
  }

  const database = { createObjectStore: () => { created = true; }, transaction, close: () => {} };
  return {
    open() {
      const request: Request = {};
      scheduleOpen(() => {
        request.result = database;
        if (!created) request.onupgradeneeded?.();
        request.onsuccess?.();
      });
      return request;
    },
  };
}
