/// Find the adjacent absolute reading stop: the original page top, a full screen
/// within a tall image, or the viewport exactly touching its bottom. Renderer tile
/// boundaries are not page boundaries. Memory is constant even for tall scans.
pub(crate) fn adjacent_strip_stop(
    ratios: &[f32],
    pages: &[i32],
    width: f32,
    visible: f32,
    bottom: f32,
    offset: f32,
    forward: bool,
) -> Option<f32> {
    if ratios.is_empty()
        || ratios.len() != pages.len()
        || ![width, visible, bottom, offset]
            .iter()
            .all(|n| n.is_finite())
        || width <= 0.
        || visible <= 0.
        || bottom < 0.
    {
        return None;
    }
    let limit = f64::from(bottom);
    let at = f64::from(offset).clamp(0., limit);
    // Compare at layout precision; each returned coordinate is derived from the origin.
    let epsilon = 0.25f64;
    let mut result = None::<f64>;
    let mut offer = |v: f64| {
        let v = v.clamp(0., limit);
        if (forward && v > at + epsilon) || (!forward && v < at - epsilon) {
            result = Some(result.map_or(v, |old| if forward { old.min(v) } else { old.max(v) }));
        }
    };
    let mut i = 0;
    let mut start = 0.;
    let view = f64::from(visible);
    while i < ratios.len() {
        let id = pages[i];
        let mut end = start;
        while i < ratios.len() && pages[i] == id {
            let ratio = ratios[i];
            if !ratio.is_finite() || ratio <= 0. {
                return None;
            }
            end += f64::from(ratio) * f64::from(width);
            i += 1;
        }
        offer(start);
        // A tall image ends at its own exact bottom edge before the next image
        // is entered; the last short remainder therefore never hides its tail.
        let last = (end - view).max(start);
        // A rounded viewport may sit just below an integral step in f64.
        // Derive the *strict* neighbor from the same tolerance as the selector.
        let max_n = ((last - start + epsilon) / view).floor().max(0.);
        let n = if forward {
            ((at + epsilon - start) / view).floor() + 1.
        } else {
            ((at - epsilon - start) / view).ceil() - 1.
        };
        offer((start + n.clamp(0., max_n) * view).min(last));
        offer(last);
        start = end;
    }
    offer(limit);
    result.map(|v| v as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decimal_ratios_do_not_skip_grid_or_page_tail() {
        let ratios = [1.5, 0.5, 3.5, 0.8, 2., 1.3];
        let pages = [0, 1, 2, 3, 4, 5];
        let step = |at, forwards| {
            adjacent_strip_stop(&ratios, &pages, 700., 400., 6400., at, forwards).unwrap()
        };
        for (start, end) in [
            (4410., 4810.),
            (4810., 5210.),
            (5210., 5410.),
            (5410., 5810.),
        ] {
            assert!((step(start, true) - end).abs() < 0.01);
            assert!((step(end, false) - start).abs() < 0.01);
        }
        let split = [0.6, 0.6, 1.8, 0.2];
        let stops = |at| adjacent_strip_stop(&split, &[0, 0, 0, 1], 100., 90., 260., at, true);
        assert_eq!(stops(0.), Some(90.));
        assert_eq!(stops(90.), Some(180.));
        assert_eq!(stops(180.), Some(210.));
        assert_eq!(stops(210.), Some(260.));
    }
}
