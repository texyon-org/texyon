"use strict";

const assert = require("node:assert/strict");
const test = require("node:test");

const { SourceTracker } = require("../sources");

function tracker(text = "abc") {
  const sources = new SourceTracker();
  const document = { text };
  sources.track("main.tex", { text: () => document.text, slice: (from, to) => document.text.slice(from, to) });
  return { sources, document };
}

/** Apply one event to `document` the way VS Code does, then report it. */
function type(sources, document, changes) {
  for (const one of [...changes].sort((a, b) => b.rangeOffset - a.rangeOffset)) {
    const { text } = document;
    document.text = text.slice(0, one.rangeOffset) + one.text + text.slice(one.rangeOffset + one.rangeLength);
  }
  sources.change("main.tex", changes);
}

const change = (rangeOffset, rangeLength, text) => ({ rangeOffset, rangeLength, text });

test("a source the engine does not hold is sent whole", () => {
  const { sources } = tracker();
  assert.deepEqual(sources.manifest(), { files: { "main.tex": 1 }, edits: {}, texts: { "main.tex": "abc" } });
});

test("one change to a held source is sent as a splice from its revision", () => {
  const { sources, document } = tracker();
  sources.acknowledge(sources.manifest());
  document.text = "aXc";
  sources.change("main.tex", [change(1, 1, "X")]);
  assert.deepEqual(sources.manifest(), {
    files: { "main.tex": 2 },
    edits: { "main.tex": { base: 1, from: 1, to: 2, insert: "X" } },
    texts: {}
  });
});

test("a change made while a compile is in flight splices onto the revision it sends", () => {
  const { sources, document } = tracker();
  sources.acknowledge(sources.manifest());
  sources.change("main.tex", [change(0, 0, "1")]);
  const inFlight = sources.manifest();
  sources.change("main.tex", [change(1, 0, "2")]);
  sources.acknowledge(inFlight);
  document.text = "12abc";
  assert.deepEqual(sources.manifest().edits, { "main.tex": { base: 2, from: 1, to: 1, insert: "2" } });
});

test("changes made during one compile merge into one splice", () => {
  const { sources, document } = tracker("abcdefgh");
  sources.acknowledge(sources.manifest());
  const inFlight = sources.manifest();
  type(sources, document, [change(4, 0, "1")]);
  type(sources, document, [change(5, 0, "2")]);
  type(sources, document, [change(1, 1, "")]);
  type(sources, document, [change(7, 2, "XYZ")]);
  sources.acknowledge(inFlight);
  assert.equal(document.text, "acd12efXYZ");
  assert.deepEqual(sources.manifest(), {
    files: { "main.tex": 5 },
    edits: { "main.tex": { base: 1, from: 1, to: 8, insert: "cd12efXYZ" } },
    texts: {}
  });
});

test("several changes in one event merge into one splice", () => {
  const { sources, document } = tracker("one two three");
  sources.acknowledge(sources.manifest());
  type(sources, document, [change(0, 3, "1"), change(8, 5, "3")]);
  assert.equal(document.text, "1 two 3");
  assert.deepEqual(sources.manifest().edits, { "main.tex": { base: 1, from: 0, to: 13, insert: "1 two 3" } });
});

test("a change outside the pending splice shifts or widens it", () => {
  const { sources, document } = tracker("0123456789");
  sources.acknowledge(sources.manifest());
  type(sources, document, [change(5, 1, "ab")]);
  type(sources, document, [change(0, 2, "")]);
  type(sources, document, [change(8, 1, "!")]);
  assert.equal(document.text, "234ab678!");
  assert.deepEqual(sources.manifest().edits, { "main.tex": { base: 1, from: 0, to: 10, insert: "234ab678!" } });
});

test("the splice turns the base text into the current one after any burst of changes", () => {
  let seed = 7;
  const random = (below) => {
    seed = (seed * 1103515245 + 12345) % 2147483648;
    return seed % below;
  };
  for (let round = 0; round < 500; round++) {
    const { sources, document } = tracker("0123456789abcdefghij");
    sources.acknowledge(sources.manifest());
    const base = document.text;
    for (let event = random(6) + 1; event > 0; event--) {
      const changes = [];
      let at = document.text.length;
      for (let count = random(3) + 1; count > 0 && at > 0; count--) {
        const end = random(at + 1);
        const start = end - random(Math.min(end, 3) + 1);
        changes.push(change(start, end - start, "xyz".slice(0, random(4))));
        at = start;
      }
      type(sources, document, changes);
    }
    const edit = sources.manifest().edits["main.tex"];
    assert.equal(base.slice(0, edit.from) + edit.insert + base.slice(edit.to), document.text);
  }
});

test("a change to a source the engine does not hold yet falls back to the whole text", () => {
  const { sources, document } = tracker();
  sources.manifest();
  type(sources, document, [change(0, 0, "1")]);
  sources.reset();
  assert.deepEqual(sources.manifest(), { files: { "main.tex": 2 }, edits: {}, texts: { "main.tex": "1abc" } });
});

test("after a failure every source is sent whole again", () => {
  const { sources } = tracker();
  sources.acknowledge(sources.manifest());
  assert.equal(sources.stale, false);
  sources.reset();
  assert.equal(sources.stale, true);
  assert.deepEqual(sources.manifest().texts, { "main.tex": "abc" });
});
