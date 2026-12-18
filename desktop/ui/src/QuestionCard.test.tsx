// @vitest-environment happy-dom
// Unit tests for QuestionCard radio choices, OTHER_LABEL free-text field, Answer enablement, and Skip action.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { QuestionCard } from "./QuestionCard";
import { answerOf, OTHER_LABEL, readQuestions } from "./questions";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

function renderCard(params: unknown, onAnswer = vi.fn()) {
  act(() => {
    root.render(<QuestionCard params={params} onAnswer={onAnswer} />);
  });
  return onAnswer;
}

function buttonByText(label: string): HTMLButtonElement {
  const found = Array.from(host.querySelectorAll("button")).find((btn) => btn.textContent?.trim() === label);
  if (!found) {
    throw new Error(`Button not found: ${label}`);
  }
  return found;
}

function radioByLabel(label: string): HTMLInputElement {
  const option = Array.from(host.querySelectorAll("label.question-option")).find(
    (el) => el.querySelector(".question-label")?.textContent === label,
  );
  const input = option?.querySelector<HTMLInputElement>('input[type="radio"]');
  if (!input) {
    throw new Error(`Radio option not found: ${label}`);
  }
  return input;
}

function setInputValue(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")?.set;
  act(() => {
    if (setter) {
      setter.call(input, value);
    } else {
      input.value = value;
    }
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
    input.dispatchEvent(new window.Event("change", { bubbles: true }));
  });
}

describe("QuestionCard", () => {
  it("renders question header, legend text, and radio options with descriptions", () => {
    const params = {
      questions: [
        {
          id: "mode",
          header: "Mode",
          question: "Which build profile should run?",
          isOther: false,
          isSecret: false,
          options: [
            { label: "Fast", description: "Skip optional checks." },
            { label: "Full", description: "Run the entire verification suite." },
          ],
        },
      ],
    };
    renderCard(params);

    const legend = host.querySelector("fieldset.question > legend");
    expect(legend).not.toBeNull();
    expect(legend?.querySelector("strong")?.textContent).toBe("Mode");
    expect(legend?.textContent?.trim()).toBe("Mode Which build profile should run?");

    const options = Array.from(host.querySelectorAll("label.question-option"));
    expect(options).toHaveLength(2);
    expect(options.map((el) => el.querySelector(".question-label")?.textContent)).toEqual(["Fast", "Full"]);
    expect(options.map((el) => el.querySelector(".question-description")?.textContent)).toEqual([
      "Skip optional checks.",
      "Run the entire verification suite.",
    ]);

    const radios = Array.from(host.querySelectorAll<HTMLInputElement>('input[type="radio"]'));
    expect(radios.every((r) => r.name === "question-mode" && !r.checked)).toBe(true);
    expect(host.querySelector('input[type="text"]')).toBeNull();
  });

  it("keeps Answer disabled until all required questions are answered", () => {
    const params = {
      questions: [
        {
          id: "q1",
          header: "Target",
          question: "Pick a target",
          isOther: false,
          isSecret: false,
          options: [
            { label: "Desktop", description: "" },
            { label: "Web", description: "" },
          ],
        },
        {
          id: "q2",
          header: "Note",
          question: "Provide a short summary",
          isOther: false,
          isSecret: false,
          options: null,
        },
      ],
    };
    renderCard(params);

    const answerButton = buttonByText("Answer");
    expect(answerButton.disabled).toBe(true);

    act(() => radioByLabel("Desktop").click());
    expect(radioByLabel("Desktop").checked).toBe(true);
    expect(answerButton.disabled).toBe(true);

    const textInput = host.querySelector<HTMLInputElement>('input[aria-label="Note"]');
    expect(textInput).not.toBeNull();

    setInputValue(textInput!, "   ");
    expect(answerButton.disabled).toBe(true);

    setInputValue(textInput!, "Ready to ship");
    expect(answerButton.disabled).toBe(false);
  });

  it("reveals the free-text input when OTHER_LABEL is selected on an isOther question", () => {
    const params = {
      questions: [
        {
          id: "strategy",
          header: "Strategy",
          question: "How should we proceed?",
          isOther: true,
          isSecret: false,
          options: [{ label: "Retry", description: "Try the step once more." }],
        },
      ],
    };
    const onAnswer = renderCard(params);
    const questions = readQuestions(params);

    expect(host.querySelector('input[type="text"]')).toBeNull();
    const otherRadio = radioByLabel(OTHER_LABEL);
    expect(otherRadio.checked).toBe(false);

    act(() => otherRadio.click());
    expect(otherRadio.checked).toBe(true);

    const otherInput = host.querySelector<HTMLInputElement>('input[aria-label="Your answer to Strategy"]');
    expect(otherInput).not.toBeNull();
    expect(otherInput?.type).toBe("text");
    expect(buttonByText("Answer").disabled).toBe(true);

    setInputValue(otherInput!, "  Use fallback cache  ");
    expect(buttonByText("Answer").disabled).toBe(false);

    act(() => buttonByText("Answer").click());
    expect(onAnswer).toHaveBeenCalledTimes(1);
    expect(onAnswer).toHaveBeenCalledWith(
      answerOf(questions, { strategy: { choice: OTHER_LABEL, text: "  Use fallback cache  " } }),
    );
    expect(onAnswer).toHaveBeenCalledWith({
      answers: {
        strategy: { answers: [OTHER_LABEL, "user_note: Use fallback cache"] },
      },
    });
  });

  it("passes answerOf(questions, drafts) on Answer and empty answerOf(questions, {}) on Skip", () => {
    const params = {
      questions: [
        {
          id: "scope",
          header: "Scope",
          question: "Choose scope",
          isOther: true,
          isSecret: false,
          options: [
            { label: "Unit", description: "Unit tests only." },
            { label: "All", description: "Full suite." },
          ],
        },
        {
          id: "token",
          header: "",
          question: "API passphrase",
          isOther: false,
          isSecret: true,
          options: null,
        },
      ],
    };
    const onAnswer = renderCard(params);
    const questions = readQuestions(params);

    // Skip works immediately even while Answer is disabled, passing empty answers for every question.
    expect(buttonByText("Answer").disabled).toBe(true);
    act(() => buttonByText("Skip").click());
    expect(onAnswer).toHaveBeenCalledTimes(1);
    expect(onAnswer).toHaveBeenLastCalledWith(answerOf(questions, {}));
    expect(onAnswer).toHaveBeenLastCalledWith({
      answers: {
        scope: { answers: [] },
        token: { answers: [] },
      },
    });

    // Fill out both questions (including secret password input) and click Answer.
    act(() => radioByLabel("Unit").click());
    const secretInput = host.querySelector<HTMLInputElement>('input[aria-label="API passphrase"]');
    expect(secretInput).not.toBeNull();
    expect(secretInput?.type).toBe("password");
    setInputValue(secretInput!, "s3cr3t-value");

    expect(buttonByText("Answer").disabled).toBe(false);
    act(() => buttonByText("Answer").click());
    expect(onAnswer).toHaveBeenCalledTimes(2);
    expect(onAnswer).toHaveBeenLastCalledWith(
      answerOf(questions, {
        scope: { choice: "Unit", text: "" },
        token: { choice: null, text: "s3cr3t-value" },
      }),
    );

    // Clicking Skip after filling drafts still passes answerOf(questions, {}) ignoring drafts.
    act(() => buttonByText("Skip").click());
    expect(onAnswer).toHaveBeenCalledTimes(3);
    expect(onAnswer).toHaveBeenLastCalledWith(answerOf(questions, {}));
  });
});
