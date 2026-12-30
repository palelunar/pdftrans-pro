//! 基于纯 Rust `hayro` 的 PDF 渲染、局部裁剪渲染、PNG 导出与逐像素差异比对。
use crate::geometry::Rect;
use anyhow::{Context, Result, ensure};
use hayro::{
    PixmapSettings, RenderCache, RenderSettings,
    hayro_interpret::{InterpreterSettings, util::TransformExt},
    hayro_syntax::Pdf,
    kurbo::Affine,
    vello_cpu::{
        Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit, color::palette::css::WHITE,
    },
};
use serde::Serialize;
use std::{path::Path, sync::Arc};

#[derive(Debug, Clone)]
pub struct RenderedImage {
    pub width: u32,
    pub height: u32,
    /// RGBA8（不透明白底，premultiplied 与 straight 相同）
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PixelDiff {
    pub dpi: f32,
    pub width: u32,
    pub height: u32,
    pub pixels: usize,
    pub different: usize,
    pub non_white_before: usize,
    pub non_white_after: usize,
}

fn load_hayro_pdf(pdf_bytes: &[u8]) -> Result<Pdf> {
    let shared = Arc::new(pdf_bytes.to_vec());
    Pdf::new(shared).map_err(|e| anyhow::anyhow!("hayro failed to load PDF: {e:?}"))
}

/// 渲染整页为白底 RGBA8 图像。
pub fn render_page(pdf_bytes: &[u8], page_1based: u32, dpi: f32) -> Result<RenderedImage> {
    ensure!(page_1based >= 1 && dpi > 0.0, "invalid page or dpi");
    let pdf = load_hayro_pdf(pdf_bytes)?;
    let page = pdf
        .pages()
        .get((page_1based - 1) as usize)
        .with_context(|| format!("page {page_1based} out of range"))?;
    let scale = dpi / 72.0;
    let cache = RenderCache::new();
    let pixmap = hayro::render(
        page,
        &cache,
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: WHITE,
        },
    );
    Ok(RenderedImage {
        width: pixmap.width() as u32,
        height: pixmap.height() as u32,
        rgba: pixmap.data_as_u8_slice().to_vec(),
    })
}

/// 按视口自顶向下坐标 `rect = [x0, y0, x1, y1]`（单位 pt，原点位于页面 CropBox 左上角）局部渲染。
pub fn render_clip(
    pdf_bytes: &[u8],
    page_1based: u32,
    rect: Rect,
    dpi: f32,
) -> Result<RenderedImage> {
    ensure!(page_1based >= 1 && dpi > 0.0, "invalid page or dpi");
    ensure!(
        rect[2] > rect[0] && rect[3] > rect[1],
        "empty clip rect {rect:?}"
    );
    let pdf = load_hayro_pdf(pdf_bytes)?;
    let page = pdf
        .pages()
        .get((page_1based - 1) as usize)
        .with_context(|| format!("page {page_1based} out of range"))?;

    let scale = dpi as f64 / 72.0;
    let px_x0 = (rect[0] * scale).floor();
    let px_y0 = (rect[1] * scale).floor();
    let px_x1 = (rect[2] * scale).ceil();
    let px_y1 = (rect[3] * scale).ceil();
    let w = (px_x1 - px_x0).max(1.0) as u16;
    let h = (px_y1 - px_y0).max(1.0) as u16;

    let mut ctx = RenderContext::new(w, h);
    let transform = Affine::translate((-px_x0, -px_y0))
        * Affine::scale(scale)
        * page.initial_transform(true).to_kurbo();
    let cache = RenderCache::new();
    hayro::render_into(
        page,
        &cache,
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &mut ctx,
        transform,
    );
    ctx.flush();

    let mut pixmap = Pixmap::new(w, h);
    ctx.render_with(
        &mut pixmap,
        &mut Resources::default(),
        RasterizerSettings {
            target_init: TargetInit::Clear(WHITE),
            ..Default::default()
        },
    );

    Ok(RenderedImage {
        width: w as u32,
        height: h as u32,
        rgba: pixmap.data_as_u8_slice().to_vec(),
    })
}

/// 逐像素比对两张同尺寸 RGBA8 图像，并返回差异统计与可视化高亮图。
pub fn diff_images(
    before: &RenderedImage,
    after: &RenderedImage,
    dpi: f32,
) -> Result<(PixelDiff, RenderedImage)> {
    ensure!(
        before.width == after.width && before.height == after.height,
        "image dimensions differ: {}x{} vs {}x{}",
        before.width,
        before.height,
        after.width,
        after.height
    );
    let pixels = (before.width as usize) * (before.height as usize);
    let mut different = 0usize;
    let mut non_white_before = 0usize;
    let mut non_white_after = 0usize;
    let mut vis = Vec::with_capacity(before.rgba.len());

    for (a, b) in before
        .rgba
        .chunks_exact(4)
        .zip(after.rgba.chunks_exact(4))
    {
        if a[0] < 250 || a[1] < 250 || a[2] < 250 {
            non_white_before += 1;
        }
        if b[0] < 250 || b[1] < 250 || b[2] < 250 {
            non_white_after += 1;
        }
        if a[0] != b[0] || a[1] != b[1] || a[2] != b[2] {
            different += 1;
            vis.extend_from_slice(&[235, 32, 32, 255]);
        } else {
            // 淡化未变像素方便肉眼观察差异位置
            vis.extend_from_slice(&[
                ((a[0] as u16 + 255) / 2) as u8,
                ((a[1] as u16 + 255) / 2) as u8,
                ((a[2] as u16 + 255) / 2) as u8,
                255,
            ]);
        }
    }

    Ok((
        PixelDiff {
            dpi,
            width: before.width,
            height: before.height,
            pixels,
            different,
            non_white_before,
            non_white_after,
        },
        RenderedImage {
            width: before.width,
            height: before.height,
            rgba: vis,
        },
    ))
}

pub fn write_png(path: &Path, img: &RenderedImage) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut bytes=Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, img.width, img.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&img.rgba)?;
    writer.finish()?;
    crate::workflow::atomic(path,&bytes)
}
