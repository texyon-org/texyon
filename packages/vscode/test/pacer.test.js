"use strict";

const assert = require("node:assert/strict");
const test = require("node:test");

const { Pacer } = require("../pacer");

function setup(t) {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: 10_000 });
  const runs = [];
  const pacer = new Pacer(() => runs.push(Date.now() - 10_000), 500);
  return { pacer, runs, tick: (ms) => t.mock.timers.tick(ms) };
}

test("a request with no recent edit runs at once", (t) => {
  const { pacer, runs, tick } = setup(t);
  pacer.request();
  tick(0);
  assert.deepEqual(runs, [0]);
});

test("requests while typing wait for a pause after the last edit", (t) => {
  const { pacer, runs, tick } = setup(t);
  for (let key = 0; key < 5; key++) {
    pacer.edited();
    pacer.request();
    tick(100);
  }
  assert.deepEqual(runs, []);
  tick(400);
  assert.deepEqual(runs, [900]);
});

test("requests in a burst run once, then at most once per pause", (t) => {
  const { pacer, runs, tick } = setup(t);
  pacer.request();
  tick(0);
  pacer.request();
  pacer.request();
  tick(499);
  assert.deepEqual(runs, [0]);
  tick(1);
  assert.deepEqual(runs, [0, 500]);
  tick(1000);
  assert.deepEqual(runs, [0, 500]);
});

test("stop drops a pending run", (t) => {
  const { pacer, runs, tick } = setup(t);
  pacer.edited();
  pacer.request();
  pacer.stop();
  tick(1000);
  assert.deepEqual(runs, []);
});
