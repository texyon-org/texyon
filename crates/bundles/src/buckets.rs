//! A bundle's index split by file name, so that a search reads one small bucket
//! instead of the whole index. Each bucket is an index of its own.

use crate::{FileIndex, Split, file_name};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    process,
};
use texyon_errors::prelude::*;

const MAGIC: [u8; 8] = *b"txbucket";
const COUNT: usize = 1 << 14;
/// The magic, then where the shared part and each bucket end, counted from here.
const HEADER_LEN: usize = MAGIC.len() + (COUNT + 1) * size_of::<u32>();

pub(crate) struct Buckets {
    file: File,
    shared: Vec<u8>,
    ends: Vec<u32>,
}

/// The bucket of `name`. FNV-1a, since the saved buckets outlive the process.
fn bucket_of(name: &str) -> usize {
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    });
    (hash >> 32) as usize % COUNT
}

impl Buckets {
    /// Opens saved buckets. Gives none if there are none or the file is damaged.
    pub(crate) fn open(path: &Path) -> Option<Buckets> {
        let mut file = File::open(path).ok()?;
        let mut header = vec![0; HEADER_LEN];
        file.read_exact(&mut header).ok()?;
        let (magic, ends) = header.split_at(MAGIC.len());
        let ends: Vec<u32> = ends
            .as_chunks()
            .0
            .iter()
            .map(|&bytes| u32::from_le_bytes(bytes))
            .collect();
        let len = HEADER_LEN as u64 + u64::from(*ends.last()?);
        if magic != MAGIC || !ends.is_sorted() || file.metadata().ok()?.len() != len {
            return None;
        }
        let mut shared = vec![0; ends[0] as usize];
        file.read_exact(&mut shared).ok()?;
        Some(Buckets { file, shared, ends })
    }

    /// Splits `index` and saves it at `path`. Does nothing for an index that can't be split.
    pub(crate) fn save<'this, T: FileIndex<'this>>(index: &T, path: &Path) -> Result<()> {
        let mut parts = vec![String::new(); COUNT + 1];
        let (shared, buckets) = parts.split_at_mut(1);
        let split = index.split(&mut |part| match part {
            Split::Shared(text) => shared[0].push_str(text),
            Split::File(name, text) => buckets[bucket_of(name)].push_str(text),
        });
        if !split {
            return Ok(());
        }

        let mut out = MAGIC.to_vec();
        let mut end = 0;
        for part in &parts {
            end += part.len();
            out.extend(u32::try_from(end)?.to_le_bytes());
        }
        out.extend(parts.iter().flat_map(|part| part.bytes()));

        // Parallel runs must not see half a file.
        let tmp = path.with_extension(format!("buckets-tmp-pid{}", process::id()));
        File::create(&tmp)?.write_all(&out)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    /// An index that holds every file a search for `name` can find.
    pub(crate) fn index_for(&mut self, name: &str) -> Result<Vec<u8>> {
        let bucket = bucket_of(file_name(name));
        let (start, end) = (self.ends[bucket], self.ends[bucket + 1]);
        self.file
            .seek(SeekFrom::Start(HEADER_LEN as u64 + u64::from(start)))?;
        let mut text = self.shared.clone();
        let len = text.len();
        text.resize(len + (end - start) as usize, 0);
        self.file.read_exact(&mut text[len..])?;
        Ok(text)
    }
}
