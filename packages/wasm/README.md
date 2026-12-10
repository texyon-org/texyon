# @texyon/wasm

TeXyoN, a LaTeX engine built for live preview, compiled to WebAssembly.

```ts
import { TexyonEngine } from "@texyon/wasm";

const engine = await TexyonEngine.create();

const result = await engine.compile({
    "main.tex": source,
    "chapters/one.tex": chapter,
});
result.preview.pages.forEach((page, index) => {
    if (shown[index] === page) return;
    shown[index] = page;
    slots[index].innerHTML = page.svg ?? "";
});

const { pdf } = await engine.exportPdf();
```

The engine is resident. It keeps one document open, rewinds to the last
checkpoint before an edit instead of starting over, and redraws only the pages
whose appearance changed. Everything runs in a Worker.

## Setup

```sh
npm install @texyon/wasm
```

The package ships the module (`texyon_wasm.wasm`) and the support pack
(`texyon-pack.tar.gz`, the format and a common set of classes, packages and
fonts). `TexyonEngine.create()` loads both from next to its own code, and
bundlers copy them into the build. Pass `moduleUrl` and `packUrl` to serve them
from elsewhere. Both are resolved against the page.

`bundleUrl` makes any TeX Live file available. It expects a `.ttb` bundle (read with HTTP
range requests, you can use `https://bundles.texyon.org/texlive2026.ttb`)

The module and pack are kept in Cache Storage and revalidated with the server's
`ETag` or `Last-Modified`, so serve them with one. Files read from a bundle are
cached by bundle URL. Without usable storage the engine starts cold.

To build from source, run `cargo xtask pack` and `cargo xtask wasm`, see
[`crates/wasm`](../../crates/wasm/README.md).
`npm pack` copies their output into `dist`.

## API

### `TexyonEngine.create(options?)`

Starts the engine and resolves once it can typeset. Options: `moduleUrl`,
`packUrl`, `bundleUrl`, `workerUrl`, `primary` (default `main.tex`), `raster`,
`onProgress`, `onLog`, `onRecompileNeeded`.

With `raster`, the Worker draws pages to `ImageBitmap`s instead of returning
SVG, which is much cheaper for the browser to show.

### `engine.compile(files, viewport?, scale?)`

Typesets the project. `files` maps each path to its complete current content,
text or bytes, and a bare string stands for the primary alone. Send everything
every time: unchanged files cost nothing.

A text can also be a `LiveText`, for a document an editor changes in place.
Report each change as it happens, and a compile reads only the part that
changed instead of the whole text:

```ts
const main = new LiveText((from, to) => view.state.doc.sliceString(from, to));
// in a CodeMirror update listener
update.changes.iterChanges((fromA, toA, fromB, toB) => main.changed(fromB, fromB + toA - fromA, toB - fromB));

await engine.compile({ "main.tex": main, "refs.bib": bib });
```

`changed(from, to, inserted)` says that `[from, to)` of the text just before
the call became `inserted` UTF-16 code units. The engine falls back to reading
the whole text when it has to, such as on the first compile.

`viewport` is an inclusive zero-based page range that bounds the work, leaving
the rest to `continueTail()`. `scale` is pixels per big point for a raster
engine.

The result carries the whole `preview`: every page (size, links, destinations,
SVG for an SVG engine, and a `version`), the transcript by line, and the
diagnostics. A page, list or preview that did not change keeps its identity, so
compare with `===` to find what to redraw. Skipping results is safe.

For a raster engine, `rasters` holds pixels of changed pages near the viewport.
Each names the page `version` it shows, so pixels for a page that has moved on
can be dropped. Close the bitmaps of a result you do not use. It also carries
`outcome`, `aborted` and `stats`.

### `engine.continueTail()`

Typesets the next chunk of a viewport-bounded compile. Returns `null` when
nothing is pending.

### `engine.raster(pages, scale)`

Draws published pages of a raster engine at a new scale, each naming the page
`version` it shows.

### `engine.forwardSearch(path, line)`, `engine.backwardSearch(page, hBp, vBp)`

SyncTeX in both directions, matching TeX Live's `synctex view` and
`synctex edit`. Coordinates are big points from the page's top-left corner.

### `engine.commands()`

Every command the document currently defines, for completion.

### `engine.exportPdf(onStep?)`

Typesets the whole document until its auxiliary files settle, then writes a PDF
with xdvipdfmx. `result` is the last pass, and `passes` says how many ran.

### `engine.cancel()`, `engine.close()`

Stop the running compile, keeping the previous preview, or shut the engine down.

## Limits

- One project per engine, since XeTeX keeps process-global state.
- No shell escape.
- Fonts are found by file name, not system name.
- Files come from the project, the pack or the bundle.

## License

The TypeScript in this package is MIT. The bundled engine, `texyon_wasm.wasm`,
links MuPDF and is distributed under AGPL-3.0-or-later as a whole, so serving
it to browsers means offering its source, which is
[texyon-org/texyon](https://github.com/texyon-org/texyon) at the published
version. See `THIRD_PARTY_NOTICES.md`.
