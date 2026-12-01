"""Preview pixels for run.py: the live preview's drawing of an XDV against
TeX Live's xdvipdfmx PDF of the same XDV, both rasterized with MuPDF.

`cargo xtask pixels` draws and compares the pages. The texyon binary needs
the preview-mupdf feature (`cargo xtask native --features preview-mupdf`).
"""

import json
import os
import shutil
import subprocess
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
XTASK = os.environ.get("XTASK", str(ROOT / "target" / "debug" / "xtask"))
KNOWN = HERE / "known-preview.tsv"
# Pages per document, from the first, which keeps long documents cheap.
MAX_PAGES = 20

SAME, DIFFER, NO_REFERENCE, ERROR = "same", "differ", "no-reference", "error"


def check_tools(texyon):
    """Why the preview pixels cannot run, or None."""
    if not Path(XTASK).exists():
        return f"xtask not found at {XTASK} (cargo build -p xtask, or set XTASK)"
    r = subprocess.run([texyon, "draw", "--help"], stdout=subprocess.DEVNULL,
                       stderr=subprocess.DEVNULL, check=False)
    if r.returncode != 0:
        return f"{texyon} cannot draw pages (cargo xtask native --features preview-mupdf)"
    if shutil.which("mutool") is None:
        return "mutool not found (install MuPDF's tools)"
    return None


def compare(xdvipdfmx, env, xdv_path, texyon, bundle, out, timeout):
    """The status of the preview's drawing of `xdv_path`, and notes for the diff file."""
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True)
    reference = out / "reference.pdf"
    try:
        made = subprocess.run([xdvipdfmx, "-q", "-o", str(reference), xdv_path.name],
                              cwd=xdv_path.parent, env=env, stdin=subprocess.DEVNULL,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                              timeout=timeout, check=False)
        # After an error, such as a font without outlines, the PDF may be broken.
        if made.returncode != 0 or not reference.exists():
            shutil.rmtree(out, ignore_errors=True)
            return NO_REFERENCE, ["preview: xdvipdfmx failed"]
        r = subprocess.run(
            [XTASK, "pixels", "--texyon", texyon, "--bundle", str(bundle),
             "--max-pages", str(MAX_PAGES), "--out", str(out), str(reference), str(xdv_path)],
            cwd=xdv_path.parent, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True, timeout=timeout, check=False)
    except subprocess.TimeoutExpired:
        return ERROR, ["preview: timed out"]
    finally:
        reference.unlink(missing_ok=True)
    if r.returncode != 0:
        return ERROR, [f"preview: {r.stderr.strip()}"]
    report = json.loads(r.stdout)
    notes = [f"preview: page {d['page']}: {d['reason']}" for d in report["differ"]]
    notes += [f"preview: {w}" for w in report["warnings"]]
    if report["same"]:
        shutil.rmtree(out, ignore_errors=True)
        return SAME, notes
    return DIFFER, notes + [f"preview: PNGs in {out}"]
