//! Runtime font discovery and glyph rasterisation.
//!
//! The monospace face is resolved from the system's font configuration
//! through fontique (override with `GAMESHELL_IME_FONT`); the ASCII atlas
//! is rasterised once at startup.

use std::{env, fs};

use ab_glyph::{point, Font, FontArc, PxScale, ScaleFont};

const PX: f32 = 20.0;

pub struct Atlas {
    pub cell_w: u32,
    pub cell_h: u32,
    /// Alpha coverage per code point slot (0x20..=0x7e), cell-major.
    pub alpha: Vec<u8>,
}

impl Atlas {
    pub fn load() -> Self {
        let (data, origin) = match env::var_os("GAMESHELL_IME_FONT") {
            Some(path) => (
                fs::read(&path).unwrap_or_else(|err| {
                    panic!("gameshell-ime: reading {path:?}: {err}")
                }),
                path.to_string_lossy().into_owned(),
            ),
            None => (
                monospace_face().expect("gameshell-ime: no monospace font on the system"),
                "the system monospace face".to_string(),
            ),
        };
        // Font collections resolve to their first face; every monospace
        // collection is monospace in face 0 as well.
        let font = FontArc::try_from_vec(data)
            .unwrap_or_else(|err| panic!("gameshell-ime: parsing {origin}: {err}"));
        Self::rasterise(&font)
    }

    fn rasterise(font: &FontArc) -> Self {
        let scaled = font.as_scaled(PxScale::from(PX));
        let ascent = scaled.ascent();
        let descent = -scaled.descent();
        let mut advance = 0.0f32;
        for code in 0x20u8..=0x7e {
            advance = advance.max(scaled.h_advance(scaled.glyph_id(code as char)));
        }
        let cell_w = advance.ceil() as u32;
        let cell_h = (ascent + descent).ceil() as u32 + 2;
        let baseline = ascent.ceil() as u32 + 1;
        let area = (cell_w * cell_h) as usize;
        let mut alpha = vec![0u8; 0x7f * area];
        for code in 0x20u8..=0x7e {
            let mut glyph = scaled.scaled_glyph(code as char);
            glyph.position = point(0.0, baseline as f32);
            let Some(outlined) = scaled.outline_glyph(glyph) else {
                continue;
            };
            let bounds = outlined.px_bounds();
            let (x0, y0) = (bounds.min.x.floor() as i32, bounds.min.y.floor() as i32);
            outlined.draw(|x, y, coverage| {
                let px = x as i32 + x0;
                let py = y as i32 + y0;
                if px < 0 || py < 0 || px >= cell_w as i32 || py >= cell_h as i32 {
                    return;
                }
                let value = (coverage.clamp(0.0, 1.0) * 255.0).round() as u8;
                let slot =
                    &mut alpha[code as usize * area + py as usize * cell_w as usize + px as usize];
                if value > *slot {
                    *slot = value;
                }
            });
        }
        Atlas { cell_w, cell_h, alpha }
    }
}

/// The system's monospace face, straight out of the font collection.
fn monospace_face() -> Option<Vec<u8>> {
    let mut collection = fontique::Collection::new(fontique::CollectionOptions::default());
    let mut cache = fontique::SourceCache::new(fontique::SourceCacheOptions::default());
    let mut query = collection.query(&mut cache);
    query.set_families([fontique::QueryFamily::Generic(fontique::GenericFamily::Monospace)]);
    let font = query.first_available_font()?;
    Some(font.blob.as_ref().to_vec())
}
