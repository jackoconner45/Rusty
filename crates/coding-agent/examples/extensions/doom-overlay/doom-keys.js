const DoomKeys = {
  KEY_RIGHTARROW: 174,
  KEY_LEFTARROW: 172,
  KEY_UPARROW: 173,
  KEY_DOWNARROW: 175,
  KEY_STRAFE_L: 160,
  KEY_STRAFE_R: 161,
  KEY_USE: 162,
  KEY_FIRE: 163,
  KEY_ESCAPE: 27,
  KEY_ENTER: 13,
  KEY_TAB: 9,
  KEY_F1: 128 + 59,
  KEY_F2: 128 + 60,
  KEY_F3: 128 + 61,
  KEY_F4: 128 + 62,
  KEY_F5: 128 + 63,
  KEY_F6: 128 + 64,
  KEY_F7: 128 + 65,
  KEY_F8: 128 + 66,
  KEY_F9: 128 + 67,
  KEY_F10: 128 + 68,
  KEY_F11: 128 + 87,
  KEY_F12: 128 + 88,
  KEY_BACKSPACE: 127,
  KEY_PAUSE: 255,
  KEY_EQUALS: 61,
  KEY_MINUS: 45,
  KEY_RSHIFT: 128 + 54,
  KEY_RCTRL: 128 + 29,
  KEY_RALT: 128 + 56
};
import { Key, matchesKey, parseKey } from "rusty-tui";
function mapKeyToDoom(data) {
  if (matchesKey(data, Key.up)) return [DoomKeys.KEY_UPARROW];
  if (matchesKey(data, Key.down)) return [DoomKeys.KEY_DOWNARROW];
  if (matchesKey(data, Key.right)) return [DoomKeys.KEY_RIGHTARROW];
  if (matchesKey(data, Key.left)) return [DoomKeys.KEY_LEFTARROW];
  if (data === "w" || matchesKey(data, "w")) return [DoomKeys.KEY_UPARROW];
  if (data === "W" || matchesKey(data, Key.shift("w"))) return [DoomKeys.KEY_UPARROW, DoomKeys.KEY_RSHIFT];
  if (data === "s" || matchesKey(data, "s")) return [DoomKeys.KEY_DOWNARROW];
  if (data === "S" || matchesKey(data, Key.shift("s"))) return [DoomKeys.KEY_DOWNARROW, DoomKeys.KEY_RSHIFT];
  if (data === "a" || matchesKey(data, "a")) return [DoomKeys.KEY_STRAFE_L];
  if (data === "A" || matchesKey(data, Key.shift("a"))) return [DoomKeys.KEY_STRAFE_L, DoomKeys.KEY_RSHIFT];
  if (data === "d" || matchesKey(data, "d")) return [DoomKeys.KEY_STRAFE_R];
  if (data === "D" || matchesKey(data, Key.shift("d"))) return [DoomKeys.KEY_STRAFE_R, DoomKeys.KEY_RSHIFT];
  if (data === "f" || data === "F" || matchesKey(data, "f") || matchesKey(data, Key.shift("f"))) {
    return [DoomKeys.KEY_FIRE];
  }
  if (data === " " || matchesKey(data, Key.space)) return [DoomKeys.KEY_USE];
  if (matchesKey(data, Key.enter)) return [DoomKeys.KEY_ENTER];
  if (matchesKey(data, Key.escape)) return [DoomKeys.KEY_ESCAPE];
  if (matchesKey(data, Key.tab)) return [DoomKeys.KEY_TAB];
  if (matchesKey(data, Key.backspace)) return [DoomKeys.KEY_BACKSPACE];
  const parsed = parseKey(data);
  if (parsed?.startsWith("ctrl+") && parsed !== "ctrl+c") {
    return [DoomKeys.KEY_FIRE];
  }
  if (data.length === 1 && data.charCodeAt(0) < 32 && data !== "") {
    return [DoomKeys.KEY_FIRE];
  }
  if (data >= "0" && data <= "9") return [data.charCodeAt(0)];
  if (data === "+" || data === "=") return [DoomKeys.KEY_EQUALS];
  if (data === "-") return [DoomKeys.KEY_MINUS];
  if (data === "y" || data === "Y" || matchesKey(data, "y") || matchesKey(data, Key.shift("y"))) {
    return ["y".charCodeAt(0)];
  }
  if (data === "n" || data === "N" || matchesKey(data, "n") || matchesKey(data, Key.shift("n"))) {
    return ["n".charCodeAt(0)];
  }
  if (data.length === 1 && data.charCodeAt(0) >= 32) {
    return [data.toLowerCase().charCodeAt(0)];
  }
  return [];
}
export {
  DoomKeys,
  mapKeyToDoom
};
