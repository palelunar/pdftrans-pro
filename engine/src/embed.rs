//! 纯 Rust 中文字体加载、多字体回退链（主字体 + 数学/符号回退字体）、缺字诊断、
//! 子集化（TTF / TTC / OTF-CFF）与 PDF Type0/CIDFont/ToUnicode 嵌入。
use crate::sha;
use anyhow::{Context, Result, bail, ensure};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
};
use subsetter::GlyphRemapper;
use ttf_parser::{Face, RawFace, Tag};

#[derive(Debug, Clone)]
pub struct FontSource {
    pub path: PathBuf,
    pub face_index: u32,
    // Body and heading chains share immutable fallback fonts. No font bytes
    // are copied when a chain or a coverage probe is cloned.
    pub data: std::sync::Arc<Vec<u8>>,
    pub postscript_name: String,
    pub units_per_em: f64,
    pub ascent_em: f64,
    pub descent_em: f64,
    pub cap_height_em: f64,
    pub italic_angle: f64,
    pub bbox_1000: [i64; 4],
    pub is_cff: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct EmbeddedFontStats {
    pub font_path: String,
    pub face_index: u32,
    pub base_font: String,
    pub format: String,
    pub original_bytes: usize,
    pub subset_bytes: usize,
    pub embedded_stream_bytes: usize,
    pub unique_chars: usize,
    pub subset_glyphs: usize,
}

#[derive(Debug, Clone)]
pub struct EmbeddedFont {
    pub font_id: ObjectId,
    pub char_to_cid: HashMap<char, u16>,
    pub stats: EmbeddedFontStats,
}

impl EmbeddedFont {
    /// 将待写入文本编码为 PDF Identity-H 双字节大端十六进制字符串（不含尖括号）。
    pub fn encode_hex(&self, text: &str) -> Result<String> {
        let mut hex = String::with_capacity(text.len() * 4);
        for ch in text.chars() {
            let cid = *self.char_to_cid.get(&ch).with_context(|| {
                format!(
                    "character {:?} (U+{:04X}) was not embedded in font subset",
                    ch, ch as u32
                )
            })?;
            std::fmt::Write::write_fmt(&mut hex, format_args!("{cid:04X}")).unwrap();
        }
        Ok(hex)
    }
}

/// 主字体 + 有序回退字体链（例如 SimSun -> Cambria Math -> Segoe UI Symbol）。
/// 只有当主字体缺少某字符（如学术论文译文中的数学符号 `−`, `∼`, `ϕ`, `ℓ`）时才按需切到回退字体并仅子集化用到的极少字形。
#[derive(Debug, Clone)]
pub struct FontChain {
    pub fonts: Vec<FontSource>,
}

#[derive(Debug, Clone)]
pub struct EmbeddedFontChain {
    /// 与 `FontChain::fonts` 下标一一对应（若同一字体内存在双 Unicode 共用 GID，则在末尾按需追加极小别名子集槽位）；未实际用到的回退字体为 `None`。
    pub slots: Vec<Option<EmbeddedFont>>,
    /// 每个已嵌入字符在 `slots` 中的实际槽位下标，确保同 GID 多码点（如 `-` U+002D 与 `‑` U+2011）在 CFF 与 TrueType 下均保留独立 ToUnicode。
    pub char_slot: HashMap<char, usize>,
}

impl EmbeddedFontChain {
    pub fn all_stats(&self) -> Vec<EmbeddedFontStats> {
        self.slots.iter().flatten().map(|e| e.stats.clone()).collect()
    }

    /// 将一行文本按连续归属同一已嵌入字体槽位切分为若干 `(slot_idx, substring)` 片段。
    pub fn split_runs(&self, text: &str) -> Result<Vec<(usize, String)>> {
        let mut runs: Vec<(usize, String)> = Vec::new();
        for ch in text.chars() {
            let idx = *self.char_slot.get(&ch).with_context(|| {
                format!("字符 {:?} (U+{:04X}) 未在已嵌入字体链中注册", ch, ch as u32)
            })?;
            if let Some((last_idx, buf)) = runs.last_mut() {
                if *last_idx == idx {
                    buf.push(ch);
                    continue;
                }
            }
            runs.push((idx, ch.to_string()));
        }
        Ok(runs)
    }
}

impl FontChain {
    pub fn single(primary: FontSource) -> Self {
        Self {
            fonts: vec![primary],
        }
    }

    pub fn with_fallbacks(primary: FontSource, fallbacks: Vec<FontSource>) -> Self {
        let mut fonts = vec![primary];
        fonts.extend(fallbacks);
        Self { fonts }
    }

    pub fn primary(&self) -> &FontSource {
        &self.fonts[0]
    }

    /// 查找首个覆盖字符 `ch` 的字体下标。
    pub fn resolve_char(&self, ch: char) -> Result<Option<usize>> {
        for (idx, font) in self.fonts.iter().enumerate() {
            let face = font.face()?;
            if face.glyph_index(ch).is_some() {
                return Ok(Some(idx));
            }
        }
        Ok(None)
    }

    /// 检查整条字体链对全部文本的字符覆盖率；若仍有缺失字符，输出精确码点与可执行修复提示。
    pub fn check_coverage(&self, texts: &[&str]) -> Result<()> {
        let faces: Vec<Face<'_>> = self
            .fonts
            .iter()
            .map(|f| f.face())
            .collect::<Result<Vec<_>>>()?;
        let mut missing: BTreeSet<char> = BTreeSet::new();
        for text in texts {
            for ch in text.chars() {
                if matches!(ch, '\n' | '\r' | '\t') {
                    continue;
                }
                if !faces.iter().any(|face| face.glyph_index(ch).is_some()) {
                    missing.insert(ch);
                }
            }
        }
        if !missing.is_empty() {
            let detail: Vec<String> = missing
                .iter()
                .take(16)
                .map(|c| format!("{c:?}(U+{:04X})", *c as u32))
                .collect();
            let tried: Vec<String> = self
                .fonts
                .iter()
                .map(|f| format!("{}#{}", f.path.display(), f.face_index))
                .collect();
            bail!(
                "字体链 [{}] 缺少 {} 个字符字形: {}{}。\n\
                 修复建议：请改用覆盖更全的中文字体或追加 --fallback-font（例如 simsun.ttc + cambria.ttc + seguisym.ttf / NotoSansCJK）。",
                tried.join(" -> "),
                missing.len(),
                detail.join(", "),
                if missing.len() > 16 { " ..." } else { "" }
            );
        }
        Ok(())
    }

    /// 返回字符在匹配字体中的 `(font_idx, advance_em)`。
    pub fn char_advance_em(&self, ch: char) -> Result<(usize, f64)> {
        for (idx, font) in self.fonts.iter().enumerate() {
            let face = font.face()?;
            if let Some(gid) = face.glyph_index(ch) {
                let adv = face.glyph_hor_advance(gid).unwrap_or(font.units_per_em as u16) as f64;
                return Ok((idx, adv / font.units_per_em));
            }
        }
        bail!(
            "字体链缺少字符 {:?} (U+{:04X})，拒绝使用空白字形",
            ch,
            ch as u32
        )
    }

    pub fn measure_text(&self, text: &str, font_size: f64) -> Result<f64> {
        let mut total = 0.0;
        for ch in text.chars() {
            total += self.char_advance_em(ch)?.1;
        }
        Ok(total * font_size)
    }

    /// 按字符实际归属的字体槽位分别执行子集化嵌入，未用到的回退字体不产生任何 PDF 对象。
    /// 若同一字体中多个 Unicode 码点映射到同一 GID（例如 Noto Serif CJK SC 中 `-` 与 `‑`），
    /// 自动拆分到无 GID 冲突的附加子集槽位，保证 CFF 与 TrueType 在所有 PDF 阅读器中均可精确回抽原文码点。
    pub fn embed_subsets(
        &self,
        doc: &mut Document,
        all_chars: &BTreeSet<char>,
    ) -> Result<EmbeddedFontChain> {
        let mut per_font: Vec<BTreeSet<char>> = vec![BTreeSet::new(); self.fonts.len()];
        for &ch in all_chars {
            if matches!(ch, '\n' | '\r' | '\t') {
                continue;
            }
            let idx = self.resolve_char(ch)?.with_context(|| {
                format!(
                    "字符 {:?} (U+{:04X}) 未被字体链覆盖，拒绝嵌入空白字形",
                    ch, ch as u32
                )
            })?;
            per_font[idx].insert(ch);
        }
        let mut slots: Vec<Option<EmbeddedFont>> = vec![None; self.fonts.len()];
        let mut char_slot: HashMap<char, usize> = HashMap::new();
        for (idx, (font, chars)) in self.fonts.iter().zip(per_font.iter()).enumerate() {
            if chars.is_empty() {
                continue;
            }
            let face = font.face()?;
            let mut layers: Vec<(std::collections::HashSet<u16>, BTreeSet<char>)> = Vec::new();
            for &ch in chars {
                let gid = face
                    .glyph_index(ch)
                    .with_context(|| {
                        format!(
                            "字体 {} 缺少字符 {:?} (U+{:04X})，拒绝嵌入空白字形",
                            font.path.display(),
                            ch,
                            ch as u32
                        )
                    })?
                    .0;
                if let Some((used_gids, bucket)) = layers.iter_mut().find(|(g, _)| !g.contains(&gid)) {
                    used_gids.insert(gid);
                    bucket.insert(ch);
                } else {
                    let mut used_gids = std::collections::HashSet::new();
                    used_gids.insert(gid);
                    let mut bucket = BTreeSet::new();
                    bucket.insert(ch);
                    layers.push((used_gids, bucket));
                }
            }
            for (layer_idx, (_, bucket)) in layers.into_iter().enumerate() {
                let emb = font.embed_subset(doc, &bucket)?;
                let target_slot = if layer_idx == 0 {
                    slots[idx] = Some(emb);
                    idx
                } else {
                    let extra = slots.len();
                    slots.push(Some(emb));
                    extra
                };
                for ch in bucket {
                    char_slot.insert(ch, target_slot);
                }
            }
        }
        Ok(EmbeddedFontChain { slots, char_slot })
    }
}

/// 针对 TTC 字体集评分：仅给带简体中文区域标识的候选打分，且非等宽优先于 Mono、字重更贴近目标优先。
fn score_sc_face_names<'a>(
    names: impl IntoIterator<Item = &'a str>,
    is_mono_hint: bool,
    weight: u16,
    heading: bool,
) -> Option<(bool, u16)> {
    let target = if heading { 700u16 } else { 400u16 };
    let mut simplified = false;
    let mut mono = is_mono_hint;
    for name in names {
        let lower = name.to_ascii_lowercase();
        if lower
            .split(|c: char| !c.is_alphanumeric())
            .any(|t| matches!(t, "sc" | "cn" | "hans"))
            || [
                "cjksc",
                "sanssc",
                "serifsc",
                "sanscn",
                "serifcn",
                "pingfangsc",
                "songtisc",
                "heitisc",
                "simplified chinese",
                "简体中文",
                "宋体-简",
                "苹方-简",
            ]
            .iter()
            .any(|t| lower.contains(t))
        {
            simplified = true;
        }
        if lower
            .split(|c: char| !c.is_alphanumeric())
            .any(|t| t == "mono")
            || lower.contains("monocjk")
        {
            mono = true;
        }
    }
    simplified.then_some((mono, weight.abs_diff(target)))
}

/// A TTC may put another language first. Score only a Simplified Chinese
/// face with actual Han coverage (preferring proportional over Mono), otherwise leave the collection default.
fn sc_face_index(data: &[u8], heading: bool) -> u32 {
    use ttf_parser::name_id::{FAMILY, FULL_NAME, POST_SCRIPT_NAME, TYPOGRAPHIC_FAMILY};
    let Some(count) = ttf_parser::fonts_in_collection(data) else {
        return 0;
    };
    (0..count.min(256))
        .filter_map(|idx| {
            let face = Face::parse(data, idx).ok()?;
            if face.glyph_index('汉').is_none() || face.glyph_index('简').is_none() {
                return None;
            }
            let names: Vec<String> = face
                .names()
                .into_iter()
                .filter(|n| {
                    matches!(
                        n.name_id,
                        FAMILY | TYPOGRAPHIC_FAMILY | FULL_NAME | POST_SCRIPT_NAME
                    )
                })
                .filter_map(|n| n.to_string())
                .collect();
            let (mono, wdiff) = score_sc_face_names(
                names.iter().map(String::as_str),
                face.is_monospaced(),
                face.weight().to_number(),
                heading,
            )?;
            Some((mono, wdiff, idx))
        })
        .min()
        .map_or(0, |(_, _, idx)| idx)
}

impl FontSource {
    pub fn load(path: impl AsRef<Path>, face_index: u32) -> Result<Self> {
        Self::read_face(path,Some(face_index),false)
    }

    pub fn for_text(path: impl AsRef<Path>, heading:bool, index:Option<u32>)->Result<Self>{
        let key=if heading {"PDFTRANS_SIMHEI_INDEX"} else {"PDFTRANS_SIMSUN_INDEX"};
        let index=match index {
            Some(i)=>Some(i),
            None=>std::env::var(key).ok().filter(|v|!v.trim().is_empty())
                .map(|s|s.trim().parse::<u32>().with_context(||format!("{key} 需要从 0 开始的字体索引"))).transpose()?,
        };
        Self::read_face(path,index,heading)
    }

    fn read_face(path:impl AsRef<Path>, index:Option<u32>, heading:bool)->Result<Self>{
        let path = path.as_ref().to_path_buf();
        let data = fs::read(&path).with_context(|| {
            #[cfg(target_os = "linux")]
            {
                format!(
                    "无法读取字体文件 {}。请通过 --font 或环境变量 PDFTRANS_SIMSUN / PDFTRANS_SIMHEI 指定有效的 TrueType/TTC/OpenType 字体路径（Debian/Ubuntu 可安装：sudo apt-get install fonts-noto-cjk fonts-stix）。",
                    path.display()
                )
            }
            #[cfg(not(target_os = "linux"))]
            {
                format!(
                    "无法读取字体文件 {}。请通过 --font 或环境变量 PDFTRANS_SIMSUN / PDFTRANS_SIMHEI 指定有效的 TrueType/TTC/OpenType 字体路径。",
                    path.display()
                )
            }
        })?;
        let face_index=index.unwrap_or_else(||sc_face_index(&data,heading));
        let face = Face::parse(&data, face_index).with_context(|| {
            format!(
                "无法解析字体 {} (face index {face_index})，请确认其为合法 TTF/TTC/OTF 字体且索引未越界。",
                path.display()
            )
        })?;

        let raw = RawFace::parse(&data, face_index)
            .map_err(|e| anyhow::anyhow!("RawFace parse failed: {e}"))?;
        let has_glyf = raw.table(Tag::from_bytes(b"glyf")).is_some();
        let has_cff = raw.table(Tag::from_bytes(b"CFF ")).is_some();
        ensure!(
            has_glyf || has_cff,
            "字体 {} 不包含 glyf (TrueType) 或 CFF (OpenType) 轮廓表，暂不支持",
            path.display()
        );
        let is_cff = !has_glyf && has_cff;

        let units_per_em = face.units_per_em() as f64;
        ensure!(units_per_em > 0.0, "invalid units_per_em");

        // 优先采用有效的 OS/2 sTypoAscender/sTypoDescender，避免 Linux Noto CJK（1.437 em）与
        // STIXMath（3.090 em）等 OpenType 字体的 hhea 行高虚增导致紧密行距下链接框重叠。
        let (asc_raw, desc_raw) = match (face.typographic_ascender(), face.typographic_descender())
        {
            (Some(a), Some(d)) if a > 0 && d <= 0 && a > d => (a, d),
            _ => (face.ascender(), face.descender()),
        };
        let ascent_em = asc_raw as f64 / units_per_em;
        let descent_em = desc_raw as f64 / units_per_em;
        let cap_height_em = face
            .capital_height()
            .map(|v| v as f64 / units_per_em)
            .unwrap_or(ascent_em * 0.85);
        let italic_angle = face.italic_angle() as f64;
        let bb = face.global_bounding_box();
        let scale = 1000.0 / units_per_em;
        let bbox_1000 = [
            (bb.x_min as f64 * scale).round() as i64,
            (bb.y_min as f64 * scale).round() as i64,
            (bb.x_max as f64 * scale).round() as i64,
            (bb.y_max as f64 * scale).round() as i64,
        ];

        let raw_ps = face
            .names()
            .into_iter()
            .find(|n| n.name_id == ttf_parser::name_id::POST_SCRIPT_NAME && n.is_unicode())
            .and_then(|n| n.to_string())
            .or_else(|| {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| "SubsetFont".to_string());
        let postscript_name = sanitize_pdf_name(&raw_ps);

        Ok(Self {
            path,
            face_index,
            data: std::sync::Arc::new(data),
            postscript_name,
            units_per_em,
            ascent_em,
            descent_em,
            cap_height_em,
            italic_angle,
            bbox_1000,
            is_cff,
        })
    }

    pub fn face(&self) -> Result<Face<'_>> {
        Face::parse(&self.data, self.face_index)
            .map_err(|e| anyhow::anyhow!("failed to re-parse font face: {e}"))
    }

    /// 严格检查单字体覆盖率（供 font-test 等单字体测试调用）。
    pub fn check_coverage(&self, texts: &[&str]) -> Result<()> {
        FontChain::single(self.clone()).check_coverage(texts)
    }

    /// 对给定字符集合执行纯 Rust 子集化，并将完整 Type0 / CIDFont / FontDescriptor / ToUnicode 写入 PDF。
    pub fn embed_subset(&self, doc: &mut Document, chars: &BTreeSet<char>) -> Result<EmbeddedFont> {
        self.subset(doc, chars, false)
    }

    pub fn subset(&self, doc: &mut Document, chars: &BTreeSet<char>, precise_widths: bool) -> Result<EmbeddedFont> {
        let face = self.face()?;
        ensure!(!chars.is_empty(), "no characters to embed");

        let mut remapper = GlyphRemapper::new();
        let mut char_to_old_gid: BTreeMap<char, u16> = BTreeMap::new();
        let mut old_gid_to_char: BTreeMap<u16, char> = BTreeMap::new();
        let mut has_gid_collision = false;

        for &ch in chars {
            if matches!(ch, '\n' | '\r' | '\t') {
                continue;
            }
            let gid = face.glyph_index(ch).with_context(|| {
                format!(
                    "字体 {} 缺少字符 {:?} (U+{:04X})，拒绝嵌入空白字形",
                    self.path.display(),
                    ch,
                    ch as u32
                )
            })?;
            remapper.remap(gid.0);
            char_to_old_gid.insert(ch, gid.0);
            if let Some(&prev) = old_gid_to_char.get(&gid.0) {
                if prev != ch {
                    has_gid_collision = true;
                }
            } else {
                old_gid_to_char.insert(gid.0, ch);
            }
        }
        ensure!(
            !(self.is_cff && has_gid_collision),
            "CFF 单子集不支持同一 GID 映射多个 Unicode 码点，请经由 FontChain::embed_subsets 分槽嵌入"
        );

        let subset_bytes = subsetter::subset(&self.data, self.face_index, &remapper)
            .map_err(|e| anyhow::anyhow!("subsetter failed on {}: {e:?}", self.path.display()))?;

        let digest = sha(&subset_bytes);
        let tag: String = digest
            .as_bytes()
            .iter()
            .take(6)
            .map(|&b| (b'A' + (b % 26)) as char)
            .collect();
        let base_font = format!("{tag}+{}", self.postscript_name);

        let scale = 1000.0 / self.units_per_em;
        let mut char_to_cid: HashMap<char, u16> = HashMap::new();
        let mut cid_widths: Vec<(u16, Object)> = Vec::new();
        let mut cid_to_unicode: BTreeMap<u16, char> = BTreeMap::new();
        let mut cid_to_gid_map_bytes: Option<Vec<u8>> = None;

        if !self.is_cff && has_gid_collision {
            // TrueType CIDFontType2：用显式 /CIDToGIDMap 流把 CID 与 GID 解耦，使共享 GID 的双码点各自拥有独立 CID 与 ToUnicode
            let mut map_bytes = Vec::with_capacity((char_to_old_gid.len() + 1) * 2);
            map_bytes.extend_from_slice(&0u16.to_be_bytes()); // CID 0 -> GID 0 (.notdef)
            for (idx, (&ch, &old_gid)) in char_to_old_gid.iter().enumerate() {
                let cid = u16::try_from(idx + 1).context("CID overflow")?;
                let new_gid = remapper
                    .get(old_gid)
                    .context("remapped gid missing after subsetting")?;
                char_to_cid.insert(ch, cid);
                map_bytes.extend_from_slice(&new_gid.to_be_bytes());
                let adv = face
                    .glyph_hor_advance(ttf_parser::GlyphId(old_gid))
                    .unwrap_or(self.units_per_em as u16);
                let width = adv as f64 * scale;
                let w1000 = if precise_widths && width.fract() != 0.0 {
                    Object::Real(width)
                } else {
                    Object::Integer(width.round() as i64)
                };
                cid_widths.push((cid, w1000));
                cid_to_unicode.insert(cid, ch);
            }
            cid_to_gid_map_bytes = Some(map_bytes);
        } else {
            for (&ch, &old_gid) in &char_to_old_gid {
                let new_gid = remapper
                    .get(old_gid)
                    .context("remapped gid missing after subsetting")?;
                char_to_cid.insert(ch, new_gid);
            }
            for (new_idx, old_gid) in remapper.remapped_gids().enumerate() {
                let cid = u16::try_from(new_idx).context("CID overflow")?;
                let adv = face
                    .glyph_hor_advance(ttf_parser::GlyphId(old_gid))
                    .unwrap_or(self.units_per_em as u16);
                let width = adv as f64 * scale;
                let w1000 = if precise_widths && width.fract() != 0.0 {
                    Object::Real(width)
                } else {
                    Object::Integer(width.round() as i64)
                };
                cid_widths.push((cid, w1000));
                if let Some(&ch) = old_gid_to_char.get(&old_gid) {
                    cid_to_unicode.insert(cid, ch);
                }
            }
        }

        let (font_file_key, font_file_id, cid_subtype, embedded_len, format_label) = if self.is_cff {
            let sub_raw = RawFace::parse(&subset_bytes, 0)
                .map_err(|e| anyhow::anyhow!("failed to parse subsetted CFF sfnt: {e}"))?;
            let cff_table = sub_raw
                .table(Tag::from_bytes(b"CFF "))
                .context("subsetted OpenType missing CFF table")?;
            let mut stream = Stream::new(
                dictionary! {
                    "Subtype" => "CIDFontType0C",
                },
                cff_table.to_vec(),
            );
            stream.compress()?;
            let len = cff_table.len();
            let id = doc.add_object(stream);
            ("FontFile3", id, "CIDFontType0", len, "CFF/CIDFontType0C")
        } else {
            let len = subset_bytes.len();
            let mut stream = Stream::new(
                dictionary! {
                    "Length1" => len as i64,
                },
                subset_bytes.clone(),
            );
            stream.compress()?;
            let id = doc.add_object(stream);
            ("FontFile2", id, "CIDFontType2", len, "TrueType/CIDFontType2")
        };

        let mut fd = dictionary! {
            "Type" => "FontDescriptor",
            "FontName" => Object::Name(base_font.as_bytes().to_vec()),
            "Flags" => 4_i64,
            "FontBBox" => vec![
                self.bbox_1000[0].into(),
                self.bbox_1000[1].into(),
                self.bbox_1000[2].into(),
                self.bbox_1000[3].into(),
            ],
            "ItalicAngle" => self.italic_angle as f32,
            "Ascent" => (self.ascent_em * 1000.0).round() as i64,
            "Descent" => (self.descent_em * 1000.0).round() as i64,
            "CapHeight" => (self.cap_height_em * 1000.0).round() as i64,
            "StemV" => 80_i64,
        };
        fd.set(font_file_key, font_file_id);
        let fd_id = doc.add_object(fd);

        let w_array = build_w_array(&cid_widths);
        let mut cid_dict: Dictionary = dictionary! {
            "Type" => "Font",
            "Subtype" => cid_subtype,
            "BaseFont" => Object::Name(base_font.as_bytes().to_vec()),
            "CIDSystemInfo" => dictionary! {
                "Registry" => Object::string_literal("Adobe"),
                "Ordering" => Object::string_literal("Identity"),
                "Supplement" => 0_i64,
            },
            "FontDescriptor" => fd_id,
            "DW" => 1000_i64,
            "W" => w_array,
        };
        if !self.is_cff {
            if let Some(map_bytes) = cid_to_gid_map_bytes {
                let mut map_stream = Stream::new(dictionary! {}, map_bytes);
                map_stream.compress()?;
                let map_id = doc.add_object(map_stream);
                cid_dict.set("CIDToGIDMap", map_id);
            } else {
                cid_dict.set("CIDToGIDMap", "Identity");
            }
        }
        let cid_font_id = doc.add_object(cid_dict);

        let cmap_bytes = build_tounicode_cmap(&cid_to_unicode);
        let mut cmap_stream = Stream::new(dictionary! {}, cmap_bytes);
        cmap_stream.compress()?;
        let cmap_id = doc.add_object(cmap_stream);

        let type0_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "BaseFont" => Object::Name(base_font.as_bytes().to_vec()),
            "Encoding" => "Identity-H",
            "DescendantFonts" => vec![cid_font_id.into()],
            "ToUnicode" => cmap_id,
        });

        let stats = EmbeddedFontStats {
            font_path: self.path.display().to_string(),
            face_index: self.face_index,
            base_font,
            format: format_label.to_string(),
            original_bytes: self.data.len(),
            subset_bytes: subset_bytes.len(),
            embedded_stream_bytes: embedded_len,
            unique_chars: char_to_cid.len(),
            subset_glyphs: remapper.num_gids() as usize,
        };

        Ok(EmbeddedFont {
            font_id: type0_id,
            char_to_cid,
            stats,
        })
    }
}

fn sanitize_pdf_name(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    if clean.is_empty() {
        "CJKSubset".to_string()
    } else {
        clean
    }
}

fn build_w_array(cid_widths: &[(u16, Object)]) -> Vec<Object> {
    if cid_widths.is_empty() {
        return vec![];
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < cid_widths.len() {
        let start = cid_widths[i].0;
        let mut run = vec![cid_widths[i].1.clone()];
        let mut prev = start;
        i += 1;
        while i < cid_widths.len() && cid_widths[i].0 == prev + 1 {
            run.push(cid_widths[i].1.clone());
            prev = cid_widths[i].0;
            i += 1;
        }
        out.push(Object::Integer(start as i64));
        out.push(Object::Array(run));
    }
    out
}

fn build_tounicode_cmap(cid_to_unicode: &BTreeMap<u16, char>) -> Vec<u8> {
    let mut out = String::new();
    out.push_str("/CIDInit /ProcSet findresource begin\n");
    out.push_str("12 dict begin\n");
    out.push_str("begincmap\n");
    out.push_str("/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n");
    out.push_str("/CMapName /PDFTrans-UTF16 def\n");
    out.push_str("/CMapType 2 def\n");
    out.push_str("1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n");

    let entries: Vec<(u16, char)> = cid_to_unicode.iter().map(|(&k, &v)| (k, v)).collect();
    for chunk in entries.chunks(100) {
        out.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for &(cid, ch) in chunk {
            let mut utf16 = [0u16; 2];
            let units = ch.encode_utf16(&mut utf16);
            out.push_str(&format!("<{cid:04X}> <"));
            for u in units.iter() {
                out.push_str(&format!("{u:04X}"));
            }
            out.push_str(">\n");
        }
        out.push_str("endbfchar\n");
    }

    out.push_str("endcmap\n");
    out.push_str("CMapName currentdict /CMap defineresource pop\n");
    out.push_str("end\nend\n");
    out.into_bytes()
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn search_font_in_dir(dir: &Path, filename: &str, depth: usize) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    let direct = dir.join(filename);
    if direct.is_file() {
        return Some(direct);
    }
    if depth == 0 {
        return None;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return None;
    };
    let mut subdirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    subdirs.sort();
    for sub in subdirs {
        if let Some(found) = search_font_in_dir(&sub, filename, depth - 1) {
            return Some(found);
        }
    }
    None
}

/// 按候选文件名优先级在多个系统字体根目录（含嵌套子目录）中查找首个存在的字体文件。
#[cfg(any(target_os = "linux", target_os = "macos", test))]
pub(crate) fn find_font_in_dirs(dirs: &[PathBuf], names: &[&str]) -> Option<PathBuf> {
    for &name in names {
        for dir in dirs {
            if let Some(found) = search_font_in_dir(dir, name, 4) {
                return Some(found);
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn linux_font_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![
        PathBuf::from("/usr/share/fonts"),
        PathBuf::from("/usr/local/share/fonts"),
    ];
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        let xdg = xdg.trim();
        if !xdg.is_empty() {
            dirs.push(PathBuf::from(xdg).join("fonts"));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let h = PathBuf::from(home);
        dirs.push(h.join(".local/share/fonts"));
        dirs.push(h.join(".fonts"));
    }
    dirs
}

#[cfg(target_os = "macos")]
fn macos_font_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![
        PathBuf::from("/System/Library/Fonts"),
        PathBuf::from("/System/Library/Fonts/Supplemental"),
        PathBuf::from("/Library/Fonts"),
    ];
    if let Ok(home) = std::env::var("HOME") {
        dirs.push(PathBuf::from(home).join("Library/Fonts"));
    }
    dirs
}

/// 判断字体路径是否为多字重/多区域集合容器（`.ttc` / `.otc`，忽略大小写）。
pub fn is_font_collection(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ttc") || ext.eq_ignore_ascii_case("otc"))
}

/// 查找默认系统主字体（优先环境变量 PDFTRANS_SIMSUN / PDFTRANS_SIMHEI，再按当前操作系统探测默认中文字体）。
pub fn default_system_font(heading: bool) -> PathBuf {
    let env_key = if heading {
        "PDFTRANS_SIMHEI"
    } else {
        "PDFTRANS_SIMSUN"
    };
    if let Ok(p) = std::env::var(env_key) {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }

    #[cfg(target_os = "windows")]
    {
        let filename = if heading { "simhei.ttf" } else { "simsun.ttc" };
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string());
        return PathBuf::from(windir).join("Fonts").join(filename);
    }

    #[cfg(target_os = "linux")]
    {
        let dirs = linux_font_dirs();
        let names: &[&str] = if heading {
            &[
                "NotoSansCJK-Bold.ttc",
                "NotoSansCJK-Bold.otc",
                "NotoSansCJKsc-Bold.otf",
                "NotoSansSC-Bold.otf",
                "NotoSansSC-Bold.ttf",
                "SourceHanSansSC-Bold.otf",
                "SourceHanSansCN-Bold.otf",
                "SourceHanSans.ttc",
                "SourceHanSans.otc",
                "NotoSansCJK.ttc",
                "NotoSansCJK.otc",
                "NotoSerifCJK-Bold.ttc",
                "NotoSerifCJK-Bold.otc",
                "NotoSansCJK-Regular.ttc",
                "NotoSansCJK-Regular.otc",
                "NotoSansCJKsc-Regular.otf",
                "NotoSansSC-Regular.otf",
                "NotoSansSC-Regular.ttf",
                "SourceHanSerif.otc",
                "NotoSerifCJK.otc",
                "wqy-zenhei.ttc",
                "wqy-microhei.ttc",
                "DroidSansFallbackFull.ttf",
            ]
        } else {
            &[
                "NotoSerifCJK-Regular.ttc",
                "NotoSerifCJK-Regular.otc",
                "NotoSerifCJKsc-Regular.otf",
                "NotoSerifSC-Regular.otf",
                "NotoSerifSC-Regular.ttf",
                "SourceHanSerifSC-Regular.otf",
                "SourceHanSerifCN-Regular.otf",
                "SourceHanSerif.ttc",
                "SourceHanSerif.otc",
                "NotoSerifCJK.ttc",
                "NotoSerifCJK.otc",
                "NotoSansCJK-Regular.ttc",
                "NotoSansCJK-Regular.otc",
                "NotoSansCJKsc-Regular.otf",
                "NotoSansSC-Regular.otf",
                "NotoSansSC-Regular.ttf",
                "SourceHanSansSC-Regular.otf",
                "SourceHanSans.ttc",
                "SourceHanSans.otc",
                "NotoSansCJK.ttc",
                "NotoSansCJK.otc",
                "wqy-zenhei.ttc",
                "wqy-microhei.ttc",
                "uming.ttc",
                "DroidSansFallbackFull.ttf",
            ]
        };
        if let Some(found) = find_font_in_dirs(&dirs, names) {
            return found;
        }
        return PathBuf::from(if heading {
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc"
        } else {
            "/usr/share/fonts/opentype/noto/NotoSerifCJK-Regular.ttc"
        });
    }

    #[cfg(target_os = "macos")]
    {
        let dirs = macos_font_dirs();
        let names: &[&str] = if heading {
            &["STHeiti Medium.ttc", "PingFang.ttc", "Songti.ttc", "Arial Unicode.ttf"]
        } else {
            &["Songti.ttc", "PingFang.ttc", "STHeiti Light.ttc", "Arial Unicode.ttf"]
        };
        if let Some(found) = find_font_in_dirs(&dirs, names) {
            return found;
        }
        return PathBuf::from("/System/Library/Fonts/Songti.ttc");
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        PathBuf::from(if heading { "simhei.ttf" } else { "simsun.ttc" })
    }
}

/// 探测本机默认数学/西文符号回退字体，仅加载存在且合法的字体。
pub fn default_fallback_fonts() -> Vec<FontSource> {
    let mut out = Vec::new();

    #[cfg(target_os = "windows")]
    {
        let windir = PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string()));
        let fonts_dir = windir.join("Fonts");
        let candidates = [
            ("cambria.ttc", 1u32), // Cambria Math
            ("cambria.ttc", 0u32), // Cambria
            ("seguisym.ttf", 0u32),
            ("simsun.ttc", 0u32),
        ];
        for (file, idx) in candidates {
            let p = fonts_dir.join(file);
            if p.exists() {
                if let Ok(fs) = FontSource::load(&p, idx) {
                    out.push(fs);
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        let dirs = linux_font_dirs();
        let candidates = [
            "STIXTwoMath-Regular.otf",
            "STIX2Math.otf",
            "STIXMath-Regular.otf",
            "STIXGeneral-Regular.otf",
            "LibertinusMath-Regular.otf",
            "DejaVuMathTeXGyre.ttf",
            "NotoSansMath-Regular.ttf",
            "NotoSansMath-Regular.otf",
            "NotoSansSymbols2-Regular.ttf",
            "NotoSansSymbols-Regular.ttf",
            "DejaVuSans.ttf",
            "FreeSerif.ttf",
            "Symbola.ttf",
        ];
        for name in candidates {
            if let Some(p) = find_font_in_dirs(&dirs, &[name]) {
                if let Ok(fs) = FontSource::load(&p, 0) {
                    out.push(fs);
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        let dirs = macos_font_dirs();
        let candidates = [
            ("STIXTwoMath.otf", 0u32),
            ("Apple Symbols.ttf", 0u32),
            ("Arial Unicode.ttf", 0u32),
        ];
        for (name, idx) in candidates {
            if let Some(p) = find_font_in_dirs(&dirs, &[name]) {
                if let Ok(fs) = FontSource::load(&p, idx) {
                    out.push(fs);
                }
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_font_in_dirs_respects_priority_and_nested_linux_layout() {
        let base = std::env::temp_dir().join(format!("pdftrace_font_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let noto_dir = base.join("opentype").join("noto");
        let wqy_dir = base.join("truetype").join("wqy");
        fs::create_dir_all(&noto_dir).unwrap();
        fs::create_dir_all(&wqy_dir).unwrap();
        let noto = noto_dir.join("NotoSerifCJK-Regular.ttc");
        let wqy = wqy_dir.join("wqy-zenhei.ttc");
        fs::write(&noto, b"dummy").unwrap();
        fs::write(&wqy, b"dummy").unwrap();

        let hit = find_font_in_dirs(&[base.clone()], &["SourceHanSerifSC-Regular.otf", "NotoSerifCJK-Regular.ttc", "wqy-zenhei.ttc"]);
        assert_eq!(hit.as_deref(), Some(noto.as_path()));
        let hit2 = find_font_in_dirs(&[base.clone()], &["wqy-zenhei.ttc", "NotoSerifCJK-Regular.ttc"]);
        assert_eq!(hit2.as_deref(), Some(wqy.as_path()));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sc_face_scoring_picks_proportional_sc_over_jp_and_mono() {
        let faces = [
            (0u32, vec!["Noto Sans CJK JP", "NotoSansCJKjp-Bold"], false, 700u16),
            (1u32, vec!["Noto Sans Mono CJK SC", "NotoSansMonoCJKsc-Bold"], true, 700u16),
            (2u32, vec!["Noto Sans CJK SC", "NotoSansCJKsc-Bold"], false, 700u16),
            (3u32, vec!["Noto Sans CJK TC", "NotoSansCJKtc-Bold"], false, 700u16),
        ];
        let best = faces
            .iter()
            .filter_map(|(idx, names, mono, w)| {
                let (is_mono, wdiff) =
                    score_sc_face_names(names.iter().copied(), *mono, *w, true)?;
                Some((is_mono, wdiff, *idx))
            })
            .min()
            .map(|(_, _, idx)| idx);
        assert_eq!(best, Some(2));
        // 无区域后缀的通用字体（如 SimSun / wqy-zenhei）返回 None，调用方回退 index 0
        assert_eq!(score_sc_face_names(["SimSun"], false, 400, false), None);
        assert!(is_font_collection(Path::new("NotoSansCJK.ttc")));
        assert!(is_font_collection(Path::new("NotoSansCJK.OTC")));
        assert!(!is_font_collection(Path::new("simhei.ttf")));
    }
}
