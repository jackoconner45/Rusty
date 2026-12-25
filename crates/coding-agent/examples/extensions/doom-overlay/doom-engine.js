import { existsSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
class DoomEngine {
  module = null;
  frameBufferPtr = 0;
  initialized = false;
  wadPath;
  _width = 640;
  _height = 400;
  constructor(wadPath) {
    this.wadPath = wadPath;
  }
  get width() {
    return this._width;
  }
  get height() {
    return this._height;
  }
  async init() {
    const __dirname = dirname(fileURLToPath(import.meta.url));
    const buildDir = join(__dirname, "doom", "build");
    const doomJsPath = join(buildDir, "doom.js");
    if (!existsSync(doomJsPath)) {
      throw new Error(`WASM not found at ${doomJsPath}. Run ./doom/build.sh first`);
    }
    const wadData = readFileSync(this.wadPath);
    const wadArray = Array.from(new Uint8Array(wadData));
    const doomJsCode = readFileSync(doomJsPath, "utf-8");
    const moduleExports = { exports: {} };
    const nativeRequire = createRequire(doomJsPath);
    const moduleFunc = new Function("module", "exports", "__dirname", "__filename", "require", doomJsCode);
    moduleFunc(moduleExports, moduleExports.exports, buildDir, doomJsPath, nativeRequire);
    const createDoomModule = moduleExports.exports;
    const moduleConfig = {
      locateFile: (path) => {
        if (path.endsWith(".wasm")) {
          return join(buildDir, path);
        }
        return path;
      },
      print: () => {
      },
      printErr: () => {
      },
      preRun: [
        (module) => {
          module.FS_createPath("/", "doom", true, true);
          module.FS_createDataFile("/doom", "doom1.wad", wadArray, true, false);
        }
      ]
    };
    this.module = await createDoomModule(moduleConfig);
    if (!this.module) {
      throw new Error("Failed to initialize DOOM module");
    }
    this.initDoom();
    this.frameBufferPtr = this.module._DG_GetFrameBuffer();
    this._width = this.module._DG_GetScreenWidth();
    this._height = this.module._DG_GetScreenHeight();
    this.initialized = true;
  }
  initDoom() {
    if (!this.module) return;
    const args = ["doom", "-iwad", "/doom/doom1.wad"];
    const argPtrs = [];
    for (const arg of args) {
      const ptr = this.module._malloc(arg.length + 1);
      for (let i = 0; i < arg.length; i++) {
        this.module.setValue(ptr + i, arg.charCodeAt(i), "i8");
      }
      this.module.setValue(ptr + arg.length, 0, "i8");
      argPtrs.push(ptr);
    }
    const argvPtr = this.module._malloc(argPtrs.length * 4);
    for (let i = 0; i < argPtrs.length; i++) {
      this.module.setValue(argvPtr + i * 4, argPtrs[i], "i32");
    }
    this.module._doomgeneric_Create(args.length, argvPtr);
    for (const ptr of argPtrs) {
      this.module._free(ptr);
    }
    this.module._free(argvPtr);
  }
  /**
   * Run one game tick
   */
  tick() {
    if (!this.module || !this.initialized) return;
    this.module._doomgeneric_Tick();
  }
  /**
   * Get current frame as RGBA pixel data
   * DOOM outputs ARGB, we convert to RGBA
   */
  getFrameRGBA() {
    if (!this.module || !this.initialized) {
      return new Uint8Array(this._width * this._height * 4);
    }
    const pixels = this._width * this._height;
    const buffer = new Uint8Array(pixels * 4);
    for (let i = 0; i < pixels; i++) {
      const argb = this.module.getValue(this.frameBufferPtr + i * 4, "i32");
      const offset = i * 4;
      buffer[offset + 0] = argb >> 16 & 255;
      buffer[offset + 1] = argb >> 8 & 255;
      buffer[offset + 2] = argb & 255;
      buffer[offset + 3] = 255;
    }
    return buffer;
  }
  /**
   * Push a key event
   */
  pushKey(pressed, key) {
    if (!this.module || !this.initialized) return;
    this.module._DG_PushKeyEvent(pressed ? 1 : 0, key);
  }
  isInitialized() {
    return this.initialized;
  }
}
export {
  DoomEngine
};
