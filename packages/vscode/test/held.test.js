"use strict";

const assert = require("node:assert/strict");
const test = require("node:test");

const { HeldReport } = require("../held");

const error = { severity: "error", message: "Undefined control sequence.", path: "main.tex", line: 3 };
const warning = { severity: "warning", message: "Underfull \\hbox", path: "main.tex", line: 9 };
const page = (index, name) => ({
  index,
  size: [612, 792],
  overlay: { links: [], destinations: [{ name, xBp: 72, yBp: 700 }] }
});
const nothing = { keep: 0, append: [] };
const report = (fields) => ({ published: true, pageCount: 0, pageInfo: [], log: nothing, diagnostics: nothing, ...fields });

test("the transcript and diagnostics keep a prefix and append the rest", () => {
  const held = new HeldReport();
  held.absorb(report({ log: { keep: 0, append: ["This is XeTeX", "(main.tex", ")"] }, diagnostics: { keep: 0, append: [error, warning] } }));
  held.absorb(report({ log: { keep: 2, append: ["[1]", ")"] }, diagnostics: { keep: 1, append: [] } }));
  assert.equal(held.log, "This is XeTeX\n(main.tex\n[1]\n)");
  assert.deepEqual(held.diagnostics, [error]);
});

test("a patch that keeps more than was sent is refused", () => {
  const held = new HeldReport();
  assert.throws(() => held.absorb(report({ log: { keep: 1, append: [] } })), /keeps 1 of 0/);
});

test("diagnostics are shown once per change", () => {
  const held = new HeldReport();
  held.absorb(report({ diagnostics: { keep: 0, append: [error] } }));
  assert.deepEqual(held.takeDiagnostics(), [error]);
  held.absorb(report({ diagnostics: { keep: 1, append: [] } }));
  assert.equal(held.takeDiagnostics(), null);
  held.absorb(report({ diagnostics: { keep: 0, append: [] } }));
  assert.deepEqual(held.takeDiagnostics(), []);
});

test("diagnostics from a report nobody showed wait for the next one", () => {
  const held = new HeldReport();
  held.absorb(report({ published: false, diagnostics: { keep: 0, append: [error] } }));
  held.absorb(report({ diagnostics: { keep: 1, append: [] } }));
  assert.deepEqual(held.takeDiagnostics(), [error]);
});

test("pages follow the published patches and survive an unpublished report", () => {
  const held = new HeldReport();
  held.absorb(report({ pageCount: 3, pageInfo: [page(0, "a"), page(1, "b"), page(2, "c")] }));
  held.absorb(report({ pageCount: 3, pageInfo: [page(1, "B")] }));
  held.absorb(report({ published: false, pageCount: 0 }));
  assert.deepEqual(held.pages, [page(0, "a"), page(1, "B"), page(2, "c")]);
  held.absorb(report({ pageCount: 2 }));
  assert.deepEqual(held.pages, [page(0, "a"), page(1, "B")]);
});

test("the viewer gets every page once, then only changes, and every page after it starts over", () => {
  const held = new HeldReport();
  const first = report({ pageCount: 2, pageInfo: [page(0, "a"), page(1, "b")] });
  held.absorb(first);
  assert.deepEqual(held.takePages(first), [page(0, "a"), page(1, "b")]);
  const edit = report({ pageCount: 2, pageInfo: [page(1, "B")] });
  held.absorb(edit);
  assert.deepEqual(held.takePages(edit), [page(1, "B")]);
  held.viewerReset();
  const quiet = report({ pageCount: 2 });
  held.absorb(quiet);
  assert.deepEqual(held.takePages(quiet), [page(0, "a"), page(1, "B")]);
});
