//! `draw`: the pages of an XDV file as the live preview shows them.

use std::{
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};

use clap::Parser;
use texyon::{
    config::PersistentConfig,
    errmsg,
    errors::{Error, Result},
    live_preview::{BundleResourceProvider, FrozenBundle, PreviewPipeline},
    status::StatusBackend,
    tt_warning,
};
use texyon_bundles::detect_bundle;
use texyon_preview_render::MupdfBackend;

use crate::{CommandCustomizations, TexyonCommand};

/// Bp per inch.
const BP_PER_INCH: f32 = 72.0;

/// Draw the pages of an XDV file as the live preview does, one PPM image each.
#[derive(Debug, Eq, PartialEq, Parser)]
pub struct DrawCommand {
    /// The XDV file
    #[arg(value_hint = clap::ValueHint::FilePath)]
    input: PathBuf,

    /// Use this URL or path to find resource files instead of the default
    #[arg(long, short)]
    bundle: Option<String>,

    /// Use only resource files cached locally
    #[arg(short = 'C', long)]
    only_cached: bool,

    /// Pixels per inch
    #[arg(long, default_value_t = 100)]
    dpi: u16,

    /// Draw at most this many pages, from the first
    #[arg(long)]
    max_pages: Option<usize>,

    /// The directory for the images, `<name>-<page>.ppm` each [default: the input's]
    #[arg(long, short)]
    outdir: Option<PathBuf>,
}

impl TexyonCommand for DrawCommand {
    fn customize(&self, _customizations: &mut CommandCustomizations) {}

    fn execute(self, config: PersistentConfig, status: &mut dyn StatusBackend) -> Result<i32> {
        let bundle = match &self.bundle {
            Some(name) => detect_bundle(name.clone(), self.only_cached, None)?
                .ok_or_else::<Error, _>(|| errmsg!("`{name}` doesn't specify a valid bundle."))?,
            None => config.default_bundle(self.only_cached)?,
        };
        let xdv = fs::read(&self.input)?;
        let root = self
            .input
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .to_owned();
        let provider = BundleResourceProvider::new(FrozenBundle::new(bundle), Some(root.clone()))
            .map_err::<Error, _>(|error| errmsg!("{error}"))?;
        let backend = MupdfBackend::new().map_err::<Error, _>(|error| errmsg!("{error}"))?;
        let mut pipeline = PreviewPipeline::new(provider, backend);
        let pages = pipeline.load(&xdv).map_err::<Error, _>(|error| {
            errmsg!("could not read {}: {error}", self.input.display())
        })?;

        let outdir = self.outdir.unwrap_or(root);
        fs::create_dir_all(&outdir)?;
        let stem = self
            .input
            .file_stem()
            .ok_or_else::<Error, _>(|| errmsg!("{} has no file name", self.input.display()))?
            .to_string_lossy();
        let scale = f32::from(self.dpi) / BP_PER_INCH;
        let count = self
            .max_pages
            .map_or(pages.len(), |max| max.min(pages.len()));
        for (index, page) in pages.iter().enumerate().take(count) {
            if !page.unsupported.is_empty() {
                let names: Vec<&str> = page.unsupported.keys().map(String::as_str).collect();
                tt_warning!(
                    status,
                    "page {} is drawn without: {}",
                    index + 1,
                    names.join(", ")
                );
            }
            let drawn = pipeline
                .rasterize(&[index], scale)
                .map_err::<Error, _>(|error| {
                    errmsg!("could not draw page {}: {error}", index + 1)
                })?;
            for (_, raster) in drawn {
                write_ppm(&outdir.join(format!("{stem}-{}.ppm", index + 1)), &raster)?;
            }
        }
        Ok(0)
    }
}

/// Writes a backend raster, width and height as little-endian `u32` then RGBA rows, as a PPM.
fn write_ppm(path: &Path, raster: &[u8]) -> Result<()> {
    let (width, rest) = raster
        .split_first_chunk::<4>()
        .ok_or_else::<Error, _>(|| errmsg!("the renderer returned a truncated page"))?;
    let (height, rgba) = rest
        .split_first_chunk::<4>()
        .ok_or_else::<Error, _>(|| errmsg!("the renderer returned a truncated page"))?;
    let (width, height) = (u32::from_le_bytes(*width), u32::from_le_bytes(*height));
    let mut out = BufWriter::new(fs::File::create(path)?);
    write!(out, "P6\n{width} {height}\n255\n")?;
    for pixel in rgba.chunks_exact(4) {
        out.write_all(&pixel[..3])?;
    }
    out.flush()?;
    Ok(())
}
