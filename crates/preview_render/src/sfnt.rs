//! Font-wide line metrics read straight from an sfnt's tables.

/// The `hhea` ascender and descender, in units of the `head` em.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LineMetrics {
    pub(crate) ascender: i16,
    pub(crate) descender: i16,
    pub(crate) units_per_em: u16,
}

/// Line metrics of face `face_index`, or `None` for anything but a readable sfnt.
pub(crate) fn line_metrics(font: &[u8], face_index: u32) -> Option<LineMetrics> {
    let offset = face_offset(font, face_index)?;
    let head = table(font, offset, *b"head")?;
    let hhea = table(font, offset, *b"hhea")?;
    let units_per_em = u16::from_be_bytes(read(head, 18)?);
    (units_per_em > 0).then_some(LineMetrics {
        ascender: i16::from_be_bytes(read(hhea, 4)?),
        descender: i16::from_be_bytes(read(hhea, 6)?),
        units_per_em,
    })
}

/// Where a face's table directory starts, which only a collection moves.
fn face_offset(font: &[u8], face_index: u32) -> Option<usize> {
    if read(font, 0)? != *b"ttcf" {
        return Some(0);
    }
    if face_index >= u32::from_be_bytes(read(font, 8)?) {
        return None;
    }
    let entry = usize::try_from(face_index)
        .ok()?
        .checked_mul(4)?
        .checked_add(12)?;
    usize::try_from(u32::from_be_bytes(read(font, entry)?)).ok()
}

fn table(font: &[u8], offset: usize, tag: [u8; 4]) -> Option<&[u8]> {
    let count = u16::from_be_bytes(read(font, offset.checked_add(4)?)?);
    (0..usize::from(count)).find_map(|index| {
        let record = offset.checked_add(12 + 16 * index)?;
        if read(font, record)? != tag {
            return None;
        }
        let start = usize::try_from(u32::from_be_bytes(read(font, record + 8)?)).ok()?;
        let length = usize::try_from(u32::from_be_bytes(read(font, record + 12)?)).ok()?;
        font.get(start..start.checked_add(length)?)
    })
}

fn read<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at.checked_add(N)?)?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const INCONSOLATA: &[u8] = include_bytes!("../../../tests/assets/Inconsolatazi4-Regular.otf");
    const CLARA: &[u8] = include_bytes!("../../../tests/assets/clarabi.otf");

    /// A TrueType collection of `fonts`, each moved behind the header with its table offsets.
    fn collection(fonts: &[&[u8]]) -> Vec<u8> {
        let mut bytes = b"ttcf\0\x01\0\0".to_vec();
        bytes.extend_from_slice(&u32::try_from(fonts.len()).unwrap().to_be_bytes());
        let mut start = 12 + 4 * fonts.len();
        for font in fonts {
            bytes.extend_from_slice(&u32::try_from(start).unwrap().to_be_bytes());
            start += font.len();
        }
        for font in fonts {
            let shift = u32::try_from(bytes.len()).unwrap();
            let mut moved = font.to_vec();
            let count = usize::from(u16::from_be_bytes([moved[4], moved[5]]));
            for record in (0..count).map(|index| 12 + 16 * index + 8) {
                let offset = u32::from_be_bytes(moved[record..record + 4].try_into().unwrap());
                moved[record..record + 4].copy_from_slice(&(offset + shift).to_be_bytes());
            }
            bytes.extend_from_slice(&moved);
        }
        bytes
    }

    #[test]
    fn an_opentype_font_gives_its_hhea_metrics() {
        assert_eq!(
            line_metrics(INCONSOLATA, 0),
            Some(LineMetrics {
                ascender: 835,
                descender: -177,
                units_per_em: 1000,
            })
        );
    }

    #[test]
    fn a_collection_reads_the_requested_face() {
        let fonts = collection(&[INCONSOLATA, CLARA]);
        assert_eq!(line_metrics(&fonts, 0), line_metrics(INCONSOLATA, 0));
        assert_eq!(
            line_metrics(&fonts, 1),
            Some(LineMetrics {
                ascender: 853,
                descender: -220,
                units_per_em: 1000,
            })
        );
        assert_eq!(line_metrics(&fonts, 2), None);
    }

    #[test]
    fn a_type1_program_has_no_line_metrics() {
        let font = include_bytes!("../../../tests/assets/cmr10.pfb");
        assert_eq!(line_metrics(font, 0), None);
    }
}
