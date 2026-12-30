//! 严格字体解析：支持显式 /Widths 的 Type1/TrueType 单字节字体，以及 Identity-H Type0 (CIDFont) 双字节字体。
//! 绝不猜测缺失的宽度或 ToUnicode 映射。
use anyhow::{Context, Result, bail, ensure};
use lopdf::{Dictionary, Document, Object, ObjectId};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct DecodedGlyph {
    pub code: u32,
    pub byte_len: usize,
    pub width: f64,
    pub unicode: Option<String>,
}

enum FontKind {
    Simple {
        first: usize,
        widths: Vec<f64>,
        unicode: HashMap<u32, String>,
    },
    Type0 {
        default_width: f64,
        widths: HashMap<u16, f64>,
        unicode: HashMap<u32, String>,
    },
}

pub struct Font {
    pub base: String,
    pub id: ObjectId,
    /// 字体上升部高度比例（相对于 1000 em，例如 0.85）
    pub ascent: f64,
    /// 字体下降部高度比例（相对于 1000 em，例如 -0.22）
    pub descent: f64,
    kind: FontKind,
}

impl Font {
    pub fn read(doc: &Document, id: ObjectId) -> Result<Self> {
        let dict = doc.get_dictionary(id)?;
        let base = String::from_utf8(dict.get(b"BaseFont")?.as_name()?.to_vec())?;
        let subtype = dict.get(b"Subtype")?.as_name()?;

        match subtype {
            b"Type1" | b"TrueType" => {
                if subtype == b"Type1" && !dict.has(b"Widths") && !dict.has(b"FontDescriptor") {
                    return standard_font(doc, dict, id, base);
                }
                let first = usize::try_from(dict.get_deref(b"FirstChar", doc)?.as_i64()?)?;
                let last = usize::try_from(dict.get_deref(b"LastChar", doc)?.as_i64()?)?;
                let widths = dict
                    .get_deref(b"Widths", doc)
                    .context("explicit /Widths required")?
                    .as_array()?
                    .iter()
                    .map(Object::as_float_f64)
                    .collect::<lopdf::Result<Vec<_>>>()?;
                ensure!(
                    first <= last && last <= 255 && widths.len() == last - first + 1,
                    "{base}: inconsistent font widths"
                );
                let (ascent, descent) = read_vertical_metrics(dict, doc);
                let mut unicode = read_tounicode(dict, doc)?;
                if !dict.has(b"ToUnicode") && matches!(dict.get_deref(b"Encoding",doc).and_then(Object::as_name),
                    Ok(b"WinAnsiEncoding" | b"MacRomanEncoding")) {
                    let encoding = dict.get_font_encoding(doc)?;
                    for code in 0..=255u8 {
                        if let Ok(s) = encoding.bytes_to_string(&[code]) && !s.is_empty() && !s.contains('\u{fffd}') {
                            unicode.insert(code as u32, s);
                        }
                    }
                }
                Ok(Self {
                    id,
                    base,
                    ascent,
                    descent,
                    kind: FontKind::Simple {
                        first,
                        widths,
                        unicode,
                    },
                })
            }
            b"Type0" => {
                let enc = dict.get_deref(b"Encoding", doc)?.as_name()?;
                ensure!(
                    enc == b"Identity-H",
                    "{base}: unsupported Type0 encoding /{}",
                    String::from_utf8_lossy(enc)
                );
                let desc_arr = dict.get_deref(b"DescendantFonts", doc)?.as_array()?;
                ensure!(
                    desc_arr.len() == 1,
                    "{base}: Type0 must have exactly one descendant font"
                );
                let cid_dict = doc.dereference(&desc_arr[0])?.1.as_dict()?;
                let cid_subtype = cid_dict.get(b"Subtype")?.as_name()?;
                ensure!(
                    matches!(cid_subtype, b"CIDFontType0" | b"CIDFontType2"),
                    "{base}: unsupported CIDFont subtype /{}",
                    String::from_utf8_lossy(cid_subtype)
                );
                let default_width = cid_dict
                    .get_deref(b"DW", doc)
                    .ok()
                    .and_then(|o| o.as_float_f64().ok())
                    .unwrap_or(1000.0);
                let widths = if cid_dict.has(b"W") {
                    parse_cid_widths(cid_dict.get_deref(b"W", doc)?.as_array()?, doc)?
                } else {
                    HashMap::new()
                };
                let (ascent, descent) = read_vertical_metrics(cid_dict, doc);
                let unicode = read_tounicode(dict, doc)?;
                Ok(Self {
                    id,
                    base,
                    ascent,
                    descent,
                    kind: FontKind::Type0 {
                        default_width,
                        widths,
                        unicode,
                    },
                })
            }
            _ => bail!(
                "{base}: unsupported font type /{}",
                String::from_utf8_lossy(subtype)
            ),
        }
    }

    pub fn is_cid(&self) -> bool {
        matches!(self.kind, FontKind::Type0 { .. })
    }

    pub fn decode(&self, bytes: &[u8]) -> Result<Vec<DecodedGlyph>> {
        match &self.kind {
            FontKind::Simple {
                first,
                widths,
                unicode,
            } => {
                let mut out = Vec::with_capacity(bytes.len());
                for &code in bytes {
                    let width = (code as usize)
                        .checked_sub(*first)
                        .and_then(|i| widths.get(i)).filter(|w| w.is_finite())
                        .with_context(|| format!("{}: no width for code {code:02X}", self.base))?;
                    out.push(DecodedGlyph {
                        code: code as u32,
                        byte_len: 1,
                        width: *width,
                        unicode: unicode.get(&(code as u32)).cloned(),
                    });
                }
                Ok(out)
            }
            FontKind::Type0 {
                default_width,
                widths,
                unicode,
            } => {
                ensure!(
                    bytes.len() % 2 == 0,
                    "{}: odd byte count {} for Identity-H Type0 string",
                    self.base,
                    bytes.len()
                );
                let mut out = Vec::with_capacity(bytes.len() / 2);
                for chunk in bytes.chunks_exact(2) {
                    let cid = u16::from_be_bytes([chunk[0], chunk[1]]);
                    let width = widths.get(&cid).copied().unwrap_or(*default_width);
                    out.push(DecodedGlyph {
                        code: cid as u32,
                        byte_len: 2,
                        width,
                        unicode: unicode.get(&(cid as u32)).cloned(),
                    });
                }
                Ok(out)
            }
        }
    }
}

fn read_vertical_metrics(dict: &Dictionary, doc: &Document) -> (f64, f64) {
    let default = (0.8, -0.2);
    let Ok(fd_obj) = dict.get_deref(b"FontDescriptor", doc) else {
        return default;
    };
    let Ok(fd) = fd_obj.as_dict() else {
        return default;
    };
    let ascent = fd
        .get_deref(b"Ascent", doc)
        .ok()
        .and_then(|o| o.as_float_f64().ok())
        .map(|v| v / 1000.0)
        .filter(|v| v.is_finite() && *v > 0.05 && *v < 3.0)
        .unwrap_or(default.0);
    let descent = fd
        .get_deref(b"Descent", doc)
        .ok()
        .and_then(|o| o.as_float_f64().ok())
        .map(|v| v / 1000.0)
        .filter(|v| v.is_finite() && *v <= 0.0 && *v > -2.0)
        .unwrap_or(default.1);
    (ascent, descent)
}

fn parse_cid_widths(arr: &[Object], doc: &Document) -> Result<HashMap<u16, f64>> {
    let mut map = HashMap::new();
    let mut i = 0;
    while i < arr.len() {
        let first = u16::try_from(doc.dereference(&arr[i])?.1.as_i64()?)?;
        i += 1;
        ensure!(i < arr.len(), "truncated CID /W array");
        let next = doc.dereference(&arr[i])?.1;
        match next {
            Object::Array(ws) => {
                for (offset, w_obj) in ws.iter().enumerate() {
                    let cid = first
                        .checked_add(u16::try_from(offset)?)
                        .context("CID /W range overflow")?;
                    map.insert(cid, doc.dereference(w_obj)?.1.as_float_f64()?);
                }
                i += 1;
            }
            _ => {
                let last = u16::try_from(next.as_i64()?)?;
                i += 1;
                ensure!(i < arr.len(), "truncated CID /W range width");
                let w = doc.dereference(&arr[i])?.1.as_float_f64()?;
                i += 1;
                ensure!(first <= last, "invalid CID /W range {first}..={last}");
                for cid in first..=last {
                    map.insert(cid, w);
                }
            }
        }
    }
    Ok(map)
}

fn encode_pdf_name(out: &mut String, bytes: &[u8]) {
    out.push('/');
    for &b in bytes {
        if b > 0x20 && b < 0x7f && !b"#()<>[]{}/%".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("#{b:02X}"));
        }
    }
}

fn serialize_standard_encoding(doc: &Document, d: &Dictionary, is_symbol: bool, base: &str) -> Result<String> {
    if !d.has(b"Encoding") {
        return Ok(String::new());
    }
    let enc_obj = d.get_deref(b"Encoding", doc)?;
    match enc_obj {
        Object::Name(name) => {
            let valid = name.as_slice() == b"StandardEncoding"
                || (!is_symbol && matches!(name.as_slice(), b"WinAnsiEncoding" | b"MacRomanEncoding"));
            ensure!(valid, "unsupported encoding on standard font {base}");
            if is_symbol {
                return Ok(String::new());
            }
            let mut s = String::from(" /Encoding ");
            encode_pdf_name(&mut s, name);
            Ok(s)
        }
        Object::Dictionary(ed) => {
            ensure!(!is_symbol, "unsupported encoding dictionary on symbol font {base}");
            let mut s = String::from(" /Encoding <<");
            if ed.has(b"BaseEncoding") {
                let be = ed.get_deref(b"BaseEncoding", doc)?.as_name()?;
                ensure!(
                    matches!(be, b"StandardEncoding" | b"WinAnsiEncoding" | b"MacRomanEncoding"),
                    "unsupported /BaseEncoding on standard font {base}"
                );
                s.push_str(" /BaseEncoding ");
                encode_pdf_name(&mut s, be);
            }
            if ed.has(b"Differences") {
                let arr = ed.get_deref(b"Differences", doc)?.as_array()?;
                s.push_str(" /Differences [");
                for item in arr {
                    let (_, val) = doc.dereference(item)?;
                    match val {
                        Object::Integer(n) => {
                            s.push(' ');
                            s.push_str(&n.to_string());
                        }
                        Object::Name(n) => {
                            s.push(' ');
                            encode_pdf_name(&mut s, n);
                        }
                        _ => bail!("invalid /Differences entry on standard font {base}"),
                    }
                }
                s.push_str(" ]");
            }
            s.push_str(" >>");
            Ok(s)
        }
        _ => bail!("unsupported encoding on standard font {base}"),
    }
}

// Use the same built-in metrics as the renderer, keyed by PostScript font name
// and the font's actual encoding (StandardEncoding, WinAnsiEncoding,
// MacRomanEncoding, or /Differences). An unmappable code stays NaN and is
// rejected only when actually used.
fn standard_font(doc:&Document, d:&Dictionary, id:ObjectId, base:String) -> Result<Font> {
    use hayro_font::{
        CharCode, FontCache, FontGlyph, StandardFont::*,
        hayro_cmap::BfString,
        hayro_syntax::{object::Dict, reader::{Reader, ReaderExt}},
    };
    let face = [Helvetica, HelveticaBold, HelveticaOblique, HelveticaBoldOblique,
        TimesRoman, TimesBold, TimesItalic, TimesBoldItalic, Courier, CourierBold,
        CourierOblique, CourierBoldOblique, Symbol, ZapfDingBats]
        .into_iter().find(|s|s.postscript_name()==base)
        .with_context(||format!("missing /Widths for non-standard font {base}"))?;
    let is_symbol = matches!(face, Symbol | ZapfDingBats);
    let enc_clause = serialize_standard_encoding(doc, d, is_symbol, &base)?;
    let mut dict_src = String::from("<< /Type /Font /Subtype /Type1 /BaseFont ");
    encode_pdf_name(&mut dict_src, base.as_bytes());
    dict_src.push_str(&enc_clause);
    dict_src.push_str(" >>");
    let hdict = Reader::new(dict_src.as_bytes())
        .read_without_context::<Dict<'_>>()
        .context("failed to build standard font dict for metrics")?;
    let settings = hayro::hayro_interpret::InterpreterSettings::default();
    let f = FontCache::new()
        .font(&hdict, &settings.font_resolver, &settings.cmap_resolver)
        .context("missing standard metrics")?;
    let mut widths = vec![f64::NAN; 256];
    let mut unicode = HashMap::new();
    for value in 0..=255u32 {
        let code = CharCode { value, len: 1 };
        let w = f.code_advance(code).x;
        if !w.is_finite() || w <= 0.0 {
            continue;
        }
        let FontGlyph::Outline(g) = f.glyph(f.map_code(code), code) else {
            continue;
        };
        let text = match g.as_unicode() {
            Some(BfString::Char(c)) => c.to_string(),
            Some(BfString::String(s)) => s,
            _ => continue,
        };
        widths[value as usize] = w;
        unicode.insert(value, text);
    }
    if d.has(b"ToUnicode") { unicode = read_tounicode(d, doc)?; }
    let (ascent, descent) = read_vertical_metrics(d, doc);
    Ok(Font { id, base, ascent, descent, kind: FontKind::Simple { first: 0, widths, unicode } })
}

fn read_tounicode(font: &Dictionary, doc: &Document) -> Result<HashMap<u32, String>> {
    // 缺少 ToUnicode 时显式返回空表，绝不从 Encoding 猜测数学字体的符号语义。
    if !font.has(b"ToUnicode") {
        return Ok(HashMap::new());
    }
    let cmap = font.get_deref(b"ToUnicode", doc)?.as_stream()?;
    ensure!(
        !cmap.dict.has(b"UseCMap"),
        "inherited CMap is outside the trace subset"
    );
    let data = cmap.get_plain_content_with_limit(2 << 20)?;
    parse_tounicode_cmap(&data)
}

#[derive(Debug, PartialEq)]
enum CMapToken {
    Hex(Vec<u8>),
    LBracket,
    RBracket,
    Word(String),
}

fn tokenize_cmap(data: &[u8]) -> Result<Vec<CMapToken>> {
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let c = data[i];
        if c == b'%' {
            while i < data.len() && data[i] != b'\n' && data[i] != b'\r' {
                i += 1;
            }
        } else if matches!(c, 0 | 9 | 10 | 12 | 13 | 32) {
            i += 1;
        } else if c == b'[' {
            tokens.push(CMapToken::LBracket);
            i += 1;
        } else if c == b']' {
            tokens.push(CMapToken::RBracket);
            i += 1;
        } else if c == b'<' {
            if i + 1 < data.len() && data[i + 1] == b'<' {
                tokens.push(CMapToken::Word("<<".to_string()));
                i += 2;
                continue;
            }
            i += 1;
            let mut bytes = Vec::new();
            let mut hi: Option<u8> = None;
            while i < data.len() && data[i] != b'>' {
                let b = data[i];
                i += 1;
                if matches!(b, 0 | 9 | 10 | 12 | 13 | 32) {
                    continue;
                }
                let digit = (b as char)
                    .to_digit(16)
                    .with_context(|| format!("invalid hex digit {:?} in ToUnicode CMap", b as char))?
                    as u8;
                if let Some(h) = hi.take() {
                    bytes.push((h << 4) | digit);
                } else {
                    hi = Some(digit);
                }
            }
            ensure!(i < data.len() && data[i] == b'>', "unterminated hex in CMap");
            if let Some(h) = hi {
                bytes.push(h << 4);
            }
            i += 1;
            tokens.push(CMapToken::Hex(bytes));
        } else if c == b'>' && i + 1 < data.len() && data[i + 1] == b'>' {
            tokens.push(CMapToken::Word(">>".to_string()));
            i += 2;
        } else if c == b'(' {
            // 跳过字符串字面量（如 CMap 元数据）
            i += 1;
            let mut depth = 1usize;
            while i < data.len() && depth > 0 {
                match data[i] {
                    b'\\' => i += 2,
                    b'(' => {
                        depth += 1;
                        i += 1;
                    }
                    b')' => {
                        depth -= 1;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
        } else {
            let start = i;
            while i < data.len()
                && !matches!(
                    data[i],
                    0 | 9 | 10 | 12 | 13 | 32 | b'<' | b'>' | b'[' | b']' | b'(' | b')' | b'%'
                )
            {
                i += 1;
            }
            if i == start {
                i += 1;
            } else {
                tokens.push(CMapToken::Word(
                    String::from_utf8_lossy(&data[start..i]).into_owned(),
                ));
            }
        }
    }
    Ok(tokens)
}

fn hex_to_u32(bytes: &[u8]) -> Result<u32> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= 4,
        "unsupported CMap code length {}",
        bytes.len()
    );
    let mut v = 0u32;
    for &b in bytes {
        v = (v << 8) | b as u32;
    }
    Ok(v)
}

fn decode_utf16be(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16(&units)
        .ok()
        .filter(|s| !s.is_empty() && !s.contains('\u{fffd}'))
}

fn increment_be(bytes: &mut [u8]) {
    for b in bytes.iter_mut().rev() {
        let (next, carry) = b.overflowing_add(1);
        *b = next;
        if !carry {
            break;
        }
    }
}

pub fn parse_tounicode_cmap(data: &[u8]) -> Result<HashMap<u32, String>> {
    let tokens = tokenize_cmap(data)?;
    let mut map = HashMap::new();
    let mut i = 0;
    while i < tokens.len() {
        match &tokens[i] {
            CMapToken::Word(w) if w == "beginbfchar" => {
                i += 1;
                while i < tokens.len() {
                    if matches!(&tokens[i], CMapToken::Word(e) if e == "endbfchar") {
                        i += 1;
                        break;
                    }
                    let CMapToken::Hex(src) = &tokens[i] else {
                        bail!("expected hex src in beginbfchar");
                    };
                    ensure!(i + 1 < tokens.len(), "truncated beginbfchar pair");
                    let CMapToken::Hex(dst) = &tokens[i + 1] else {
                        bail!("expected hex dst in beginbfchar");
                    };
                    let code = hex_to_u32(src)?;
                    if let Some(text) = decode_utf16be(dst) {
                        map.insert(code, text);
                    }
                    i += 2;
                }
            }
            CMapToken::Word(w) if w == "beginbfrange" => {
                i += 1;
                while i < tokens.len() {
                    if matches!(&tokens[i], CMapToken::Word(e) if e == "endbfrange") {
                        i += 1;
                        break;
                    }
                    let CMapToken::Hex(lo_b) = &tokens[i] else {
                        bail!("expected hex lo in beginbfrange");
                    };
                    ensure!(i + 2 < tokens.len(), "truncated beginbfrange entry");
                    let CMapToken::Hex(hi_b) = &tokens[i + 1] else {
                        bail!("expected hex hi in beginbfrange");
                    };
                    let lo = hex_to_u32(lo_b)?;
                    let hi = hex_to_u32(hi_b)?;
                    ensure!(lo <= hi && hi - lo <= 65535, "invalid bfrange {lo:X}..={hi:X}");
                    match &tokens[i + 2] {
                        CMapToken::Hex(dst_start) => {
                            let mut cur = dst_start.clone();
                            for code in lo..=hi {
                                if let Some(text) = decode_utf16be(&cur) {
                                    map.insert(code, text);
                                }
                                increment_be(&mut cur);
                            }
                            i += 3;
                        }
                        CMapToken::LBracket => {
                            i += 3;
                            let mut code = lo;
                            while i < tokens.len() {
                                if matches!(&tokens[i], CMapToken::RBracket) {
                                    i += 1;
                                    break;
                                }
                                let CMapToken::Hex(dst) = &tokens[i] else {
                                    bail!("expected hex in bfrange array");
                                };
                                if code <= hi {
                                    if let Some(text) = decode_utf16be(dst) {
                                        map.insert(code, text);
                                    }
                                    code += 1;
                                }
                                i += 1;
                            }
                        }
                        _ => bail!("unexpected token in beginbfrange target"),
                    }
                }
            }
            _ => i += 1,
        }
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmap_bfchar_and_bfrange_unicode() -> Result<()> {
        let cmap = br#"
/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
2 beginbfchar
<0001> <4E2D>
<0002> <D83D DE00>
endbfchar
2 beginbfrange
<0010> <0012> <0041>
<0020> <0021> [<6587> <00660069>]
endbfrange
endcmap
end
end
"#;
        let map = parse_tounicode_cmap(cmap)?;
        assert_eq!(map.get(&0x0001).map(String::as_str), Some("中"));
        assert_eq!(map.get(&0x0002).map(String::as_str), Some("😀"));
        assert_eq!(map.get(&0x0010).map(String::as_str), Some("A"));
        assert_eq!(map.get(&0x0011).map(String::as_str), Some("B"));
        assert_eq!(map.get(&0x0012).map(String::as_str), Some("C"));
        assert_eq!(map.get(&0x0020).map(String::as_str), Some("文"));
        assert_eq!(map.get(&0x0021).map(String::as_str), Some("fi"));
        Ok(())
    }

    #[test]
    fn standard_base14_winansi_and_macroman_decode_accented_and_euro() -> Result<()> {
        use lopdf::dictionary;
        let mut doc = Document::with_version("1.4");
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
            "Encoding" => "WinAnsiEncoding",
        });
        let font = Font::read(&doc, font_id)?;
        // WinAnsi: "café Résumé €" = 63 61 66 E9 20 52 E9 73 75 6D E9 20 80
        let decoded = font.decode(b"caf\xe9 R\xe9sum\xe9 \x80")?;
        let text: String = decoded
            .iter()
            .filter_map(|g| g.unicode.as_deref())
            .collect();
        assert_eq!(text, "café Résumé €");
        assert!(decoded.iter().all(|g| g.width > 0.0 && g.width.is_finite()));
        // 未定义控制码位 0x01 仍必须显式报错，不猜测宽度
        assert!(font.decode(&[0x01]).is_err());

        // MacRoman (PDF 1.7 Annex D.2): 0x8E = é, 0xA9 = ©
        let mac_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
            "Encoding" => "MacRomanEncoding",
        });
        let mac_font = Font::read(&doc, mac_id)?;
        let mac_dec = mac_font.decode(b"caf\x8e \xa9")?;
        let mac_txt: String = mac_dec
            .iter()
            .filter_map(|g| g.unicode.as_deref())
            .collect();
        assert_eq!(mac_txt, "café ©");
        Ok(())
    }
}
