import type { ListPatch, Page, Preview, PreviewPatch } from "./protocol.js";

/** The preview the session's patches add up to. */
export class HeldPreview {
  #lastVersion = 0;
  current: Preview = { pages: [], log: [], diagnostics: [] };

  /** Apply the next patch, keeping the identity of every part it leaves alone. */
  absorb(patch: PreviewPatch): Preview {
    const held = this.current;
    const pages = patch.published ? this.#patchPages(held.pages, patch) : held.pages;
    const log = patchList(held.log, patch.log);
    const diagnostics = patchList(held.diagnostics, patch.diagnostics);
    if (pages !== held.pages || log !== held.log || diagnostics !== held.diagnostics) {
      this.current = { pages, log, diagnostics };
    }
    return this.current;
  }

  #patchPages(pages: readonly Page[], { pageCount, pages: changed }: PreviewPatch): readonly Page[] {
    if (changed.length === 0 && pageCount === pages.length) return pages;
    const next = pages.slice(0, pageCount);
    for (const { index, size, links, destinations, svg } of changed) {
      if (index >= pageCount) throw new Error(`a patch changes page ${index} of ${pageCount}`);
      next[index] = { size, links, destinations, svg, version: ++this.#lastVersion };
    }
    for (let index = pages.length; index < pageCount; index++) {
      if (next[index] === undefined) throw new Error(`a patch adds page ${index} without its contents`);
    }
    return next;
  }
}

/** `list` with `patch` applied, the same array when the patch keeps all of it. */
function patchList<T>(list: readonly T[], { keep, append }: ListPatch<T>): readonly T[] {
  if (keep > list.length) throw new Error(`a patch keeps ${keep} of ${list.length} items`);
  if (keep === list.length && append.length === 0) return list;
  return list.slice(0, keep).concat(append);
}
