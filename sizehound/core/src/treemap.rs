//! Laying out sizes as nested rectangles.

/// An axis-aligned rectangle.
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(missing_docs)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    fn area(&self) -> f64 {
        self.w * self.h
    }
}

/// Divides `area` into one rectangle per weight, with areas in proportion.
///
/// This is the "squarified" algorithm of Bruls, Huizing and van Wijk. Slicing
/// an area naively gives slivers whose sizes are impossible to compare by eye.
/// Here, items are added to a row along the shorter side for as long as that
/// makes the row's worst aspect ratio better; then the row is fixed and the
/// process repeats in the space that is left.
///
/// Weights should be sorted largest first for good proportions. Those that are
/// zero, negative or not finite get an empty rectangle.
pub fn squarify(weights: &[f64], area: Rect) -> Vec<Rect> {
    let weight = |w: &f64| if w.is_finite() { w.max(0.0) } else { 0.0 };
    let total: f64 = weights.iter().map(weight).sum();
    let scale = if total > 0.0 { area.area() / total } else { 0.0 };
    let sizes: Vec<f64> = weights.iter().map(|w| weight(w) * scale).collect();

    let mut out = Vec::with_capacity(sizes.len());
    let mut free = area;
    let mut start = 0;
    while start < sizes.len() {
        let side = free.w.min(free.h);
        let mut end = start + 1;
        let mut sum = sizes[start];
        let mut worst = worst_ratio(&sizes[start..end], sum, side);
        while end < sizes.len() {
            let with_next = sum + sizes[end];
            let ratio = worst_ratio(&sizes[start..=end], with_next, side);
            if ratio > worst {
                break;
            }
            (sum, worst) = (with_next, ratio);
            end += 1;
        }
        place_row(&sizes[start..end], sum, &mut free, &mut out);
        start = end;
    }
    out
}

/// Aspect ratio of the least square item if this row were placed along `side`.
fn worst_ratio(row: &[f64], sum: f64, side: f64) -> f64 {
    let (mut min, mut max) = (f64::INFINITY, 0.0f64);
    for &s in row {
        min = min.min(s);
        max = max.max(s);
    }
    if min <= 0.0 || sum <= 0.0 || side <= 0.0 {
        return f64::INFINITY;
    }
    let (side2, sum2) = (side * side, sum * sum);
    (side2 * max / sum2).max(sum2 / (side2 * min))
}

fn place_row(row: &[f64], sum: f64, free: &mut Rect, out: &mut Vec<Rect>) {
    let vertical = free.w >= free.h;
    let side = if vertical { free.h } else { free.w };
    let thickness = if side > 0.0 { sum / side } else { 0.0 };
    let mut along = 0.0;
    for &size in row {
        let length = if thickness > 0.0 { size / thickness } else { 0.0 };
        out.push(if vertical {
            Rect { x: free.x, y: free.y + along, w: thickness, h: length }
        } else {
            Rect { x: free.x + along, y: free.y, w: length, h: thickness }
        });
        along += length;
    }
    if vertical {
        free.x += thickness;
        free.w = (free.w - thickness).max(0.0);
    } else {
        free.y += thickness;
        free.h = (free.h - thickness).max(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect { x: 10.0, y: 20.0, w: 600.0, h: 400.0 };

    fn overlap(a: &Rect, b: &Rect) -> f64 {
        let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
        let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
        w.max(0.0) * h.max(0.0)
    }

    #[test]
    fn areas_are_proportional_and_do_not_overlap() {
        // The example from the paper.
        let weights = [6.0, 6.0, 4.0, 3.0, 2.0, 2.0, 1.0];
        let rects = squarify(&weights, AREA);
        for (r, w) in rects.iter().zip(weights) {
            assert!((r.area() - w / 24.0 * AREA.area()).abs() < 1e-6);
            assert!(r.x >= AREA.x - 1e-9 && r.x + r.w <= AREA.x + AREA.w + 1e-9);
            assert!(r.y >= AREA.y - 1e-9 && r.y + r.h <= AREA.y + AREA.h + 1e-9);
            let ratio = (r.w / r.h).max(r.h / r.w);
            assert!(ratio < 3.0, "sliver: {r:?}");
        }
        for (i, a) in rects.iter().enumerate() {
            assert!(rects[i + 1..].iter().all(|b| overlap(a, b) < 1e-6));
        }
    }

    #[test]
    fn degenerate_input() {
        assert!(squarify(&[], AREA).is_empty());
        let empty = Rect { w: 0.0, ..AREA };
        for (weights, area) in [
            (vec![0.0, 0.0], AREA),
            (vec![5.0, 0.0, 0.0], AREA),
            (vec![f64::NAN, f64::INFINITY, -1.0, 2.0], AREA),
            (vec![3.0, 2.0], empty),
        ] {
            let rects = squarify(&weights, area);
            assert_eq!(rects.len(), weights.len());
            assert!(rects.iter().all(|r| [r.x, r.y, r.w, r.h].iter().all(|v| v.is_finite())));
        }
    }
}
