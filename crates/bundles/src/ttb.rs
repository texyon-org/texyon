// Copyright 2023-2024 the Tectonic Project
// Licensed under the MIT License.

//! Common tools for the ttbv1 format, used in both
//! network and filesystem bundles.

use crate::{FileIndex, FileInfo, Split, file_name};
use hashbrown::HashTable;
use std::{
    collections::HashMap,
    convert::{TryFrom, TryInto},
    hash::{BuildHasher, RandomState},
    io::Read,
    ops::Range,
    str::FromStr,
};
use texyon_errors::prelude::*;
use texyon_io_base::digest::{self, DigestData};

pub struct TTBv1Header {
    pub index_start: u64,
    pub index_real_len: u32,
    pub index_gzip_len: u32,
    pub digest: DigestData,
}

impl TryFrom<[u8; 70]> for TTBv1Header {
    type Error = Error;

    fn try_from(header: [u8; 70]) -> Result<Self, Self::Error> {
        let signature = &header[0..14];
        let version = u32::from_le_bytes(header[14..18].try_into()?);
        let index_start = u64::from_le_bytes(header[18..26].try_into()?);
        let index_gzip_len = u32::from_le_bytes(header[26..30].try_into()?);
        let index_real_len = u32::from_le_bytes(header[30..34].try_into()?);
        let digest: DigestData = DigestData::from_str(&digest::bytes_to_hex(&header[34..66]))?;

        if signature != b"tectonicbundle" {
            bail!("this is not a bundle");
        }

        if version != 1 {
            bail!("wrong ttb version");
        }

        Ok(TTBv1Header {
            digest,
            index_start,
            index_real_len,
            index_gzip_len,
        })
    }
}

/// file info for TTbundle
#[derive(Clone, Debug)]
pub struct TTBFileInfo {
    pub start: u64,
    pub real_len: u32,
    pub gzip_len: u32,
    pub path: String,
    pub name: String,
    pub hash: Option<String>,
}

impl FileInfo for TTBFileInfo {
    fn name(&self) -> &str {
        &self.name
    }

    fn path(&self) -> &str {
        &self.path
    }
}

impl TTBFileInfo {
    /// Reads a `FILELIST` line: start, compressed length, length, hash and path.
    fn parse(line: &str) -> Result<TTBFileInfo> {
        let mut bits = line.splitn(5, ' ');
        let (Some(start), Some(gzip_len), Some(real_len), Some(hash), Some(path)) = (
            bits.next(),
            bits.next(),
            bits.next(),
            bits.next(),
            bits.next(),
        ) else {
            // TODO: preserve the warning info or something!
            bail!("malformed FILELIST line");
        };

        // Basic path validation, which also catches "/../".
        // TODO: more robust checks
        if path.starts_with('/') || path.contains("./") || path.contains("//") {
            bail!("bad bundle file path `{path}`");
        }

        Ok(TTBFileInfo {
            start: start.parse()?,
            gzip_len: gzip_len.parse()?,
            real_len: real_len.parse()?,
            path: path.to_owned(),
            name: file_name(path).to_owned(),
            hash: (hash != "nohash").then(|| hash.to_owned()),
        })
    }
}

/// The path a `FILELIST` line ends in.
fn line_path(line: &str) -> &str {
    line.splitn(5, ' ').nth(4).unwrap_or_default()
}

/// The name of the file a `FILELIST` line describes. Only a path holds slashes,
/// so most lines need no splitting.
fn line_name(line: &str) -> &str {
    line.rsplit_once('/')
        .map_or_else(|| line_path(line), |(_, name)| name)
}

/// The index of a bundle. It has a line per file, over a hundred thousand, of
/// which a run opens a few hundred, so lines stay text until a search finds them.
#[derive(Default, Debug)]
pub struct TTBFileIndex {
    text: String,
    /// Where each `FILELIST` line lies in `text`.
    lines: Vec<Range<usize>>,
    /// The first line with each file name, as an index into `lines`.
    by_name: HashTable<usize>,
    hasher: RandomState,

    search_orders: HashMap<String, Vec<String>>,
    default_search_order: String,
}

impl TTBFileIndex {
    fn line(&self, i: usize) -> Option<&str> {
        self.lines.get(i).map(|range| &self.text[range.clone()])
    }

    fn index_names(&mut self) {
        let Self {
            text,
            lines,
            by_name,
            hasher,
            ..
        } = self;
        let name = |i: usize| line_name(&text[lines[i].clone()]);
        by_name.reserve(lines.len(), |&i| hasher.hash_one(name(i)));
        for i in 0..lines.len() {
            by_name
                .entry(
                    hasher.hash_one(name(i)),
                    |&other| name(other) == name(i),
                    |&other| hasher.hash_one(name(other)),
                )
                .or_insert(i);
        }
    }

    /// The well-formed lines from line `first` on that name the same file.
    fn run(&self, first: usize) -> impl Iterator<Item = &str> {
        let name = self.line(first).map(line_name);
        (first..)
            .map_while(|i| self.line(i))
            .take_while(move |line| Some(line_name(line)) == name)
            .filter(|line| TTBFileInfo::parse(line).is_ok())
    }

    /// The files called `name`, from the first run of them in the index.
    fn named(&self, name: &str) -> Vec<TTBFileInfo> {
        self.by_name
            .find(self.hasher.hash_one(name), |&i| {
                self.line(i).is_some_and(|line| line_name(line) == name)
            })
            .into_iter()
            .flat_map(|&first| self.run(first))
            .filter_map(|line| TTBFileInfo::parse(line).ok())
            .collect()
    }
}

impl<'this> FileIndex<'this> for TTBFileIndex {
    type InfoType = TTBFileInfo;

    fn paths(&self) -> Vec<String> {
        self.lines
            .iter()
            .map(|range| line_path(&self.text[range.clone()]).to_owned())
            .collect()
    }

    fn len(&self) -> usize {
        self.lines.len()
    }

    fn initialize(&mut self, reader: &mut dyn Read) -> Result<()> {
        *self = Self::default();
        reader.read_to_string(&mut self.text)?;

        let mut mode = "";
        let mut start = 0;
        for line in self.text.split_inclusive('\n') {
            let line_start = start;
            start += line.len();
            let line = line.trim_end_matches(['\n', '\r']);

            if let Some(section) = line.strip_prefix('[') {
                mode = section.strip_suffix(']').unwrap_or(section);
                continue;
            }

            let (cmd, arg) = mode.split_once(':').unwrap_or((mode, ""));
            match cmd {
                "DEFAULTSEARCH" => self.default_search_order = line.to_owned(),
                "FILELIST" => self.lines.push(line_start..line_start + line.len()),
                "SEARCH" => self
                    .search_orders
                    .entry(arg.to_owned())
                    .or_default()
                    .push(line.to_owned()),
                _ => {}
            }
        }

        // A cut-off download ends in half a line.
        if let Some(last) = self.lines.last() {
            TTBFileInfo::parse(&self.text[last.clone()])?;
        }
        self.index_names();
        Ok(())
    }

    fn split(&self, put: &mut dyn FnMut(Split<'_>)) -> bool {
        let (Some(first), Some(last)) = (self.lines.first(), self.lines.last()) else {
            return false;
        };
        // Sections after the file list would be missing from the buckets.
        if !self.text[last.end..].trim().is_empty() {
            return false;
        }
        put(Split::Shared(&self.text[..first.start]));
        for &i in &self.by_name {
            for line in self.run(i) {
                put(Split::File(line_name(line), line));
                put(Split::File(line_name(line), "\n"));
            }
        }
        true
    }

    fn search(&self, name: &str) -> Option<TTBFileInfo> {
        // Edge case: absolute paths
        if name.starts_with('/') {
            return None;
        }

        // Some packages reference a path to a file. `fithesis4` is one example.
        let mut infos = self.named(file_name(name));
        if name.contains('/') {
            infos.retain(|info| info.path.ends_with(name));
            // TODO: warning when more than one matches. This shouldn't happen.
            return infos.pop().filter(|_| infos.is_empty());
        }

        // Even one match must lie in a directory we search.
        let search = self.search_orders.get(&self.default_search_order)?;
        search.iter().find_map(|rule| {
            // Search patterns start with slashes, but paths do not.
            let rule = rule.strip_prefix('/').unwrap_or(rule);
            infos
                .iter()
                .filter(|info| match rule.strip_suffix("//") {
                    Some(tree) => info
                        .path
                        .strip_prefix(tree)
                        .is_some_and(|rest| rest.starts_with('/')),
                    None => info.path.strip_suffix(name) == Some(rule),
                })
                // Of files with the same priority, pick the first of an
                // "alphabetic DFS" search order.
                .min_by(|a, b| a.path.cmp(&b.path))
                .cloned()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(files: &str) -> TTBFileIndex {
        let text = format!(
            "[DEFAULTSEARCH]\nMAIN\n[SEARCH:MAIN]\n/\n/tex/latex//\n/tex//\n/fonts/\n[FILELIST]\n{files}"
        );
        let mut index = TTBFileIndex::default();
        index.initialize(&mut text.as_bytes()).expect("an index");
        index
    }

    fn found(index: &TTBFileIndex, name: &str) -> Option<String> {
        index.search(name).map(|info| info.path)
    }

    #[test]
    fn a_line_gives_every_field() {
        let index = index("7 8 9 nohash top file.tex\n10 20 30 abc tex/latex/a b/c.sty\n");
        let info = index.search("c.sty").expect("c.sty");
        assert_eq!((info.start, info.gzip_len, info.real_len), (10, 20, 30));
        assert_eq!(
            (info.path.as_str(), info.name.as_str()),
            ("tex/latex/a b/c.sty", "c.sty")
        );
        assert_eq!(info.hash.as_deref(), Some("abc"));
        let top = index.search("top file.tex").expect("top file.tex");
        assert_eq!((top.start, top.hash), (7, None));
        assert_eq!(index.paths(), ["top file.tex", "tex/latex/a b/c.sty"]);
    }

    #[test]
    fn the_earliest_rule_wins_and_then_the_first_path() {
        let index = index(concat!(
            "0 1 1 nohash tex/generic/x.sty\n",
            "0 1 1 nohash tex/latex/b/x.sty\n",
            "0 1 1 nohash tex/latex/a/x.sty\n",
        ));
        assert_eq!(found(&index, "x.sty").as_deref(), Some("tex/latex/a/x.sty"));
    }

    #[test]
    fn only_searched_folders_count_and_one_slash_means_no_subfolders() {
        let index = index(concat!(
            "0 1 1 nohash doc/a.tex\n",
            "0 1 1 nohash fonts/b.tfm\n",
            "0 1 1 nohash fonts/sub/c.tfm\n",
            "0 1 1 nohash tex/latexmore/d.sty\n",
        ));
        assert_eq!(found(&index, "a.tex"), None);
        assert_eq!(found(&index, "b.tfm").as_deref(), Some("fonts/b.tfm"));
        assert_eq!(found(&index, "c.tfm"), None);
        assert_eq!(
            found(&index, "d.sty").as_deref(),
            Some("tex/latexmore/d.sty")
        );
    }

    #[test]
    fn a_name_with_a_folder_matches_one_path_anywhere() {
        let index = index(concat!(
            "0 1 1 nohash doc/one/a.tex\n",
            "0 1 1 nohash doc/two/a.tex\n",
        ));
        assert_eq!(found(&index, "one/a.tex").as_deref(), Some("doc/one/a.tex"));
        assert_eq!(found(&index, "/doc/one/a.tex"), None);
        assert_eq!(found(&index, "three/a.tex"), None);
    }

    #[test]
    fn a_path_that_leaves_the_bundle_is_never_found() {
        let index = index("0 1 1 nohash tex/latex/../../e.sty\n0 1 1 nohash tex/ok.sty\n");
        assert_eq!(found(&index, "e.sty"), None);
        assert_eq!(found(&index, "ok.sty").as_deref(), Some("tex/ok.sty"));
    }

    #[test]
    fn a_cut_off_index_is_refused() {
        let text = "[FILELIST]\n0 1 1 nohash a.tex\n0 1 1";
        assert!(
            TTBFileIndex::default()
                .initialize(&mut text.as_bytes())
                .is_err()
        );
    }
}
