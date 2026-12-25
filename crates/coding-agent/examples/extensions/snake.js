import { matchesKey, visibleWidth } from "rusty-tui";
const GAME_WIDTH = 40;
const GAME_HEIGHT = 15;
const TICK_MS = 100;
function createInitialState() {
  const startX = Math.floor(GAME_WIDTH / 2);
  const startY = Math.floor(GAME_HEIGHT / 2);
  return {
    snake: [
      { x: startX, y: startY },
      { x: startX - 1, y: startY },
      { x: startX - 2, y: startY }
    ],
    food: spawnFood([{ x: startX, y: startY }]),
    direction: "right",
    nextDirection: "right",
    score: 0,
    gameOver: false,
    highScore: 0
  };
}
function spawnFood(snake) {
  let food;
  do {
    food = {
      x: Math.floor(Math.random() * GAME_WIDTH),
      y: Math.floor(Math.random() * GAME_HEIGHT)
    };
  } while (snake.some((s) => s.x === food.x && s.y === food.y));
  return food;
}
class SnakeComponent {
  state;
  interval = null;
  onClose;
  onSave;
  tui;
  cachedLines = [];
  cachedWidth = 0;
  version = 0;
  cachedVersion = -1;
  paused;
  constructor(tui, onClose, onSave, savedState) {
    this.tui = tui;
    if (savedState && !savedState.gameOver) {
      this.state = savedState;
      this.paused = true;
    } else {
      this.state = createInitialState();
      if (savedState) {
        this.state.highScore = savedState.highScore;
      }
      this.paused = false;
      this.startGame();
    }
    this.onClose = onClose;
    this.onSave = onSave;
  }
  startGame() {
    this.interval = setInterval(() => {
      if (!this.state.gameOver) {
        this.tick();
        this.version++;
        this.tui.requestRender();
      }
    }, TICK_MS);
  }
  tick() {
    this.state.direction = this.state.nextDirection;
    const head = this.state.snake[0];
    let newHead;
    switch (this.state.direction) {
      case "up":
        newHead = { x: head.x, y: head.y - 1 };
        break;
      case "down":
        newHead = { x: head.x, y: head.y + 1 };
        break;
      case "left":
        newHead = { x: head.x - 1, y: head.y };
        break;
      case "right":
        newHead = { x: head.x + 1, y: head.y };
        break;
    }
    if (newHead.x < 0 || newHead.x >= GAME_WIDTH || newHead.y < 0 || newHead.y >= GAME_HEIGHT) {
      this.state.gameOver = true;
      return;
    }
    if (this.state.snake.some((s) => s.x === newHead.x && s.y === newHead.y)) {
      this.state.gameOver = true;
      return;
    }
    this.state.snake.unshift(newHead);
    if (newHead.x === this.state.food.x && newHead.y === this.state.food.y) {
      this.state.score += 10;
      if (this.state.score > this.state.highScore) {
        this.state.highScore = this.state.score;
      }
      this.state.food = spawnFood(this.state.snake);
    } else {
      this.state.snake.pop();
    }
  }
  handleInput(data) {
    if (this.paused) {
      if (matchesKey(data, "escape") || data === "q" || data === "Q") {
        this.dispose();
        this.onClose();
        return;
      }
      this.paused = false;
      this.startGame();
      return;
    }
    if (matchesKey(data, "escape")) {
      this.dispose();
      this.onSave(this.state);
      this.onClose();
      return;
    }
    if (data === "q" || data === "Q") {
      this.dispose();
      this.onSave(null);
      this.onClose();
      return;
    }
    if (matchesKey(data, "up") || data === "w" || data === "W") {
      if (this.state.direction !== "down") this.state.nextDirection = "up";
    } else if (matchesKey(data, "down") || data === "s" || data === "S") {
      if (this.state.direction !== "up") this.state.nextDirection = "down";
    } else if (matchesKey(data, "right") || data === "d" || data === "D") {
      if (this.state.direction !== "left") this.state.nextDirection = "right";
    } else if (matchesKey(data, "left") || data === "a" || data === "A") {
      if (this.state.direction !== "right") this.state.nextDirection = "left";
    }
    if (this.state.gameOver && (data === "r" || data === "R" || data === " ")) {
      const highScore = this.state.highScore;
      this.state = createInitialState();
      this.state.highScore = highScore;
      this.onSave(null);
      this.version++;
      this.tui.requestRender();
    }
  }
  invalidate() {
    this.cachedWidth = 0;
  }
  render(width) {
    if (width === this.cachedWidth && this.cachedVersion === this.version) {
      return this.cachedLines;
    }
    const lines = [];
    const cellWidth = 2;
    const effectiveWidth = Math.min(GAME_WIDTH, Math.floor((width - 4) / cellWidth));
    const effectiveHeight = GAME_HEIGHT;
    const dim = (s) => `\x1B[2m${s}\x1B[22m`;
    const green = (s) => `\x1B[32m${s}\x1B[0m`;
    const red = (s) => `\x1B[31m${s}\x1B[0m`;
    const yellow = (s) => `\x1B[33m${s}\x1B[0m`;
    const bold = (s) => `\x1B[1m${s}\x1B[22m`;
    const boxWidth = effectiveWidth * cellWidth;
    const boxLine = (content) => {
      const contentLen = visibleWidth(content);
      const padding = Math.max(0, boxWidth - contentLen);
      return dim(" \u2502") + content + " ".repeat(padding) + dim("\u2502");
    };
    lines.push(this.padLine(dim(` \u256D${"\u2500".repeat(boxWidth)}\u256E`), width));
    const scoreText = `Score: ${bold(yellow(String(this.state.score)))}`;
    const highText = `High: ${bold(yellow(String(this.state.highScore)))}`;
    const title = `${bold(green("SNAKE"))} \u2502 ${scoreText} \u2502 ${highText}`;
    lines.push(this.padLine(boxLine(title), width));
    lines.push(this.padLine(dim(` \u251C${"\u2500".repeat(boxWidth)}\u2524`), width));
    for (let y = 0; y < effectiveHeight; y++) {
      let row = "";
      for (let x = 0; x < effectiveWidth; x++) {
        const isHead = this.state.snake[0].x === x && this.state.snake[0].y === y;
        const isBody = this.state.snake.slice(1).some((s) => s.x === x && s.y === y);
        const isFood = this.state.food.x === x && this.state.food.y === y;
        if (isHead) {
          row += green("\u2588\u2588");
        } else if (isBody) {
          row += green("\u2593\u2593");
        } else if (isFood) {
          row += red("\u25C6 ");
        } else {
          row += "  ";
        }
      }
      lines.push(this.padLine(dim(" \u2502") + row + dim("\u2502"), width));
    }
    lines.push(this.padLine(dim(` \u251C${"\u2500".repeat(boxWidth)}\u2524`), width));
    let footer;
    if (this.paused) {
      footer = `${yellow(bold("PAUSED"))} Press any key to continue, ${bold("Q")} to quit`;
    } else if (this.state.gameOver) {
      footer = `${red(bold("GAME OVER!"))} Press ${bold("R")} to restart, ${bold("Q")} to quit`;
    } else {
      footer = `\u2191\u2193\u2190\u2192 or WASD to move, ${bold("ESC")} pause, ${bold("Q")} quit`;
    }
    lines.push(this.padLine(boxLine(footer), width));
    lines.push(this.padLine(dim(` \u2570${"\u2500".repeat(boxWidth)}\u256F`), width));
    this.cachedLines = lines;
    this.cachedWidth = width;
    this.cachedVersion = this.version;
    return lines;
  }
  padLine(line, width) {
    const visibleLen = line.replace(/\x1b\[[0-9;]*m/g, "").length;
    const padding = Math.max(0, width - visibleLen);
    return line + " ".repeat(padding);
  }
  dispose() {
    if (this.interval) {
      clearInterval(this.interval);
      this.interval = null;
    }
  }
}
const SNAKE_SAVE_TYPE = "snake-save";
function stdin_default(pi) {
  pi.registerCommand("snake", {
    description: "Play Snake!",
    handler: async (_args, ctx) => {
      if (ctx.mode !== "tui") {
        ctx.ui.notify("Snake requires interactive mode", "error");
        return;
      }
      const entries = ctx.sessionManager.getEntries();
      let savedState;
      for (let i = entries.length - 1; i >= 0; i--) {
        const entry = entries[i];
        if (entry.type === "custom" && entry.customType === SNAKE_SAVE_TYPE) {
          savedState = entry.data;
          break;
        }
      }
      await ctx.ui.custom((tui, _theme, _kb, done) => {
        return new SnakeComponent(
          tui,
          () => done(void 0),
          (state) => {
            pi.appendEntry(SNAKE_SAVE_TYPE, state);
          },
          savedState
        );
      });
    }
  });
}
export {
  stdin_default as default
};
