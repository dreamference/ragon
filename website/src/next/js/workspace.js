/* A local sample workspace. Scenario prose comes from the translated document. */
(() => {
  const root = document.getElementById("hero-demo");
  if (!root) return;
  const one = selector => root.querySelector(selector);
  const all = selector => [...root.querySelectorAll(selector)];
  const words = Object.fromEntries([...one("#demo-words").content.querySelectorAll("[data-word]")]
    .map(node => [node.dataset.word, node.textContent]));
  const sessions = {
    test: {
      files: ["src/parser.py", "tests/test_parser.py"],
      patches: [
        "@@ parse_lines(lines)\n  for line in lines:\n-     rows.append(line.strip())\n+     if line.strip():\n+         rows.append(line.strip())",
        "@@ tests/test_parser.py\n+ def test_blank_line():\n+     assert parse_lines(['']) == []"
      ],
      command: "$ pytest tests/test_parser.py",
      failure: "FAILED test_blank_line"
    },
    night: {
      files: ["src/export.py", "tests/test_export.py"],
      patches: [
        "@@ export_rows(lines)\n- return lines.split('\\n')\n+ return [row for row in lines.split('\\n') if row]",
        "@@ tests/test_export.py\n+ def test_trailing_newline():\n+     assert export_rows('one\\n') == ['one']"
      ],
      command: "$ pytest tests/test_export.py",
      failure: "FAILED test_trailing_newline"
    }
  };
  const sources = ["src/parser.py · parse_lines", "tests/test_parser.py · test_blank_line",
    "src/export.py · export_rows"];
  const fresh = () => ({ step: 0, rejected: false, pane: "conversation", file: 0 });
  const work = { test: fresh(), night: fresh() };
  const motion = matchMedia("(prefers-reduced-motion: reduce)");
  let thread = "test", lastWork = "test", question = null, info = "", timer = null;
  let sample = false;

  function select(key, value) {
    for (const button of all(`[data-${key}]`)) {
      button.setAttribute("aria-pressed", String(button.dataset[key] === String(value)));
    }
  }

  function showWork() {
    const current = work[thread];
    const session = sessions[thread];
    const { step, rejected, file, pane } = current;
    const final = step === 2;
    const summary = final && rejected ? words.declined : words[thread + step];
    const command = step === 1 ? "$ git diff --stat" : session.command;
    const output = step === 1 ? session.files.join("\n") : final && !rejected ? "2 passed" : session.failure;
    const shell = `${command}\n${output}`;
    select("pane", pane);
    select("step", step);
    select("file", file);
    one("[data-prompt]").textContent = words[thread + "Prompt"];
    one("[data-reply]").textContent = summary;
    one("[data-output]").textContent = shell;
    one("[data-shell]").textContent = shell;
    all("[data-file]").forEach((button, i) => { button.textContent = session.files[i]; });
    one("[data-diff-code]").textContent = session.patches[file];
    one("[data-verdict]").textContent = final ? (rejected ? words.declined : words.approved)
      : step === 1 ? words.pending : words.none;
    one("[data-decision]").hidden = step !== 1 || !["conversation", "approvals"].includes(pane);
    one("[data-count]").textContent = `${step + 1} / 3`;
    one('[data-player="back"]').disabled = step === 0;
    one('[data-player="next"]').disabled = final;
    one('[data-player="play"]').textContent = timer === null ? words.play : words.pause;
  }

  function render() {
    const asking = thread === "code";
    const view = asking ? "ask" : work[thread].pane;
    select("thread", thread);
    select("mode", asking ? "ask" : "work");
    one("[data-heading]").textContent = one(`[data-thread="${thread}"]`).textContent;
    for (const node of all("[data-work]")) node.hidden = asking;
    for (const node of all("[data-view]")) node.hidden = node.dataset.view !== view;
    one("[data-decision]").hidden = true;
    const popup = one("#demo-info");
    popup.hidden = !info;
    popup.textContent = words[info] || "";
    all("[data-info]").forEach(b => b.setAttribute("aria-expanded", String(b.dataset.info === info)));
    if (!asking) {
      showWork();
      return;
    }
    select("question", question);
    one(".demo-answer").hidden = question === null;
    if (question !== null) {
      one("[data-answer]").textContent = words["a" + question];
      one("[data-source]").textContent = sources[question];
    }
    one("[data-sample]").hidden = !sample;
    one('.demo-form button').disabled = !one(".demo-form input").value.trim();
  }

  function pause() {
    clearTimeout(timer);
    timer = null;
  }

  function play() {
    pause();
    const current = work[thread];
    if (current.step === 2) {
      current.step = 0;
      current.rejected = false;
    }
    timer = setTimeout(() => {
      timer = null;
      current.step++;
      if (current.step === 1) play();
      render();
    }, 5500);
  }

  function seek(step) {
    const current = work[thread];
    current.step = Math.max(0, Math.min(2, step));
    if (current.step < 2) current.rejected = false;
  }

  function openThread(name) {
    thread = name;
    if (name !== "code") lastWork = name;
    info = "";
    one(".demo-desk").scrollTop = 0;
  }

  const actions = {
    thread: openThread,
    mode: value => openThread(value === "work" ? lastWork : "code"),
    pane: value => { work[thread].pane = value; },
    step: value => seek(Number(value)),
    choice: value => {
      work[thread].rejected = value === "reject";
      seek(2);
      work[thread].pane = "conversation";
    },
    file: value => { work[thread].file = Number(value); },
    info: value => { info = info === value ? "" : value; },
    question: value => {
      question = Number(value);
      sample = false;
      one(".demo-form input").value = "";
    },
    reset: () => {
      Object.assign(work, { test: fresh(), night: fresh() });
      openThread("test");
      question = null;
      sample = false;
      one(".demo-form input").value = "";
    }
  };

  function transport(action, wasPlaying) {
    if (action === "back" || action === "next") {
      seek(work[thread].step + (action === "back" ? -1 : 1));
    } else if (action === "replay") {
      seek(0);
      work[thread].pane = "conversation";
      play();
    } else if (!wasPlaying) play();
  }

  // A click anywhere on the page ends the introductory playback. Remember the
  // old play state until the click reaches the transport's own handler.
  let playingAtClick = false;
  document.addEventListener("click", () => {
    playingAtClick = timer !== null;
    if (playingAtClick) { pause(); render(); }
  }, true);
  root.addEventListener("click", event => {
    const button = event.target.closest("button");
    if (!button) return;
    if (button.dataset.player) transport(button.dataset.player, playingAtClick);
    else for (const [key, apply] of Object.entries(actions)) {
      if (key in button.dataset) { apply(button.dataset[key]); break; }
    }
    render();
    if (button.dataset.choice) one("[data-heading]").focus({ preventScroll: true });
  });
  const input = one(".demo-form input");
  input.addEventListener("input", () => {
    sample = false;
    one("[data-sample]").hidden = true;
    one(".demo-form button").disabled = !input.value.trim();
  });
  one(".demo-form").addEventListener("submit", event => {
    event.preventDefault();
    if (!input.value.trim()) return;
    const match = all("[data-question]").find(b => b.textContent === input.value.trim());
    if (match) actions.question(match.dataset.question);
    else {
      question = null;
      sample = true;
      input.value = "";
    }
    render();
  });
  root.addEventListener("keydown", event => {
    if (thread === "code" || !["ArrowLeft", "ArrowRight"].includes(event.key)) return;
    event.preventDefault();
    pause();
    const forward = getComputedStyle(root).direction === "rtl" ? "ArrowLeft" : "ArrowRight";
    seek(work[thread].step + (event.key === forward ? 1 : -1));
    render();
  });
  motion.addEventListener("change", () => {
    if (motion.matches) { pause(); render(); }
  });
  one("[data-static]").hidden = true;
  root.dataset.ready = "";
  if (!motion.matches) play();
  render();
})();
