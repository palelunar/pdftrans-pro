//! Deterministic test inputs. Spell the control streams verbatim to exercise
//! escape sequences, hex strings and TJ adjustments that a layout API may fold.
use anyhow::Result;
use lopdf::{dictionary, Document, Object, ObjectId, Stream};
use serde_json::json;

fn font(doc: &mut Document, name: &str, cmap: ObjectId) -> ObjectId {
    doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => name,
        "Encoding" => "WinAnsiEncoding", "FirstChar" => 32, "LastChar" => 126,
        "Widths" => vec![Object::Integer(600);95], "ToUnicode" => cmap,
    })
}

const CMAP: &[u8] = br#"/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def
/CMapName /TraceLatin def
/CMapType 2 def
1 begincodespacerange
<00> <FF>
endcodespacerange
1 beginbfrange
<20> <7E> <0020>
endbfrange
endcmap
CMapName currentdict /CMap defineresource pop
end
end
"#;

const TOP: &[u8] = br#"% A comment containing (Replace) Tj must never be painted.
q
0.055 0.145 0.215 rg 0 368 540 102 re f
0.17 0.77 0.68 rg 36 440 23 3 re f
BT /B 9 Tf 1 0 0 1 69 439 Tm (PDFTRANS  /  ENGINE LAB) Tj
1 g /B 25 Tf 1 0 0 1 36 397 Tm (Glyph provenance) Tj
0.76 0.86 0.91 rg /R 9 Tf 1 0 0 1 444 398 Tm (01 / 01) Tj ET
Q
0.035 0.415 0.39 rg
BT /B 10 Tf 1 0 0 1 36 336 Tm (01   INLINE TYPE) Tj ET
0.055 0.145 0.215 rg
BT /R 15 Tf 1 0 0 1 36 306 Tm
[(Keep  Re) 60 (pl\141ce) -120 (  Keep    x)] TJ
/R 10 Tf -4 Ts (i) Tj 6 Ts <32> Tj 0 Ts /R 15 Tf ( - 1) Tj
0.035 0.415 0.39 rg 1 0 0 1 459 306 Tm ([1]) Tj ET
0.035 0.415 0.39 RG 0.8 w 459 302 m 486 302 l S
0.31 0.4 0.47 rg
BT /R 10 Tf 1 0 0 1 36 280 Tm (Kerning, octal escape, subscript and superscript.) Tj ET
0.8 0.84 0.86 RG 0.6 w 36 258 m 504 258 l S
"#;

const BOTTOM: &[u8] = br#"0.035 0.415 0.39 rg
BT /B 10 Tf 1 0 0 1 36 232 Tm (02   SAME FORM, TWO CALLS) Tj ET
q 1 0 0 1 36 172 cm /Card Do Q
q 1 0 0 1 278 172 cm /Card Do Q
0.31 0.4 0.47 rg BT /R 10 Tf 1 0 0 1 36 151 Tm (Target the left instance. Preserve the right instance.) Tj ET
0.8 0.84 0.86 RG 0.6 w 36 129 m 504 129 l S
0.035 0.415 0.39 rg
BT /B 10 Tf 1 0 0 1 36 103 Tm (03   REFERENCE) Tj
0.055 0.145 0.215 rg /R 11 Tf 20 TL
([1] Click the inline reference to jump here.) '
0.31 0.4 0.47 rg /R 10 Tf 0.3 0.1 (Two streams. One page. No external links.) " ET
"#;

pub fn document() -> Document {
    let mut doc = Document::with_version("1.7");
    let pages = doc.new_object_id();
    let page = doc.new_object_id();
    let cmap = doc.add_object(Stream::new(dictionary!{}, CMAP.to_vec()));
    let regular = font(&mut doc, "Courier", cmap);
    let bold = font(&mut doc, "Courier-Bold", cmap);
    let bounds = vec![0.into(),0.into(),226.into(),41.into()];
    let inner = doc.add_object(Stream::new(dictionary! {
        "Type" => "XObject", "Subtype" => "Form", "FormType" => 1,
        "BBox" => bounds.clone(), "Matrix" => vec![1.into(),0.into(),0.into(),1.into(),2.into(),1.into()],
        "Resources" => dictionary! { "Font" => dictionary!{ "R" => bold } },
    }, br#"0.055 0.145 0.215 rg BT /R 13 Tf 1 0 0 1 15 15 Tm [(Shared ) <7465 7874> (  \(A\))] TJ ET"#.to_vec()));
    let outer = doc.add_object(Stream::new(dictionary! {
        "Type" => "XObject", "Subtype" => "Form", "FormType" => 1,
        "BBox" => bounds, "Resources" => dictionary! { "XObject" => dictionary! { "Label" => inner } },
    }, b"0.925 0.962 0.966 rg 0 0 226 41 re f /Label Do".to_vec()));
    let link = doc.add_object(dictionary! {
        "Type" => "Annot", "Subtype" => "Link", "Rect" => vec![458.into(),302.into(),488.into(),320.into()],
        "Border" => vec![0.into(),0.into(),0.into()],
        "Dest" => vec![page.into(), "XYZ".into(), 36.into(),115.into(),Object::Null],
    });
    let top = doc.add_object(Stream::new(dictionary!{},TOP.to_vec()));
    let bottom = doc.add_object(Stream::new(dictionary!{},BOTTOM.to_vec()));
    doc.set_object(page, dictionary!{
        "Type" => "Page", "Parent" => pages, "Annots" => vec![link.into()],
        "Contents" => vec![top.into(),bottom.into()],
    });
    doc.set_object(pages, dictionary!{
        "Type" => "Pages", "Count" => 1, "Kids" => vec![page.into()],
        "MediaBox" => vec![0.into(),0.into(),540.into(),470.into()],
        "Resources" => dictionary!{
            "Font" => dictionary!{"R" => regular, "B" => bold},
            "XObject" => dictionary!{"Card" => outer}
        },
    });
    let root = doc.add_object(dictionary!{"Type" => "Catalog", "Pages" => pages});
    doc.trailer.set("Root",root);
    doc.compress();
    doc
}

pub fn files() -> Result<(Vec<u8>, String)> {
    let mut data = vec![];
    document().save_to(&mut data)?;
    let rows = [
        json!({"meta":1,"source_sha256":crate::sha(&data)}),
        json!({"p":1,"b":0,"type":"RECT","src":"Replace","rect":[90,150,152.1,168],"dst":"替换"}),
        json!({"p":1,"b":0,"type":"RECT","src":"Shared text","rect":[53,270,139,286],"dst":"共享文字"}),
    ];
    Ok((data, rows.iter().map(|r| format!("{r}\n")).collect()))
}
