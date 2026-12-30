mod embed;
mod fixture;
mod extract;
mod workflow;
mod font;
mod geometry;
mod layout;
mod links;
mod locate;
mod render;
mod rewrite;
mod scan;
mod spacing;
mod trace;

use anyhow::{Context, Result, bail, ensure};
use lopdf::{Document, LoadOptions, Object, Stream, Writer, dictionary};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashSet},
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};

pub fn sha(data: &[u8]) -> String {
    let mut s = String::with_capacity(64);
    for b in Sha256::digest(data) {
        std::fmt::Write::write_fmt(&mut s, format_args!("{b:02x}")).unwrap();
    }
    s
}

pub fn load(bytes: &[u8]) -> Result<Document> {
    let env_pw = env::var("PDFTRANS_PASSWORD")
        .ok()
        .filter(|s| !s.is_empty());
    load_with_password(bytes, env_pw.as_deref())
}

fn parse_last_startxref(bytes: &[u8]) -> Option<i64> {
    let needle = b"startxref";
    let pos = bytes
        .windows(needle.len())
        .rposition(|w| w == needle)?;
    let rest = &bytes[pos + needle.len()..];
    let s = std::str::from_utf8(rest).ok()?;
    let token = s.split_whitespace().next()?;
    token.parse::<i64>().ok()
}

/// 兼容将 `/Encrypt` 写成 trailer 内联字典的 PDF（如 MuPDF/PyMuPDF 导出的加密文件）：
/// `lopdf 0.48` 仅接受间接引用的 `/Encrypt N 0 R`，这里在内存中追加一段合法的 PDF 增量更新，
/// 把原内联 `/Encrypt` 字典提升为新间接对象，再交由 `lopdf` 严格校验密码并解密。
fn promote_inline_encrypt_to_indirect(bytes: &[u8]) -> Option<Vec<u8>> {
    let probe = Document::load_mem_with_options(
        bytes,
        LoadOptions {
            strict: true,
            password: None,
            ..Default::default()
        },
    )
    .ok()?;
    let Object::Dictionary(enc_dict) = probe.trailer.get(b"Encrypt").ok()? else {
        return None;
    };
    let old_startxref = parse_last_startxref(bytes)?;
    let trailer_size = probe
        .trailer
        .get(b"Size")
        .ok()
        .and_then(|o| o.as_i64().ok())
        .unwrap_or(0)
        .max(0) as u32;
    let new_id = probe.reference_table.size.max(trailer_size).max(1);

    let mut out = bytes.to_vec();
    if !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    let obj_offset = out.len();
    write!(out, "{new_id} 0 obj\n").ok()?;
    Writer::write_object(&mut out, &Object::Dictionary(enc_dict.clone())).ok()?;
    out.extend_from_slice(b"\nendobj\n");

    let xref_offset = out.len();
    write!(out, "xref\n{new_id} 1\n{obj_offset:010} 00000 n \ntrailer\n").ok()?;

    let mut new_trailer = probe.trailer.clone();
    for key in [
        &b"Type"[..],
        b"W",
        b"Index",
        b"Filter",
        b"DecodeParms",
        b"Length",
        b"XRefStm",
    ] {
        new_trailer.remove(key);
    }
    new_trailer.set(b"Encrypt", Object::Reference((new_id, 0)));
    new_trailer.set(b"Size", Object::Integer((new_id + 1) as i64));
    new_trailer.set(b"Prev", Object::Integer(old_startxref));
    Writer::write_object(&mut out, &Object::Dictionary(new_trailer)).ok()?;
    write!(out, "\nstartxref\n{xref_offset}\n%%EOF\n").ok()?;
    Some(out)
}

pub fn load_with_password(bytes: &[u8], password: Option<&str>) -> Result<Document> {
    let load_once = |buf: &[u8]| {
        Document::load_mem_with_options(
            buf,
            LoadOptions {
                strict: true,
                password: password.map(str::to_string),
                ..Default::default()
            },
        )
    };
    let mut doc = match load_once(bytes) {
        Ok(doc) => doc,
        Err(first_err) => {
            if password.is_some() {
                if let Some(promoted) = promote_inline_encrypt_to_indirect(bytes) {
                    load_once(&promoted).map_err(|e| {
                        anyhow::anyhow!(
                            "strict PDF load/decrypt failed (wrong password or invalid input): {e}"
                        )
                    })?
                } else {
                    return Err(anyhow::anyhow!(
                        "strict PDF load/decrypt failed (wrong password or invalid input): {first_err}"
                    ));
                }
            } else {
                return Err(anyhow::anyhow!(
                    "strict PDF load failed (encrypted PDF requires --password or PDFTRANS_PASSWORD, or invalid input): {first_err}"
                ));
            }
        }
    };
    if doc.was_encrypted() || doc.is_encrypted() || doc.trailer.has(b"Encrypt") {
        let Some(_) = password else {
            bail!("encrypted PDF requires --password or PDFTRANS_PASSWORD");
        };
        ensure!(
            !doc.is_encrypted(),
            "encrypted PDF could not be decrypted with the provided password"
        );
        doc.trailer.remove(b"Encrypt");
        doc.encryption_state = None;
    }
    for value in doc.objects.values() {
        if let Ok(d) = value.as_dict() {
            ensure!(
                !d.has_type(b"Sig")
                    && !d.has_type(b"DocTimeStamp")
                    && !d.has(b"ByteRange")
                    && !matches!(d.get(b"FT").and_then(Object::as_name), Ok(b"Sig")),
                "digital signature or signature field present; modifying content would invalidate the signature — export an unsigned copy first"
            );
        }
    }
    Ok(doc)
}

fn create(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join(name);
    let mut file = fs::File::create_new(&path)
        .with_context(|| format!("cannot create {}, use a fresh output directory", path.display()))?;
    file.write_all(bytes)?;
    Ok(())
}

fn parse_entry_filter(spec: &str) -> Result<HashSet<usize>> {
    let mut out = HashSet::new();
    for part in spec.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((a, b)) = part.split_once('-') {
            let start: usize = a.trim().parse()?;
            let end: usize = b.trim().parse()?;
            ensure!(start>0 && end<=1_000_000 && end>=start,"invalid entry range");
            ensure!(start <= end, "invalid entry range {part}");
            for v in start..=end {
                out.insert(v);
            }
        } else {
            let id=part.parse()?; ensure!(id>0,"entry numbers start at 1"); out.insert(id);
        }
    }
    Ok(out)
}

fn cmd_fixture(args: &[String]) -> Result<()> {
    ensure!(args.len() == 1, "usage: pdftrans-pro fixture OUT");
    let out = Path::new(&args[0]);
    let (data, plan) = fixture::files()?;
    create(out, "fixture.pdf", &data)?;
    create(out, "plan.jsonl", plan.as_bytes())?;
    println!("fixture written to {}", out.display());
    Ok(())
}

fn cmd_trace(args: &[String]) -> Result<()> {
    ensure!(
        args.len() >= 3,
        "usage: pdftrans-pro trace INPUT PAGE OUT [--render DPI]"
    );
    let src = &args[0];
    let page: u32 = args[1].parse()?;
    let out = Path::new(&args[2]);
    let mut render_dpi: Option<f32> = None;
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            "--render" => {
                i += 1;
                render_dpi = Some(args.get(i).context("--render requires DPI")?.parse()?);
            }
            other => bail!("unknown flag {other}"),
        }
        i += 1;
    }

    let data = fs::read(src)?;
    let mut doc = load(&data)?;
    let before = trace::page(&doc, page)?;
    let mut copy = vec![];
    doc.save_to(&mut copy)?;
    let after = trace::page(&load(&copy)?, page)?;
    ensure!(before == after, "roundtrip trace changed");
    let n: usize = before.shows.iter().map(|s| s.glyphs.len()).sum();
    create(out, "trace.json", &serde_json::to_vec_pretty(&before)?)?;
    create(out, "roundtrip.pdf", &copy)?;

    if let Some(dpi) = render_dpi {
        let img_before = render::render_page(&data, page, dpi)?;
        let img_after = render::render_page(&copy, page, dpi)?;
        let (diff, _) = render::diff_images(&img_before, &img_after, dpi)?;
        ensure!(
            diff.different == 0,
            "roundtrip rendered page differs by {} pixels at {} dpi",
            diff.different,
            dpi
        );
        render::write_png(&out.join("page.png"), &img_before)?;
        create(out, "roundtrip_diff.json", &serde_json::to_vec_pretty(&diff)?)?;
        println!(
            "{} shows, {} glyphs, roundtrip pixel diff = 0 ({}x{} @ {} dpi)",
            before.shows.len(),
            n,
            diff.width,
            diff.height,
            dpi
        );
    } else {
        println!("{} shows, {} glyphs", before.shows.len(), n);
    }
    Ok(())
}

fn cmd_locate(args: &[String]) -> Result<()> {
    ensure!(
        args.len() >= 4,
        "usage: pdftrans-pro locate INPUT PAGE PLAN OUT [--entries SPEC]"
    );
    let src = &args[0];
    let page: u32 = args[1].parse()?;
    let plan_path = &args[2];
    let out = Path::new(&args[3]);
    let mut filter = None;
    let mut i = 4;
    while i < args.len() {
        match args[i].as_str() {
            "--entries" => {
                i += 1;
                filter = Some(parse_entry_filter(
                    args.get(i).context("--entries requires value")?,
                )?);
            }
            other => bail!("unknown flag {other}"),
        }
        i += 1;
    }

    let data = fs::read(src)?;
    let doc = load(&data)?;
    let tr = trace::page(&doc, page)?;
    let plan_text = fs::read_to_string(plan_path)?;
    let plan = locate::load_plan(&plan_text, &sha(&data))?;
    let report = locate::locate_plan(&tr, &plan, filter.as_ref())?;
    create(out, "located.json", &serde_json::to_vec_pretty(&report)?)?;
    println!(
        "page {}: {} located, {} unmatched",
        page,
        report.targets.len(),
        report.unmatched.len()
    );
    for (id, reason) in &report.unmatched {
        eprintln!("  unmatched entry #{id}: {reason}");
    }
    Ok(())
}

fn cmd_rewrite(args: &[String]) -> Result<()> {
    ensure!(
        args.len() >= 4,
        "usage: pdftrans-pro rewrite INPUT PAGE PLAN_OR_EXPLICIT OUT [--explicit] [--entries SPEC] [--font PATH] [--font-index N] [--heading-font PATH] [--render DPI]"
    );
    let src = &args[0];
    let page: u32 = args[1].parse()?;
    let spec_path = &args[2];
    let out = Path::new(&args[3]);

    let mut explicit_mode = false;
    let mut filter: Option<HashSet<usize>> = None;
    let mut body_font_path: Option<PathBuf> = None;
    let mut body_font_index: Option<u32> = None;
    let mut heading_font_path: Option<PathBuf> = None;
    let mut heading_font_index: Option<u32> = None;
    let mut extra_fallbacks: Vec<(PathBuf, u32)> = Vec::new();
    let mut no_fallback = false;
    let mut render_dpi: Option<f32> = None;

    let mut i = 4;
    while i < args.len() {
        match args[i].as_str() {
            "--explicit" => explicit_mode = true,
            "--no-fallback" => no_fallback = true,
            "--entries" => {
                i += 1;
                filter = Some(parse_entry_filter(
                    args.get(i).context("--entries requires value")?,
                )?);
            }
            "--font" => {
                i += 1;
                body_font_path = Some(PathBuf::from(args.get(i).context("--font requires path")?));
            }
            "--font-index" => {
                i += 1;
                body_font_index = Some(args.get(i).context("--font-index requires u32")?.parse()?);
            }
            "--heading-font" => {
                i += 1;
                heading_font_path = Some(PathBuf::from(
                    args.get(i).context("--heading-font requires path")?,
                ));
            }
            "--heading-font-index" => {
                i += 1;
                heading_font_index = Some(args
                    .get(i)
                    .context("--heading-font-index requires u32")?
                    .parse()?);
            }
            "--fallback-font" => {
                i += 1;
                extra_fallbacks.push((
                    PathBuf::from(args.get(i).context("--fallback-font requires path")?),
                    0,
                ));
            }
            "--render" => {
                i += 1;
                render_dpi = Some(args.get(i).context("--render requires DPI")?.parse()?);
            }
            other => bail!("unknown flag {other}"),
        }
        i += 1;
    }

    let data = fs::read(src)?;
    let source_sha = sha(&data);
    let mut doc = load(&data)?;
    rewrite::isolate_page(&mut doc,page)?;
    let tr = trace::page(&doc, page)?;

    let loc_report = if explicit_mode {
        let specs: Vec<locate::ExplicitTargetSpec> =
            serde_json::from_str(&fs::read_to_string(spec_path)?)?;
        locate::locate_explicit(&tr, &source_sha, &specs)?
    } else {
        let plan_text = fs::read_to_string(spec_path)?;
        let plan = locate::load_plan(&plan_text, &source_sha)?;
        locate::locate_plan(&tr, &plan, filter.as_ref())?
    };

    ensure!(
        !loc_report.targets.is_empty(),
        "no targets located on page {page} (unmatched: {:?})",
        loc_report.unmatched
    );

    let mut fallbacks = Vec::new();
    for (p, idx) in extra_fallbacks {
        fallbacks.push(embed::FontSource::load(p, idx)?);
    }
    if !no_fallback {
        fallbacks.extend(embed::default_fallback_fonts());
    }

    let body_path = body_font_path.unwrap_or_else(|| embed::default_system_font(false));
    let body_font = embed::FontSource::for_text(&body_path, false, body_font_index)?;

    let heading_chain = if let Some(hp) = heading_font_path {
        let hf = embed::FontSource::for_text(&hp, true, heading_font_index)?;
        if hf.path == body_font.path && hf.face_index == body_font.face_index {
            None
        } else {
            Some(embed::FontChain::with_fallbacks(hf, fallbacks.clone()))
        }
    } else {
        let default_h = embed::default_system_font(true);
        if default_h.is_file()
            && (default_h != body_path
                || heading_font_index.is_some()
                || std::env::var_os("PDFTRANS_SIMHEI_INDEX").is_some()
                || embed::is_font_collection(&default_h))
        {
            let hf = embed::FontSource::for_text(&default_h, true, heading_font_index)?;
            if hf.path == body_font.path && hf.face_index == body_font.face_index {
                None
            } else {
                Some(embed::FontChain::with_fallbacks(hf, fallbacks.clone()))
            }
        } else {
            None
        }
    };
    let body_chain = embed::FontChain::with_fallbacks(body_font, fallbacks);

    let (out_pdf, report) = rewrite::rewrite_page(
        &mut doc,
        &tr,
        &loc_report.targets,
        &body_chain,
        heading_chain.as_ref(),
    )?;

    ensure!(loc_report.unmatched.is_empty() && report.skipped_fit_failure.is_empty() &&
        report.verification.missing_translations.is_empty() && report.verification.residual_source_hits.is_empty() &&
        report.links.unresolved==0, "unmatched {:?}, skipped {:?}, text issues {:?}, unresolved links {}",
        loc_report.unmatched,report.skipped_fit_failure, report.verification,report.links.unresolved);
    create(out, "out.pdf", &out_pdf)?;
    create(out, "located.json", &serde_json::to_vec_pretty(&loc_report)?)?;
    create(out, "report.json", &serde_json::to_vec_pretty(&report)?)?;

    if let Some(dpi) = render_dpi {
        let before_img = render::render_page(&data, page, dpi)?;
        let after_img = render::render_page(&out_pdf, page, dpi)?;
        render::write_png(&out.join("before.png"), &before_img)?;
        render::write_png(&out.join("after.png"), &after_img)?;
    }

    let total_subset: usize = report.fonts_embedded.iter().map(|f| f.subset_bytes).sum();
    let total_glyphs: usize = report.fonts_embedded.iter().map(|f| f.subset_glyphs).sum();
    let font_list: Vec<String> = report
        .fonts_embedded
        .iter()
        .map(|f| format!("{}({})", f.base_font, f.format))
        .collect();
    println!(
        "page {}: written {}/{} entries, fonts=[{}] total_subset={} bytes ({} glyphs), verified={}/{}, links {}->{}, cow_forms={}",
        page,
        report.entries_written,
        report.entries_requested,
        font_list.join(", "),
        total_subset,
        total_glyphs,
        report.verification.translations_verified,
        report.entries_written,
        report.links.total_before,
        report.links.total_after,
        report.cloned_forms.len(),
    );
    if !loc_report.unmatched.is_empty() {
        eprintln!("  unmatched during locate: {:?}", loc_report.unmatched);
    }
    if !report.verification.missing_translations.is_empty() {
        eprintln!(
            "  WARNING missing translations in retrace: {:?}",
            report.verification.missing_translations
        );
    }
    if !report.verification.residual_source_hits.is_empty() {
        eprintln!(
            "  WARNING residual source hits: {:?}",
            report.verification.residual_source_hits
        );
    }
    Ok(())
}

fn cmd_diff(args: &[String]) -> Result<()> {
    ensure!(
        args.len() >= 8,
        "usage: pdftrans-pro diff BEFORE AFTER PAGE X0 Y0 X1 Y1 DPI [OUT_DIR]"
    );
    let before_bytes = fs::read(&args[0])?;
    let after_bytes = fs::read(&args[1])?;
    let page: u32 = args[2].parse()?;
    let rect = [
        args[3].parse::<f64>()?,
        args[4].parse::<f64>()?,
        args[5].parse::<f64>()?,
        args[6].parse::<f64>()?,
    ];
    let dpi: f32 = args[7].parse()?;
    let img_a = render::render_clip(&before_bytes, page, rect, dpi)?;
    let img_b = render::render_clip(&after_bytes, page, rect, dpi)?;
    let (diff, vis) = render::diff_images(&img_a, &img_b, dpi)?;
    if let Some(dir) = args.get(8) {
        let out = Path::new(dir);
        render::write_png(&out.join("before.png"), &img_a)?;
        render::write_png(&out.join("after.png"), &img_b)?;
        render::write_png(&out.join("diff.png"), &vis)?;
        create(out, "diff.json", &serde_json::to_vec_pretty(&diff)?)?;
    }
    println!("{}", serde_json::to_string(&diff)?);
    ensure!(
        diff.non_white_before > 0,
        "clip region {:?} is completely blank in before PDF",
        rect
    );
    ensure!(
        diff.different == 0,
        "protected region differs by {} / {} pixels at {} dpi",
        diff.different,
        diff.pixels,
        dpi
    );
    Ok(())
}

/// 独立验证任意 TTF / TTC / OTF(CFF) 字体子集嵌入：生成最小 PDF、纯 Rust 渲染非空白校验 + Trace ToUnicode 精确还原校验。
fn cmd_font_test(args: &[String]) -> Result<()> {
    ensure!(
        args.len() >= 3,
        "usage: pdftrans-pro font-test FONT_PATH TEXT OUT_DIR [--index N]"
    );
    let font_path = &args[0];
    let text = &args[1];
    let out = Path::new(&args[2]);
    let mut face_index: Option<u32> = None;
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            "--index" => {
                i += 1;
                face_index = Some(args.get(i).context("--index requires u32")?.parse()?);
            }
            other => bail!("unknown flag {other}"),
        }
        i += 1;
    }

    let font = embed::FontSource::for_text(font_path, false, face_index)?;
    font.check_coverage(&[text.as_str()])?;
    let chars: BTreeSet<char> = text.chars().filter(|c| !matches!(c, '\n' | '\r')).collect();

    let mut doc = Document::with_version("1.7");
    let pages = doc.new_object_id();
    let page = doc.new_object_id();
    // Test exactly the same alias slots and text encoding used by page rewriting.
    let chain=embed::FontChain::single(font).embed_subsets(&mut doc,&chars)?;
    let mut fonts=lopdf::Dictionary::new();
    let mut ops=String::from("0 g BT 1 0 0 1 36 80 Tm ");
    for (slot,run) in chain.split_runs(text)? {
        let font=chain.slots[slot].as_ref().context("missing font slot")?;
        fonts.set(format!("F{slot}"),font.font_id);
        ops.push_str(&format!("/F{slot} 18 Tf <{}> Tj ",font.encode_hex(&run)?));
    }
    ops.push_str("ET\n");
    let stream_bytes=ops.into_bytes();
    let mut stats=chain.slots[0].as_ref().context("no sample glyphs")?.stats.clone();
    for extra in chain.slots.iter().skip(1).flatten(){
        stats.unique_chars+=extra.stats.unique_chars;
        stats.subset_bytes+=extra.stats.subset_bytes;
        stats.subset_glyphs+=extra.stats.subset_glyphs;
        stats.embedded_stream_bytes+=extra.stats.embedded_stream_bytes;
    }
    let content = doc.add_object(Stream::new(dictionary! {}, stream_bytes));
    doc.set_object(
        page,
        dictionary! {
            "Type" => "Page",
            "Parent" => pages,
            "MediaBox" => vec![0.into(), 0.into(), 820.into(), 140.into()],
            "Resources" => dictionary! { "Font" => fonts },
            "Contents" => content,
        },
    );
    doc.set_object(
        pages,
        dictionary! { "Type" => "Pages", "Count" => 1, "Kids" => vec![page.into()] },
    );
    let root = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", root);

    let mut pdf_bytes = Vec::new();
    doc.save_to(&mut pdf_bytes)?;

    // 验证 1：严格加载 + Trace 文本还原 100% 一致
    let reloaded = load(&pdf_bytes)?;
    let tr = trace::page(&reloaded, 1)?;
    let extracted: String = tr
        .shows
        .iter()
        .flat_map(|s| s.glyphs.iter())
        .filter_map(|g| g.unicode.as_deref())
        .collect();
    ensure!(
        extracted == *text,
        "ToUnicode roundtrip mismatch: expected {text:?}, got {extracted:?}"
    );

    // 验证 2：纯 Rust hayro 渲染，确认非空白（有实际渲染墨迹像素）
    let img = render::render_page(&pdf_bytes, 1, 144.0)?;
    let ink_pixels = img
        .rgba
        .chunks_exact(4)
        .filter(|px| px[0] < 240 || px[1] < 240 || px[2] < 240)
        .count();
    ensure!(ink_pixels > 100, "rendered font sample appears blank (ink_pixels={ink_pixels})");

    create(out, "sample.pdf", &pdf_bytes)?;
    render::write_png(&out.join("sample.png"), &img)?;
    create(out, "stats.json", &serde_json::to_vec_pretty(&stats)?)?;
    println!(
        "font-test OK: {}#{} ({}) subset={} bytes -> extracted {:?}, ink_pixels={}",
        stats.base_font,
        stats.face_index,
        stats.format,
        stats.subset_bytes,
        extracted,
        ink_pixels
    );
    Ok(())
}

fn main() -> Result<()> {
    let raw:Vec<_>=env::args_os().skip(1).collect();
    let (cmd,tail)=raw.split_first().context(
        "usage: pdftrans-pro <fixture|trace|locate|rewrite|diff|font-test> ...")?;
    if cmd=="--version" || cmd=="-V" {
        println!("pdftrans-pro {}",env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let diagnostic:fn(&[String])->Result<()>=match cmd.to_str() {
        Some("fixture")=>cmd_fixture,
        Some("trace")=>cmd_trace,
        Some("locate")=>cmd_locate,
        Some("rewrite")=>cmd_rewrite,
        Some("diff")=>cmd_diff,
        Some("font-test")=>cmd_font_test,
        _=>return workflow::run(&raw),
    };
    let args=tail.iter().map(|s|s.to_str().map(str::to_owned)
        .context("diagnostic argument is not UTF-8. Use a UTF-8 file name"))
        .collect::<Result<Vec<_>>>()?;
    diagnostic(&args)
}
