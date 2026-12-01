//! Pages drawn two ways, compared: the live preview's drawing of an XDV, or a
//! PDF, against a reference PDF. `mutool` rasterizes the PDFs with the MuPDF
//! the native preview links, so both sides anti-alias alike.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};
use flate2::{Compression, Crc, write::ZlibEncoder};
use serde::Serialize;

/// How far a sample may fall outside the other side's nearby samples and still match.
const SAMPLE_TOLERANCE: u8 = 24;
/// How far ink may move, in pixels at 100 dpi. xdvipdfmx writes whole-unit glyph
/// widths, so its PDF drifts up to about 0.5 bp from the XDV within a word.
const MOTION_AT_100_DPI: usize = 2;
/// Most pixels of ink that may be unmatched, as a share of the reference's ink.
const MAX_UNMATCHED: f64 = 0.005;
/// Side of the square tiles whose ink amounts are compared, in pixels.
const TILE: usize = 48;
/// Least ink in a tile, as a share of a solid black tile, for its amount to count.
const MIN_TILE_INK: f64 = 0.02;
/// Most a tile's ink may differ, as a share of the larger side's.
const MAX_TILE_DIFFERENCE: f64 = 0.15;

/// What to compare.
pub struct Options {
    /// The `texyon` binary that draws XDVs.
    pub texyon: PathBuf,
    /// The bundle `texyon draw` reads fonts and pictures from.
    pub bundle: Option<PathBuf>,
    /// Pixels per inch.
    pub dpi: u16,
    /// Compare at most this many pages, from the first.
    pub max_pages: Option<usize>,
    /// Where the pages go, and the PNGs of the pages that differ.
    pub out: PathBuf,
}

/// One side's comparison with the reference.
#[derive(Serialize)]
struct Report {
    /// The drawn file.
    file: PathBuf,
    /// Whether every page matched.
    same: bool,
    /// Pages the reference has, up to the cap.
    reference_pages: usize,
    /// Pages this side has, up to the cap.
    pages: usize,
    /// The pages that differ.
    differ: Vec<PageReport>,
    /// What `texyon draw` warned about, such as constructs it cannot draw.
    warnings: Vec<String>,
}

/// One page that differs.
#[derive(Serialize)]
struct PageReport {
    /// One-based page number.
    page: usize,
    /// Why it differs.
    reason: String,
}

/// One rasterized page.
struct Raster {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

/// Compare each of `actual` (XDV or PDF) with `reference` (PDF), printing one JSON report each.
pub fn run(options: &Options, reference: &Path, actual: &[PathBuf]) -> Result<()> {
    let expected_dir = options.out.join("reference");
    let expected = draw(options, reference, &expected_dir)?.0;
    let radius = (MOTION_AT_100_DPI * usize::from(options.dpi)).div_ceil(100);
    for (number, file) in actual.iter().enumerate() {
        let dir = options.out.join(format!("actual-{}", number + 1));
        let (pages, warnings) = draw(options, file, &dir)?;
        let differ = compare(&expected, &pages, &options.out, number + 1, radius)?;
        let report = Report {
            file: file.clone(),
            same: differ.is_empty() && expected.len() == pages.len(),
            reference_pages: expected.len(),
            pages: pages.len(),
            differ,
            warnings,
        };
        println!("{}", serde_json::to_string(&report)?);
        fs::remove_dir_all(&dir)?;
    }
    fs::remove_dir_all(&expected_dir)?;
    Ok(())
}

/// Rasterize `file` into `dir`, returning its pages and any warnings.
fn draw(options: &Options, file: &Path, dir: &Path) -> Result<(Vec<Raster>, Vec<String>)> {
    fs::create_dir_all(dir)?;
    let mut command;
    match file.extension().and_then(|extension| extension.to_str()) {
        Some("pdf") => {
            command = Command::new("mutool");
            command
                .args([
                    "draw",
                    "-q",
                    "-c",
                    "rgb",
                    "-r",
                    &options.dpi.to_string(),
                    "-o",
                ])
                .arg(dir.join("p%d.ppm"))
                .arg(file);
            if let Some(max) = options.max_pages {
                command.arg(format!("1-{max}"));
            }
        }
        Some("xdv") => {
            command = Command::new(&options.texyon);
            command
                .args([
                    "--color",
                    "never",
                    "draw",
                    "--dpi",
                    &options.dpi.to_string(),
                ])
                .arg("--outdir")
                .arg(dir)
                .arg(file);
            if let Some(bundle) = &options.bundle {
                command.arg("--bundle").arg(bundle);
            }
            if let Some(max) = options.max_pages {
                command.args(["--max-pages", &max.to_string()]);
            }
        }
        _ => bail!("{} is neither a PDF nor an XDV", file.display()),
    }
    let output = command
        .output()
        .with_context(|| format!("could not start {}", command.get_program().display()))?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        bail!("could not draw {}: {}", file.display(), stderr.trim());
    }
    let warnings = stderr
        .lines()
        .filter_map(|line| line.strip_prefix("warning: "))
        .map(str::to_owned)
        .collect();

    let mut numbered = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let number = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| stem.rsplit(['-', 'p']).next())
            .and_then(|digits| digits.parse::<usize>().ok())
            .with_context(|| format!("unexpected page file {}", path.display()))?;
        numbered.push((number, path));
    }
    numbered.sort();
    let pages = numbered
        .iter()
        .map(|(_, path)| read_ppm(path))
        .collect::<Result<_>>()?;
    Ok((pages, warnings))
}

/// The pages of `actual` that differ from `expected`, with PNGs of each in `out`.
fn compare(
    expected: &[Raster],
    actual: &[Raster],
    out: &Path,
    side: usize,
    radius: usize,
) -> Result<Vec<PageReport>> {
    let mut differ = Vec::new();
    if expected.len() != actual.len() {
        differ.push(PageReport {
            page: expected.len().min(actual.len()) + 1,
            reason: format!(
                "{} pages, the reference has {}",
                actual.len(),
                expected.len()
            ),
        });
    }
    for (index, (expected, actual)) in expected.iter().zip(actual).enumerate() {
        let Some(reason) = page_difference(expected, actual, radius) else {
            continue;
        };
        let stem = out.join(format!("{}-page{}", side, index + 1));
        write_png(&stem.with_extension("reference.png"), expected)?;
        write_png(&stem.with_extension("actual.png"), actual)?;
        if let Some(overlay) = overlay(expected, actual) {
            write_png(&stem.with_extension("overlay.png"), &overlay)?;
        }
        differ.push(PageReport {
            page: index + 1,
            reason,
        });
    }
    Ok(differ)
}

/// Why two pages differ, or `None`.
fn page_difference(expected: &Raster, actual: &Raster, radius: usize) -> Option<String> {
    // Page sizes round to whole pixels differently on each side.
    if expected.width.abs_diff(actual.width) > 1 || expected.height.abs_diff(actual.height) > 1 {
        return Some(format!(
            "{}x{} px, the reference is {}x{}",
            actual.width, actual.height, expected.width, expected.height
        ));
    }
    let width = expected.width.min(actual.width);
    let height = expected.height.min(actual.height);
    let expected = expected.cropped(width, height);
    let actual = actual.cropped(width, height);

    // Blurred, a stem one dark pixel wide and the same stem split over two lighter ones agree.
    let (soft_expected, soft_actual) =
        (blur(&expected, width, height), blur(&actual, width, height));
    let missing = unmatched(&soft_expected, &soft_actual, width, height, radius);
    let extra = unmatched(&soft_actual, &soft_expected, width, height, radius);
    let ink = soft_expected
        .chunks_exact(3)
        .filter(|pixel| *pixel != [255, 255, 255])
        .count();
    if (missing + extra) as f64 > MAX_UNMATCHED * ink as f64 {
        return Some(format!(
            "{missing} pixels of the reference's ink missing, {extra} extra, of {ink}"
        ));
    }
    let (difference, x, y) = worst_tile(&expected, &actual, width, height)?;
    Some(format!(
        "{:+.0}% ink in the {TILE} px tile at ({x}, {y})",
        difference * 100.0
    ))
}

/// Inked pixels of `a` that `b` cannot explain: some channel lies outside the range
/// of `b`'s samples within `radius`, so no motion of `b`'s ink or its edges makes it.
fn unmatched(a: &[u8], b: &[u8], width: usize, height: usize, radius: usize) -> usize {
    let (low, high) = envelope(b, width, height, radius);
    a.chunks_exact(3)
        .enumerate()
        .filter(|(_, pixel)| *pixel != [255, 255, 255])
        .filter(|(index, pixel)| {
            pixel.iter().enumerate().any(|(channel, &sample)| {
                let at = index * 3 + channel;
                sample < low[at].saturating_sub(SAMPLE_TOLERANCE)
                    || sample > high[at].saturating_add(SAMPLE_TOLERANCE)
            })
        })
        .count()
}

/// Each sample averaged with its neighbors in a 3 by 3 box.
fn blur(rgb: &[u8], width: usize, height: usize) -> Vec<u8> {
    let pass = |samples: &[u8], stride: usize, count: usize| -> Vec<u8> {
        samples
            .iter()
            .enumerate()
            .map(|(at, &sample)| {
                let position = (at / stride) % count;
                let mut sum = u16::from(sample);
                let mut taken = 1;
                if position > 0 {
                    sum += u16::from(samples[at - stride]);
                    taken += 1;
                }
                if position + 1 < count {
                    sum += u16::from(samples[at + stride]);
                    taken += 1;
                }
                u8::try_from(sum / taken).unwrap_or(u8::MAX)
            })
            .collect()
    };
    pass(&pass(rgb, 3, width), width * 3, height)
}

/// Per sample, the least and greatest value of that channel within `radius` pixels.
fn envelope(rgb: &[u8], width: usize, height: usize, radius: usize) -> (Vec<u8>, Vec<u8>) {
    let window = |samples: &[u8], stride: usize, count: usize, pick: fn(u8, u8) -> u8| {
        let mut out = samples.to_vec();
        for (at, value) in out.iter_mut().enumerate() {
            let position = (at / stride) % count;
            let first = position.saturating_sub(radius);
            let last = (position + radius).min(count - 1);
            let base = at - position * stride;
            *value = (first..=last)
                .map(|step| samples[base + step * stride])
                .fold(*value, pick);
        }
        out
    };
    let rows = |pick: fn(u8, u8) -> u8| {
        let across = window(rgb, 3, width, pick);
        window(&across, width * 3, height, pick)
    };
    (rows(u8::min), rows(u8::max))
}

/// The tile whose amount of ink differs most, beyond the tolerance: how much and where.
fn worst_tile(
    expected: &[u8],
    actual: &[u8],
    width: usize,
    height: usize,
) -> Option<(f64, usize, usize)> {
    let full = (TILE * TILE * 3 * 255) as f64;
    let mut worst: Option<(f64, usize, usize)> = None;
    for y in (0..height).step_by(TILE) {
        for x in (0..width).step_by(TILE) {
            let ink = |samples: &[u8]| -> f64 {
                let mut sum = 0u64;
                for row in y..(y + TILE).min(height) {
                    let start = (row * width + x) * 3;
                    let end = (row * width + (x + TILE).min(width)) * 3;
                    sum += samples[start..end]
                        .iter()
                        .map(|&sample| u64::from(255 - sample))
                        .sum::<u64>();
                }
                sum as f64
            };
            let (a, b) = (ink(expected), ink(actual));
            let larger = a.max(b);
            if larger < MIN_TILE_INK * full {
                continue;
            }
            let difference = (b - a) / larger;
            if difference.abs() > MAX_TILE_DIFFERENCE
                && worst.is_none_or(|(most, _, _)| difference.abs() > most.abs())
            {
                worst = Some((difference, x, y));
            }
        }
    }
    worst
}

/// The reference in red and the other side in cyan, black where both have ink.
fn overlay(expected: &Raster, actual: &Raster) -> Option<Raster> {
    let width = expected.width.min(actual.width);
    let height = expected.height.min(actual.height);
    let a = expected.cropped(width, height);
    let b = actual.cropped(width, height);
    let gray = |pixel: &[u8]| {
        u8::try_from((u32::from(pixel[0]) + u32::from(pixel[1]) + u32::from(pixel[2])) / 3).ok()
    };
    let mut rgb = Vec::with_capacity(a.len());
    for (a, b) in a.chunks_exact(3).zip(b.chunks_exact(3)) {
        let (a, b) = (gray(a)?, gray(b)?);
        rgb.extend_from_slice(&[b, a, a]);
    }
    Some(Raster { width, height, rgb })
}

impl Raster {
    /// The top left `width` by `height` pixels.
    fn cropped(&self, width: usize, height: usize) -> Vec<u8> {
        if width == self.width {
            return self.rgb[..width * height * 3].to_vec();
        }
        self.rgb
            .chunks_exact(self.width * 3)
            .take(height)
            .flat_map(|row| &row[..width * 3])
            .copied()
            .collect()
    }
}

/// A binary PPM with 8-bit samples, as `mutool` and `texyon draw` write them.
fn read_ppm(path: &Path) -> Result<Raster> {
    let bytes = fs::read(path)?;
    let mut fields = Vec::new();
    let mut at = 0;
    while fields.len() < 4 {
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        if bytes.get(at) == Some(&b'#') {
            while bytes.get(at).is_some_and(|&byte| byte != b'\n') {
                at += 1;
            }
            continue;
        }
        let start = at;
        while bytes
            .get(at)
            .is_some_and(|byte| !byte.is_ascii_whitespace())
        {
            at += 1;
        }
        ensure!(at > start, "{} has a short header", path.display());
        fields.push(std::str::from_utf8(&bytes[start..at])?.to_owned());
    }
    ensure!(
        fields[0] == "P6" && fields[3] == "255",
        "{} is not an 8-bit binary PPM",
        path.display()
    );
    let width: usize = fields[1].parse()?;
    let height: usize = fields[2].parse()?;
    let rgb = bytes
        .get(at + 1..at + 1 + width * height * 3)
        .with_context(|| format!("{} is truncated", path.display()))?
        .to_vec();
    Ok(Raster { width, height, rgb })
}

fn write_png(path: &Path, raster: &Raster) -> Result<()> {
    let mut data = Vec::with_capacity(raster.rgb.len() + raster.height);
    for row in raster.rgb.chunks_exact(raster.width * 3) {
        data.push(0);
        data.extend_from_slice(row);
    }
    let mut zlib = ZlibEncoder::new(Vec::new(), Compression::fast());
    zlib.write_all(&data)?;
    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&u32::try_from(raster.width)?.to_be_bytes());
    header.extend_from_slice(&u32::try_from(raster.height)?.to_be_bytes());
    // 8-bit RGB, deflate, no filtering choice, no interlace.
    header.extend_from_slice(&[8, 2, 0, 0, 0]);

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, body) in [
        (b"IHDR", header),
        (b"IDAT", zlib.finish()?),
        (b"IEND", Vec::new()),
    ] {
        png.extend_from_slice(&u32::try_from(body.len())?.to_be_bytes());
        let mut crc = Crc::new();
        crc.update(kind);
        crc.update(&body);
        png.extend_from_slice(kind);
        png.extend_from_slice(&body);
        png.extend_from_slice(&crc.sum().to_be_bytes());
    }
    fs::write(path, png)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One row of gray samples as RGB.
    fn row(grays: &[u8]) -> Vec<u8> {
        grays.iter().flat_map(|&gray| [gray, gray, gray]).collect()
    }

    #[test]
    fn ink_may_move_within_the_radius() {
        let a = row(&[0, 255, 255, 255, 255]);
        let b = row(&[255, 255, 0, 255, 255]);
        assert_eq!(unmatched(&a, &b, 5, 1, 2), 0);
        assert_eq!(unmatched(&a, &b, 5, 1, 1), 1);
    }

    #[test]
    fn a_split_edge_matches_but_missing_ink_does_not() {
        let stem = row(&[255, 100, 255, 255, 255, 255]);
        let split = row(&[255, 175, 175, 255, 255, 255]);
        assert_eq!(unmatched(&stem, &split, 6, 1, 2), 1);
        assert_eq!(unmatched(&split, &stem, 6, 1, 2), 0);
        let blank = row(&[255; 6]);
        assert_eq!(unmatched(&stem, &blank, 6, 1, 2), 1);
    }

    #[test]
    fn another_color_does_not_match() {
        let red = vec![255, 0, 0, 255, 255, 255];
        let blue = vec![0, 0, 255, 255, 255, 255];
        assert_eq!(unmatched(&red, &blue, 2, 1, 1), 1);
        assert_eq!(unmatched(&red, &red, 2, 1, 1), 0);
    }

    #[test]
    fn heavier_ink_shows_in_a_tile() {
        let regular: Vec<u8> = (0..TILE * TILE)
            .flat_map(|at| if at % 4 == 0 { [0; 3] } else { [255; 3] })
            .collect();
        let bold: Vec<u8> = (0..TILE * TILE)
            .flat_map(|at| if at % 2 == 0 { [0; 3] } else { [255; 3] })
            .collect();
        assert_eq!(worst_tile(&regular, &regular, TILE, TILE), None);
        let (difference, x, y) = worst_tile(&regular, &bold, TILE, TILE).unwrap();
        assert_eq!((difference, x, y), (0.5, 0, 0));
    }
}
