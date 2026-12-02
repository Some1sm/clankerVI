//! The on-screen line while draws wait for pipelines (`pipewait`): a small panel rasterised on the
//! CPU from a built-in 5x7 bitmap font, premultiplied RGBA with a soft shadow and a thin progress
//! bar, blended over the held frame in the window's bottom-left corner by a tiny draw
//! (present.rs `Blend`). User 2026-11-27: the old opaque panel was "huge and ugly and in the
//! middle"; wanted small, "transparently in the bottom left corner".

/// 5x7 glyphs, one byte per row (top first), bit 4 the leftmost column. Only the characters the
/// line uses; others are drawn blank.
const GLYPHS: &[(char, [u8; 7])] = &[
    ('0', [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E]),
    ('1', [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E]),
    ('2', [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F]),
    ('3', [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E]),
    ('4', [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02]),
    ('5', [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E]),
    ('6', [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E]),
    ('7', [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08]),
    ('8', [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E]),
    ('9', [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C]),
    ('/', [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10]),
    ('.', [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C]),
    ('C', [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E]),
    ('a', [0x00, 0x00, 0x0E, 0x01, 0x0F, 0x11, 0x0F]),
    ('d', [0x01, 0x01, 0x0D, 0x13, 0x11, 0x11, 0x0F]),
    ('e', [0x00, 0x00, 0x0E, 0x11, 0x1F, 0x10, 0x0E]),
    ('g', [0x00, 0x00, 0x0F, 0x11, 0x0F, 0x01, 0x0E]),
    ('h', [0x10, 0x10, 0x16, 0x19, 0x11, 0x11, 0x11]),
    ('i', [0x04, 0x00, 0x0C, 0x04, 0x04, 0x04, 0x0E]),
    ('l', [0x0C, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E]),
    ('m', [0x00, 0x00, 0x1A, 0x15, 0x15, 0x11, 0x11]),
    ('n', [0x00, 0x00, 0x16, 0x19, 0x11, 0x11, 0x11]),
    ('o', [0x00, 0x00, 0x0E, 0x11, 0x11, 0x11, 0x0E]),
    ('p', [0x00, 0x00, 0x1E, 0x11, 0x1E, 0x10, 0x10]),
    ('r', [0x00, 0x00, 0x16, 0x19, 0x10, 0x10, 0x10]),
    ('s', [0x00, 0x00, 0x0E, 0x10, 0x0E, 0x01, 0x1E]),
    ('F', [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10]),
    ('P', [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10]),
    ('S', [0x0E, 0x11, 0x10, 0x0E, 0x01, 0x11, 0x0E]),
    ('L', [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F]),
    ('O', [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E]),
    ('W', [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11]),
    ('%', [0x19, 0x19, 0x02, 0x04, 0x08, 0x13, 0x13]),
    (':', [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00]),
    ('|', [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04]),
];

fn glyph(c: char) -> Option<&'static [u8; 7]> {
    GLYPHS.iter().find(|(g, _)| *g == c).map(|(_, rows)| rows)
}

/// Text and bar coverage (0-255) and how opaque they are drawn.
const TEXT_A: u32 = 235;
const BAR_A: u32 = 220;
const BAR_BG_A: u32 = 70;
/// The shadow's strongest alpha (black).
const SHADOW_A: u32 = 150;

/// The glyph scale for a window `height` pixels high: about height/720 (1 at 720p, 2 at 1080p
/// and 1440p, 3 at 2160p).
pub fn scale(height: u32) -> u32 {
    ((height + 360) / 720).max(1)
}

/// A panel with `text` and a progress bar (`done` of `total`) for a window `height` pixels high:
/// (width, height, premultiplied RGBA8 pixels packed into one u32 each, rows packed). Transparent
/// where nothing is drawn.
pub fn panel(text: &str, done: usize, total: usize, height: u32) -> (u32, u32, Vec<u32>) {
    let s = scale(height);
    // Room for the shadow around the text.
    let pad = 2 * s;
    let n = text.chars().count() as u32;
    let text_w = (n * 6 * s).saturating_sub(s).max(1);
    let (bar_gap, bar_h) = (2 * s, s.div_ceil(2).max(1));
    let (w, h) = (text_w + 2 * pad, pad + 7 * s + bar_gap + bar_h + pad);
    // Coverage of the text and the bar (alpha 0-255), and the shadow under both.
    let mut cover = vec![0u32; (w * h) as usize];
    for (k, c) in text.chars().enumerate() {
        let Some(rows) = glyph(c) else { continue };
        let x0 = pad + k as u32 * 6 * s;
        for (r, bits) in rows.iter().enumerate() {
            for col in 0..5 {
                if bits & (0x10 >> col) != 0 {
                    for dy in 0..s {
                        for dx in 0..s {
                            cover[((pad + r as u32 * s + dy) * w + x0 + col * s + dx) as usize] = TEXT_A;
                        }
                    }
                }
            }
        }
    }
    let bar_y = pad + 7 * s + bar_gap;
    let filled = if total == 0 { 0 } else { (u64::from(text_w) * done.min(total) as u64 / total as u64) as u32 };
    for y in bar_y..bar_y + bar_h {
        for x in 0..text_w {
            cover[(y * w + pad + x) as usize] = if x < filled { BAR_A } else { BAR_BG_A };
        }
    }
    // Soft shadow: the coverage moved down-right by about half a glyph dot, spread over a box of
    // 2r+1 pixels.
    let (off, r) = ((s / 2).max(1) as i32, (s / 2).max(1) as i32);
    let at = |x: i32, y: i32| if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 { 0 } else { cover[(y as u32 * w + x as u32) as usize] };
    let mut px = vec![0u32; (w * h) as usize];
    let area = ((2 * r + 1) * (2 * r + 1)) as u32;
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            let mut sum = 0;
            for dy in -r..=r {
                for dx in -r..=r {
                    sum += at(x - off + dx, y - off + dy).min(1);
                }
            }
            let sh = SHADOW_A * sum / area;
            let a = at(x, y);
            // White text over the black shadow, premultiplied: colour = a, alpha = a + (1-a)*sh.
            let alpha = a + (255 - a) * sh / 255;
            px[(y as u32 * w + x as u32) as usize] = a | a << 8 | a << 16 | alpha << 24;
        }
    }
    (w, h, px)
}

/// Where the panel goes in a `ew` x `eh` window: the bottom-left corner, a margin of 1/40 of the
/// height from both edges.
pub fn place(pw: u32, ph: u32, ew: u32, eh: u32) -> Option<(u32, u32)> {
    let m = eh / 40;
    (pw + m <= ew && ph + m <= eh).then(|| (m, eh - m - ph))
}

/// Compact semi-transparent HUD text badge with no progress bar (premultiplied RGBA8).
pub fn text_panel(text: &str, height: u32) -> (u32, u32, Vec<u32>) {
    let s = scale(height);
    let pad_x = 4 * s;
    let pad_y = 3 * s;
    let n = text.chars().count() as u32;
    let text_w = (n * 6 * s).saturating_sub(s).max(1);
    let (w, h) = (text_w + 2 * pad_x, 7 * s + 2 * pad_y);
    const HUD_BG_A: u32 = 135;
    const HUD_TEXT_A: u32 = 245;
    let mut px = vec![HUD_BG_A << 24; (w * h) as usize];
    for (k, c) in text.chars().enumerate() {
        let Some(rows) = glyph(c) else { continue };
        let x0 = pad_x + k as u32 * 6 * s;
        for (r, bits) in rows.iter().enumerate() {
            for col in 0..5 {
                if bits & (0x10 >> col) != 0 {
                    for dy in 0..s {
                        for dx in 0..s {
                            let idx = ((pad_y + r as u32 * s + dy) * w + x0 + col * s + dx) as usize;
                            let alpha = HUD_TEXT_A + (255 - HUD_TEXT_A) * HUD_BG_A / 255;
                            px[idx] = HUD_TEXT_A | (HUD_TEXT_A << 8) | (HUD_TEXT_A << 16) | (alpha << 24);
                        }
                    }
                }
            }
        }
    }
    (w, h, px)
}

/// Top-left HUD placement in an `ew` x `eh` window, avoiding the bottom-left shader line.
pub fn place_top_left(pw: u32, ph: u32, ew: u32, eh: u32) -> Option<(u32, u32)> {
    let m = eh / 40;
    (pw + m <= ew && ph + m <= eh).then_some((m, m))
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_character_of_the_line_has_a_glyph() {
        for c in "Compiling shaders 0123456789/.".chars().filter(|c| *c != ' ') {
            assert!(super::glyph(c).is_some(), "no glyph for {c:?}");
        }
        for c in "FPS 123.4 | 1% LOW 98.7 | 35.2ms".chars().filter(|c| *c != ' ') {
            assert!(super::glyph(c).is_some(), "missing HUD glyph for {c:?}");
        }
        let (w, h, px) = super::text_panel("FPS 60.0 | 1% LOW 52.1 | 16.7ms", 1440);
        assert!(w > 0 && h > 0 && px.len() == (w * h) as usize);
        assert!(px.iter().any(|&p| (p & 0xFF) > 0));
    }

    #[test]
    fn panel_is_small_transparent_and_has_a_bar() {
        let (w, h, px) = super::panel("Compiling shaders 1/2", 1, 2, 1080);
        // Scale 2 at 1080p: 21 characters of 12 px less the last gap, 4 px padding each side.
        assert_eq!(super::scale(1080), 2);
        assert_eq!((w, h), (21 * 12 - 2 + 8, 4 + 14 + 4 + 1 + 4));
        assert_eq!(px.len(), (w * h) as usize);
        let a = |x: u32, y: u32| px[(y * w + x) as usize] >> 24;
        assert_eq!(a(0, 0), 0, "transparent corner");
        let bar_y = 4 + 14 + 4;
        assert!(a(4, bar_y) >= super::BAR_A, "bar filled on the left");
        assert!(a(w - 6, bar_y) < super::BAR_A, "bar empty on the right");
        // The 'C''s left stroke at (4, 6) is drawn: white, premultiplied, nearly opaque.
        let c = px[(6 * w + 4) as usize];
        assert_eq!(c & 0xff, super::TEXT_A);
        assert!(c >> 24 >= super::TEXT_A);
        // Bottom-left, with the margin.
        assert_eq!(super::place(w, h, 1920, 1080), Some((27, 1080 - 27 - h)));
        assert_eq!(super::place(w, h, 100, 20), None);
    }
}
