"use strict";

const fs = require("fs");

const { sourceFilePath } = require("./path-authority");

/**
 * The diagnostics that belong to project files, by absolute path. Each source
 * name is resolved once, since a large document repeats a few names many
 * thousand times.
 */
function diagnosticsByFile(diagnostics, primaryPath, fileSystem = fs) {
  const files = new Map();
  const fileOf = (name) => {
    if (!files.has(name)) files.set(name, projectFile(primaryPath, name, fileSystem));
    return files.get(name);
  };
  const byFile = new Map();
  for (const found of diagnostics) {
    if (found.severity === "info" || found.path === null) continue;
    const file = fileOf(found.path);
    if (file === null) continue;
    if (!byFile.has(file)) byFile.set(file, []);
    byFile.get(file).push(found);
  }
  return byFile;
}

/** The project file `name` stands for, or null for one outside the project or not on disk. */
function projectFile(primaryPath, name, fileSystem) {
  let file;
  try {
    file = sourceFilePath(primaryPath, name.replace(/^\.\//, ""), fileSystem);
  } catch {
    return null;
  }
  // Classes and packages come from the bundle, not from the project.
  return fileSystem.existsSync(file) ? file : null;
}

module.exports = { diagnosticsByFile };
