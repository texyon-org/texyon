"use strict";

/**
 * What the engine holds of each source, and how to bring it up to date.
 *
 * A file the engine holds at its base revision gets one splice covering
 * every change since. Anything else gets its whole text, so a missed or
 * reordered change can never leave the engine with the wrong bytes.
 */
class SourceTracker {
  constructor() {
    /** @type {Map<string, {revision: number, held: number | null, sent: number | null, edit: Pending | null, source: Source}>} */
    this.files = new Map();
  }

  /**
   * Track a source, read through `source` whenever its text is needed.
   * @param {Source} source
   */
  track(path, source) {
    const file = this.files.get(path);
    if (file) {
      file.source = source;
      return;
    }
    this.files.set(path, { revision: 1, held: null, sent: null, edit: null, source });
  }

  /** Record one change event as VS Code reports it, in UTF-16 offsets. */
  change(path, changes) {
    const file = this.files.get(path);
    if (!file) return;
    // A compile in flight will leave the engine at `sent`, so a splice can build on it.
    const base = file.sent ?? file.held;
    // One event's offsets are into the text before it, and its changes never overlap.
    const ordered = [...changes].sort((a, b) => b.rangeOffset - a.rangeOffset);
    if (file.edit === null && base === file.revision) {
      const first = ordered.shift();
      const from = first.rangeOffset;
      file.edit = { base, from, to: from + first.rangeLength, end: from + first.text.length };
    }
    if (file.edit) for (const one of ordered) widen(file.edit, one);
    file.revision += 1;
  }

  /** Whether the engine is behind on any source. */
  get stale() {
    for (const file of this.files.values()) if (file.held !== file.revision) return true;
    return false;
  }

  /** The `files`, `edits` and `texts` of a compile request, which is now in flight. */
  manifest() {
    const files = {};
    const edits = {};
    const texts = {};
    for (const [path, file] of this.files) {
      files[path] = file.revision;
      file.sent = file.revision;
      if (file.held === file.revision) continue;
      const edit = file.edit;
      if (edit && file.held === edit.base) {
        edits[path] = { base: edit.base, from: edit.from, to: edit.to, insert: file.source.slice(edit.from, edit.end) };
      } else {
        texts[path] = file.source.text();
      }
      file.edit = null;
    }
    return { files, edits, texts };
  }

  /** The engine accepted the manifest in flight. */
  acknowledge(manifest) {
    for (const [path, revision] of Object.entries(manifest.files)) {
      const file = this.files.get(path);
      if (!file) continue;
      file.held = revision;
      file.sent = null;
    }
  }

  /** Forget what the engine holds, so the next compile sends every text. */
  reset() {
    for (const file of this.files.values()) {
      file.held = null;
      file.sent = null;
      file.edit = null;
    }
  }
}

/**
 * The current text's `[from, end)` replaces the base text's `[from, to)`.
 * @typedef {{base: number, from: number, to: number, end: number}} Pending
 */

/** @typedef {{text: () => string, slice: (from: number, to: number) => string}} Source */

/** Widen `edit` to also cover `change`, whose offsets are into the current text. */
function widen(edit, change) {
  const stop = change.rangeOffset + change.rangeLength;
  edit.to += Math.max(0, stop - edit.end);
  edit.end = Math.max(edit.end, stop) + change.text.length - change.rangeLength;
  edit.from = Math.min(edit.from, change.rangeOffset);
}

module.exports = { SourceTracker };
