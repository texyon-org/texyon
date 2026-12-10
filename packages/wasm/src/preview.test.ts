import assert from "node:assert/strict";
import { test } from "node:test";

import { HeldPreview } from "./preview.ts";
import type { ChangedPage, PreviewPatch } from "./protocol.ts";

function page(index: number, width = 100): ChangedPage {
  return { index, size: [width, 200], links: [], destinations: [{ name: `p${index}`, xBp: 0, yBp: 0 }], svg: null };
}

function patch(over: Partial<PreviewPatch> = {}): PreviewPatch {
  return {
    published: true,
    pageCount: 0,
    pages: [],
    log: { keep: 0, append: [] },
    diagnostics: { keep: 0, append: [] },
    ...over,
  };
}

const widths = (held: HeldPreview) => held.current.pages.map((page) => page.size[0]);

test("a page the patch leaves alone keeps its identity, a changed one is replaced", () => {
  const held = new HeldPreview();
  const before = held.absorb(patch({ pageCount: 3, pages: [page(0), page(1), page(2)] }));

  const after = held.absorb(patch({ pageCount: 3, pages: [page(1, 150)] }));

  assert.deepEqual(widths(held), [100, 150, 100]);
  assert.equal(after.pages[0], before.pages[0]);
  assert.equal(after.pages[2], before.pages[2]);
  assert.notEqual(after.pages[1]?.version, before.pages[1]?.version);
});

test("a patch that changes nothing returns the same preview", () => {
  const held = new HeldPreview();
  const before = held.absorb(patch({ pageCount: 1, pages: [page(0)], log: { keep: 0, append: ["a"] } }));

  assert.equal(held.absorb(patch({ pageCount: 1, log: { keep: 1, append: [] }, diagnostics: { keep: 0, append: [] } })), before);
});

test("a log patch keeps the pages and diagnostics as they were", () => {
  const held = new HeldPreview();
  const before = held.absorb(patch({ pageCount: 1, pages: [page(0)], log: { keep: 0, append: ["a", "b"] } }));

  const after = held.absorb(patch({ pageCount: 1, log: { keep: 1, append: ["c"] } }));

  assert.deepEqual(after.log, ["a", "c"]);
  assert.equal(after.pages, before.pages);
  assert.equal(after.diagnostics, before.diagnostics);
});

test("an unpublished patch keeps every page, whatever its page count says", () => {
  const held = new HeldPreview();
  const before = held.absorb(patch({ pageCount: 2, pages: [page(0), page(1)] }));

  const after = held.absorb(patch({ published: false, pageCount: 0 }));

  assert.equal(after.pages, before.pages);
});

test("a shorter page count drops the pages past it", () => {
  const held = new HeldPreview();
  held.absorb(patch({ pageCount: 3, pages: [page(0), page(1, 150), page(2)] }));

  held.absorb(patch({ pageCount: 2 }));

  assert.deepEqual(widths(held), [100, 150]);
});

test("a page dropped and added again never gets back its old version", () => {
  const held = new HeldPreview();
  const first = held.absorb(patch({ pageCount: 2, pages: [page(0), page(1)] }));
  held.absorb(patch({ pageCount: 1 }));

  const again = held.absorb(patch({ pageCount: 2, pages: [page(1)] }));

  assert.notEqual(again.pages[1]?.version, first.pages[1]?.version);
  assert.notEqual(again.pages[1]?.version, again.pages[0]?.version);
});

test("a list patch past what is held is refused, and the preview stays as it was", () => {
  const held = new HeldPreview();
  const before = held.absorb(patch({ diagnostics: { keep: 0, append: [] }, log: { keep: 0, append: ["a"] } }));

  assert.throws(() => held.absorb(patch({ log: { keep: 2, append: [] } })), /keeps 2 of 1/);
  assert.equal(held.current, before);
});

test("a patch that adds a page without its contents is refused", () => {
  const held = new HeldPreview();
  held.absorb(patch({ pageCount: 1, pages: [page(0)] }));

  assert.throws(() => held.absorb(patch({ pageCount: 3, pages: [page(1)] })), /adds page 2/);
});

test("a patch that changes a page past its count is refused", () => {
  const held = new HeldPreview();

  assert.throws(() => held.absorb(patch({ pageCount: 1, pages: [page(0), page(1)] })), /changes page 1 of 1/);
});
