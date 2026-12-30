//! Cheap, non-semantic checks for the entries the model should revisit.
//! Findings are advisory: scientific notation, translation and sentence
//! movement can all legitimately change the printed text.
use super::*;
use lopdf::Document;
use std::collections::{BTreeMap, BTreeSet};

fn flat(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).map(|c| match c {
        '‐' | '‑' | '–' | '−' => '-',
        '０'..='９' => char::from(b'0' + (c as u32-0xff10) as u8),
        '．' => '.',
        '％' => '%',
        _ => c.to_ascii_lowercase(),
    }).collect()
}

const MODIFIER_SUFFIXES: &[&str] = &[
    "based", "generated", "guided", "driven", "style", "like", "free", "only",
    "aware", "level", "specific", "trained", "pretrained", "powered", "enhanced",
    "oriented", "related", "derived", "conditioned", "tuned", "finetuned",
    "aligned", "assisted", "supervised", "encoded", "decoded",
];

fn normalize_identifier(raw: &str) -> Option<String> {
    let token = raw.trim_matches(['-', '_']);
    if !(5..=60).contains(&token.len())
        || !token.contains(['-', '_'])
        || !token.starts_with(|c: char| c.is_ascii_alphabetic())
        || !token.bytes().any(|b| b.is_ascii_digit())
        || !token.bytes().any(|b| b.is_ascii_uppercase())
    {
        return None;
    }
    // 剥离常见英文形容词/分词修饰后缀（如 DINOv3-based -> DINOv3、GPT4-generated -> GPT4），
    // 避免地道意译（"基于 DINOv3 的"、"由 GPT4 生成的"）触发误报，同时保留前缀型号必检。
    if let Some((prefix, suffix)) = token.rsplit_once('-') {
        let low_suf = suffix.to_ascii_lowercase();
        if MODIFIER_SUFFIXES.contains(&low_suf.as_str()) {
            let p = prefix.trim_matches(['-', '_']);
            if p.len() >= 4
                && p.starts_with(|c: char| c.is_ascii_alphabetic())
                && p.bytes().any(|b| b.is_ascii_digit())
                && p.bytes().any(|b| b.is_ascii_uppercase())
            {
                return Some(p.to_string());
            }
            return None;
        }
    }
    Some(token.to_string())
}

fn identifiers(s: &str) -> BTreeSet<String> {
    let joined = s.replace("-\n", "-");
    joined
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
        .filter_map(normalize_identifier)
        .collect()
}

#[derive(Debug, Clone)]
struct Measurement {
    literal: String,
    /// 若紧跟独立数量级单位（k/K/M/B 或 千/万/百万/千万/亿），记录换算后的实数值
    scaled: Option<f64>,
}

fn parse_scale_unit(chars: &[char], pos: usize) -> Option<(f64, usize)> {
    let mut k = pos;
    while chars.get(k).is_some_and(|c| c.is_whitespace()) {
        k += 1;
    }
    let ch = *chars.get(k)?;
    // 中文数量级单位（优先双字单位，避免 "百万" 只吃 "百"）
    if ch == '百' && chars.get(k + 1) == Some(&'万') {
        return Some((1e6, k + 2));
    }
    if ch == '千' && chars.get(k + 1) == Some(&'万') {
        return Some((1e7, k + 2));
    }
    if ch == '千' {
        return Some((1e3, k + 1));
    }
    if ch == '万' {
        return Some((1e4, k + 1));
    }
    if ch == '亿' {
        return Some((1e8, k + 1));
    }
    // Written-out English magnitudes are common in survey papers. Require
    // a word boundary so that e.g. "millionths" never becomes a million.
    for (unit,factor) in [("thousand",1e3),("million",1e6),("billion",1e9),("trillion",1e12)]{
        let end=k+unit.len();
        if chars.get(k..end).is_some_and(|word|word.iter().map(char::to_ascii_lowercase).eq(unit.chars())) &&
            !chars.get(end).is_some_and(|c|c.is_ascii_alphabetic()){
            return Some((factor,end));
        }
    }
    // 英文独立数量级后缀（k/K/M/B），要求其后不紧跟 ASCII 字母，排除 MB/ms/MHz/BCE 等单位或词
    let next_alpha = chars.get(k + 1).is_some_and(|c| c.is_ascii_alphabetic());
    if !next_alpha {
        match ch {
            'k' | 'K' => return Some((1e3, k + 1)),
            'M' => return Some((1e6, k + 1)),
            'B' => return Some((1e9, k + 1)),
            _ => {}
        }
    }
    None
}

fn scan_measurements(s: &str) -> (BTreeSet<String>, Vec<Measurement>, Vec<f64>) {
    let normalized = s.replace(['−','－'], "-").replace('＋', "+").replace('％', "%").replace('．', ".");
    let chars: Vec<_> = normalized.chars().collect();
    let mut i = 0;
    let mut literals = BTreeSet::new();
    let mut items = Vec::new();
    let mut all_scaled = Vec::new();
    while i < chars.len() {
        if !chars[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
        let decimal = chars.get(i) == Some(&'.') && chars.get(i + 1).is_some_and(char::is_ascii_digit);
        if decimal {
            i += 1;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            // 多级章节号/版本号（如 2.2.1、4.2.4）不是十进制测量小数，整串跳过
            if chars.get(i) == Some(&'.') && chars.get(i + 1).is_some_and(char::is_ascii_digit) {
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                    i += 1;
                }
                continue;
            }
        }
        let mut signed_start=start;
        let mut sign=start;
        while sign>0 && chars[sign-1].is_whitespace(){sign-=1;}
        if sign>0 && matches!(chars[sign-1],'-'|'+') {
            let left=chars[..sign-1].iter().rev().find(|c|!c.is_whitespace()).copied();
            let range=chars[sign-1]=='-' && left.is_some_and(|c|c.is_ascii_digit() || c=='%');
            let name=sign>1 && chars[sign-2].is_ascii_alphabetic() && chars[sign-1]=='-';
            if !range && !name {signed_start=sign-1;}
        }
        let mut scientific=false;
        if matches!(chars.get(i),Some('e'|'E')) {
            let mut j=i+1;
            if matches!(chars.get(j),Some('+'|'-')) {j+=1;}
            let first=j;
            while chars.get(j).is_some_and(char::is_ascii_digit){j+=1;}
            if j>first {scientific=true;i=j;}
        }
        let num_str = chars[signed_start..i].iter().filter(|c|!c.is_whitespace()).collect::<String>().replace('E',"e");
        let mut after = i;
        while chars.get(after).is_some_and(|c| c.is_whitespace()) {
            after += 1;
        }
        let percent = chars.get(after) == Some(&'%');
        let scale = if percent {
            None
        } else {
            parse_scale_unit(&chars, i)
        };
        if let Some((factor, end_u)) = scale {
            if let Ok(base) = num_str.parse::<f64>() {
                let scaled_val = base * factor;
                all_scaled.push(scaled_val);
                if decimal || scientific || signed_start<start {
                    let unit_raw: String = chars[i..end_u].iter().collect();
                    let label = format!("{num_str}{}", unit_raw.trim());
                    literals.insert(num_str.clone());
                    items.push(Measurement {
                        literal: label,
                        scaled: Some(scaled_val),
                    });
                }
                i = end_u;
                continue;
            }
        }
        if decimal || percent || scientific || signed_start<start {
            let mut value = num_str;
            if percent {
                value.push('%');
            }
            literals.insert(value.clone());
            items.push(Measurement {
                literal: value,
                scaled: None,
            });
        }
    }
    (literals, items, all_scaled)
}

fn omitted(r: &PlanRow) -> Vec<String> {
    let dst = flat(&r.dst);
    let mut missing = identifiers(&r.src)
        .into_iter()
        .filter(|s| !dst.contains(&flat(s)))
        .collect::<Vec<_>>();
    let (_, src_items, _) = scan_measurements(&r.src);
    if !src_items.is_empty() {
        let (dst_literals, _, dst_scaled) = scan_measurements(&r.dst);
        let mut seen = BTreeSet::new();
        for item in src_items {
            let matched = if let Some(sv) = item.scaled {
                dst_scaled
                    .iter()
                    .any(|&dv| (dv - sv).abs() <= sv.abs().max(1.0) * 1e-4)
            } else {
                dst_literals.contains(&item.literal)
            };
            if !matched && seen.insert(item.literal.clone()) {
                missing.push(item.literal);
            }
        }
    }
    missing
}

fn is_plain_english_word(word: &str) -> bool {
    let bytes = word.as_bytes();
    // 要求纯 ASCII 字母、长度 >= 5、且除首字母外其余全部小写，
    // 保留普通表头英文词（Model/Method/Dataset/Components/Supervised），
    // 排除驼峰/含数字专名与指标缩写（Mask2Former/clDice/HD95/SegFormer/nnUNet）。
    bytes.len() >= 5
        && bytes.iter().all(u8::is_ascii_alphabetic)
        && bytes[1..].iter().all(u8::is_ascii_lowercase)
}

/// Use the same criterion for the pre-translation hint and keep review.
/// A short unit, as in "Latency (ms)", must remain visible with its label.
pub(super) fn header_hint(r: &PlanRow) -> Option<&'static str> {
    if r.role.as_deref() != Some("cell") {return None}
    let text=r.src.trim();
    let plain=matches!(text,"Type"|"Open"|"Year"|"Cost"|"Size"|"Task"|"Name"|"Rank") || text.split(|c:char| !c.is_ascii_alphanumeric()).any(is_plain_english_word);
    if let Some((name,unit))=text.strip_suffix(')').and_then(|s|s.rsplit_once('(')) {
        let unit=unit.trim();
        let alphabetic=name.chars().any(|c|c.is_ascii_lowercase());
        if alphabetic && !unit.is_empty() && unit.chars().count()<=4 &&
            unit.chars().all(|c| c.is_alphanumeric() || "%/°µ".contains(c)) {
            return Some("unit_header")
        }
    }
    if plain || (text.contains('(') && text.contains(')') && text.contains(|c:char|c.is_ascii_lowercase())) {
        Some("header")
    } else {None}
}

fn likely_prose(r:&PlanRow)->bool {
    let text=&r.src;
    match r.role.as_deref() {
        Some("cell") => header_hint(r).is_some(),
        Some("reference") if extract::citation_evidence(text) => false,
        None | Some("body"|"reference") => {
            !text.contains('@')
                && text
                    .split_whitespace()
                    .filter(|word| word.starts_with(|c: char| c.is_ascii_lowercase()))
                    .count()
                    >= 8
        }
        _ => false,
    }
}

pub(super) fn collect(doc:&Document, plan:&Plan, pages:&BTreeSet<usize>,
                      only:Option<&BTreeSet<usize>>)->Result<Vec<Value>>{
    let mut notes=Vec::new();
    let mut traces=BTreeMap::new();
    for (id,r) in &plan.rows {
        if !pages.contains(&(r.p as usize)) || only.is_some_and(|ids|!ids.contains(id)){continue}
        let mut push=|code:&str,message:&str|{
            notes.push(json!({"p":r.p,"entry":id,"code":code,"message":message}));
        };
        match state(r){
            "skip" if header_hint(r)==Some("unit_header")=>push("check_keep","带单位表头仍为原文，请核对标签并保留单位"),
            "skip" if likely_prose(r)=>push("check_keep","疑似保留了正文或普通表头，确认是否应译"),
            "filled"=>{
                if likely_prose(r) && flat(&r.src)==flat(&r.dst){
                    push("unchanged","译文和原文相同，请核对");
                }
                if let Some(range)=r.glyphs && r.src.starts_with(|c:char|c.is_ascii_digit() || matches!(c,'*'|'†'|'‡')) {
                    let tr=match traces.entry(r.p){
                        std::collections::btree_map::Entry::Occupied(e)=>e.into_mut(),
                        std::collections::btree_map::Entry::Vacant(e)=>e.insert(trace::page(doc,r.p)?),
                    };
                    if let Some(mark)=locate::source_marker(tr,range) && !r.dst.trim_start().starts_with(&mark){
                        push("leading_marker",&format!("原文行首有上标 {mark}，请核对并在译文开头保留原编号"));
                    }
                }
                let missing=omitted(r);
                if !missing.is_empty(){
                    push("source_tokens",&format!("核对型号、数值或百分比，译文未找到 {}",missing.into_iter().take(6).collect::<Vec<_>>().join("、")));
                }
            }
            _=>{}
        }
    }
    Ok(notes)
}

pub(super) fn print(notes:&[Value]){
    if notes.is_empty(){return}
    let ids:BTreeSet<_>=notes.iter().filter_map(|n|n["entry"].as_u64()).collect();
    let spec=ids.iter().take(10).map(u64::to_string).collect::<Vec<_>>().join(",");
    println!("有 {} 项需核对，可用 --batch --entries {spec}",ids.len());
    for n in notes.iter().take(10){
        println!("#{} {}",n["entry"],n["message"].as_str().unwrap_or_default());
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn measurement_signs_and_ranges(){
        let missing=|src:&str,dst:&str|omitted(&PlanRow{src:src.into(),dst:dst.into(),..Default::default()});
        assert_eq!(missing("loss -2.5%","下降 +2.5%"),["-2.5%"]);
        assert!(missing("−2.5%","-2.5％").is_empty());
        assert_eq!(missing("value − 2.5%","值 +2.5%"),["-2.5%"]);
        assert!(missing("1.2 - 2.5%","1.2 至 2.5%").is_empty());
        assert!(missing("1.2e-5","1.2E-5").is_empty());
        assert!(!missing("1e-5","1e+5").is_empty());
    }

    #[test]
    fn spelled_magnitudes_require_equivalent_values(){
        let mut r=PlanRow { src:"1.28 million to 12.8 billion".into(), dst:"128 万至 128 亿".into(),..Default::default() };
        assert!(omitted(&r).is_empty());
        r.dst="12.8 万至 12.8 亿".into();
        assert_eq!(omitted(&r).len(),2);
    }
    #[test]
    fn identifier_and_decimal_are_independent(){
        let mut r=PlanRow{src:"We use Demo-\nNetv4. Gain: 1.2% over 0.34.".into(),
            dst:"使用 Demo-Netv4，相比 0.34 提高 1.2 ％。".into(),..Default::default()};
        assert!(omitted(&r).is_empty());
        r.dst="使用该模型，相比 0.34 提高 11.2%。".into();
        assert_eq!(omitted(&r),["Demo-Netv4","1.2%"]);
    }
    #[test]
    fn keep_hints_exclude_references_and_acronyms(){
        let mut r=PlanRow{src:"Method".into(),role:Some("cell".into()),..Default::default()};
        assert!(likely_prose(&r));
        r.src="GFLOPs".into();
        assert!(!likely_prose(&r));
        // ESRVS 真实跨文档反例：模型专名与驼峰/含数字评价指标不应被误判为普通表头
        for proper in ["Mask2Former", "clDice HD95", "KnowSAM", "SegFormer", "nnUNet"] {
            r.src = proper.into();
            assert!(!likely_prose(&r), "unexpected keep hint for {proper}");
        }
        // 普通英文表头与带括号单位表头应继续保留检出
        for header in ["Dataset", "Components", "Fully-supervised", "Pars (M)", "Mem(MB)", "Time(s)"] {
            r.src = header.into();
            assert!(likely_prose(&r), "missed keep hint for {header}");
        }
        r.role=Some("reference".into());
        r.src="the role of a test of a long piece of text in a paper".into();
        assert!(likely_prose(&r));
        r.src="[4] F. Doe, The role of a test of a long piece of text in a paper, 2022.".into();
        assert!(!likely_prose(&r));
    }

    #[test]
    fn cross_doc_modifier_suffixes_scale_conversions_and_section_numbers() {
        // 1. 英文修饰后缀剥离：DINOv3-based / GPT4-generated 意译不误报，真漏型号仍检出
        let ok_mod = PlanRow {
            src: "We build DINOv3-based features and GPT4-generated captions in section 2.2.1.".into(),
            dst: "我们在第 2.2.1 节构建基于 DINOv3 的特征与由 GPT4 生成的图注。".into(),
            ..Default::default()
        };
        assert!(omitted(&ok_mod).is_empty(), "unexpected: {:?}", omitted(&ok_mod));

        let miss_mod = PlanRow {
            src: "We build DINOv3-based features.".into(),
            dst: "我们构建基于基础模型的特征。".into(),
            ..Default::default()
        };
        assert_eq!(omitted(&miss_mod), vec!["DINOv3"]);

        // 2. 英文 K/M/B 与中文 万/百万/亿 等价量级换算不误报，量级错译（差 10 倍）仍检出
        let ok_scale = PlanRow {
            src: "ALIGN contains ∼1.8B images and JFT-3B has >29.5k classes, with 0.26M params.".into(),
            dst: "ALIGN 含约 18 亿张图像，JFT-3B 含超过 2.95 万个类别，参数仅 26 万。".into(),
            ..Default::default()
        };
        assert!(omitted(&ok_scale).is_empty(), "unexpected: {:?}", omitted(&ok_scale));

        let wrong_scale = PlanRow {
            src: "ALIGN contains ∼1.8B images and >29.5k classes.".into(),
            dst: "ALIGN 含约 1.8 亿张图像和超过 29.5 万个类别。".into(),
            ..Default::default()
        };
        assert_eq!(omitted(&wrong_scale), vec!["1.8B", "29.5k"]);

        // 3. 多级章节号 2.2.1 不再被截断成十进制小数 2.2
        let (_, items, _) = scan_measurements("2.2.1 CLIP and 4.2.4 Evaluation with 0.95 score");
        let lits: Vec<_> = items.into_iter().map(|m| m.literal).collect();
        assert_eq!(lits, vec!["0.95"]);
    }
}
