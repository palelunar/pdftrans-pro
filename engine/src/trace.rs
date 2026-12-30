//! Read-only, horizontal text subset. All byte indices are local to ONE decoded stream.
use crate::{
    font::Font,
    geometry::{Matrix, Point, Rect},
    scan::{self, Op, Span},
    sha,
};
use anyhow::{Context, Result, bail, ensure};
use lopdf::{Dictionary, Document, Object, ObjectId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trace {
    pub page: u32,
    pub page_ref: ObjectId,
    pub crop_box: Rect,
    #[serde(default)]
    pub rotation: i32,
    pub contents: Vec<ObjectId>,
    pub links: Vec<Link>,
    pub streams: BTreeMap<String, StreamInfo>,
    pub shows: Vec<Show>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub annot_ref: Option<ObjectId>,
    pub rect: Rect,
    pub destination: String,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub uri: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamInfo {
    pub sha256: String,
    pub length: usize,
    pub operations: usize,
    pub calls: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub caller: ObjectId,
    pub op: usize,
    pub name: String,
    pub form: ObjectId,
    pub bbox: Rect,
    pub matrix: Matrix,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FillColor {
    Unsupported,
    Gray(f64),
    Rgb([f64; 3]),
    Cmyk([f64; 4]),
}

impl Default for FillColor {
    fn default() -> Self {
        Self::Gray(0.0)
    }
}

impl FillColor {
    pub fn to_pdf_ops(&self) -> String {
        match *self {
            FillColor::Unsupported => String::new(),
            FillColor::Gray(g) => format!("{g:.4} g"),
            FillColor::Rgb([r, g, b]) => format!("{r:.4} {g:.4} {b:.4} rg"),
            FillColor::Cmyk([c, m, y, k]) => format!("{c:.4} {m:.4} {y:.4} {k:.4} k"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Show {
    pub slot: usize,
    pub path: Vec<Call>,
    pub stream: ObjectId,
    pub op: usize,
    pub name: String,
    pub range: Span,
    pub operator: Span,
    pub state: State,
    pub base_font: String,
    pub font_is_cid: bool,
    pub font_ascent: f64,
    pub font_descent: f64,
    pub line_matrix: Matrix,
    pub start_matrix: Matrix,
    pub end_matrix: Matrix,
    pub adjustments: Vec<(usize, f64)>,
    pub glyphs: Vec<Glyph>,
    /// 该操作所属 BT..ET 文本对象的结束信息，用于在 ET 之后安全插入受控 q..Q 译文绘制块。
    pub bt_op: usize,
    pub et_stream: ObjectId,
    pub et_op: usize,
    pub et_range: Span,
    pub et_ctm: Matrix,
    #[serde(default)]
    pub actual_text: bool,
    #[serde(default)]
    pub reset_alpha: bool,
    #[serde(default)]
    pub unsafe_effect: bool,
    /// 所在页面的规范化 `/Rotate` 角度（0/90/180/270），用于视口朝向判定。
    #[serde(default)]
    pub page_rotation: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Glyph {
    pub id: usize,
    pub item: usize,
    pub string: Span,
    pub hex: bool,
    pub byte_index: usize,
    pub byte_len: usize,
    pub bytes: Span,
    pub code: u32,
    pub unicode: Option<String>,
    pub width: f64,
    pub matrix: Matrix,
    pub origin: Point,
    pub advance: Point,
    pub bbox: Rect,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub ctm: Matrix,
    pub font: Option<ObjectId>,
    pub resource: String,
    pub size: f64,
    pub scale: f64,
    pub char_space: f64,
    pub word_space: f64,
    pub rise: f64,
    pub leading: f64,
    pub render: i64,
    pub fill_color: FillColor,
    #[serde(default)]
    pub stroke_color: FillColor,
    #[serde(default="opaque")]
    pub fill_alpha: f64,
    #[serde(default="opaque")]
    pub stroke_alpha: f64,
    #[serde(default="opaque")]
    pub line_width: f64,
    #[serde(default)]
    pub complex_effect: bool,
    #[serde(default)]
    pub nonstandard_blend: bool,
}

fn opaque()->f64 {1.0}

impl Show {
    pub fn protected_paint(&self)->bool {
        let state=&self.state;
        self.actual_text || self.unsafe_effect || state.complex_effect || state.nonstandard_blend ||
            (state.render!=1 && (state.fill_color==FillColor::Unsupported || state.fill_alpha<=0.0)) ||
            (state.render!=0 && (state.stroke_color==FillColor::Unsupported || state.stroke_alpha<=0.0))
    }
}

impl Default for State {
    fn default() -> Self {
        Self {
            ctm: Matrix::default(),
            font: None,
            resource: String::new(),
            size: 0.,
            scale: 1.,
            char_space: 0.,
            word_space: 0.,
            rise: 0.,
            leading: 0.,
            render: 0,
            fill_color: FillColor::default(),
            stroke_color: FillColor::default(),
            fill_alpha: 1., stroke_alpha: 1., line_width: 1., complex_effect: false, nonstandard_blend:false,
        }
    }
}

#[derive(Default)]
struct Machine {
    g: State,
    saves: Vec<State>,
    marked: Vec<bool>,
    inherited_actual: bool,
    in_text: bool,
    bt_op: usize,
    bt_show_start: usize,
    tm: Matrix,
    line: Matrix,
}

impl Machine {
    fn line_shift(&mut self, dx: f64, dy: f64) {
        self.line = self.line.shift(dx, dy);
        self.tm = self.line;
    }
    fn finish(&self) -> Result<()> {
        ensure!(self.saves.is_empty() && !self.in_text && self.marked.is_empty(), "unbalanced q/Q, BT/ET or marked content");
        Ok(())
    }
}

struct Interpreter<'a> {
    doc: &'a Document,
    trace: Trace,
    fonts: HashMap<ObjectId, Font>,
    view: Matrix,
    glyphs: usize,
    budget: usize,
    path: Vec<Call>,
    slot: usize,
}

pub fn rectangle(obj: &Object) -> Result<Rect> {
    let values = obj.as_array()?;
    ensure!(values.len() == 4, "bad rectangle");
    let mut r = [0.; 4];
    for (v, x) in r.iter_mut().zip(values) {
        *v = x.as_float_f64()?;
    }
    Ok(r)
}

pub fn inherited<'a>(
    doc: &'a Document,
    mut d: &'a Dictionary,
    key: &[u8],
) -> Result<Option<&'a Object>> {
    for _ in 0..64 {
        if d.has(key) {
            return Ok(Some(d.get_deref(key, doc)?));
        }
        if !d.has(b"Parent") {
            return Ok(None);
        }
        d = d.get_deref(b"Parent", doc)?.as_dict()?;
    }
    bail!("cyclic or very deep page tree")
}

fn links(doc: &Document, page: ObjectId) -> Result<Vec<Link>> {
    let mut out = Vec::new();
    let page_dict = doc.get_dictionary(page)?;
    if !page_dict.has(b"Annots") {
        return Ok(out);
    }
    let annots = page_dict.get_deref(b"Annots", doc)?.as_array()?;
    for item in annots {
        let (annot_ref, obj) = doc.dereference(item)?;
        let Ok(annot) = obj.as_dict() else {
            continue;
        };
        let Ok(subtype) = annot.get(b"Subtype").and_then(Object::as_name) else {
            continue;
        };
        if subtype != b"Link" {
            continue;
        }
        let dest = if annot.has(b"Dest") {
            annot.get_deref(b"Dest", doc)?
        } else if annot.has(b"A") {
            annot.get_deref(b"A", doc)?
        } else {
            continue;
        };
        out.push(Link {
            annot_ref,
            rect: rectangle(annot.get_deref(b"Rect", doc)?)?,
            destination: format!("{dest:?}"),
            uri: dest.as_dict().ok().and_then(|a|a.get_deref(b"URI",doc).ok())
                .and_then(|o|o.as_str().ok()).map(|s|String::from_utf8_lossy(s).into_owned()),
        });
    }
    Ok(out)
}

/// Keep original IDs for normal pages. If an operand spans members of
/// /Contents, use a private concatenation for this page only. Never mutate
/// shared streams. Subsequent trace and rewrite offsets address the same bytes.
pub fn join_split_contents(doc:&mut Document, only:Option<&std::collections::BTreeSet<u32>>)->Result<()> {
    for (page,id) in doc.get_pages(){
        if only.is_some_and(|pages|!pages.contains(&page)){continue}
        let dict=doc.get_dictionary(id)?;
        let Ok(Object::Array(parts))=dict.get_deref(b"Contents",doc) else {continue};
        if parts.len()<2 {continue}
        let mut bytes=Vec::new();
        let mut split=false;
        let mut remaining=32usize<<20;
        for (index,part) in parts.iter().enumerate() {
            let stream=doc.dereference(part)?.1.as_stream()?;
            if stream.dict.has(b"Filter"){stream.filters()?;}
            let data=stream.get_plain_content_with_limit(remaining)?;
            remaining=remaining.checked_sub(data.len()+1).context("page expansion limit")?;
            if !split && index+1<parts.len() && scan::visit(&data,|_,_|Ok(())).is_err(){
                split=true;
            }
            bytes.extend_from_slice(&data);
        }
        if !split {continue}
        scan::visit(&bytes,|_,_|Ok(())).with_context(||
            format!("page {page}: cannot safely parse split operands across /Contents streams"))?;
        let mut joined=lopdf::Stream::new(Dictionary::new(),bytes);
        joined.compress()?;
        let joined_id=doc.add_object(joined);
        doc.get_dictionary_mut(id)?.set("Contents",joined_id);
    }
    Ok(())
}

pub fn page(doc: &Document, page: u32) -> Result<Trace> {
    let id = *doc
        .get_pages()
        .get(&page)
        .context("page out of bounds (one-based)")?;
    let dict = doc.get_dictionary(id)?;
    let raw_rotation = inherited(doc, dict, b"Rotate")?
        .map(Object::as_i64)
        .transpose()?
        .unwrap_or(0);
    let rotation = crate::geometry::normalize_rotation(raw_rotation)?;
    if dict.has(b"UserUnit") {
        ensure!(
            dict.get_deref(b"UserUnit", doc)?.as_float_f64()? == 1.,
            "custom UserUnit"
        );
    }
    let media = rectangle(inherited(doc, dict, b"MediaBox")?.context("missing MediaBox")?)?;
    let mut crop = inherited(doc, dict, b"CropBox")?
        .map(rectangle)
        .transpose()?
        .unwrap_or(media);
    for i in 0..2 {
        crop[i] = crop[i].max(media[i]);
        crop[i + 2] = crop[i + 2].min(media[i + 2]);
        ensure!(crop[i + 2] > crop[i], "invalid page box");
    }
    let resources = inherited(doc, dict, b"Resources")?
        .context("missing page resources")?
        .as_dict()?;
    let streams = match dict.get(b"Contents") {
        Ok(obj) => {
            let (content_id, contents) = doc.dereference(obj)?;
            match contents {
                Object::Stream(_) => vec![content_id.context("missing stream identity")?],
                Object::Array(items) => items
                    .iter()
                    .map(Object::as_reference)
                    .collect::<lopdf::Result<Vec<_>>>()?,
                _ => bail!("invalid page contents"),
            }
        }
        Err(_) => vec![],
    };
    let mut reader = Interpreter {
        doc,
        fonts: HashMap::new(),
        glyphs: 0,
        budget: 32 << 20,
        path: vec![],
        slot: 0,
        view: crate::geometry::pdf_to_view_matrix(crop, rotation),
        trace: Trace {
            page,
            page_ref: id,
            crop_box: crop,
            rotation,
            contents: streams.clone(),
            links: links(doc, id)?,
            streams: BTreeMap::new(),
            shows: vec![],
        },
    };
    let mut state = Machine::default();
    for (i, stream) in streams.into_iter().enumerate() {
        reader.slot = i;
        if let Err(err)=reader.stream(stream, resources, &mut state) {
            let msg=format!("{err:#}");
            if reader.trace.contents.len()>1 && (msg.contains("unexpected end of content stream")
                || msg.contains("unmatched ]")
                || msg.contains("unmatched >>")
                || msg.contains("invalid text operands")
                || msg.contains("invalid color operands")
                || msg.contains("missing number")
                || msg.contains("bad delimiter")) {
                return Err(err.context(format!("page {page}: split operands across /Contents streams are unsupported. Merge the page content streams in a copy first")));
            }
            return Err(err);
        }
    }
    state.finish()?;
    Ok(reader.trace)
}

impl<'a> Interpreter<'a> {
    fn stream(&mut self, id: ObjectId, res: &'a Dictionary, state: &mut Machine) -> Result<()> {
        let stream = self.doc.get_object(id)?.as_stream()?;
        if stream.dict.has(b"Filter") {
            stream.filters()?;
        }
        let data = stream.get_plain_content_with_limit(self.budget)?;
        self.budget = self
            .budget
            .checked_sub(data.len() + 1)
            .context("page expansion limit")?;
        let count = scan::visit(&data, |index, op| self.apply(id, res, state, index, op))
            .with_context(|| format!("stream {} {} R, slot {}", id.0, id.1, self.slot))?;
        self.trace
            .streams
            .entry(format!("{} {} R", id.0, id.1))
            .or_insert_with(|| StreamInfo {
                sha256: sha(&data),
                length: data.len(),
                operations: count,
                calls: 0,
            })
            .calls += 1;
        Ok(())
    }

    fn apply(
        &mut self,
        stream: ObjectId,
        res: &'a Dictionary,
        m: &mut Machine,
        index: usize,
        op: Op,
    ) -> Result<()> {
        let args = op.args.as_slice();
        let number = |i: usize| -> Result<f64> {
            Ok(args.get(i).context("missing number")?.as_float_f64()?)
        };
        match (op.name.as_str(), args) {
            ("q", []) => {
                ensure!(m.saves.len() < 128, "graphics state stack too deep");
                m.saves.push(m.g.clone());
            }
            ("Q", []) => m.g = m.saves.pop().context("unmatched Q")?,
            ("cm", _) => m.g.ctm = m.g.ctm.concat(Matrix::read(args)?),
            ("BT", []) => {
                ensure!(!m.in_text, "nested text object");
                m.in_text = true;
                m.bt_op = index;
                m.bt_show_start = self.trace.shows.len();
                m.tm = Matrix::default();
                m.line = m.tm;
            }
            ("ET", []) => {
                ensure!(m.in_text, "unmatched ET");
                m.in_text = false;
                for show in &mut self.trace.shows[m.bt_show_start..] {
                    show.et_stream = stream;
                    show.et_op = index;
                    show.et_range = op.range;
                    show.et_ctm = m.g.ctm;
                    show.actual_text |= m.marked.contains(&true);
                    show.reset_alpha = (show.state.fill_alpha,show.state.stroke_alpha)!=(m.g.fill_alpha,m.g.stroke_alpha);
                    show.unsafe_effect |= m.g.complex_effect || m.g.nonstandard_blend;
                }
            }
            ("Tf", [key, _]) => {
                let name = key.as_name()?;
                let id = res
                    .get_deref(b"Font", self.doc)?
                    .as_dict()?
                    .get(name)?
                    .as_reference()?;
                if let std::collections::hash_map::Entry::Vacant(e) = self.fonts.entry(id) {
                    e.insert(Font::read(self.doc, id).with_context(|| format!("font {id:?}"))?);
                }
                m.g.font = Some(id);
                m.g.resource = String::from_utf8(name.to_owned())?;
                m.g.size = number(1)?;
            }
            ("Tm", _) => {
                m.tm = Matrix::read(args)?;
                m.line = m.tm;
            }
            ("Td" | "TD", [_, _]) => {
                if op.name == "TD" {
                    m.g.leading = -number(1)?;
                }
                m.line_shift(number(0)?, number(1)?);
            }
            ("T*", []) => m.line_shift(0., -m.g.leading),
            ("TL", [_]) => m.g.leading = number(0)?,
            ("Ts", [_]) => m.g.rise = number(0)?,
            ("Tc", [_]) => m.g.char_space = number(0)?,
            ("Tw", [_]) => m.g.word_space = number(0)?,
            ("Tz", [_]) => m.g.scale = number(0)? / 100.,
            ("Tr", [v]) => {
                m.g.render = v.as_i64()?;
                ensure!((0..=2).contains(&m.g.render), "invisible or clipping text");
            }
            ("Tj" | "TJ" | "'" | "\"", _) => {
                ensure!(m.in_text, "text outside BT");
                if op.name == "\"" {
                    m.g.word_space = number(0)?;
                    m.g.char_space = number(1)?;
                }
                if matches!(op.name.as_str(), "'" | "\"") {
                    m.line_shift(0., -m.g.leading);
                }
                self.show(stream, index, m, &op)?;
            }
            ("Do", [key]) => {
                ensure!(!m.in_text, "Do inside a text object");
                self.form(stream, index, res, &m.g, key.as_name()?, m.inherited_actual || m.marked.contains(&true))?;
            }
            ("BMC", [_]) => m.marked.push(false),
            ("BDC", [_,props]) => {
                let dict=match props {
                    Object::Name(key)=>res.get_deref(b"Properties",self.doc).and_then(Object::as_dict)
                        .and_then(|d|d.get_deref(key,self.doc)).and_then(Object::as_dict),
                    _=>props.as_dict(),
                };
                // Missing property resources also make the accessible text unknown.
                m.marked.push(dict.map_or(true,|d|d.has(b"ActualText")));
            }
            ("EMC", [])=>{m.marked.pop().context("unmatched EMC")?;}
            ("w", [_])=>m.g.line_width=number(0)?,
            ("cs"|"CS", [key])=>{
                let raw=key.as_name()?;
                let resolved_name=res.get_deref(b"ColorSpace",self.doc).and_then(Object::as_dict)
                    .and_then(|d|d.get_deref(raw,self.doc))
                    .ok()
                    .and_then(|obj| match obj {
                        Object::Name(n) => Some(n.as_slice()),
                        Object::Array(arr) if arr.len()==1 => arr[0].as_name().ok(),
                        _ => None,
                    });
                let name=resolved_name.unwrap_or(raw);
                let color=match name {
                    b"DeviceGray"=>FillColor::Gray(0.),
                    b"DeviceRGB"=>FillColor::Rgb([0.;3]),
                    b"DeviceCMYK"=>FillColor::Cmyk([0.,0.,0.,1.]),
                    _=>FillColor::Unsupported,
                };
                if op.name=="cs" {m.g.fill_color=color;} else {m.g.stroke_color=color;}
            }
            ("g"|"G"|"rg"|"RG"|"k"|"K"|"sc"|"SC"|"scn"|"SCN",_)=>{
                let color=if op.name.as_bytes()[0].is_ascii_uppercase() {
                    &mut m.g.stroke_color
                } else {&mut m.g.fill_color};
                let n=match op.name.as_str() {
                    "g"|"G"=>1,"rg"|"RG"=>3,"k"|"K"=>4,
                    _=>match color { FillColor::Gray(_)=>1,FillColor::Rgb(_)=>3,
                        FillColor::Cmyk(_)=>4,FillColor::Unsupported=>0 },
                };
                ensure!(n==0 || args.len()==n,"invalid color operands");
                *color=match n {
                    1=>FillColor::Gray(number(0)?),
                    3=>FillColor::Rgb([number(0)?,number(1)?,number(2)?]),
                    4=>FillColor::Cmyk([number(0)?,number(1)?,number(2)?,number(3)?]),
                    _=>FillColor::Unsupported,
                };
            }
            ("gs", [key]) => {
                let name = key.as_name()?;
                let gs = res
                    .get_deref(b"ExtGState", self.doc)?
                    .as_dict()?
                    .get_deref(name, self.doc)?
                    .as_dict()?;
                if gs.has(b"ca"){m.g.fill_alpha=gs.get_deref(b"ca",self.doc)?.as_float_f64()?;}
                if gs.has(b"CA"){m.g.stroke_alpha=gs.get_deref(b"CA",self.doc)?.as_float_f64()?;}
                if gs.has(b"LW"){m.g.line_width=gs.get_deref(b"LW",self.doc)?.as_float_f64()?;}
                if gs.has(b"SMask") {
                    m.g.complex_effect=!matches!(gs.get_deref(b"SMask",self.doc)?.as_name(),Ok(b"None"));
                }
                if gs.has(b"BM") {
                    let bm=gs.get_deref(b"BM",self.doc)?;
                    let normal=match bm {
                        Object::Name(n)=>matches!(n.as_slice(),b"Normal"|b"Compatible"),
                        Object::Array(arr)=>arr.first().and_then(|o|o.as_name().ok())
                            .is_some_and(|n|matches!(n,b"Normal"|b"Compatible")),
                        _=>false,
                    };
                    m.g.nonstandard_blend=!normal;
                }
                ensure!(
                    !gs.has(b"Font"),
                    "ExtGState /Font override is outside the trace subset"
                );
            }
            // 不影响文本原点与字节溯源的常见路径、颜色、裁剪、标记内容操作符
            (
                "d"
                | "J" | "j" | "M" | "i" | "ri" | "m" | "l" | "c" | "v" | "y" | "h" | "re"
                | "S" | "s" | "n" | "f" | "F" | "f*" | "B" | "b" | "B*" | "b*" | "W" | "W*"
                | "sh" | "MP" | "DP" | "BX" | "EX",
                _,
            ) => {}
            _ => bail!("unsupported operator or invalid operands: {}", op.name),
        }
        Ok(())
    }

    fn form(
        &mut self,
        caller: ObjectId,
        op: usize,
        parent: &'a Dictionary,
        state: &State,
        key: &[u8],
        inherited_actual: bool,
    ) -> Result<()> {
        let id = parent
            .get_deref(b"XObject", self.doc)?
            .as_dict()?
            .get(key)?
            .as_reference()?;
        let d = &self.doc.get_object(id)?.as_stream()?.dict;
        match d.get(b"Subtype")?.as_name()? {
            b"Image" => return Ok(()),
            b"Form" => {}
            _ => bail!("unsupported XObject"),
        }
        ensure!(
            self.path.len() < 24 && !self.path.iter().any(|p| p.form == id),
            "recursive or deep Form"
        );
        let resources = if d.has(b"Resources") {
            d.get_deref(b"Resources", self.doc)?.as_dict()?
        } else {
            parent
        };
        let matrix = if d.has(b"Matrix") {
            Matrix::read(d.get_deref(b"Matrix", self.doc)?.as_array()?)?
        } else {
            Matrix::default()
        };
        let bbox = rectangle(d.get_deref(b"BBox", self.doc)?)?;
        self.path.push(Call {
            caller,
            op,
            name: String::from_utf8(key.to_vec())?,
            form: id,
            bbox,
            matrix,
        });
        let mut child = Machine {
            g: state.clone(), inherited_actual,
            ..Machine::default()
        };
        child.g.ctm = state.ctm.concat(matrix);
        self.stream(id, resources, &mut child)?;
        child.finish()?;
        self.path.pop();
        Ok(())
    }

    fn show(&mut self, stream: ObjectId, index: usize, m: &mut Machine, op: &Op) -> Result<()> {
        let g = &m.g;
        let font_id = g.font.context("missing Tf")?;
        let font = self.fonts.get(&font_id).context("unresolved font")?;
        debug_assert_eq!(font.id, font_id);
        let view = self.view.concat(g.ctm);
        let mut show = Show {
            actual_text: m.inherited_actual || m.marked.contains(&true),
            reset_alpha: false, unsafe_effect: false,
            slot: self.slot,
            path: self.path.clone(),
            stream,
            op: index,
            name: op.name.clone(),
            range: op.range,
            operator: op.operator,
            base_font: font.base.clone(),
            font_is_cid: font.is_cid(),
            font_ascent: font.ascent,
            font_descent: font.descent,
            state: g.clone(),
            line_matrix: m.line,
            start_matrix: m.tm,
            end_matrix: m.tm,
            adjustments: vec![],
            glyphs: vec![],
            bt_op: m.bt_op,
            et_stream: stream,
            et_op: index,
            et_range: op.range,
            et_ctm: g.ctm,
            page_rotation: self.trace.rotation,
        };
        let items = if op.name == "TJ" {
            op.args[0].as_array()?.as_slice()
        } else {
            op.args.as_slice()
        };
        let mut strings = op.strings.iter();
        for (item, obj) in items.iter().enumerate() {
            if op.name == "\"" && item < 2 {
                continue;
            }
            if !matches!(obj, Object::String(..)) {
                let adjustment = obj.as_float_f64()?;
                show.adjustments.push((item, adjustment));
                m.tm = m.tm.shift(-adjustment * g.size * g.scale / 1000., 0.);
                continue;
            }
            let token = strings.next().context("missing raw string")?;
            let decoded = font.decode(&token.bytes)?;
            let mut byte_pos = 0usize;
            for dg in decoded {
                ensure!(self.glyphs < 200_000, "page glyph limit");
                // PDF 1.7 §9.3.3: Tw 仅对单字节字体中的 0x20 生效
                let word = if !font.is_cid() && dg.code == 32 {
                    g.word_space
                } else {
                    0.
                };
                let step = (dg.width * g.size / 1000. + g.char_space + word) * g.scale;
                let matrix = m.tm;
                let origin = view.concat(matrix).point(0., g.rise);
                m.tm = matrix.shift(step, 0.);
                let end = view.concat(m.tm).point(0., g.rise);
                let advance = [end[0] - origin[0], end[1] - origin[1]];
                let top = view.concat(matrix).point(0., g.rise + font.ascent * g.size);
                let bot = view.concat(matrix).point(0., g.rise + font.descent * g.size);
                let bbox = [
                    origin[0].min(end[0]),
                    top[1].min(bot[1]),
                    origin[0].max(end[0]),
                    top[1].max(bot[1]),
                ];
                ensure!(
                    origin
                        .iter()
                        .chain(advance.iter())
                        .chain(bbox.iter())
                        .all(|x| x.is_finite()),
                    "invalid position"
                );
                let span_start = token.offsets[byte_pos][0];
                let span_end = token.offsets[byte_pos + dg.byte_len - 1][1];
                show.glyphs.push(Glyph {
                    id: self.glyphs,
                    item,
                    string: token.span,
                    hex: token.hex,
                    byte_index: byte_pos,
                    byte_len: dg.byte_len,
                    bytes: [span_start, span_end],
                    code: dg.code,
                    unicode: dg.unicode,
                    width: dg.width,
                    matrix,
                    origin,
                    advance,
                    bbox,
                });
                byte_pos += dg.byte_len;
                self.glyphs += 1;
            }
        }
        show.end_matrix = m.tm;
        self.trace.shows.push(show);
        Ok(())
    }
}
