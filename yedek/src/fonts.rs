use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::rc::Rc;

use fontdue::{Font, FontSettings, Metrics};

const MAX_CACHED_GLYPHS: usize = 4096;

#[derive(Clone)]
pub struct CachedGlyph {
    pub metrics: Metrics,
    pub bitmap: Rc<[u8]>,
}

pub struct FontSet {
    pub regular: Font,
    pub bold: Font,
    pub mono: Font,
    cache: RefCell<HashMap<(u8, char, u16), CachedGlyph>>,
}

impl FontSet {
    pub fn load_system() -> Self {
        let regular = load_first(&[
            r"C:\Windows\Fonts\segoeui.ttf",
            r"C:\Windows\Fonts\arial.ttf",
            r"C:\Windows\Fonts\calibri.ttf",
            r"C:\Windows\Fonts\tahoma.ttf",
        ])
        .expect("Could not load any system sans-serif font from C:\\Windows\\Fonts");

        let bold = load_first(&[
            r"C:\Windows\Fonts\segoeuib.ttf",
            r"C:\Windows\Fonts\arialbd.ttf",
            r"C:\Windows\Fonts\calibrib.ttf",
        ])
        .unwrap_or_else(|| {
            load_first(&[r"C:\Windows\Fonts\segoeui.ttf", r"C:\Windows\Fonts\arial.ttf"]).unwrap()
        });

        let mono = load_first(&[
            r"C:\Windows\Fonts\consola.ttf",
            r"C:\Windows\Fonts\cour.ttf",
            r"C:\Windows\Fonts\lucon.ttf",
        ])
        .unwrap_or_else(|| {
            load_first(&[r"C:\Windows\Fonts\segoeui.ttf", r"C:\Windows\Fonts\arial.ttf"]).unwrap()
        });

        Self {
            regular,
            bold,
            mono,
            cache: RefCell::new(HashMap::with_capacity(512)),
        }
    }

    pub fn pick(&self, bold: bool, mono: bool) -> &Font {
        if mono {
            &self.mono
        } else if bold {
            &self.bold
        } else {
            &self.regular
        }
    }

    fn style_id(bold: bool, mono: bool) -> u8 {
        if mono {
            2
        } else if bold {
            1
        } else {
            0
        }
    }

    /// Returns a cached rasterized glyph (bounded LRU-style reset at MAX_CACHED_GLYPHS).
    pub fn rasterize_cached(&self, ch: char, size: f32, bold: bool, mono: bool) -> CachedGlyph {
        let size_key = (size * 4.0).round().clamp(16.0, 2000.0) as u16;
        let key = (Self::style_id(bold, mono), ch, size_key);

        if let Some(hit) = self.cache.borrow().get(&key) {
            return hit.clone();
        }

        let font = self.pick(bold, mono);
        let (metrics, bitmap) = font.rasterize(ch, size_key as f32 / 4.0);
        let glyph = CachedGlyph {
            metrics,
            bitmap: Rc::from(bitmap.into_boxed_slice()),
        };

        let mut cache = self.cache.borrow_mut();
        if cache.len() >= MAX_CACHED_GLYPHS {
            cache.clear();
        }
        cache.insert(key, glyph.clone());
        glyph
    }

    pub fn measure_text(&self, text: &str, size: f32, bold: bool, mono: bool) -> f32 {
        let font = self.pick(bold, mono);
        let mut width = 0.0f32;
        for ch in text.chars() {
            width += font.metrics(ch, size).advance_width;
        }
        width
    }
}

fn load_first(paths: &[&str]) -> Option<Font> {
    for p in paths {
        if Path::new(p).exists() {
            if let Ok(bytes) = fs::read(p) {
                if let Ok(font) = Font::from_bytes(bytes, FontSettings::default()) {
                    return Some(font);
                }
            }
        }
    }
    None
}
