import {
  CURSOR_MARKER,
  decodePrintableKey,
  matchesKey,
  renderFakeCursor,
  visibleWidth
} from "rusty-tui";
function stdin_default(pi) {
  pi.registerCommand("overlay-test", {
    description: "Test overlay rendering with edge cases",
    handler: async (_args, ctx) => {
      const result = await ctx.ui.custom(
        (_tui, theme, _keybindings, done) => new OverlayTestComponent(theme, done),
        { overlay: true }
      );
      if (result) {
        const msg = result.query ? `${result.action}: "${result.query}"` : result.action;
        ctx.ui.notify(msg, "info");
      }
    }
  });
}
class OverlayTestComponent {
  width = 70;
  /** Focusable interface - set by TUI when focus changes */
  focused = false;
  selected = 0;
  items = [
    { label: "Search", hasInput: true, text: "", cursor: 0 },
    { label: "Run", hasInput: true, text: "", cursor: 0 },
    { label: "Settings", hasInput: false, text: "", cursor: 0 },
    { label: "Cancel", hasInput: false, text: "", cursor: 0 }
  ];
  theme;
  done;
  constructor(theme, done) {
    this.theme = theme;
    this.done = done;
  }
  handleInput(data) {
    if (matchesKey(data, "escape")) {
      this.done(void 0);
      return;
    }
    const current = this.items[this.selected];
    if (matchesKey(data, "return")) {
      this.done({ action: current.label, query: current.hasInput ? current.text : void 0 });
      return;
    }
    if (matchesKey(data, "up")) {
      this.selected = Math.max(0, this.selected - 1);
    } else if (matchesKey(data, "down")) {
      this.selected = Math.min(this.items.length - 1, this.selected + 1);
    } else if (current.hasInput) {
      if (matchesKey(data, "backspace")) {
        if (current.cursor > 0) {
          current.text = current.text.slice(0, current.cursor - 1) + current.text.slice(current.cursor);
          current.cursor--;
        }
      } else if (matchesKey(data, "left")) {
        current.cursor = Math.max(0, current.cursor - 1);
      } else if (matchesKey(data, "right")) {
        current.cursor = Math.min(current.text.length, current.cursor + 1);
      } else {
        const printable = decodePrintableKey(data) ?? (data.length === 1 && data.charCodeAt(0) >= 32 ? data : void 0);
        if (printable !== void 0) {
          current.text = current.text.slice(0, current.cursor) + printable + current.text.slice(current.cursor);
          current.cursor += printable.length;
        }
      }
    }
  }
  render(_width) {
    const w = this.width;
    const th = this.theme;
    const innerW = w - 2;
    const lines = [];
    const pad = (s, len) => {
      const vis = visibleWidth(s);
      return s + " ".repeat(Math.max(0, len - vis));
    };
    const row = (content) => th.fg("border", "\u2502") + pad(content, innerW) + th.fg("border", "\u2502");
    lines.push(th.fg("border", `\u256D${"\u2500".repeat(innerW)}\u256E`));
    lines.push(row(` ${th.fg("accent", "\u{1F9EA} Overlay Test")}`));
    lines.push(row(""));
    lines.push(row(` ${th.fg("dim", "\u2500\u2500\u2500 Edge Cases (borders should align) \u2500\u2500\u2500")}`));
    lines.push(row(` Wide: ${th.fg("warning", "\u4E2D\u6587\u65E5\u672C\u8A9E\uD55C\uAE00\u30C6\u30B9\u30C8\u6F22\u5B57\u7E41\u9AD4\u7B80\u4F53\u3072\u3089\u304C\u306A\u30AB\u30BF\u30AB\u30CA\uAC00\uB098\uB2E4\uB77C\uB9C8\uBC14")}`));
    lines.push(
      row(
        ` Styled: ${th.fg("error", "RED")} ${th.fg("success", "GREEN")} ${th.fg("warning", "YELLOW")} ${th.fg("accent", "ACCENT")} ${th.fg("dim", "DIM")} ${th.fg("error", "more")} ${th.fg("success", "colors")}`
      )
    );
    lines.push(row(" Emoji: \u{1F468}\u200D\u{1F469}\u200D\u{1F467}\u200D\u{1F466} \u{1F1EF}\u{1F1F5} \u{1F680} \u{1F4BB} \u{1F389} \u{1F525} \u{1F600} \u{1F3AF} \u{1F31F} \u{1F4A1} \u{1F3A8} \u{1F527} \u{1F4E6} \u{1F3C6} \u{1F308} \u{1F3AA} \u{1F3AD} \u{1F3AC} \u{1F3AE} \u{1F3B2}"));
    lines.push(row(""));
    lines.push(row(` ${th.fg("dim", "\u2500\u2500\u2500 Actions \u2500\u2500\u2500")}`));
    for (let i = 0; i < this.items.length; i++) {
      const item = this.items[i];
      const isSelected = i === this.selected;
      const prefix = isSelected ? " \u25B6 " : "   ";
      let content;
      if (item.hasInput) {
        const label = isSelected ? th.fg("accent", `${item.label}:`) : th.fg("text", `${item.label}:`);
        let inputDisplay = item.text;
        if (isSelected) {
          const before = inputDisplay.slice(0, item.cursor);
          const cursorChar = item.cursor < inputDisplay.length ? inputDisplay[item.cursor] : " ";
          const after = inputDisplay.slice(item.cursor + 1);
          const marker = this.focused ? CURSOR_MARKER : "";
          inputDisplay = `${before}${marker}${renderFakeCursor(cursorChar)}${after}`;
        }
        content = `${prefix + label} ${inputDisplay}`;
      } else {
        content = prefix + (isSelected ? th.fg("accent", item.label) : th.fg("text", item.label));
      }
      lines.push(row(content));
    }
    lines.push(row(""));
    lines.push(row(` ${th.fg("dim", "\u2191\u2193 navigate \u2022 type to input \u2022 Enter select \u2022 Esc cancel")}`));
    lines.push(th.fg("border", `\u2570${"\u2500".repeat(innerW)}\u256F`));
    return lines;
  }
  invalidate() {
  }
  dispose() {
  }
}
export {
  stdin_default as default
};
