//! Software rendering of the floating box into an ARGB32 pixel buffer.

use crate::{font::Atlas, ime::View};

pub const PAD: u32 = 8;

const BG: u32 = 0xE614_1414;
const BORDER: u32 = 0x50_FF_FF_FF;
const FG: u32 = 0xFF_FF_FF_FF;
const DIM: u32 = 0xFF_90_90_90;

pub fn geometry(atlas: &Atlas) -> (u32, u32) {
    // badge + gap + three slots + gap + "n/m"; the committed text lives in
    // the application, so the box is a single row.
    let cells = 16;
    let width = PAD * 2 + atlas.cell_w * cells;
    let height = PAD * 2 + atlas.cell_h;
    (width, height)
}

pub fn render(view: &View, atlas: &Atlas, px: &mut [u32]) {
    let (width, height) = geometry(atlas);
    debug_assert_eq!(px.len(), (width * height) as usize);
    for pixel in px.iter_mut() {
        *pixel = BG;
    }
    frame(px, width, height);

    let cell_w = atlas.cell_w;
    let bottom = PAD;

    // Mode badge.
    text(px, width, height, view.mode, PAD, bottom, DIM, atlas);

    let right = width - PAD;
    match &view.page {
        Some(page) => {
            // A blank cell between the mode badge and the page slots.
            let left = PAD + cell_w * 5;
            for (i, ch) in page.chars.iter().enumerate() {
                let cx = left + i as u32 * cell_w;
                // The face keys commit by position, so no cell lights up;
                // space and tab get hand-drawn markers that any font has.
                match ch {
                    ' ' => space_marker(px, width, height, cx, bottom, atlas),
                    '\t' => tab_marker(px, width, height, cx, bottom, atlas),
                    _ => glyph(px, width, height, *ch, cx, bottom, FG, atlas),
                }
            }
            let label = format!("{}/{}", page.no, page.total);
            text(px, width, height, &label, right - label.len() as u32 * cell_w, bottom, DIM, atlas);
        }
        None => {
            text(px, width, height, "d-pad", right - 5 * cell_w, bottom, DIM, atlas);
        }
    }
}

fn set(px: &mut [u32], width: u32, height: u32, x: u32, y: u32, fg: u32) {
    if x < width && y < height {
        px[y as usize * width as usize + x as usize] = fg;
    }
}

/// The space slot: an open box, the ␣ marker drawn by hand so any font works.
fn space_marker(px: &mut [u32], width: u32, height: u32, x: u32, y: u32, atlas: &Atlas) {
    let (cell_w, cell_h) = (atlas.cell_w, atlas.cell_h);
    let (inset, thick) = (3, 1);
    for cx in x + inset..x + cell_w - inset {
        for d in 0..thick {
            set(px, width, height, cx, y + inset + d, FG);
            set(px, width, height, cx, y + cell_h - inset - 1 - d, FG);
        }
    }
    for cy in y + inset..y + cell_h - inset {
        for d in 0..thick {
            set(px, width, height, x + inset + d, cy, FG);
            set(px, width, height, x + cell_w - inset - 1 - d, cy, FG);
        }
    }
}

/// The tab slot: a right-pointing arrow against a bar, the ⇥ marker by hand.
fn tab_marker(px: &mut [u32], width: u32, height: u32, x: u32, y: u32, atlas: &Atlas) {
    let (cell_w, cell_h) = (atlas.cell_w, atlas.cell_h);
    let mid = y + cell_h / 2;
    let bar = x + cell_w - 4;
    for cx in x + 2..bar {
        set(px, width, height, cx, mid, FG);
    }
    for cy in mid.saturating_sub(3)..=mid + 3 {
        set(px, width, height, bar, cy, FG);
    }
    for d in 1..=3 {
        set(px, width, height, bar - d, mid + d, FG);
        set(px, width, height, bar - d, mid - d, FG);
    }
}

fn glyph(px: &mut [u32], width: u32, height: u32, ch: char, x: u32, y: u32, fg: u32, atlas: &Atlas) {
    if !(0x20..0x7f).contains(&(ch as u32)) {
        return;
    }
    let Some(src) = atlas.glyph(ch) else {
        return;
    };
    let cell_w = atlas.cell_w as usize;
    let cell_h = atlas.cell_h as usize;
    for row in 0..cell_h {
        for col in 0..cell_w {
            let alpha = src[row * cell_w + col];
            if alpha == 0 {
                continue;
            }
            let px_x = x + col as u32;
            let px_y = y + row as u32;
            if px_x >= width || px_y >= height {
                continue;
            }
            let dst = &mut px[px_y as usize * width as usize + px_x as usize];
            over(dst, (fg & 0x00ff_ffff) | ((alpha as u32) << 24));
        }
    }
}

fn text(px: &mut [u32], width: u32, height: u32, s: &str, x: u32, y: u32, fg: u32, atlas: &Atlas) {
    let mut x = x;
    for ch in s.chars() {
        glyph(px, width, height, ch, x, y, fg, atlas);
        x += atlas.cell_w;
    }
}

fn frame(px: &mut [u32], width: u32, height: u32) {
    for x in 0..width {
        over(&mut px[x as usize], BORDER);
        over(&mut px[((height - 1) * width + x) as usize], BORDER);
    }
    for y in 0..height {
        over(&mut px[(y * width) as usize], BORDER);
        over(&mut px[(y * width + width - 1) as usize], BORDER);
    }
}

/// Source-over compositing of a non-premultiplied pixel over the canvas.
fn over(dst: &mut u32, src: u32) {
    let sa = (src >> 24) & 0xff;
    if sa == 0 {
        return;
    }
    let da = (*dst >> 24) & 0xff;
    if sa == 255 {
        *dst = src;
        return;
    }
    let na = sa + da * (255 - sa) / 255;
    let mix = |shift: u32| {
        let sc = (src >> shift) & 0xff;
        let dc = (*dst >> shift) & 0xff;
        (sc * sa + dc * da * (255 - sa) / 255) / na
    };
    *dst = (mix(16) << 16) | (mix(8) << 8) | mix(0) | (na << 24);
}
