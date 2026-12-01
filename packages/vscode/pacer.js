"use strict";

/** Typing pause before the editor's diagnostics follow the preview. */
const QUIET_MS = 500;

/**
 * Runs an action once `quietMs` have passed both since the last edit and
 * since it last ran. Replacing every diagnostic of a large document costs
 * VS Code more than a keystroke should wait for.
 */
class Pacer {
  constructor(action, quietMs = QUIET_MS) {
    this.action = action;
    this.quietMs = quietMs;
    this.lastEdit = -Infinity;
    this.lastRun = -Infinity;
    this.timer = null;
  }

  /** The user edited a source. */
  edited() {
    this.lastEdit = Date.now();
  }

  /** Run the action at the next quiet moment. */
  request() {
    if (this.timer === null) this.arm();
  }

  stop() {
    clearTimeout(this.timer);
    this.timer = null;
  }

  arm() {
    this.timer = setTimeout(() => {
      this.timer = null;
      if (this.due() > Date.now()) {
        this.arm();
        return;
      }
      this.lastRun = Date.now();
      this.action();
    }, Math.max(0, this.due() - Date.now()));
  }

  due() {
    return Math.max(this.lastEdit, this.lastRun) + this.quietMs;
  }
}

module.exports = { Pacer, QUIET_MS };
