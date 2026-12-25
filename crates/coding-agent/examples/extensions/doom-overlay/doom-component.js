import { isKeyRelease } from "rusty-tui";
import { DoomKeys, mapKeyToDoom } from "./doom-keys.js";
function renderHalfBlock(rgba, width, height, targetCols, targetRows) {
  const lines = [];
  const scaleX = width / targetCols;
  const scaleY = height / (targetRows * 2);
  for (let row = 0; row < targetRows; row++) {
    let line = "";
    const srcY1 = Math.floor(row * 2 * scaleY);
    const srcY2 = Math.floor((row * 2 + 1) * scaleY);
    for (let col = 0; col < targetCols; col++) {
      const srcX = Math.floor(col * scaleX);
      const idx1 = (srcY1 * width + srcX) * 4;
      const idx2 = (srcY2 * width + srcX) * 4;
      const r1 = rgba[idx1] ?? 0, g1 = rgba[idx1 + 1] ?? 0, b1 = rgba[idx1 + 2] ?? 0;
      const r2 = rgba[idx2] ?? 0, g2 = rgba[idx2 + 1] ?? 0, b2 = rgba[idx2 + 2] ?? 0;
      line += `\x1B[38;2;${r1};${g1};${b1}m\x1B[48;2;${r2};${g2};${b2}m\u2580`;
    }
    line += "\x1B[0m";
    lines.push(line);
  }
  return lines;
}
class DoomOverlayComponent {
  engine;
  tui;
  interval = null;
  onExit;
  // Opt-in to key release events for smooth movement
  wantsKeyRelease = true;
  constructor(tui, engine, onExit, resume = false) {
    this.tui = tui;
    this.engine = engine;
    this.onExit = onExit;
    if (resume) {
      this.engine.pushKey(true, DoomKeys.KEY_PAUSE);
      this.engine.pushKey(false, DoomKeys.KEY_PAUSE);
    }
    this.startGameLoop();
  }
  startGameLoop() {
    this.interval = setInterval(() => {
      try {
        this.engine.tick();
        this.tui.requestRender();
      } catch {
        this.dispose();
        this.onExit();
      }
    }, 1e3 / 35);
  }
  handleInput(data) {
    if (!isKeyRelease(data) && (data === "q" || data === "Q")) {
      this.engine.pushKey(true, DoomKeys.KEY_PAUSE);
      this.engine.pushKey(false, DoomKeys.KEY_PAUSE);
      this.dispose();
      this.onExit();
      return;
    }
    const doomKeys = mapKeyToDoom(data);
    if (doomKeys.length === 0) return;
    const released = isKeyRelease(data);
    for (const key of doomKeys) {
      this.engine.pushKey(!released, key);
    }
  }
  render(width) {
    const ASPECT_RATIO = 3.2;
    const MIN_HEIGHT = 10;
    const height = Math.max(MIN_HEIGHT, Math.floor(width / ASPECT_RATIO));
    const rgba = this.engine.getFrameRGBA();
    const lines = renderHalfBlock(rgba, this.engine.width, this.engine.height, width, height);
    const footer = " DOOM | Q=Pause | WASD=Move | Shift+WASD=Run | Space=Use | F=Fire | 1-7=Weapons";
    const truncatedFooter = footer.length > width ? footer.slice(0, width) : footer;
    lines.push(`\x1B[2m${truncatedFooter}\x1B[0m`);
    return lines;
  }
  invalidate() {
  }
  dispose() {
    if (this.interval) {
      clearInterval(this.interval);
      this.interval = null;
    }
  }
}
export {
  DoomOverlayComponent
};
