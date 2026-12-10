import type { TextChange } from "./protocol.js";

/** Where a text changed since version `base`: its `[from, to)` then is `[from, end)` now. */
interface Pending {
  base: number;
  from: number;
  to: number;
  end: number;
}

/** A version of a live text a reader holds, under the reader's own revision. */
export interface HeldVersion {
  version: number;
  revision: number;
}

let drain: (text: LiveText, since: HeldVersion | null) => { change: TextChange; version: number };

/**
 * A text the caller edits in place and reports every change of, so a compile
 * reads only the part that changed rather than the whole text.
 */
export class LiveText {
  readonly #slice: (from: number, to?: number) => string;
  #version = 0;
  #pending: Pending | null = null;

  /** `slice` reads the current text between UTF-16 offsets, up to its end when `to` is left out. */
  constructor(slice: (from: number, to?: number) => string) {
    this.#slice = slice;
  }

  /** The current text between UTF-16 offsets, up to its end when `to` is left out. */
  slice(from: number, to?: number): string {
    return this.#slice(from, to);
  }

  /** Report that `[from, to)` of the text just before this call was replaced by `inserted` UTF-16 code units. */
  changed(from: number, to: number, inserted: number): void {
    const pending = this.#pending;
    if (pending === null) {
      this.#pending = { base: this.#version, from, to, end: from + inserted };
    } else {
      pending.to += Math.max(0, to - pending.end);
      pending.end = Math.max(pending.end, to) + inserted - (to - from);
      pending.from = Math.min(pending.from, from);
    }
    this.#version++;
  }

  static {
    // Reading what changed forgets it, so only the engine may.
    drain = (text, since) => {
      const pending = text.#pending;
      text.#pending = null;
      const change: TextChange =
        since?.version === text.#version
          ? { kind: "same" }
          : since !== null && pending?.base === since.version
            ? {
                kind: "edit",
                edit: { from: pending.from, to: pending.to, insert: text.#slice(pending.from, pending.end) },
                base: since.revision,
              }
            : { kind: "whole", text: text.#slice(0) };
      return { change, version: text.#version };
    };
  }
}

/** How `text` differs from the version `since` a reader holds, or from nothing, and its version now. */
export function changeSince(text: LiveText, since: HeldVersion | null): { change: TextChange; version: number } {
  return drain(text, since);
}
