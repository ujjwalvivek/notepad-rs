//! File bytes <-> editor text. The buffer always holds LF-normalized UTF-8;
//! the original encoding and dominant line ending are remembered per
//! document and restored on save, so files round-trip byte-identically.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Windows1252,
}

impl Encoding {
    pub const ALL: [Encoding; 5] = [
        Encoding::Utf8,
        Encoding::Utf8Bom,
        Encoding::Utf16Le,
        Encoding::Utf16Be,
        Encoding::Windows1252,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf8Bom => "UTF-8 with BOM",
            Encoding::Utf16Le => "UTF-16 LE",
            Encoding::Utf16Be => "UTF-16 BE",
            Encoding::Windows1252 => "Windows 1252",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Encoding::Utf8 => "utf8",
            Encoding::Utf8Bom => "utf8bom",
            Encoding::Utf16Le => "utf16le",
            Encoding::Utf16Be => "utf16be",
            Encoding::Windows1252 => "win1252",
        }
    }

    pub fn from_key(key: &str) -> Option<Encoding> {
        Encoding::ALL.into_iter().find(|e| e.key() == key)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eol {
    Lf,
    Crlf,
    Cr,
}

impl Eol {
    pub const ALL: [Eol; 3] = [Eol::Crlf, Eol::Lf, Eol::Cr];

    pub fn seq(self) -> &'static str {
        match self {
            Eol::Lf => "\n",
            Eol::Crlf => "\r\n",
            Eol::Cr => "\r",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Eol::Lf => "LF",
            Eol::Crlf => "CRLF",
            Eol::Cr => "CR",
        }
    }

    pub fn from_key(key: &str) -> Option<Eol> {
        Eol::ALL.into_iter().find(|e| e.label() == key)
    }

    /// New documents follow the platform convention.
    pub fn platform() -> Eol {
        Eol::Crlf
    }
}

/// Dominant line ending, counted on bytes (fast on large files).
pub fn detect_eol(bytes: &[u8]) -> Eol {
    let (mut crlf, mut lf, mut cr) = (0usize, 0usize, 0usize);
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' if bytes.get(i + 1) == Some(&b'\n') => {
                crlf += 1;
                i += 1;
            }
            b'\r' => cr += 1,
            b'\n' => lf += 1,
            _ => {}
        }
        i += 1;
    }
    if crlf == 0 && lf == 0 && cr == 0 {
        Eol::platform()
    } else if crlf >= lf && crlf >= cr {
        Eol::Crlf
    } else if cr > lf {
        Eol::Cr
    } else {
        Eol::Lf
    }
}

/// Replace CRLF / CR with LF. Borrows when there is nothing to change.
fn normalize(text: String) -> String {
    if !text.as_bytes().contains(&b'\r') {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

/// Decode file bytes: BOM sniffing, then strict UTF-8, then Windows-1252.
pub fn decode(bytes: &[u8]) -> (String, Encoding, Eol) {
    let (text, encoding) = if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        (String::from_utf8_lossy(rest).into_owned(), Encoding::Utf8Bom)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        (
            encoding_rs::UTF_16LE.decode_without_bom_handling(rest).0.into_owned(),
            Encoding::Utf16Le,
        )
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        (
            encoding_rs::UTF_16BE.decode_without_bom_handling(rest).0.into_owned(),
            Encoding::Utf16Be,
        )
    } else {
        match std::str::from_utf8(bytes) {
            Ok(text) => (text.to_owned(), Encoding::Utf8),
            Err(_) => (
                encoding_rs::WINDOWS_1252.decode_without_bom_handling(bytes).0.into_owned(),
                Encoding::Windows1252,
            ),
        }
    };
    let eol = detect_eol(text.as_bytes());
    (normalize(text), encoding, eol)
}

/// Encode LF-normalized editor text back to file bytes.
pub fn encode(text: &str, encoding: Encoding, eol: Eol) -> Vec<u8> {
    let converted: std::borrow::Cow<str> = if eol == Eol::Lf {
        text.into()
    } else {
        text.replace('\n', eol.seq()).into()
    };
    match encoding {
        Encoding::Utf8 => converted.into_owned().into_bytes(),
        Encoding::Utf8Bom => {
            let mut out = Vec::with_capacity(converted.len() + 3);
            out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            out.extend_from_slice(converted.as_bytes());
            out
        }
        // encoding_rs only *decodes* UTF-16 (WHATWG), so encode by hand.
        Encoding::Utf16Le => {
            let mut out = Vec::with_capacity(converted.len() * 2 + 2);
            out.extend_from_slice(&[0xFF, 0xFE]);
            for unit in converted.encode_utf16() {
                out.extend_from_slice(&unit.to_le_bytes());
            }
            out
        }
        Encoding::Utf16Be => {
            let mut out = Vec::with_capacity(converted.len() * 2 + 2);
            out.extend_from_slice(&[0xFE, 0xFF]);
            for unit in converted.encode_utf16() {
                out.extend_from_slice(&unit.to_be_bytes());
            }
            out
        }
        Encoding::Windows1252 => encoding_rs::WINDOWS_1252.encode(&converted).0.into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(bytes: &[u8]) -> Vec<u8> {
        let (text, encoding, eol) = decode(bytes);
        encode(&text, encoding, eol)
    }

    #[test]
    fn utf8_crlf_roundtrips() {
        let bytes = b"a\r\nb\r\n".to_vec();
        let (text, encoding, eol) = decode(&bytes);
        assert_eq!(text, "a\nb\n");
        assert_eq!(encoding, Encoding::Utf8);
        assert_eq!(eol, Eol::Crlf);
        assert_eq!(encode(&text, encoding, eol), bytes);
    }

    #[test]
    fn utf8_bom_roundtrips() {
        let bytes = [&[0xEF, 0xBB, 0xBF][..], b"hi\n"].concat();
        assert_eq!(roundtrip(&bytes), bytes);
    }

    #[test]
    fn utf16le_roundtrips() {
        let bytes = vec![0xFF, 0xFE, b'x', 0x00, b'\n', 0x00];
        let (text, encoding, eol) = decode(&bytes);
        assert_eq!(text, "x\n");
        assert_eq!(encoding, Encoding::Utf16Le);
        assert_eq!(eol, Eol::Lf);
        assert_eq!(encode(&text, encoding, eol), bytes);
    }

    #[test]
    fn utf16be_roundtrips() {
        let bytes = vec![0xFE, 0xFF, 0x00, b'x', 0x00, b'\r', 0x00, b'\n'];
        assert_eq!(roundtrip(&bytes), bytes);
    }

    #[test]
    fn windows1252_roundtrips() {
        let bytes = vec![0xE9, b'\n'];
        let (text, encoding, _) = decode(&bytes);
        assert_eq!(text, "\u{00E9}\n");
        assert_eq!(encoding, Encoding::Windows1252);
        assert_eq!(roundtrip(&bytes), bytes);
    }

    #[test]
    fn cr_only_roundtrips() {
        let bytes = b"a\rb\r".to_vec();
        assert_eq!(decode(&bytes).2, Eol::Cr);
        assert_eq!(roundtrip(&bytes), bytes);
    }

    #[test]
    fn empty_file_uses_platform_eol() {
        assert_eq!(decode(b"").2, Eol::platform());
    }
}
