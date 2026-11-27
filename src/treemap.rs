//! Squarified treemap layout (Bruls, Huizing, van Wijk, 2000).
//!
//! Pure geometry, independent of the terminal: given item sizes and a
//! rectangle, returns one sub-rectangle per item with area proportional to
//! its size and aspect ratios kept as close to 1 as the algorithm manages.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Rect { x, y, w, h }
    }

    pub fn area(&self) -> f64 {
        self.w * self.h
    }

    fn empty_at(x: f64, y: f64) -> Self {
        Rect::new(x, y, 0.0, 0.0)
    }
}

/// Lays out `sizes` inside `bounds`.
///
/// `sizes` must be sorted in descending order (the tree keeps children that
/// way). The result has the same length and order as `sizes`; zero-sized
/// items get an empty rectangle.
pub fn squarify(sizes: &[u64], bounds: Rect) -> Vec<Rect> {
    debug_assert!(
        sizes.windows(2).all(|w| w[0] >= w[1]),
        "sizes must be sorted descending"
    );

    let mut out = vec![Rect::empty_at(bounds.x, bounds.y); sizes.len()];
    let total: f64 = sizes.iter().map(|&s| s as f64).sum();
    if total <= 0.0 || bounds.w <= 0.0 || bounds.h <= 0.0 {
        return out;
    }

    let scale = bounds.area() / total;
    let areas: Vec<f64> = sizes.iter().map(|&s| s as f64 * scale).collect();
    let mut free = bounds;
    let mut start = 0;

    while start < areas.len() && areas[start] > 0.0 {
        // Grow the current row while that does not make its worst aspect ratio worse.
        let side = free.w.min(free.h);
        let (mut end, mut sum) = (start + 1, areas[start]);
        let (max, mut min) = (areas[start], areas[start]);
        let mut worst = worst_ratio(sum, max, min, side);
        while end < areas.len() && areas[end] > 0.0 {
            let candidate_min = min.min(areas[end]);
            let candidate = worst_ratio(sum + areas[end], max, candidate_min, side);
            if candidate > worst {
                break;
            }
            sum += areas[end];
            min = candidate_min;
            worst = candidate;
            end += 1;
        }

        free = layout_row(&areas[start..end], sum, free, &mut out[start..end]);
        start = end;
    }
    out
}

/// Worst aspect ratio of a row with total area `sum`, largest item `max` and
/// smallest item `min`, laid along a side of length `side`.
fn worst_ratio(sum: f64, max: f64, min: f64, side: f64) -> f64 {
    let (sum2, side2) = (sum * sum, side * side);
    f64::max(side2 * max / sum2, sum2 / (side2 * min))
}

/// Places one row along the shorter side of `free` and returns what is left.
fn layout_row(areas: &[f64], sum: f64, free: Rect, out: &mut [Rect]) -> Rect {
    if free.w >= free.h {
        // Wide space: the row is a column on the left.
        let thickness = sum / free.h;
        let mut y = free.y;
        for (area, rect) in areas.iter().zip(out.iter_mut()) {
            let h = area / thickness;
            *rect = Rect::new(free.x, y, thickness, h);
            y += h;
        }
        Rect::new(
            free.x + thickness,
            free.y,
            (free.w - thickness).max(0.0),
            free.h,
        )
    } else {
        // Tall space: the row is a strip at the top.
        let thickness = sum / free.w;
        let mut x = free.x;
        for (area, rect) in areas.iter().zip(out.iter_mut()) {
            let w = area / thickness;
            *rect = Rect::new(x, free.y, w, thickness);
            x += w;
        }
        Rect::new(
            free.x,
            free.y + thickness,
            free.w,
            (free.h - thickness).max(0.0),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f64 = 1e-6;

    fn inside(r: &Rect, b: &Rect) -> bool {
        r.x >= b.x - EPS
            && r.y >= b.y - EPS
            && r.x + r.w <= b.x + b.w + EPS
            && r.y + r.h <= b.y + b.h + EPS
    }

    fn overlap(a: &Rect, b: &Rect) -> f64 {
        let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
        let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
        if w > 0.0 && h > 0.0 { w * h } else { 0.0 }
    }

    #[test]
    fn areas_are_proportional_and_fill_bounds() {
        let sizes = [600, 600, 400, 400, 300, 200, 100];
        let bounds = Rect::new(2.0, 3.0, 60.0, 40.0);
        let rects = squarify(&sizes, bounds);
        let total: u64 = sizes.iter().sum();

        let mut covered = 0.0;
        for (size, rect) in sizes.iter().zip(&rects) {
            let expected = bounds.area() * *size as f64 / total as f64;
            assert!(
                (rect.area() - expected).abs() < 1e-6,
                "{rect:?} vs {expected}"
            );
            assert!(inside(rect, &bounds), "{rect:?} outside {bounds:?}");
            covered += rect.area();
        }
        assert!((covered - bounds.area()).abs() < 1e-6);
    }

    #[test]
    fn rectangles_do_not_overlap() {
        let sizes = [50, 40, 30, 20, 10, 10, 5, 3, 1];
        let rects = squarify(&sizes, Rect::new(0.0, 0.0, 100.0, 30.0));
        for i in 0..rects.len() {
            for j in i + 1..rects.len() {
                assert!(overlap(&rects[i], &rects[j]) < EPS, "{i} overlaps {j}");
            }
        }
    }

    #[test]
    fn equal_items_in_a_square_are_roughly_square() {
        let rects = squarify(&[1, 1, 1, 1], Rect::new(0.0, 0.0, 10.0, 10.0));
        for rect in rects {
            assert!(
                (rect.w - 5.0).abs() < EPS && (rect.h - 5.0).abs() < EPS,
                "{rect:?}"
            );
        }
    }

    #[test]
    fn zero_sizes_and_empty_bounds() {
        let rects = squarify(&[10, 0, 0], Rect::new(0.0, 0.0, 4.0, 4.0));
        assert_eq!(rects[0].area(), 16.0);
        assert_eq!(rects[1].area(), 0.0);
        assert_eq!(rects[2].area(), 0.0);

        assert!(squarify(&[], Rect::new(0.0, 0.0, 4.0, 4.0)).is_empty());
        assert!(
            squarify(&[0, 0], Rect::new(0.0, 0.0, 4.0, 4.0))
                .iter()
                .all(|r| r.area() == 0.0)
        );
        assert!(
            squarify(&[5], Rect::new(0.0, 0.0, 0.0, 4.0))
                .iter()
                .all(|r| r.area() == 0.0)
        );
    }
}
