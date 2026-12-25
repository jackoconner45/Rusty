import {
  Editor,
  Key,
  matchesKey,
  Text,
  visibleWidth,
  wrapTextWithAnsi
} from "rusty-tui";
import { Type } from "typebox";
const OptionSchema = Type.Object({
  label: Type.String({ description: "Display label for the option" }),
  description: Type.Optional(Type.String({ description: "Optional description shown below label" }))
});
const QuestionParams = Type.Object({
  question: Type.String({ description: "The question to ask the user" }),
  options: Type.Array(OptionSchema, { description: "Options for the user to choose from" })
});
function question(pi) {
  pi.registerTool({
    name: "question",
    label: "Question",
    description: "Ask the user a question and let them pick from options. Use when you need user input to proceed.",
    parameters: QuestionParams,
    executionMode: "sequential",
    async execute(_toolCallId, params, _signal, _onUpdate, ctx) {
      if (ctx.mode !== "tui") {
        return {
          content: [{ type: "text", text: "Error: UI not available (running in non-interactive mode)" }],
          details: {
            question: params.question,
            options: params.options.map((o) => o.label),
            answer: null
          }
        };
      }
      if (params.options.length === 0) {
        return {
          content: [{ type: "text", text: "Error: No options provided" }],
          details: { question: params.question, options: [], answer: null }
        };
      }
      const allOptions = [...params.options, { label: "Type something.", isOther: true }];
      const result = await ctx.ui.custom(
        (tui, theme, _kb, done) => {
          let optionIndex = 0;
          let editMode = false;
          let cachedLines;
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
          editor.onSubmit = (value) => {
            const trimmed = value.trim();
            if (trimmed) {
              done({ answer: trimmed, wasCustom: true });
            } else {
              editMode = false;
              editor.setText("");
              refresh();
            }
          };
          function refresh() {
            cachedLines = void 0;
            tui.requestRender();
          }
          function handleInput(data) {
            if (editMode) {
              if (matchesKey(data, Key.escape)) {
                editMode = false;
                editor.setText("");
                refresh();
                return;
              }
              editor.handleInput(data);
              refresh();
              return;
            }
            if (matchesKey(data, Key.up)) {
              optionIndex = Math.max(0, optionIndex - 1);
              refresh();
              return;
            }
            if (matchesKey(data, Key.down)) {
              optionIndex = Math.min(allOptions.length - 1, optionIndex + 1);
              refresh();
              return;
            }
            if (matchesKey(data, Key.enter)) {
              const selected = allOptions[optionIndex];
              if (selected.isOther) {
                editMode = true;
                refresh();
              } else {
                done({ answer: selected.label, wasCustom: false, index: optionIndex + 1 });
              }
              return;
            }
            if (matchesKey(data, Key.escape)) {
              done(null);
            }
          }
          function render(width) {
            if (cachedLines) return cachedLines;
            const lines = [];
            const renderWidth = Math.max(1, width);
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
            addWrappedWithPrefix(" ", theme.fg("text", params.question));
            lines.push("");
            for (let i = 0; i < allOptions.length; i++) {
              const opt = allOptions[i];
              const selected = i === optionIndex;
              const isOther = opt.isOther === true;
              const prefix = selected ? theme.fg("accent", "> ") : "  ";
              const label = `${i + 1}. ${opt.label}${isOther && editMode ? " \u270E" : ""}`;
              const color = selected || isOther && editMode ? "accent" : "text";
              addWrappedWithPrefix(prefix, theme.fg(color, label));
              if (opt.description) {
                addWrappedWithPrefix("     ", theme.fg("muted", opt.description));
              }
            }
            if (editMode) {
              lines.push("");
              addWrappedWithPrefix(" ", theme.fg("muted", "Your answer:"));
              for (const line of editor.render(Math.max(1, renderWidth - 2))) {
                lines.push(` ${line}`);
              }
            }
            lines.push("");
            if (editMode) {
              addWrappedWithPrefix(" ", theme.fg("dim", "Enter to submit \u2022 Esc to go back"));
            } else {
              addWrappedWithPrefix(" ", theme.fg("dim", "\u2191\u2193 navigate \u2022 Enter to select \u2022 Esc to cancel"));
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
        }
      );
      const simpleOptions = params.options.map((o) => o.label);
      if (!result) {
        return {
          content: [{ type: "text", text: "User cancelled the selection" }],
          details: { question: params.question, options: simpleOptions, answer: null }
        };
      }
      if (result.wasCustom) {
        return {
          content: [{ type: "text", text: `User wrote: ${result.answer}` }],
          details: {
            question: params.question,
            options: simpleOptions,
            answer: result.answer,
            wasCustom: true
          }
        };
      }
      return {
        content: [{ type: "text", text: `User selected: ${result.index}. ${result.answer}` }],
        details: {
          question: params.question,
          options: simpleOptions,
          answer: result.answer,
          wasCustom: false
        }
      };
    },
    renderCall(args, theme, _context) {
      let text = theme.fg("toolTitle", theme.bold("question ")) + theme.fg("muted", args.question);
      const opts = Array.isArray(args.options) ? args.options : [];
      if (opts.length) {
        const labels = opts.map((o) => o.label);
        const numbered = [...labels, "Type something."].map((o, i) => `${i + 1}. ${o}`);
        text += `
${theme.fg("dim", `  Options: ${numbered.join(", ")}`)}`;
      }
      return new Text(text, 0, 0);
    },
    renderResult(result, _options, theme, _context) {
      const details = result.details;
      if (!details) {
        const text = result.content[0];
        return new Text(text?.type === "text" ? text.text : "", 0, 0);
      }
      if (details.answer === null) {
        return new Text(theme.fg("warning", "Cancelled"), 0, 0);
      }
      if (details.wasCustom) {
        return new Text(
          theme.fg("success", "\u2713 ") + theme.fg("muted", "(wrote) ") + theme.fg("accent", details.answer),
          0,
          0
        );
      }
      const idx = details.options.indexOf(details.answer) + 1;
      const display = idx > 0 ? `${idx}. ${details.answer}` : details.answer;
      return new Text(theme.fg("success", "\u2713 ") + theme.fg("accent", display), 0, 0);
    }
  });
}
export {
  question as default
};
