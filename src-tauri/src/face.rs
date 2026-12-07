//! Rasterize the shared eye mark at the tray's display scale.

use resvg::{tiny_skia, usvg};

const SMALL_MARK: &str = include_str!("../../web/public/brand/seeagents-mark-small.svg");
const LARGE_MARK: &str = include_str!("../../web/public/brand/seeagents-mark.svg");

/// Rasterize a square SVG to `px`×`px` straight-alpha RGBA.
pub fn rasterize(svg: &str, px: u32) -> Option<Vec<u8>> {
    let px = px.clamp(8, 512);
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(px, px)?;
    let scale = px as f32 / tree.size().width();
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let mut rgba = Vec::with_capacity((px * px * 4) as usize);
    for pixel in pixmap.pixels() {
        let c = pixel.demultiply();
        rgba.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    Some(rgba)
}

/// Pixel size of a tray icon that is `logical_px` wide at `scale_factor`.
pub fn pixel_size(logical_px: f64, scale_factor: f64) -> u32 {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    ((logical_px * scale).round() as u32).clamp(16, 256)
}

/// The face for the tray at `logical_px` and `scale_factor`: `(rgba, side in px)`.
pub fn render(logical_px: f64, scale_factor: f64) -> Option<(Vec<u8>, u32)> {
    let px = pixel_size(logical_px, scale_factor);
    let mark = if logical_px <= 24.0 {
        SMALL_MARK
    } else {
        LARGE_MARK
    };
    rasterize(mark, px).map(|rgba| (rgba, px))
}

/// Draw a percentage as geometry (no system font required). On Windows the
/// native title is unsupported, so the icon itself must carry the number.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn render_percent(
    with_face: bool,
    percent: Option<u8>,
    logical: f64,
    scale: f64,
) -> Option<(Vec<u8>, u32)> {
    let digits = percent
        .map(|p| p.min(100).to_string())
        .unwrap_or_else(|| "-".into());
    let mut shapes = String::new();
    if with_face {
        let root = SMALL_MARK.split_once("<svg")?.1;
        let body = root.split_once('>')?.1.trim_end().strip_suffix("</svg>")?;
        shapes.push_str(&format!(
            r#"<g transform="translate(16,0) scale(.5)">{body}</g>"#
        ));
    }
    // Seven segment numerals, with a high contrast solid background.
    let y = if with_face { 35 } else { 15 };
    let width = 14;
    let start = (64 - (digits.len() as i32 * (width + 3) - 3)) / 2;
    let segments = [
        (3, 0, 8, 3),
        (11, 3, 3, 8),
        (11, 14, 3, 8),
        (3, 22, 8, 3),
        (0, 14, 3, 8),
        (0, 3, 3, 8),
        (3, 11, 8, 3),
    ];
    let masks = [0x3f, 0x06, 0x5b, 0x4f, 0x66, 0x6d, 0x7d, 0x07, 0x7f, 0x6f];
    for (i, c) in digits.chars().enumerate() {
        let mask = c.to_digit(10).map(|n| masks[n as usize]).unwrap_or(0x40);
        for (j, (x, dy, w, h)) in segments.iter().enumerate() {
            if mask & (1 << j) != 0 {
                let x = start + i as i32 * (width + 3) + x;
                let yy = y + dy;
                shapes.push_str(&format!(
                    r#"<rect x="{x}" y="{yy}" width="{w}" height="{h}" fill="white"/>"#
                ));
            }
        }
    }
    let source = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64"><rect width="64" height="64" rx="12" fill="#252525"/>{shapes}</svg>"##
    );
    let px = pixel_size(logical, scale);
    rasterize(&source, px).map(|rgba| (rgba, px))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(rgba: &[u8], side: u32, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * side + x) * 4) as usize;
        [rgba[at], rgba[at + 1], rgba[at + 2], rgba[at + 3]]
    }

    #[test]
    fn percent_icons_render() {
        for mode in [false, true] {
            for p in [None, Some(0), Some(49), Some(100)] {
                let (rgba, px) = render_percent(mode, p, 16.0, 2.0).unwrap();
                assert_eq!(rgba.len(), (px * px * 4) as usize);
                assert!(
                    rgba.as_chunks::<4>()
                        .0
                        .iter()
                        .any(|p| p[0] > 200 && p[3] > 0)
                );
            }
        }
    }

    #[test]
    fn eyes_render_at_common_tray_sizes() {
        for (logical, scale) in [
            (16.0, 1.0),
            (16.0, 1.25),
            (16.0, 1.5),
            (16.0, 2.0),
            (22.0, 2.0),
        ] {
            let (rgba, side) = render(logical, scale).expect("renders");
            assert_eq!(rgba.len() as u32, side * side * 4);
            assert_eq!(side, (logical * scale).round() as u32);
            for y in [1, side - 2] {
                assert!(
                    (0..side).all(|x| pixel(&rgba, side, x, y)[3] == 0),
                    "transparent padding"
                );
            }
            assert!(
                rgba.as_chunks::<4>()
                    .0
                    .iter()
                    .any(|p| p[0] > 120 && p[1] > 160 && p[2] < 80 && p[3] > 100),
                "neon at {side}px"
            );
        }
    }

    #[test]
    fn pixel_size_survives_odd_scale_factors() {
        assert_eq!(pixel_size(16.0, 1.0), 16);
        assert_eq!(pixel_size(16.0, 1.75), 28);
        assert_eq!(pixel_size(16.0, 0.0), 16);
        assert_eq!(pixel_size(16.0, f64::NAN), 16);
        assert_eq!(pixel_size(16.0, 100.0), 256);
    }

    /// Visual check, not run by default: writes a contact sheet of the eyes at the tray
    /// sizes Windows uses (16 px at 100/125/150/200 % scale), magnified with nearest-neighbour
    /// so single pixels stay visible. `SEEAGENTS_FACE_SHEET=<file.png> cargo test -- --ignored face_sheet`
    #[test]
    #[ignore]
    fn face_sheet() {
        let Some(out) = std::env::var_os("SEEAGENTS_FACE_SHEET") else {
            return;
        };
        const ZOOM: u32 = 6;
        const CELL: u32 = 32 * ZOOM + 16;
        let scales = [1.0, 1.25, 1.5, 2.0];
        let mut sheet = tiny_skia::Pixmap::new(CELL * scales.len() as u32, CELL).unwrap();
        sheet.fill(tiny_skia::Color::from_rgba8(243, 244, 241, 255));
        for (col, scale) in scales.iter().enumerate() {
            let (rgba, px) = render(16.0, *scale).unwrap();
            for y in 0..px {
                for x in 0..px {
                    let p = pixel(&rgba, px, x, y);
                    if p[3] == 0 {
                        continue;
                    }
                    let paint = {
                        let mut paint = tiny_skia::Paint::default();
                        paint.set_color_rgba8(p[0], p[1], p[2], p[3]);
                        paint
                    };
                    let rect = tiny_skia::Rect::from_xywh(
                        (col as u32 * CELL + 8 + x * ZOOM) as f32,
                        (8 + y * ZOOM) as f32,
                        ZOOM as f32,
                        ZOOM as f32,
                    )
                    .unwrap();
                    sheet.fill_rect(rect, &paint, tiny_skia::Transform::identity(), None);
                }
            }
        }
        sheet.save_png(out).unwrap();
    }
}
