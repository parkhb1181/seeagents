//! The tray face: one of five expressions, drawn from the brand geometry
//! (`seeagents-brand/seeagents-tray-states.svg`, and `seeagents-mark-small.svg` for
//! sizes up to 24 px) and rasterized at the tray's pixel size.

// macOS shows the monochrome menu-bar template instead of the coloured faces.
#![cfg_attr(target_os = "macos", allow(dead_code))]

use resvg::{tiny_skia, usvg};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Face {
    Idle,
    Running,
    Needs,
    Done,
    Failed,
}

impl Face {
    #[cfg(test)]
    pub const ALL: [Face; 5] = [
        Face::Idle,
        Face::Running,
        Face::Needs,
        Face::Done,
        Face::Failed,
    ];
}

const INK: &str = "#111111";
const ACCENT: &str = "#B6FF00";

/// Icons drawn at 24 logical px or less use bigger eyes and thicker outlines.
pub fn is_small(logical_px: f64) -> bool {
    logical_px <= 24.0
}

fn eyes(cx1: f64, cx2: f64, cy: f64, r: f64, width: f64) -> String {
    format!(
        r##"<circle cx="{cx1}" cy="{cy}" r="{r}" fill="#FFFFFF" stroke="{INK}" stroke-width="{width}"/><circle cx="{cx2}" cy="{cy}" r="{r}" fill="#FFFFFF" stroke="{INK}" stroke-width="{width}"/>"##
    )
}

/// A 64×64 SVG of the mark with the given expression.
pub fn svg(face: Face, small: bool) -> String {
    let outline = if small { 4.4 } else { 3.4 };
    // Lines that must survive 16 px (one logical pixel is 4 SVG units there).
    let line = if small { 7.0 } else { 4.8 };
    let body = match face {
        // Small: a bold "!" and the eyes moved down 2 units to make room for it.
        Face::Needs if small => format!(
            r##"<rect x="29" y="2.5" width="6" height="11" rx="3" fill="{INK}"/><circle cx="32" cy="18.6" r="3.1" fill="{INK}"/>{}<circle cx="19.5" cy="38" r="3.6" fill="{INK}"/><circle cx="44.5" cy="38" r="3.6" fill="{INK}"/>"##,
            eyes(19.5, 44.5, 38.0, 12.2, outline)
        ),
        Face::Running => format!(
            r##"{}<circle cx="22.5" cy="36" r="4.6" fill="{INK}"/><circle cx="46.5" cy="36" r="4.6" fill="{INK}"/><path d="M9 31A11 11 0 0 1 31 31Z" fill="{INK}"/><path d="M33 31A11 11 0 0 1 55 31Z" fill="{INK}"/>"##,
            eyes(20.0, 44.0, 33.0, 11.0, outline)
        ),
        Face::Needs => format!(
            r##"<rect x="30.7" y="4.5" width="2.6" height="7.5" rx="1.3" fill="{INK}"/><circle cx="32" cy="15.2" r="1.5" fill="{INK}"/>{}<circle cx="19.5" cy="36" r="3.3" fill="{INK}"/><circle cx="44.5" cy="36" r="3.3" fill="{INK}"/>"##,
            eyes(19.5, 44.5, 36.0, 12.2, outline)
        ),
        Face::Done => format!(
            r##"<path d="M10 37C12.8 27 25.2 27 28 37M36 37C38.8 27 51.2 27 54 37" fill="none" stroke="{INK}" stroke-width="{line}" stroke-linecap="round"/>"##
        ),
        Face::Failed => format!(
            r##"<path d="M13 26L26 39M26 26L13 39M38 26L51 39M51 26L38 39" fill="none" stroke="{INK}" stroke-width="{line}" stroke-linecap="round"/>"##
        ),
        Face::Idle if small => format!(
            r##"{}<circle cx="23.5" cy="32" r="6.2" fill="{INK}"/><circle cx="48.5" cy="32" r="6.2" fill="{INK}"/>"##,
            eyes(19.5, 44.5, 32.0, 12.5, 4.6)
        ),
        Face::Idle => format!(
            r##"{}<circle cx="23.6" cy="32" r="5" fill="{INK}"/><circle cx="47.6" cy="32" r="5" fill="{INK}"/><circle cx="25.2" cy="30.3" r="1.5" fill="#FFFFFF"/><circle cx="49.2" cy="30.3" r="1.5" fill="#FFFFFF"/>"##,
            eyes(20.0, 44.0, 33.0, 11.0, 3.4)
        ),
    };
    let rx = if small { 14 } else { 15 };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64"><rect width="64" height="64" rx="{rx}" fill="{ACCENT}"/>{body}</svg>"##
    )
}

/// macOS menu-bar template: black on transparent, the system tints it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const MENUBAR_TEMPLATE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64"><circle cx="19.5" cy="32" r="12" fill="none" stroke="#000000" stroke-width="5"/><circle cx="44.5" cy="32" r="12" fill="none" stroke="#000000" stroke-width="5"/><circle cx="23" cy="32" r="5.6" fill="#000000"/><circle cx="48" cy="32" r="5.6" fill="#000000"/></svg>"##;

/// System-tinted expression; preserve transparent eyes and remove the coloured body.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn template_svg(face: Face) -> String {
    if face == Face::Idle {
        return MENUBAR_TEMPLATE_SVG.to_owned();
    }
    svg(face, true)
        .replace("fill=\"#B6FF00\"", "fill=\"none\"")
        .replace("fill=\"#FFFFFF\"", "fill=\"none\"")
}

/// Rasterize a 64×64 SVG to `px`×`px` straight-alpha RGBA.
pub fn rasterize(svg: &str, px: u32) -> Option<Vec<u8>> {
    let px = px.clamp(8, 512);
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(px, px)?;
    let scale = px as f32 / 64.0;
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
pub fn render(face: Face, logical_px: f64, scale_factor: f64) -> Option<(Vec<u8>, u32)> {
    let px = pixel_size(logical_px, scale_factor);
    rasterize(&svg(face, is_small(logical_px)), px).map(|rgba| (rgba, px))
}

/// Draw a percentage as geometry (no system font required). On Windows the
/// native title is unsupported, so the icon itself must carry the number.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn render_percent(
    face: Face,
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
        let mark = svg(face, true);
        let body = mark.split_once('>')?.1.strip_suffix("</svg>")?;
        shapes.push_str(&format!(
            r#"<g transform="translate(12,-7) scale(.625)">{body}</g>"#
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
    fn percent_icons_and_template_expressions_render() {
        for f in Face::ALL {
            for mode in [false, true] {
                for p in [None, Some(0), Some(49), Some(100)] {
                    let (rgba, px) = render_percent(f, mode, p, 16.0, 2.0).unwrap();
                    assert_eq!(rgba.len(), (px * px * 4) as usize);
                    assert!(
                        rgba.as_chunks::<4>()
                            .0
                            .iter()
                            .any(|p| p[0] > 200 && p[3] > 0)
                    );
                }
            }
            assert!(rasterize(&template_svg(f), 44).is_some());
        }
        assert_ne!(template_svg(Face::Idle), template_svg(Face::Running));
    }

    #[test]
    fn every_face_renders_at_common_tray_sizes() {
        for face in Face::ALL {
            for (logical, scale) in [
                (16.0, 1.0),
                (16.0, 1.25),
                (16.0, 1.5),
                (16.0, 2.0),
                (22.0, 2.0),
            ] {
                let (rgba, side) = render(face, logical, scale).expect("renders");
                assert_eq!(rgba.len() as u32, side * side * 4);
                assert_eq!(side, (logical * scale).round() as u32);
                // Rounded corners are transparent, the body is the neon accent.
                assert_eq!(pixel(&rgba, side, 0, 0)[3], 0, "{face:?} corner");
                let body = pixel(&rgba, side, side / 2, side - 2);
                assert_eq!(body, [0xB6, 0xFF, 0x00, 0xFF], "{face:?} body at {side}px");
            }
        }
    }

    #[test]
    fn faces_are_visually_distinct() {
        let images: Vec<Vec<u8>> = Face::ALL
            .iter()
            .map(|face| render(*face, 16.0, 2.0).unwrap().0)
            .collect();
        for a in 0..images.len() {
            for b in a + 1..images.len() {
                assert_ne!(
                    images[a],
                    images[b],
                    "{:?} vs {:?}",
                    Face::ALL[a],
                    Face::ALL[b]
                );
            }
        }
    }

    #[test]
    fn small_geometry_is_used_up_to_24_px() {
        assert!(is_small(16.0) && is_small(24.0) && !is_small(32.0));
        assert!(svg(Face::Idle, true).contains(r#"r="12.5""#));
        assert!(
            svg(Face::Idle, false).contains(r#"r="1.5""#),
            "the glint is only in the large mark"
        );
        assert!(!svg(Face::Idle, true).contains(r#"r="1.5""#));
        assert!(svg(Face::Running, true).contains(r#"stroke-width="4.4""#));
        assert!(svg(Face::Running, false).contains(r#"stroke-width="3.4""#));
    }

    #[test]
    fn menubar_template_is_black_on_transparent() {
        let rgba = rasterize(MENUBAR_TEMPLATE_SVG, 44).unwrap();
        assert!(
            rgba.chunks(4)
                .all(|p| p[3] == 0 || (p[0] == 0 && p[1] == 0 && p[2] == 0))
        );
        assert!(rgba.chunks(4).any(|p| p[3] == 255));
    }

    #[test]
    fn pixel_size_survives_odd_scale_factors() {
        assert_eq!(pixel_size(16.0, 1.0), 16);
        assert_eq!(pixel_size(16.0, 1.75), 28);
        assert_eq!(pixel_size(16.0, 0.0), 16);
        assert_eq!(pixel_size(16.0, f64::NAN), 16);
        assert_eq!(pixel_size(16.0, 100.0), 256);
    }

    /// Visual check, not run by default: writes a contact sheet of every face at the tray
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
        let mut sheet = tiny_skia::Pixmap::new(CELL * 5, CELL * scales.len() as u32).unwrap();
        sheet.fill(tiny_skia::Color::from_rgba8(243, 244, 241, 255));
        for (row, scale) in scales.iter().enumerate() {
            for (col, face) in Face::ALL.iter().enumerate() {
                let (rgba, px) = render(*face, 16.0, *scale).unwrap();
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
                            (row as u32 * CELL + 8 + y * ZOOM) as f32,
                            ZOOM as f32,
                            ZOOM as f32,
                        )
                        .unwrap();
                        sheet.fill_rect(rect, &paint, tiny_skia::Transform::identity(), None);
                    }
                }
            }
        }
        sheet.save_png(out).unwrap();
    }
}
