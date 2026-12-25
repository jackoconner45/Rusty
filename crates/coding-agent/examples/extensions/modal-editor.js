import { CustomEditor } from "rusty-coding-agent";
import { matchesKey, truncateToWidth, visibleWidth } from "rusty-tui";
const NORMAL_KEYS = {
  h: "\x1B[D",
  // left
  j: "\x1B[B",
  // down
  k: "\x1B[A",
  // up
  l: "\x1B[C",
  // right
  "0": "",
  // line start
  $: "",
  // line end
  x: "\x1B[3~",
  // delete char
  i: null,
  // insert mode
  a: null
  // append (insert + right)
};
class ModalEditor extends CustomEditor {
  mode = "insert";
  handleInput(data) {
    if (matchesKey(data, "escape")) {
      if (this.mode === "insert") {
        this.mode = "normal";
      } else {
        super.handleInput(data);
      }
      return;
    }
    if (this.mode === "insert") {
      super.handleInput(data);
      return;
    }
    if (data in NORMAL_KEYS) {
      const seq = NORMAL_KEYS[data];
      if (data === "i") {
        this.mode = "insert";
      } else if (data === "a") {
        this.mode = "insert";
        super.handleInput("\x1B[C");
      } else if (seq) {
        super.handleInput(seq);
      }
      return;
    }
    if (data.length === 1 && data.charCodeAt(0) >= 32) return;
    super.handleInput(data);
  }
  render(width) {
    const lines = super.render(width);
    if (lines.length === 0) return lines;
    const label = this.mode === "normal" ? " NORMAL " : " INSERT ";
    const last = lines.length - 1;
    if (visibleWidth(lines[last]) >= label.length) {
      lines[last] = truncateToWidth(lines[last], width - label.length, "") + label;
    }
    return lines;
  }
}
function stdin_default(pi) {
  pi.on("session_start", (_event, ctx) => {
    ctx.ui.setEditorComponent((tui, theme, kb) => new ModalEditor(tui, theme, kb));
  });
}
export {
  stdin_default as default
};
