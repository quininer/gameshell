//! Software rendering of the floating box into an ARGB32 pixel buffer.

use crate::{font::Atlas, ime::View};

pub const PAD: u32 = 8;
const BUF_CELLS: u32 = 16;

const BG: u32 = 0xE614_1414;
const BORDER: u32 = 0x50_FF_FF_FF;
const FG: u32 = 0xFF_FF_FF_FF;
const DIM: u32 = 0xFF_90_90_90;
const SEL_BG: u32 = 0xFF_FF_FF_FF;
const SEL_FG: u32 = 0xFF_14_14_14;

pub fn geometry(atlas: &Atlas) -> (u32, u32) {
    // badge + gap + three slots + gap + "n/m"
    let cells = BUF_CELLS.max(11);
    let width = PAD * 2 + atlas.cell_w * cells;
    let height = PAD * 2 + atlas.cell_h * 2;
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
    let cell_h = atlas.cell_h;
    let top = PAD;
    let bottom = PAD + cell_h;

    // The tail of the committed text that fits.
    let shown = view.buffer.len().min(BUF_CELLS as usize);
    let tail = &view.buffer[view.buffer.len() - shown..];
    let mut x = PAD;
    for ch in tail {
        glyph(px, width, height, *ch, x, top, FG, atlas);
        x += cell_w;
    }

    // Mode badge.
    text(px, width, height, view.mode, PAD, bottom, DIM, atlas);

    let right = width - PAD;
    match &view.page {
        Some(page) => {
            let left = PAD + cell_w * 4;
            for (i, ch) in page.chars.iter().enumerate() {
                let cx = left + i as u32 * cell_w;
                if i == page.selected {
                    rect(px, width, height, cx, bottom, cell_w, cell_h, SEL_BG);
                    glyph(px, width, height, *ch, cx, bottom, SEL_FG, atlas);
                } else {
                    glyph(px, width, height, *ch, cx, bottom, FG, atlas);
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

fn glyph(px: &mut [u32], width: u32, height: u32, ch: char, x: u32, y: u32, fg: u32, atlas: &Atlas) {
    if !(0x20..0x7f).contains(&(ch as u32)) {
        return;
    }
    let cell_w = atlas.cell_w as usize;
    let cell_h = atlas.cell_h as usize;
    let area = cell_w * cell_h;
    let src = &atlas.alpha[ch as usize * area..][..area];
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

fn rect(px: &mut [u32], width: u32, height: u32, x: u32, y: u32, w: u32, h: u32, color: u32) {
    for dy in 0..h {
        for dx in 0..w {
            let px_x = x + dx;
            let px_y = y + dy;
            if px_x < width && px_y < height {
                px[px_y as usize * width as usize + px_x as usize] = color;
            }
        }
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
