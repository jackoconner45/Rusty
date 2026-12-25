import {
  Editor,
  Key,
  matchesKey,
  Text,
  visibleWidth,
  wrapTextWithAnsi
} from "rusty-tui";
import { Type } from "typebox";
const QuestionOptionSchema = Type.Object({
  value: Type.String({ description: "The value returned when selected" }),
  label: Type.String({ description: "Display label for the option" }),
  description: Type.Optional(Type.String({ description: "Optional description shown below label" }))
});
const QuestionSchema = Type.Object({
  id: Type.String({ description: "Unique identifier for this question" }),
  label: Type.Optional(
    Type.String({
      description: "Short contextual label for tab bar, e.g. 'Scope', 'Priority' (defaults to Q1, Q2)"
    })
  ),
  prompt: Type.String({ description: "The full question text to display" }),
  options: Type.Array(QuestionOptionSchema, { description: "Available options to choose from" }),
  allowOther: Type.Optional(Type.Boolean({ description: "Allow 'Type something' option (default: true)" }))
});
const QuestionnaireParams = Type.Object({
  questions: Type.Array(QuestionSchema, { description: "Questions to ask the user" })
});
function errorResult(message, questions = []) {
  return {
    content: [{ type: "text", text: message }],
    details: { questions, answers: [], cancelled: true }
  };
}
function questionnaire(pi) {
  pi.registerTool({
    name: "questionnaire",
    label: "Questionnaire",
    description: "Ask the user one or more questions. Use for clarifying requirements, getting preferences, or confirming decisions. For single questions, shows a simple option list. For multiple questions, shows a tab-based interface.",
    parameters: QuestionnaireParams,
    async execute(_toolCallId, params, _signal, _onUpdate, ctx) {
      if (ctx.mode !== "tui") {
        return errorResult("Error: UI not available (running in non-interactive mode)");
      }
      if (params.questions.length === 0) {
        return errorResult("Error: No questions provided");
      }
      const questions = params.questions.map((q, i) => ({
        ...q,
        label: q.label || `Q${i + 1}`,
        allowOther: q.allowOther !== false
      }));
      const isMulti = questions.length > 1;
      const totalTabs = questions.length + 1;
      const result = await ctx.ui.custom((tui, theme, _kb, done) => {
        let currentTab = 0;
        let optionIndex = 0;
        let inputMode = false;
        let inputQuestionId = null;
        let cachedLines;
        const answers = /* @__PURE__ */ new Map();
        const editorTheme = {
          borderColor: (s) => theme.fg("accent", s),
          selectList: {
            selectedPrefix: (t) => theme.fg("accent", t),
            selectedText: (t) => theme.fg("accent", t),
            description: (t) => theme.fg("muted", t),
            scrollInfo: (t) => theme.fg("dim", t),
            noMatch: (t) => theme.fg("warning", t)
          }
        };
        const editor = new Editor(tui, editorTheme);
        function refresh() {
          cachedLines = void 0;
          tui.requestRender();
        }
        function submit(cancelled) {
          done({ questions, answers: Array.from(answers.values()), cancelled });
        }
        function currentQuestion() {
          return questions[currentTab];
        }
        function currentOptions() {
          const q = currentQuestion();
          if (!q) return [];
          const opts = [...q.options];
          if (q.allowOther) {
            opts.push({ value: "__other__", label: "Type something.", isOther: true });
          }
          return opts;
        }
        function allAnswered() {
          return questions.every((q) => answers.has(q.id));
        }
        function advanceAfterAnswer() {
          if (!isMulti) {
            submit(false);
            return;
          }
          if (currentTab < questions.length - 1) {
            currentTab++;
          } else {
            currentTab = questions.length;
          }
          optionIndex = 0;
          refresh();
        }
        function saveAnswer(questionId, value, label, wasCustom, index) {
          answers.set(questionId, { id: questionId, value, label, wasCustom, index });
        }
        editor.onSubmit = (value) => {
          if (!inputQuestionId) return;
          const trimmed = value.trim() || "(no response)";
          saveAnswer(inputQuestionId, trimmed, trimmed, true);
          inputMode = false;
          inputQuestionId = null;
          editor.setText("");
          advanceAfterAnswer();
        };
        function handleInput(data) {
          if (inputMode) {
            if (matchesKey(data, Key.escape)) {
              inputMode = false;
              inputQuestionId = null;
              editor.setText("");
              refresh();
              return;
            }
            editor.handleInput(data);
            refresh();
            return;
          }
          const q = currentQuestion();
          const opts = currentOptions();
          if (isMulti) {
            if (matchesKey(data, Key.tab) || matchesKey(data, Key.right)) {
              currentTab = (currentTab + 1) % totalTabs;
              optionIndex = 0;
              refresh();
              return;
            }
            if (matchesKey(data, Key.shift("tab")) || matchesKey(data, Key.left)) {
              currentTab = (currentTab - 1 + totalTabs) % totalTabs;
              optionIndex = 0;
              refresh();
              return;
            }
          }
          if (currentTab === questions.length) {
            if (matchesKey(data, Key.enter) && allAnswered()) {
              submit(false);
            } else if (matchesKey(data, Key.escape)) {
              submit(true);
            }
            return;
          }
          if (matchesKey(data, Key.up)) {
            optionIndex = Math.max(0, optionIndex - 1);
            refresh();
            return;
          }
          if (matchesKey(data, Key.down)) {
            optionIndex = Math.min(opts.length - 1, optionIndex + 1);
            refresh();
            return;
          }
          if (matchesKey(data, Key.enter) && q) {
            const opt = opts[optionIndex];
            if (opt.isOther) {
              inputMode = true;
              inputQuestionId = q.id;
              editor.setText("");
              refresh();
              return;
            }
            saveAnswer(q.id, opt.value, opt.label, false, optionIndex + 1);
            advanceAfterAnswer();
            return;
          }
          if (matchesKey(data, Key.escape)) {
            submit(true);
          }
        }
        function render(width) {
          if (cachedLines) return cachedLines;
          const lines = [];
          const renderWidth = Math.max(1, width);
          const q = currentQuestion();
          const opts = currentOptions();
          function addWrapped(text) {
            lines.push(...wrapTextWithAnsi(text, renderWidth));
          }
          function addWrappedWithPrefix(prefix, text) {
            const prefixWidth = visibleWidth(prefix);
            if (prefixWidth >= renderWidth) {
              addWrapped(prefix + text);
              return;
            }
            const wrapped = wrapTextWithAnsi(text, renderWidth - prefixWidth);
            const continuationPrefix = " ".repeat(prefixWidth);
            for (let i = 0; i < wrapped.length; i++) {
              lines.push(`${i === 0 ? prefix : continuationPrefix}${wrapped[i]}`);
            }
          }
          lines.push(theme.fg("accent", "\u2500".repeat(renderWidth)));
          if (isMulti) {
            const tabs = ["\u2190 "];
            for (let i = 0; i < questions.length; i++) {
              const isActive = i === currentTab;
              const isAnswered = answers.has(questions[i].id);
              const lbl = questions[i].label;
              const box = isAnswered ? "\u25A0" : "\u25A1";
              const color = isAnswered ? "success" : "muted";
              const text = ` ${box} ${lbl} `;
              const styled = isActive ? theme.bg("selectedBg", theme.fg("text", text)) : theme.fg(color, text);
              tabs.push(`${styled} `);
            }
            const canSubmit = allAnswered();
            const isSubmitTab = currentTab === questions.length;
            const submitText = " \u2713 Submit ";
            const submitStyled = isSubmitTab ? theme.bg("selectedBg", theme.fg("text", submitText)) : theme.fg(canSubmit ? "success" : "dim", submitText);
            tabs.push(`${submitStyled} \u2192`);
            addWrappedWithPrefix(" ", tabs.join(""));
            lines.push("");
          }
          function renderOptions() {
            for (let i = 0; i < opts.length; i++) {
              const opt = opts[i];
              const selected = i === optionIndex;
              const isOther = opt.isOther === true;
              const prefix = selected ? theme.fg("accent", "> ") : "  ";
              const label = `${i + 1}. ${opt.label}${isOther && inputMode ? " \u270E" : ""}`;
              const color = selected || isOther && inputMode ? "accent" : "text";
              addWrappedWithPrefix(prefix, theme.fg(color, label));
              if (opt.description) {
                addWrappedWithPrefix("     ", theme.fg("muted", opt.description));
              }
            }
          }
          if (inputMode && q) {
            addWrappedWithPrefix(" ", theme.fg("text", q.prompt));
            lines.push("");
            renderOptions();
            lines.push("");
            addWrappedWithPrefix(" ", theme.fg("muted", "Your answer:"));
            for (const line of editor.render(Math.max(1, renderWidth - 2))) {
              lines.push(` ${line}`);
            }
            lines.push("");
            addWrappedWithPrefix(" ", theme.fg("dim", "Enter to submit \u2022 Esc to cancel"));
          } else if (currentTab === questions.length) {
            addWrappedWithPrefix(" ", theme.fg("accent", theme.bold("Ready to submit")));
            lines.push("");
            for (const question of questions) {
              const answer = answers.get(question.id);
              if (answer) {
                const prefix = answer.wasCustom ? "(wrote) " : "";
                const summary = `${theme.fg("muted", `${question.label}: `)}${theme.fg("text", prefix + answer.label)}`;
                addWrappedWithPrefix(" ", summary);
              }
            }
            lines.push("");
            if (allAnswered()) {
              addWrappedWithPrefix(" ", theme.fg("success", "Press Enter to submit"));
            } else {
              const missing = questions.filter((q2) => !answers.has(q2.id)).map((q2) => q2.label).join(", ");
              addWrappedWithPrefix(" ", theme.fg("warning", `Unanswered: ${missing}`));
            }
          } else if (q) {
            addWrappedWithPrefix(" ", theme.fg("text", q.prompt));
            lines.push("");
            renderOptions();
          }
          lines.push("");
          if (!inputMode) {
            const help = isMulti ? "Tab/\u2190\u2192 navigate \u2022 \u2191\u2193 select \u2022 Enter confirm \u2022 Esc cancel" : "\u2191\u2193 navigate \u2022 Enter select \u2022 Esc cancel";
            addWrappedWithPrefix(" ", theme.fg("dim", help));
          }
          lines.push(theme.fg("accent", "\u2500".repeat(renderWidth)));
          cachedLines = lines;
          return lines;
        }
        return {
          render,
          invalidate: () => {
            cachedLines = void 0;
          },
          handleInput
        };
      });
      if (result.cancelled) {
        return {
          content: [{ type: "text", text: "User cancelled the questionnaire" }],
          details: result
        };
      }
      const answerLines = result.answers.map((a) => {
        const qLabel = questions.find((q) => q.id === a.id)?.label || a.id;
        if (a.wasCustom) {
          return `${qLabel}: user wrote: ${a.label}`;
        }
        return `${qLabel}: user selected: ${a.index}. ${a.label}`;
      });
      return {
        content: [{ type: "text", text: answerLines.join("\n") }],
        details: result
      };
    },
    renderCall(args, theme, _context) {
      const qs = args.questions || [];
      const count = qs.length;
      const labels = qs.map((q) => q.label || q.id).join(", ");
      let text = theme.fg("toolTitle", theme.bold("questionnaire "));
      text += theme.fg("muted", `${count} question${count !== 1 ? "s" : ""}`);
      if (labels) {
        text += theme.fg("dim", ` (${labels})`);
      }
      return new Text(text, 0, 0);
    },
    renderResult(result, _options, theme, _context) {
      const details = result.details;
      if (!details) {
        const text = result.content[0];
        return new Text(text?.type === "text" ? text.text : "", 0, 0);
      }
      if (details.cancelled) {
        return new Text(theme.fg("warning", "Cancelled"), 0, 0);
      }
      const lines = details.answers.map((a) => {
        if (a.wasCustom) {
          return `${theme.fg("success", "\u2713 ")}${theme.fg("accent", a.id)}: ${theme.fg("muted", "(wrote) ")}${a.label}`;
        }
        const display = a.index ? `${a.index}. ${a.label}` : a.label;
        return `${theme.fg("success", "\u2713 ")}${theme.fg("accent", a.id)}: ${display}`;
      });
      return new Text(lines.join("\n"), 0, 0);
    }
  });
}
export {
  questionnaire as default
};
