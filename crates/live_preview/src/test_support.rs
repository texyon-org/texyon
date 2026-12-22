//! Fixtures shared by this crate's unit tests.

use std::path::{Path, PathBuf};

use texyon_bundles::{Bundle, dir::DirBundle};
use texyon_errors::Result;
use texyon_io_base::{InputHandle, IoProvider, OpenResult, digest::DigestData};
use texyon_status_base::StatusBackend;

/// Path to a file in the workspace's shared `tests/` tree.
pub fn asset_path(parts: &[&str]) -> PathBuf {
    let mut path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests");
    path.extend(parts);
    path
}

/// The shared `tests/assets` directory, presented as a support bundle.
pub struct AssetBundle(DirBundle);

impl Default for AssetBundle {
    fn default() -> Self {
        AssetBundle(DirBundle::new(asset_path(&["assets"])))
    }
}

impl IoProvider for AssetBundle {
    fn input_open_name(
        &mut self,
        name: &str,
        status: &mut dyn StatusBackend,
    ) -> OpenResult<InputHandle> {
        self.0.input_open_name(name, status)
    }
}

impl Bundle for AssetBundle {
    fn get_digest(&mut self) -> Result<DigestData> {
        Ok(DigestData::zeros())
    }

    fn all_files(&mut self) -> Result<Vec<String>> {
        self.0.all_files()
    }
}
