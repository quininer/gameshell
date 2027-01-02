//! Runtime font discovery and glyph rasterisation.
//!
//! The monospace face is resolved from the system's font configuration
//! through fontique (override with `GAMESHELL_IME_FONT`). fontique maps
//! font files read-only; the mapping is kept alive and the font borrows
//! it — no private copy of a multi-megabyte face. Glyphs are rasterised
//! on first use and cached, so only the characters actually drawn ever
//! occupy memory.

use std::{cell::RefCell, env, fs, rc::Rc};

use ab_glyph::{point, Font, FontArc, FontRef, PxScale, ScaleFont};
use fontique::Blob;

const PX: f32 = 20.0;

pub struct Atlas {
    pub cell_w: u32,
    pub cell_h: u32,
    font: FontArc,
    /// Keeps fontique's mapping of the system face alive; `font` borrows it.
    #[allow(dead_code)]
    keep: Option<Blob<u8>>,
    /// One slot per code point (0x20..=0x7e), cell-major alpha coverage.
    cache: RefCell<Vec<Slot>>,
}

#[derive(Clone)]
enum Slot {
    Empty,
    /// The glyph has no outline (space); remember it, do not retry.
    Missing,
    Glyph(Rc<[u8]>),
}

impl Atlas {
    pub fn load() -> Self {
        let (font, keep) = match env::var_os("GAMESHELL_IME_FONT") {
            Some(path) => {
                let data = fs::read(&path)
                    .unwrap_or_else(|err| panic!("gameshell-ime: reading {path:?}: {err}"));
                let font = FontArc::try_from_vec(data)
                    .unwrap_or_else(|err| panic!("gameshell-ime: parsing {path:?}: {err}"));
                (font, None)
            }
            None => {
                let (font, keep) = system_monospace_font()
                    .expect("gameshell-ime: no monospace font on the system");
                (font, Some(keep))
            }
        };
        let scaled = font.as_scaled(PxScale::from(PX));
        let ascent = scaled.ascent();
        let descent = -scaled.descent();
        let mut advance = 0.0f32;
        for code in 0x20u8..=0x7e {
            advance = advance.max(scaled.h_advance(scaled.glyph_id(code as char)));
        }
        Atlas {
            cell_w: advance.ceil() as u32,
            cell_h: (ascent + descent).ceil() as u32 + 2,
            font,
            keep,
            cache: RefCell::new(vec![Slot::Empty; 0x7f]),
        }
    }

    /// Cell-sized alpha coverage for `ch`, rasterised on first use.
    pub fn glyph(&self, ch: char) -> Option<Rc<[u8]>> {
        let idx = ch as usize;
        if !(0x20..0x7f).contains(&idx) {
            return None;
        }
        match &self.cache.borrow()[idx] {
            Slot::Glyph(data) => return Some(data.clone()),
            Slot::Missing => return None,
            Slot::Empty => {}
        }
        let slot = self.rasterise(ch).map(|alpha| Rc::from(alpha.as_slice()));
        self.cache.borrow_mut()[idx] = slot.clone().map_or(Slot::Missing, Slot::Glyph);
        slot
    }

    fn rasterise(&self, ch: char) -> Option<Vec<u8>> {
        let scaled = self.font.as_scaled(PxScale::from(PX));
        let baseline = scaled.ascent().ceil() as i32 + 1;
        let mut glyph = scaled.scaled_glyph(ch);
        glyph.position = point(0.0, baseline as f32);
        let outlined = scaled.outline_glyph(glyph)?;
        let bounds = outlined.px_bounds();
        let (x0, y0) = (bounds.min.x.floor() as i32, bounds.min.y.floor() as i32);
        let area = (self.cell_w * self.cell_h) as usize;
        let mut alpha = vec![0u8; area];
        outlined.draw(|x, y, coverage| {
            let px = x as i32 + x0;
            let py = y as i32 + y0;
            if px < 0 || py < 0 || px >= self.cell_w as i32 || py >= self.cell_h as i32 {
                return;
            }
            let value = (coverage.clamp(0.0, 1.0) * 255.0).round() as u8;
            let slot = &mut alpha[py as usize * self.cell_w as usize + px as usize];
            if value > *slot {
                *slot = value;
            }
        });
        Some(alpha)
    }
}

/// The system's monospace face, borrowing fontique's mapping of its file.
///
/// A single fontique query — the same resolution `fc-match monospace`
/// drives — and the selected face is read straight out of the mapping,
/// so a huge collection costs only the pages its glyphs touch.
fn system_monospace_font() -> Option<(FontArc, Blob<u8>)> {
    let mut collection = fontique::Collection::new(fontique::CollectionOptions::default());
    let mut cache = fontique::SourceCache::new(fontique::SourceCacheOptions::default());
    let mut query = collection.query(&mut cache);
    query.set_families([fontique::QueryFamily::Generic(fontique::GenericFamily::Monospace)]);
    let font = query.first_available_font()?;
    let blob = font.blob.clone();
    // The blob outlives this function (the Atlas keeps it alive for the
    // process lifetime), so the mapping behind it cannot dangle.
    let data: &'static [u8] = unsafe { std::mem::transmute(blob.as_ref()) };
    let face = FontRef::try_from_slice_and_index(data, font.index).ok()?;
    // fontique enumerated the whole system font tree to answer this one
    // query; hand the freed index back to the OS instead of letting glibc
    // hold it in the resident set.
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::malloc_trim(0);
    }
    Some((FontArc::from(face), blob))
}
