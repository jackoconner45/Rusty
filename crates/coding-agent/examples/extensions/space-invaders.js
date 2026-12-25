import { isKeyRelease, Key, matchesKey, visibleWidth } from "rusty-tui";
const GAME_WIDTH = 60;
const GAME_HEIGHT = 24;
const TICK_MS = 50;
const PLAYER_Y = GAME_HEIGHT - 2;
const ALIEN_ROWS = 5;
const ALIEN_COLS = 11;
const ALIEN_START_Y = 2;
function createShields() {
  const shields = [];
  const shieldPositions = [8, 22, 36, 50];
  for (const x of shieldPositions) {
    shields.push({
      x,
      segments: [
        [true, true, true, true],
        [true, true, true, true],
        [true, false, false, true]
      ]
    });
  }
  return shields;
}
function createAliens() {
  const aliens = [];
  for (let row = 0; row < ALIEN_ROWS; row++) {
    const type = row === 0 ? 2 : row < 3 ? 1 : 0;
    for (let col = 0; col < ALIEN_COLS; col++) {
      aliens.push({
        x: 4 + col * 5,
        y: ALIEN_START_Y + row * 2,
        type,
        alive: true
      });
    }
  }
  return aliens;
}
function createInitialState(highScore = 0, level = 1) {
  return {
    player: { x: Math.floor(GAME_WIDTH / 2), lives: 3 },
    aliens: createAliens(),
    alienDirection: 1,
    alienMoveCounter: 0,
    alienMoveDelay: Math.max(5, 20 - level * 2),
    alienDropping: false,
    bullets: [],
    shields: createShields(),
    score: 0,
    highScore,
    level,
    gameOver: false,
    victory: false,
    alienShootCounter: 0
  };
}
class SpaceInvadersComponent {
  state;
  keys = { left: false, right: false, fire: false };
  interval = null;
  onClose;
  onSave;
  tui;
  cachedLines = [];
  cachedWidth = 0;
  version = 0;
  cachedVersion = -1;
  paused;
  fireCooldown = 0;
  playerMoveCounter = 0;
  // Opt-in to key release events for smooth movement
  wantsKeyRelease = true;
  constructor(tui, onClose, onSave, savedState) {
    this.tui = tui;
    if (savedState && !savedState.gameOver && !savedState.victory) {
      this.state = savedState;
      this.paused = true;
    } else {
      this.state = createInitialState(savedState?.highScore);
      this.paused = false;
      this.startGame();
    }
    this.onClose = onClose;
    this.onSave = onSave;
  }
  startGame() {
    this.interval = setInterval(() => {
      if (!this.state.gameOver && !this.state.victory) {
        this.tick();
        this.version++;
        this.tui.requestRender();
      }
    }, TICK_MS);
  }
  tick() {
    this.playerMoveCounter++;
    if (this.playerMoveCounter >= 2) {
      this.playerMoveCounter = 0;
      if (this.keys.left && this.state.player.x > 2) {
        this.state.player.x--;
      }
      if (this.keys.right && this.state.player.x < GAME_WIDTH - 3) {
        this.state.player.x++;
      }
    }
    if (this.fireCooldown > 0) this.fireCooldown--;
    if (this.keys.fire && this.fireCooldown === 0) {
      const playerBullets = this.state.bullets.filter((b) => b.direction === -1);
      if (playerBullets.length < 2) {
        this.state.bullets.push({ x: this.state.player.x, y: PLAYER_Y - 1, direction: -1 });
        this.fireCooldown = 8;
      }
    }
    this.state.bullets = this.state.bullets.filter((bullet) => {
      bullet.y += bullet.direction;
      return bullet.y >= 0 && bullet.y < GAME_HEIGHT;
    });
    this.state.alienMoveCounter++;
    if (this.state.alienMoveCounter >= this.state.alienMoveDelay) {
      this.state.alienMoveCounter = 0;
      this.moveAliens();
    }
    this.state.alienShootCounter++;
    if (this.state.alienShootCounter >= 30) {
      this.state.alienShootCounter = 0;
      this.alienShoot();
    }
    this.checkCollisions();
    if (this.state.aliens.every((a) => !a.alive)) {
      this.state.victory = true;
    }
  }
  moveAliens() {
    const aliveAliens = this.state.aliens.filter((a) => a.alive);
    if (aliveAliens.length === 0) return;
    if (this.state.alienDropping) {
      for (const alien of aliveAliens) {
        alien.y++;
        if (alien.y >= PLAYER_Y - 1) {
          this.state.gameOver = true;
          return;
        }
      }
      this.state.alienDropping = false;
    } else {
      const minX = Math.min(...aliveAliens.map((a) => a.x));
      const maxX = Math.max(...aliveAliens.map((a) => a.x));
      if (this.state.alienDirection === 1 && maxX >= GAME_WIDTH - 3 || this.state.alienDirection === -1 && minX <= 2) {
        this.state.alienDirection *= -1;
        this.state.alienDropping = true;
      } else {
        for (const alien of aliveAliens) {
          alien.x += this.state.alienDirection;
        }
      }
    }
    const aliveCount = aliveAliens.length;
    if (aliveCount <= 5) {
      this.state.alienMoveDelay = 1;
    } else if (aliveCount <= 10) {
      this.state.alienMoveDelay = 2;
    } else if (aliveCount <= 20) {
      this.state.alienMoveDelay = 3;
    }
  }
  alienShoot() {
    const aliveAliens = this.state.aliens.filter((a) => a.alive);
    if (aliveAliens.length === 0) return;
    const columns = /* @__PURE__ */ new Map();
    for (const alien of aliveAliens) {
      const existing = columns.get(alien.x);
      if (!existing || alien.y > existing.y) {
        columns.set(alien.x, alien);
      }
    }
    const shooters = Array.from(columns.values());
    if (shooters.length > 0 && this.state.bullets.filter((b) => b.direction === 1).length < 3) {
      const shooter = shooters[Math.floor(Math.random() * shooters.length)];
      this.state.bullets.push({ x: shooter.x, y: shooter.y + 1, direction: 1 });
    }
  }
  checkCollisions() {
    const bulletsToRemove = /* @__PURE__ */ new Set();
    for (const bullet of this.state.bullets) {
      if (bullet.direction === -1) {
        for (const alien of this.state.aliens) {
          if (alien.alive && Math.abs(bullet.x - alien.x) <= 1 && bullet.y === alien.y) {
            alien.alive = false;
            bulletsToRemove.add(bullet);
            const points = [10, 20, 30][alien.type];
            this.state.score += points;
            if (this.state.score > this.state.highScore) {
              this.state.highScore = this.state.score;
            }
            break;
          }
        }
      }
      if (bullet.direction === 1) {
        if (Math.abs(bullet.x - this.state.player.x) <= 1 && bullet.y === PLAYER_Y) {
          bulletsToRemove.add(bullet);
          this.state.player.lives--;
          if (this.state.player.lives <= 0) {
            this.state.gameOver = true;
          }
        }
      }
      for (const shield of this.state.shields) {
        const relX = bullet.x - shield.x;
        const relY = bullet.y - (PLAYER_Y - 5);
        if (relX >= 0 && relX < 4 && relY >= 0 && relY < 3) {
          if (shield.segments[relY][relX]) {
            shield.segments[relY][relX] = false;
            bulletsToRemove.add(bullet);
          }
        }
      }
    }
    this.state.bullets = this.state.bullets.filter((b) => !bulletsToRemove.has(b));
  }
  handleInput(data) {
    const released = isKeyRelease(data);
    if (this.paused && !released) {
      if (matchesKey(data, Key.escape) || data === "q" || data === "Q") {
        this.dispose();
        this.onClose();
        return;
      }
      this.paused = false;
      this.startGame();
      return;
    }
    if (!released && matchesKey(data, Key.escape)) {
      this.dispose();
      this.onSave(this.state);
      this.onClose();
      return;
    }
    if (!released && (data === "q" || data === "Q")) {
      this.dispose();
      this.onSave(null);
      this.onClose();
      return;
    }
    if (matchesKey(data, Key.left) || data === "a" || data === "A" || matchesKey(data, "a")) {
      this.keys.left = !released;
    }
    if (matchesKey(data, Key.right) || data === "d" || data === "D" || matchesKey(data, "d")) {
      this.keys.right = !released;
    }
    if (matchesKey(data, Key.space) || data === " " || data === "f" || data === "F" || matchesKey(data, "f")) {
      this.keys.fire = !released;
    }
    if (!released && (this.state.gameOver || this.state.victory)) {
      if (data === "r" || data === "R" || data === " ") {
        const highScore = this.state.highScore;
        const nextLevel = this.state.victory ? this.state.level + 1 : 1;
        this.state = createInitialState(highScore, nextLevel);
        this.keys = { left: false, right: false, fire: false };
        this.onSave(null);
        this.version++;
        this.tui.requestRender();
      }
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
    const dim = (s) => `\x1B[2m${s}\x1B[22m`;
    const green = (s) => `\x1B[32m${s}\x1B[0m`;
    const red = (s) => `\x1B[31m${s}\x1B[0m`;
    const yellow = (s) => `\x1B[33m${s}\x1B[0m`;
    const cyan = (s) => `\x1B[36m${s}\x1B[0m`;
    const magenta = (s) => `\x1B[35m${s}\x1B[0m`;
    const white = (s) => `\x1B[97m${s}\x1B[0m`;
    const bold = (s) => `\x1B[1m${s}\x1B[22m`;
    const boxWidth = GAME_WIDTH;
    const boxLine = (content) => {
      const contentLen = visibleWidth(content);
      const padding = Math.max(0, boxWidth - contentLen);
      return dim(" \u2502") + content + " ".repeat(padding) + dim("\u2502");
    };
    lines.push(this.padLine(dim(` \u256D${"\u2500".repeat(boxWidth)}\u256E`), width));
    const title = `${bold(green("SPACE INVADERS"))}`;
    const scoreText = `Score: ${bold(yellow(String(this.state.score)))}`;
    const highText = `Hi: ${bold(yellow(String(this.state.highScore)))}`;
    const levelText = `Lv: ${bold(cyan(String(this.state.level)))}`;
    const livesText = `${red("\u2665".repeat(this.state.player.lives))}`;
    const header = `${title} \u2502 ${scoreText} \u2502 ${highText} \u2502 ${levelText} \u2502 ${livesText}`;
    lines.push(this.padLine(boxLine(header), width));
    lines.push(this.padLine(dim(` \u251C${"\u2500".repeat(boxWidth)}\u2524`), width));
    for (let y = 0; y < GAME_HEIGHT; y++) {
      let row = "";
      for (let x = 0; x < GAME_WIDTH; x++) {
        let char = " ";
        let colored = false;
        for (const alien of this.state.aliens) {
          if (alien.alive && alien.y === y && Math.abs(alien.x - x) <= 1) {
            const sprites = [
              x === alien.x ? "\u25BC" : "\u2572\u2571"[x < alien.x ? 0 : 1],
              x === alien.x ? "\u25C6" : "\u2571\u2572"[x < alien.x ? 0 : 1],
              x === alien.x ? "\u2606" : "\u25C4\u25BA"[x < alien.x ? 0 : 1]
            ];
            const colors = [green, cyan, magenta];
            char = colors[alien.type](sprites[alien.type]);
            colored = true;
            break;
          }
        }
        if (!colored) {
          for (const shield of this.state.shields) {
            const relX = x - shield.x;
            const relY = y - (PLAYER_Y - 5);
            if (relX >= 0 && relX < 4 && relY >= 0 && relY < 3) {
              if (shield.segments[relY][relX]) {
                char = dim("\u2588");
                colored = true;
              }
              break;
            }
          }
        }
        if (!colored && y === PLAYER_Y && Math.abs(x - this.state.player.x) <= 1) {
          if (x === this.state.player.x) {
            char = white("\u25B2");
          } else {
            char = white("\u2550");
          }
          colored = true;
        }
        if (!colored) {
          for (const bullet of this.state.bullets) {
            if (bullet.x === x && bullet.y === y) {
              char = bullet.direction === -1 ? yellow("\u2502") : red("\u2502");
              colored = true;
              break;
            }
          }
        }
        row += colored ? char : " ";
      }
      lines.push(this.padLine(dim(" \u2502") + row + dim("\u2502"), width));
    }
    lines.push(this.padLine(dim(` \u251C${"\u2500".repeat(boxWidth)}\u2524`), width));
    let footer;
    if (this.paused) {
      footer = `${yellow(bold("PAUSED"))} Press any key to continue, ${bold("Q")} to quit`;
    } else if (this.state.gameOver) {
      footer = `${red(bold("GAME OVER!"))} Press ${bold("R")} to restart, ${bold("Q")} to quit`;
    } else if (this.state.victory) {
      footer = `${green(bold("VICTORY!"))} Press ${bold("R")} for level ${this.state.level + 1}, ${bold("Q")} to quit`;
    } else {
      footer = `\u2190\u2192 or AD to move, ${bold("SPACE")}/F to fire, ${bold("ESC")} pause, ${bold("Q")} quit`;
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
const INVADERS_SAVE_TYPE = "space-invaders-save";
function stdin_default(pi) {
  pi.registerCommand("invaders", {
    description: "Play Space Invaders!",
    handler: async (_args, ctx) => {
      if (ctx.mode !== "tui") {
        ctx.ui.notify("Space Invaders requires interactive mode", "error");
        return;
      }
      const entries = ctx.sessionManager.getEntries();
      let savedState;
      for (let i = entries.length - 1; i >= 0; i--) {
        const entry = entries[i];
        if (entry.type === "custom" && entry.customType === INVADERS_SAVE_TYPE) {
          savedState = entry.data;
          break;
        }
      }
      await ctx.ui.custom((tui, _theme, _kb, done) => {
        return new SpaceInvadersComponent(
          tui,
          () => done(void 0),
          (state) => {
            pi.appendEntry(INVADERS_SAVE_TYPE, state);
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
