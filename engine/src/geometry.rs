use anyhow::{Result, ensure};
use lopdf::Object;
use serde::{Deserialize, Serialize};

pub type Point = [f64; 2];
pub type Rect = [f64; 4];

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Matrix(pub [f64; 6]);

impl Default for Matrix {
    fn default() -> Self {
        Self([1., 0., 0., 1., 0., 0.])
    }
}

impl Matrix {
    pub fn read(args: &[Object]) -> Result<Self> {
        ensure!(args.len() == 6, "expected six matrix coefficients");
        let mut m = [0.; 6];
        for (n, v) in m.iter_mut().zip(args) {
            *n = v.as_float_f64()?;
        }
        Ok(Self(m))
    }

    pub fn point(self, x: f64, y: f64) -> Point {
        let [a, b, c, d, e, f] = self.0;
        [a * x + c * y + e, b * x + d * y + f]
    }

    pub fn shift(self, x: f64, y: f64) -> Self {
        let [a, b, c, d, _, _] = self.0;
        let [e, f] = self.point(x, y);
        Self([a, b, c, d, e, f])
    }

    /// local acts first, then self. PDF uses row-vector notation for this operation.
    pub fn concat(self, local: Self) -> Self {
        let [a, b, c, d, _, _] = self.0;
        let [p, q, r, s, t, u] = local.0;
        let [x, y] = self.point(t, u);
        Self([
            a * p + c * q,
            b * p + d * q,
            a * r + c * s,
            b * r + d * s,
            x,
            y,
        ])
    }

    /// 2D 仿射矩阵求逆；若行列式接近 0 则返回 None。
    pub fn invert(self) -> Option<Self> {
        let [a, b, c, d, e, f] = self.0;
        let det = a * d - b * c;
        if !det.is_finite() || det.abs() < 1e-12 {
            return None;
        }
        let inv = 1.0 / det;
        let na = d * inv;
        let nb = -b * inv;
        let nc = -c * inv;
        let nd = a * inv;
        let ne = -(na * e + nc * f);
        let nf = -(nb * e + nd * f);
        let out = Self([na, nb, nc, nd, ne, nf]);
        if out.0.iter().all(|v| v.is_finite()) {
            Some(out)
        } else {
            None
        }
    }
}

/// 规范化 PDF 页面 `/Rotate` 值：仅接受 90° 的整数倍并归一化至 `{0, 90, 180, 270}`。
pub fn normalize_rotation(raw: i64) -> Result<i32> {
    ensure!(
        raw % 90 == 0,
        "unsupported page rotation {raw} (must be a multiple of 90)"
    );
    Ok(raw.rem_euclid(360) as i32)
}

/// PDF 用户空间（左下原点、Y 向上）到视觉视口空间（左上原点、Y 向下）的仿射变换矩阵，
/// 按 PDF 1.7 §7.7.3.3 支持顺时针旋转 `rotation ∈ {0, 90, 180, 270}`。
pub fn pdf_to_view_matrix(crop: Rect, rotation: i32) -> Matrix {
    let [x0, y0, x1, y1] = crop;
    match rotation.rem_euclid(360) {
        90 => Matrix([0., 1., 1., 0., -y0, -x0]),
        180 => Matrix([-1., 0., 0., 1., x1, -y0]),
        270 => Matrix([0., -1., -1., 0., y1, x1]),
        _ => Matrix([1., 0., 0., -1., -x0, y1]),
    }
}

/// 返回页面在当前旋转角度下的视觉宽高 `[view_w, view_h]`。
pub fn view_size(crop: Rect, rotation: i32) -> [f64; 2] {
    let w = (crop[2] - crop[0]).abs();
    let h = (crop[3] - crop[1]).abs();
    match rotation.rem_euclid(360) {
        90 | 270 => [h, w],
        _ => [w, h],
    }
}

/// 将 PDF 文本空间方向矩阵旋转到视觉正向（用于判定在当前 `/Rotate` 下文字是否视觉正立水平）。
pub fn upright_orientation(rotation: i32) -> Matrix {
    match rotation.rem_euclid(360) {
        90 => Matrix([0., -1., 1., 0., 0., 0.]),
        180 => Matrix([-1., 0., 0., -1., 0., 0.]),
        270 => Matrix([0., 1., -1., 0., 0., 0.]),
        _ => Matrix([1., 0., 0., 1., 0., 0.]),
    }
}

fn map_rect(m: Matrix, r: Rect) -> Rect {
    let p0 = m.point(r[0], r[1]);
    let p1 = m.point(r[2], r[3]);
    [
        p0[0].min(p1[0]),
        p0[1].min(p1[1]),
        p0[0].max(p1[0]),
        p0[1].max(p1[1]),
    ]
}

/// 将页面视口坐标（自顶向下，考虑 `/Rotate`）转换为 PDF 用户空间坐标（自底向上）。
pub fn view_rect_to_pdf_rot(crop: Rect, rotation: i32, r: Rect) -> Rect {
    let inv = pdf_to_view_matrix(crop, rotation)
        .invert()
        .expect("page view matrix is always orthogonal and invertible");
    map_rect(inv, r)
}

/// 将 PDF 用户空间矩形转换为页面视口坐标（自顶向下，考虑 `/Rotate`）。
pub fn pdf_rect_to_view_rot(crop: Rect, rotation: i32, r: Rect) -> Rect {
    map_rect(pdf_to_view_matrix(crop, rotation), r)
}

/// 将页面视口坐标（0° 页面，自顶向下）转换为 PDF 用户空间坐标（自底向上）。
#[allow(dead_code)]
pub fn view_rect_to_pdf(crop: Rect, r: Rect) -> Rect {
    view_rect_to_pdf_rot(crop, 0, r)
}

/// 将 PDF 用户空间矩形（0° 页面）转换为页面视口坐标（自顶向下）。
#[allow(dead_code)]
pub fn pdf_rect_to_view(crop: Rect, r: Rect) -> Rect {
    pdf_rect_to_view_rot(crop, 0, r)
}

pub fn rect_union(a: Rect, b: Rect) -> Rect {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

#[allow(dead_code)]
pub fn rect_intersects(a: Rect, b: Rect) -> bool {
    a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1]
}

pub fn rect_contains_point(r: Rect, p: Point) -> bool {
    p[0] >= r[0] && p[0] <= r[2] && p[1] >= r[1] && p[1] <= r[3]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_then_outer() {
        let outer = Matrix([0., 2., -3., 0., 11., 7.]);
        let m = Matrix::default().shift(7., 13.);
        assert_eq!(outer.concat(m).point(1., 2.), [-34., 23.]);
        assert_eq!(outer.shift(7., 13.), outer.concat(m));
    }

    #[test]
    fn invert_roundtrip() {
        let m = Matrix([1.25, 0.0, 0.0, -0.8, 36.0, 470.0]);
        let inv = m.invert().expect("invertible");
        let id = m.concat(inv);
        for (a, b) in id.0.iter().zip(Matrix::default().0.iter()) {
            assert!((a - b).abs() < 1e-9, "{a} != {b}");
        }
        let p = [123.4, 56.7];
        let q = inv.point(m.point(p[0], p[1])[0], m.point(p[0], p[1])[1]);
        assert!((q[0] - p[0]).abs() < 1e-9 && (q[1] - p[1]).abs() < 1e-9);
    }

    #[test]
    fn view_pdf_rect_roundtrip() {
        let crop = [0.0, 0.0, 540.0, 470.0];
        let view = [90.0, 150.0, 152.1, 168.0];
        let pdf = view_rect_to_pdf(crop, view);
        let back = pdf_rect_to_view(crop, pdf);
        for i in 0..4 {
            assert!((view[i] - back[i]).abs() < 1e-9);
        }
        // 验证 0/90/180/270 四个旋转角的矩形往返与正向矩阵一致性
        for rot in [0, 90, 180, 270] {
            let pdf_r = view_rect_to_pdf_rot(crop, rot, view);
            let back_r = pdf_rect_to_view_rot(crop, rot, pdf_r);
            for i in 0..4 {
                assert!((view[i] - back_r[i]).abs() < 1e-9, "rot={rot} idx={i}");
            }
            let vm = pdf_to_view_matrix(crop, rot);
            let inv = vm.invert().unwrap();
            let tm = inv.concat(Matrix([1., 0., 0., -1., 100., 80.]));
            let up = upright_orientation(rot).concat(tm);
            assert!((up.0[0] - 1.0).abs() < 1e-9 && (up.0[3] - 1.0).abs() < 1e-9, "rot={rot} up={up:?}");
            assert!(up.0[1].abs() < 1e-9 && up.0[2].abs() < 1e-9);
        }
        assert!(normalize_rotation(45).is_err());
        assert_eq!(normalize_rotation(-90).unwrap(), 270);
    }
}
