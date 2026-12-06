//! PDF object syntax, as `pdf:` specials and `pdf:code` content carry it.
//!
//! The primitives read as dvipdfmx's `pdfparse.c` and `spc_util.c` read them.

use crate::units::SP_TO_BP;

/// One PDF object, borrowing names and keywords from the input.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Object<'a> {
    /// `null`.
    Null,
    /// `true` or `false`.
    Boolean(bool),
    /// An integer or real.
    Number(f32),
    /// A name without its slash, `#` escapes left as written.
    Name(&'a [u8]),
    /// A literal or hex string, decoded.
    String(Vec<u8>),
    /// An array.
    Array(Vec<Object<'a>>),
    /// A dictionary.
    Dictionary(Dictionary<'a>),
    /// A bare word: an operator in content, or a dvipdfmx keyword such as `@thispage`.
    Keyword(&'a [u8]),
}

/// Dictionary entries in the order written.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Dictionary<'a>(Vec<(&'a [u8], Object<'a>)>);

impl<'a> Dictionary<'a> {
    /// The value of `key`, if present.
    pub(crate) fn get(&self, key: &[u8]) -> Option<&Object<'a>> {
        self.0
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value)
    }
}

impl<'a> Object<'a> {
    pub(crate) fn number(&self) -> Option<f32> {
        match self {
            Self::Number(value) => Some(*value),
            _ => None,
        }
    }

    pub(crate) fn name(&self) -> Option<&'a [u8]> {
        match self {
            Self::Name(name) => Some(name),
            _ => None,
        }
    }

    pub(crate) fn string(&self) -> Option<&[u8]> {
        match self {
            Self::String(bytes) => Some(bytes),
            _ => None,
        }
    }

    pub(crate) fn array(&self) -> Option<&[Self]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    pub(crate) fn dictionary(&self) -> Option<&Dictionary<'a>> {
        match self {
            Self::Dictionary(dictionary) => Some(dictionary),
            _ => None,
        }
    }

    /// An array whose items are all numbers.
    pub(crate) fn numbers(&self) -> Option<Vec<f32>> {
        self.array()?.iter().map(Self::number).collect()
    }
}

/// A reading position in special or content bytes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cursor<'a> {
    rest: &'a [u8],
}

fn is_white(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c | 0)
}

fn is_delimiter(byte: u8) -> bool {
    matches!(
        byte,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

fn is_regular(byte: u8) -> bool {
    !is_white(byte) && !is_delimiter(byte)
}

impl<'a> Cursor<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { rest: bytes }
    }

    /// Whether only white space and comments remain.
    pub(crate) fn at_end(&mut self) -> bool {
        self.skip_white();
        self.rest.is_empty()
    }

    /// Skip white space and comments.
    pub(crate) fn skip_white(&mut self) {
        loop {
            match self.rest.first() {
                Some(&byte) if is_white(byte) => self.rest = &self.rest[1..],
                Some(b'%') => {
                    let end = self
                        .rest
                        .iter()
                        .position(|byte| matches!(byte, b'\n' | b'\r'))
                        .unwrap_or(self.rest.len());
                    self.rest = &self.rest[end..];
                }
                _ => return,
            }
        }
    }

    /// Take `byte` if it comes next, after white space.
    pub(crate) fn eat(&mut self, byte: u8) -> bool {
        self.skip_white();
        let found = self.rest.first() == Some(&byte);
        if found {
            self.rest = &self.rest[1..];
        }
        found
    }

    /// A signed decimal without exponent, as dvipdfmx's `parse_number` reads one.
    pub(crate) fn number(&mut self) -> Option<f32> {
        self.skip_white();
        let bytes = self.rest;
        let mut end = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
        let integer = end;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        let mut digits = end - integer;
        if bytes.get(end) == Some(&b'.') {
            end += 1;
            let fraction = end;
            while bytes.get(end).is_some_and(u8::is_ascii_digit) {
                end += 1;
            }
            digits += end - fraction;
        }
        if digits == 0 {
            return None;
        }
        let value = std::str::from_utf8(&bytes[..end]).ok()?.parse().ok()?;
        self.rest = &bytes[end..];
        Some(value)
    }

    /// A C identifier, as dvipdfmx's `parse_c_ident` reads a key or unit.
    pub(crate) fn ident(&mut self) -> Option<&'a [u8]> {
        self.skip_white();
        let bytes = self.rest;
        if !bytes
            .first()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
        {
            return None;
        }
        let end = bytes
            .iter()
            .position(|byte| !(byte.is_ascii_alphanumeric() || *byte == b'_'))
            .unwrap_or(bytes.len());
        self.rest = &bytes[end..];
        Some(&bytes[..end])
    }

    /// A TeX dimension in big points, as dvipdfmx's `spc_util_read_length` reads one.
    ///
    /// A bare number is already in big points. `true` units undo the magnification `mag`.
    pub(crate) fn length(&mut self, mag: f32) -> Option<f32> {
        let mut ahead = *self;
        let value = ahead.number()?;
        let after_number = ahead;
        let Some(mut unit) = ahead.ident() else {
            *self = after_number;
            return Some(value);
        };
        let mut scale = 1.0;
        if let Some(rest) = unit.strip_prefix(b"true") {
            scale /= if mag == 0.0 { 1.0 } else { mag };
            unit = if rest.is_empty() {
                ahead.ident()?
            } else {
                rest
            };
        }
        scale *= match unit {
            b"bp" => 1.0,
            b"pt" => 72.0 / 72.27,
            b"in" => 72.0,
            b"cm" => 72.0 / 2.54,
            b"mm" => 72.0 / 25.4,
            b"pc" => 12.0 * 72.0 / 72.27,
            b"dd" => 1238.0 / 1157.0 * 72.0 / 72.27,
            b"cc" => 12.0 * 1238.0 / 1157.0 * 72.0 / 72.27,
            b"sp" => SP_TO_BP,
            _ => return None,
        };
        *self = ahead;
        Some(value * scale)
    }

    /// The next object, or `None` at the end or on malformed input, leaving the cursor unmoved.
    pub(crate) fn object(&mut self) -> Option<Object<'a>> {
        let mut ahead = *self;
        let object = ahead.read_object()?;
        *self = ahead;
        Some(object)
    }

    fn read_object(&mut self) -> Option<Object<'a>> {
        self.skip_white();
        match *self.rest.first()? {
            b'/' => {
                self.rest = &self.rest[1..];
                Some(Object::Name(self.regular_run()))
            }
            b'(' => self.literal_string().map(Object::String),
            b'<' if self.rest.get(1) == Some(&b'<') => {
                self.rest = &self.rest[2..];
                self.dictionary_body().map(Object::Dictionary)
            }
            b'<' => self.hex_string().map(Object::String),
            b'[' => {
                self.rest = &self.rest[1..];
                let mut items = Vec::new();
                while !self.eat(b']') {
                    items.push(self.read_object()?);
                }
                Some(Object::Array(items))
            }
            byte if byte.is_ascii_digit() || matches!(byte, b'+' | b'-' | b'.') => {
                let mut ahead = *self;
                match ahead.number() {
                    Some(value) if ahead.rest.first().is_none_or(|&next| !is_regular(next)) => {
                        *self = ahead;
                        Some(Object::Number(value))
                    }
                    _ => self.keyword(),
                }
            }
            byte if is_regular(byte) => self.keyword(),
            _ => None,
        }
    }

    fn regular_run(&mut self) -> &'a [u8] {
        let end = self
            .rest
            .iter()
            .position(|&byte| !is_regular(byte))
            .unwrap_or(self.rest.len());
        let (run, rest) = self.rest.split_at(end);
        self.rest = rest;
        run
    }

    fn keyword(&mut self) -> Option<Object<'a>> {
        Some(match self.regular_run() {
            b"null" => Object::Null,
            b"true" => Object::Boolean(true),
            b"false" => Object::Boolean(false),
            word => Object::Keyword(word),
        })
    }

    fn dictionary_body(&mut self) -> Option<Dictionary<'a>> {
        let mut entries = Vec::new();
        loop {
            self.skip_white();
            if let Some(rest) = self.rest.strip_prefix(b">>") {
                self.rest = rest;
                return Some(Dictionary(entries));
            }
            let Object::Name(key) = self.read_object()? else {
                return None;
            };
            entries.push((key, self.read_object()?));
        }
    }

    fn literal_string(&mut self) -> Option<Vec<u8>> {
        let mut bytes = self.rest[1..].iter().copied().enumerate().peekable();
        let mut value = Vec::new();
        let mut depth = 1usize;
        while let Some((at, byte)) = bytes.next() {
            match byte {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        self.rest = &self.rest[at + 2..];
                        return Some(value);
                    }
                }
                b'\\' => {
                    let (_, escaped) = bytes.next()?;
                    match escaped {
                        b'n' => value.push(b'\n'),
                        b'r' => value.push(b'\r'),
                        b't' => value.push(b'\t'),
                        b'b' => value.push(0x08),
                        b'f' => value.push(0x0c),
                        b'0'..=b'7' => {
                            let mut code = u32::from(escaped - b'0');
                            for _ in 0..2 {
                                match bytes.peek() {
                                    Some(&(_, digit @ b'0'..=b'7')) => {
                                        code = code * 8 + u32::from(digit - b'0');
                                        bytes.next();
                                    }
                                    _ => break,
                                }
                            }
                            value.push(u8::try_from(code & 0xff).ok()?);
                        }
                        b'\r' => {
                            bytes.next_if(|&(_, next)| next == b'\n');
                        }
                        b'\n' => {}
                        other => value.push(other),
                    }
                    continue;
                }
                _ => {}
            }
            value.push(byte);
        }
        None
    }

    fn hex_string(&mut self) -> Option<Vec<u8>> {
        let close = self.rest.iter().position(|&byte| byte == b'>')?;
        let digits: Vec<u8> = self.rest[1..close]
            .iter()
            .filter(|&&byte| !is_white(byte))
            .map(|&byte| {
                char::from(byte)
                    .to_digit(16)
                    .and_then(|digit| u8::try_from(digit).ok())
            })
            .collect::<Option<_>>()?;
        self.rest = &self.rest[close + 1..];
        Some(
            digits
                .chunks(2)
                .map(|pair| pair[0] << 4 | pair.get(1).copied().unwrap_or(0))
                .collect(),
        )
    }
}

/// Content objects in order, skipping what does not read so one bad token loses nothing else.
impl<'a> Iterator for Cursor<'a> {
    type Item = Object<'a>;

    fn next(&mut self) -> Option<Object<'a>> {
        while !self.at_end() {
            if let Some(object) = self.object() {
                return Some(object);
            }
            self.rest = &self.rest[1..];
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn objects(text: &str) -> Vec<Object<'_>> {
        Cursor::new(text.as_bytes()).collect()
    }

    #[test]
    fn content_reads_as_operands_then_operators() {
        assert_eq!(
            objects("1 0 0 RG [3 2] 0 d /GS1 gs % note\n.5 -2. m"),
            [
                Object::Number(1.0),
                Object::Number(0.0),
                Object::Number(0.0),
                Object::Keyword(b"RG"),
                Object::Array(vec![Object::Number(3.0), Object::Number(2.0)]),
                Object::Number(0.0),
                Object::Keyword(b"d"),
                Object::Name(b"GS1"),
                Object::Keyword(b"gs"),
                Object::Number(0.5),
                Object::Number(-2.0),
                Object::Keyword(b"m"),
            ]
        );
    }

    #[test]
    fn a_word_that_starts_like_a_number_is_a_keyword() {
        assert_eq!(
            objects("f* 1e5"),
            [Object::Keyword(b"f*"), Object::Keyword(b"1e5")]
        );
    }

    #[test]
    fn nested_dictionaries_keep_their_own_keys() {
        let [Object::Dictionary(annot)] =
            &objects("<</Border[0 0 1[3]]/A<</S/GoTo/D(x)>>/F 4 /H/I>>")[..]
        else {
            panic!("expected one dictionary");
        };
        assert_eq!(annot.get(b"D"), None);
        assert_eq!(annot.get(b"F"), Some(&Object::Number(4.0)));
        assert_eq!(annot.get(b"H"), Some(&Object::Name(b"I")));
        let action = annot.get(b"A").and_then(Object::dictionary).unwrap();
        assert_eq!(action.get(b"D").and_then(Object::string), Some(&b"x"[..]));
        let border = annot.get(b"Border").and_then(Object::array).unwrap();
        assert_eq!(border[3].numbers(), Some(vec![3.0]));
    }

    #[test]
    fn literal_strings_decode_escapes_and_balance_parentheses() {
        let mut cursor = Cursor::new(
            br"(a(b)c\)\n\101\0618\\\
d) rest",
        );
        assert_eq!(
            cursor.object(),
            Some(Object::String(b"a(b)c)\nA18\\d".to_vec()))
        );
        assert_eq!(cursor.object(), Some(Object::Keyword(b"rest")));
    }

    #[test]
    fn hex_strings_decode_and_pad_an_odd_digit() {
        assert_eq!(
            Cursor::new(b"<48 69 7>").object(),
            Some(Object::String(b"Hip".to_vec()))
        );
    }

    #[test]
    fn malformed_objects_are_refused_without_moving() {
        for text in ["(open", "[1 2", "<</A>>", "<<1 2>>", "<4G>", ")"] {
            let mut cursor = Cursor::new(text.as_bytes());
            assert_eq!(cursor.object(), None, "{text}");
            assert_eq!(
                cursor.collect::<Vec<_>>(),
                objects(text),
                "{text} moved the cursor"
            );
        }
    }

    #[test]
    fn content_skips_what_does_not_read() {
        assert_eq!(
            objects("] 1 ) w"),
            [Object::Number(1.0), Object::Keyword(b"w")]
        );
    }

    #[test]
    fn keywords_name_null_and_booleans() {
        assert_eq!(
            objects("null true false @thispage"),
            [
                Object::Null,
                Object::Boolean(true),
                Object::Boolean(false),
                Object::Keyword(b"@thispage"),
            ]
        );
    }

    #[test]
    fn lengths_read_units_and_true_dimensions() {
        let length = |text: &str, mag| Cursor::new(text.as_bytes()).length(mag);
        assert_eq!(length("72.27pt", 1.0), Some(72.0));
        assert_eq!(length("1 in", 1.0), Some(72.0));
        assert_eq!(length("2.54cm", 1.0), Some(72.0));
        assert_eq!(length("10", 1.0), Some(10.0));
        assert_eq!(length("1truein", 2.0), Some(36.0));
        assert_eq!(length("1 true in", 2.0), Some(36.0));
        assert_eq!(length("1 height", 1.0), None);

        let mut cursor = Cursor::new(b"10 /Next");
        assert_eq!(cursor.length(1.0), Some(10.0));
        assert_eq!(cursor.object(), Some(Object::Name(b"Next")));
    }

    #[test]
    fn idents_are_c_identifiers() {
        let mut cursor = Cursor::new(b" width_2.5");
        assert_eq!(cursor.ident(), Some(&b"width_2"[..]));
        assert_eq!(cursor.ident(), None);
        assert_eq!(cursor.number(), Some(0.5));
    }
}
