"use strict";

/**
 * What the session has sent so far, with each report's patches applied, and
 * whether the editor and the viewer have caught up with it.
 */
class HeldReport {
  constructor() {
    this.logLines = [];
    this.diagnostics = [];
    /** Per page: `{ index, size, overlay }`. */
    this.pages = [];
    this.diagnosticsShown = false;
    this.viewerHasPages = false;
  }

  /** The TeX transcript. */
  get log() {
    return this.logLines.join("\n");
  }

  /** Apply a compile report. */
  absorb(report) {
    this.logLines = patched(this.logLines, report.log);
    const diagnostics = patched(this.diagnostics, report.diagnostics);
    if (diagnostics !== this.diagnostics) {
      this.diagnostics = diagnostics;
      this.diagnosticsShown = false;
    }
    // An unpublished report's page fields mean "keep what you have".
    if (!report.published) return;
    this.pages.length = Math.min(this.pages.length, report.pageCount);
    for (const info of report.pageInfo) this.pages[info.index] = info;
  }

  /** Diagnostics the editor has not shown yet, or null. */
  takeDiagnostics() {
    if (this.diagnosticsShown) return null;
    this.diagnosticsShown = true;
    return this.diagnostics;
  }

  /** The page changes to pass on from a published report, or every page for a viewer that has none. */
  takePages(report) {
    if (this.viewerHasPages) return report.pageInfo;
    this.viewerHasPages = true;
    return this.pages;
  }

  /** The viewer started over, so it needs every page again. */
  viewerReset() {
    this.viewerHasPages = false;
  }
}

/** `list` with `patch` applied, the same array when the patch keeps all of it. */
function patched(list, patch) {
  if (patch.keep > list.length) throw new Error(`a patch keeps ${patch.keep} of ${list.length} items`);
  if (patch.keep === list.length && patch.append.length === 0) return list;
  return list.slice(0, patch.keep).concat(patch.append);
}

module.exports = { HeldReport };
