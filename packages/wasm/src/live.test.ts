import assert from "node:assert/strict";
import { test } from "node:test";

import { changeSince, LiveText } from "./live.ts";
import { applyEdit } from "./splice.ts";

/** A document the test edits, with a live text over it. */
function document(initial: string) {
  const doc = { text: initial };
  const live = new LiveText((from, to) => doc.text.slice(from, to));
  const replace = (from: number, to: number, insert: string): void => {
    doc.text = doc.text.slice(0, from) + insert + doc.text.slice(to);
    live.changed(from, to, insert.length);
  };
  return { doc, live, replace };
}

/** A reader holding a copy of the text, as the Worker does. */
function reader(live: LiveText) {
  let held: { text: string; version: number; revision: number } | null = null;
  let revisions = 0;
  return {
    read(): string {
      const { change, version } = changeSince(live, held);
      const revision = ++revisions;
      if (change.kind === "whole") held = { text: change.text, version, revision };
      else if (held !== null && change.kind === "edit") {
        assert.equal(change.base, held.revision);
        held = { text: applyEdit(held.text, change.edit), version, revision };
      } else if (held !== null) held = { ...held, version };
      return held?.text ?? "";
    },
  };
}

/** Deterministic, so a failure can be replayed. */
function random(seed: number): (below: number) => number {
  let state = seed;
  return (below) => {
    state = (state * 1103515245 + 12345) % 2147483648;
    return state % below;
  };
}

test("the first read is the whole text, an unchanged one reads as the same", () => {
  const { live } = document("hello");
  assert.deepEqual(changeSince(live, null).change, { kind: "whole", text: "hello" });
  assert.deepEqual(changeSince(live, { version: 0, revision: 1 }).change, { kind: "same" });
});

test("changes since the version a reader holds come as one splice of the changed part", () => {
  const { live, replace } = document("abcdefghij");
  changeSince(live, null);
  replace(2, 3, "XY");
  replace(8, 9, "");

  assert.deepEqual(changeSince(live, { version: 0, revision: 7 }).change, {
    kind: "edit",
    edit: { from: 2, to: 8, insert: "XYdefg" },
    base: 7,
  });
});

test("a reader holding an older version than the last read gets the whole text", () => {
  const { live, replace } = document("abc");
  changeSince(live, null);
  replace(0, 0, "x");
  changeSince(live, { version: 0, revision: 1 });
  replace(1, 1, "y");

  assert.deepEqual(changeSince(live, { version: 0, revision: 1 }).change, { kind: "whole", text: "xyabc" });
});

test("a reader whose changes another read took gets the whole text, even with nothing new", () => {
  const { live, replace } = document("abc");
  changeSince(live, null);
  replace(0, 0, "x");
  changeSince(live, { version: 0, revision: 1 });

  assert.deepEqual(changeSince(live, { version: 0, revision: 1 }).change, { kind: "whole", text: "xabc" });
});

test("random edits, read at random points, always leave the reader with the text", () => {
  const roll = random(42);
  const { doc, live, replace } = document("The quick brown fox jumps over the lazy dog.\n".repeat(4));
  const copy = reader(live);
  copy.read();

  for (let step = 0; step < 2000; step++) {
    // Several changes in one batch, reported left to right in the coordinates of the text so far, as CodeMirror does.
    const batch = 1 + roll(3);
    let at = 0;
    for (let change = 0; change < batch && at <= doc.text.length; change++) {
      const from = at + roll(Math.max(1, Math.floor((doc.text.length - at) / batch) + 1));
      const to = Math.min(doc.text.length, from + roll(4));
      const insert = "abc\n".slice(0, roll(4));
      replace(from, to, insert);
      at = from + insert.length;
    }
    if (roll(3) === 0) assert.equal(copy.read(), doc.text, `step ${step}`);
  }
  assert.equal(copy.read(), doc.text);
});
