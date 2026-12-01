"use strict";

const assert = require("node:assert/strict");
const path = require("node:path");
const test = require("node:test");

const { diagnosticsByFile } = require("../diagnostics");

/** A file system holding `files`, counting how often it is asked to resolve a path. */
function fakeFileSystem(files) {
  const present = new Set(files.flatMap((file) => {
    const parts = [];
    for (let dir = file; dir !== path.dirname(dir); dir = path.dirname(dir)) parts.push(dir);
    return [...parts, path.parse(file).root];
  }));
  const fake = {
    resolved: 0,
    existsSync: (candidate) => present.has(candidate),
    realpathSync: (candidate) => {
      fake.resolved += 1;
      return candidate;
    }
  };
  return fake;
}

const primary = "/project/book.tex";
const warning = (name, line) => ({ severity: "warning", path: name, line, message: "Underfull \\hbox", help: [] });

test("diagnostics group by project file, leaving out bundle files and notes", () => {
  const fileSystem = fakeFileSystem([primary, "/project/chapter.tex"]);
  const byFile = diagnosticsByFile([
    warning("book.tex", 3),
    warning("./chapter.tex", 7),
    warning("amsmath.sty", 233),
    { severity: "info", path: "book.tex", line: 1, message: "note", help: [] },
    { severity: "error", path: null, line: null, message: "Emergency stop", help: [] },
    warning("book.tex", 9)
  ], primary, fileSystem);
  assert.deepEqual([...byFile].map(([file, found]) => [file, found.map((entry) => entry.line)]), [
    ["/project/book.tex", [3, 9]],
    ["/project/chapter.tex", [7]]
  ]);
});

test("each source name is resolved once however often it repeats", () => {
  const fileSystem = fakeFileSystem([primary]);
  const many = Array.from({ length: 1000 }, (_, index) => warning(index % 2 ? "book.tex" : "amsmath.sty", index));
  const byFile = diagnosticsByFile(many, primary, fileSystem);
  assert.equal(byFile.get(primary).length, 500);
  // Two names, each resolving the document root and the file.
  assert.equal(fileSystem.resolved, 4);
});
