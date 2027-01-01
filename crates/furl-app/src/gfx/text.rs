//! DirectWrite with a small type ramp and a cache of shaped lines, so that a frame which repeats text (nearly all of them)
//! costs no shaping.
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use windows::Win32::Graphics::DirectWrite::*;
use windows::core::{BOOL, HSTRING, PCWSTR, Result, w};

use super::density;
use super::icons::Icon;
use crate::EXTRACTOR;
use crate::base::geom::{Size, size};
use crate::base::words;

/// The numbers are sizes, the second ones those of the compact look.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Type {
    /// 56 or 46, light: the percentage of a running job.
    Huge,
    /// 28 or 24, semibold: view titles.
    Title,
    /// 18 or 17, semibold
    Heading,
    /// 14
    Body,
    BodyStrong,
    /// 13: list rows and buttons.
    Row,
    RowStrong,
    /// 12
    Caption,
    CaptionStrong,
}
const TYPES: usize = Type::CaptionStrong as usize + 1;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Align {
    Start,
    Centre,
    End,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TextStyle {
    pub kind: Type,
    pub align: Align,
    pub wrap: bool,
    /// Digits of equal width, for numbers that change or line up.
    pub tabular: bool,
    /// Cut off without an ellipsis (text fields).
    pub clip: bool,
}
impl From<Type> for TextStyle {
    fn from(kind: Type) -> Self {
        Self { kind, align: Align::Start, wrap: false, tabular: false, clip: false }
    }
}
impl Type {
    pub fn aligned(self, align: Align) -> TextStyle {
        TextStyle { align, ..self.into() }
    }
    pub fn centre(self) -> TextStyle {
        self.aligned(Align::Centre)
    }
    pub fn end(self) -> TextStyle {
        self.aligned(Align::End)
    }
    pub fn wrapped(self) -> TextStyle {
        TextStyle { wrap: true, ..self.into() }
    }
    pub fn tabular(self) -> TextStyle {
        TextStyle { tabular: true, ..self.into() }
    }
    pub fn clipped(self) -> TextStyle {
        TextStyle { clip: true, ..self.into() }
    }
}
impl TextStyle {
    pub fn tabular(self) -> TextStyle {
        TextStyle { tabular: true, ..self }
    }
    pub fn wrapped(self) -> TextStyle {
        TextStyle { wrap: true, ..self }
    }
}

struct Face {
    family: PCWSTR,
    fallback: PCWSTR,
    weight: DWRITE_FONT_WEIGHT,
    size: f32,
    compact: f32,
}
const RAMP: [Face; TYPES] = {
    const DISPLAY: PCWSTR = w!("Segoe UI Variable Display");
    const TEXT: PCWSTR = w!("Segoe UI Variable Text");
    const SMALL: PCWSTR = w!("Segoe UI Variable Small");
    const PLAIN: PCWSTR = w!("Segoe UI");
    const fn face(family: PCWSTR, fallback: PCWSTR, weight: DWRITE_FONT_WEIGHT, size: f32, compact: f32) -> Face {
        Face { family, fallback, weight, size, compact }
    }
    [
        face(DISPLAY, w!("Segoe UI Light"), DWRITE_FONT_WEIGHT_LIGHT, 56.0, 46.0),
        face(DISPLAY, PLAIN, DWRITE_FONT_WEIGHT_SEMI_BOLD, 28.0, 24.0),
        face(DISPLAY, PLAIN, DWRITE_FONT_WEIGHT_SEMI_BOLD, 18.0, 17.0),
        face(TEXT, PLAIN, DWRITE_FONT_WEIGHT_NORMAL, 14.0, 14.0),
        face(TEXT, PLAIN, DWRITE_FONT_WEIGHT_SEMI_BOLD, 14.0, 14.0),
        face(TEXT, PLAIN, DWRITE_FONT_WEIGHT_NORMAL, 13.0, 13.0),
        face(TEXT, PLAIN, DWRITE_FONT_WEIGHT_SEMI_BOLD, 13.0, 13.0),
        face(SMALL, PLAIN, DWRITE_FONT_WEIGHT_NORMAL, 12.0, 12.0),
        face(SMALL, PLAIN, DWRITE_FONT_WEIGHT_SEMI_BOLD, 12.0, 12.0),
    ]
};

/// Of one step of the ramp.
struct Format {
    format: IDWriteTextFormat,
    ellipsis: IDWriteInlineObject,
    line_height: f32,
}

pub struct Shaped {
    pub layout: Option<IDWriteTextLayout>,
    pub width: f32,
    pub height: f32,
    pub baseline: f32,
    /// Without the spaces at the end, if the layout is as wide as the text and knows nothing about the room there is.
    natural: Option<f32>,
    text: String,
    used: Cell<u64>,
}
impl Shaped {
    /// How much of this width is left beside a text that does not stand at its beginning.
    pub fn spare(&self, width: f32) -> f32 {
        self.natural.map_or(0.0, |w| (rounded(width) - w).max(0.0))
    }
}
/// Widths that hardly differ share a layout.
fn rounded(width: f32) -> f32 {
    ((width * 4.0).round() / 4.0).clamp(0.0, UNLIMITED)
}

/// One icon glyph in an em box.
pub struct IconGlyph {
    pub face: IDWriteFontFace,
    pub index: u16,
    /// Em box top to baseline, as a fraction of the size.
    pub ascent: f32,
}

pub struct TextEngine {
    factory: IDWriteFactory,
    tabular: IDWriteTypography,
    icons: Option<(IDWriteFontFace, f32)>,
    /// What there is of the ramp on this PC.
    families: [PCWSTR; TYPES],
    formats: RefCell<Vec<Format>>,
    compact: Cell<bool>,
    cache: RefCell<HashMap<u64, Rc<Shaped>>>,
    glyphs: RefCell<HashMap<Icon, u16>>,
    frame: Cell<u64>,
    /// What had to end in an ellipsis, for tests.
    #[cfg(feature = "dev")]
    pub cut_off: RefCell<std::collections::BTreeSet<String>>,
}
pub const UNLIMITED: f32 = 1e6;

pub fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}
impl TextEngine {
    pub fn new() -> Result<Self> {
        unsafe {
            let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let tabular = factory.CreateTypography()?;
            tabular.AddFontFeature(DWRITE_FONT_FEATURE {
                nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                parameter: 1,
            })?;
            let mut fonts = None;
            factory.GetSystemFontCollection(&mut fonts, false)?;
            let fonts = fonts.unwrap();
            let find = |family: PCWSTR| {
                let (mut index, mut exists) = (0, BOOL(0));
                let found = fonts.FindFamilyName(family, &mut index, &mut exists).is_ok() && exists.as_bool();
                found.then_some(index)
            };
            let families = RAMP.each_ref().map(|f| if find(f.family).is_some() { f.family } else { f.fallback });
            let icons = || {
                let family = find(w!("Segoe Fluent Icons")).or_else(|| find(w!("Segoe MDL2 Assets")))?;
                let (weight, stretch) = (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STRETCH_NORMAL);
                let family = fonts.GetFontFamily(family).ok()?;
                let font = family.GetFirstMatchingFont(weight, stretch, DWRITE_FONT_STYLE_NORMAL).ok()?;
                let face = font.CreateFontFace().ok()?;
                let mut m = DWRITE_FONT_METRICS::default();
                face.GetMetrics(&mut m);
                let (ascent, descent) = (f32::from(m.ascent), f32::from(m.descent));
                Some((face, ascent / (ascent + descent)))
            };
            Ok(Self {
                tabular,
                icons: icons(),
                formats: RefCell::new(Self::make_formats(&factory, &families, false)?),
                families,
                compact: Cell::new(false),
                cache: RefCell::default(),
                glyphs: RefCell::default(),
                frame: Cell::new(1),
                #[cfg(feature = "dev")]
                cut_off: RefCell::default(),
                factory,
            })
        }
    }
    fn make_formats(factory: &IDWriteFactory, families: &[PCWSTR; TYPES], compact: bool) -> Result<Vec<Format>> {
        let make = |(f, &family): (&Face, &PCWSTR)| unsafe {
            let size = if compact { density::seen_as(f.compact) } else { f.size };
            let (style, stretch) = (DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL);
            // Chinese and Japanese write some characters differently, and Windows takes the font by this.
            let language = HSTRING::from(words::spoken().code());
            let format = factory.CreateTextFormat(family, None, f.weight, style, stretch, size, &language)?;
            let ellipsis = factory.CreateEllipsisTrimmingSign(&format)?;
            let probe = factory.CreateTextLayout(&utf16("Xg"), &format, 1000.0, 1000.0)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            probe.GetMetrics(&mut m)?;
            Ok(Format { format, ellipsis, line_height: m.height })
        };
        RAMP.iter().zip(families).map(make).collect()
    }
    /// Whatever has been measured before is wrong afterwards.
    pub fn use_compact(&self, on: bool) {
        if !EXTRACTOR && self.compact.get() != on {
            self.renew(on);
        }
    }
    /// After another language has been chosen.
    pub fn language_changed(&self) {
        self.renew(self.compact.get());
    }
    fn renew(&self, on: bool) {
        if let Ok(formats) = Self::make_formats(&self.factory, &self.families, on) {
            self.formats.replace(formats);
            self.compact.set(on);
            self.cache.borrow_mut().clear();
        }
    }
    /// How much more of the layout text needs than in the normal look.
    pub fn room(&self) -> f32 {
        if !EXTRACTOR && self.compact.get() { density::ROOM } else { 1.0 }
    }
    /// The same for icons.
    pub fn icon_room(&self) -> f32 {
        if !EXTRACTOR && self.compact.get() { density::ICONS } else { 1.0 }
    }
    pub fn line_height(&self, kind: Type) -> f32 {
        self.formats.borrow()[kind as usize].line_height
    }

    pub fn shape(&self, text: &str, style: impl Into<TextStyle>, max_width: f32) -> Rc<Shaped> {
        let (style, max_width) = (style.into(), rounded(max_width));
        // Most texts fit. Then it does not matter how much room there is, and nothing is shaped anew when a window or a column
        // gets another width.
        if !style.wrap && !style.clip && max_width < UNLIMITED {
            let natural = self.shape_for(text, TextStyle { align: Align::Start, clip: true, ..style }, UNLIMITED);
            if natural.layout.is_some() && natural.width <= max_width {
                return natural;
            }
        }
        self.shape_for(text, style, max_width)
    }
    fn shape_for(&self, text: &str, style: TextStyle, max_width: f32) -> Rc<Shaped> {
        let mut key = DefaultHasher::new();
        (text, style, max_width.to_bits()).hash(&mut key);
        let key = key.finish();
        let mut cache = self.cache.borrow_mut();
        if let Some(shaped) = cache.get(&key).filter(|s| s.text == text) {
            shaped.used.set(self.frame.get());
            return shaped.clone();
        }
        let shaped = self.shape_anew(text, style, max_width).unwrap_or_else(|_| Shaped {
            layout: None,
            width: 0.0,
            height: 0.0,
            baseline: 0.0,
            natural: None,
            text: text.into(),
            used: Cell::new(0),
        });
        shaped.used.set(self.frame.get());
        let shaped = Rc::new(shaped);
        cache.insert(key, shaped.clone());
        shaped
    }
    fn shape_anew(&self, text: &str, style: TextStyle, max_width: f32) -> Result<Shaped> {
        let f = &self.formats.borrow()[style.kind as usize];
        let wide = utf16(text);
        unsafe {
            let layout = self.factory.CreateTextLayout(&wide, &f.format, max_width, UNLIMITED)?;
            layout.SetWordWrapping(if style.wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            })?;
            match style.align {
                Align::Start => {}
                Align::Centre => layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?,
                Align::End => layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?,
            }
            if !style.clip && !style.wrap {
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                layout.SetTrimming(&trimming, &f.ellipsis)?;
            }
            if style.tabular {
                let all = DWRITE_TEXT_RANGE { startPosition: 0, length: wide.len() as u32 };
                layout.SetTypography(&self.tabular, all)?;
            }
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m)?;
            let (mut line, mut count) = ([DWRITE_LINE_METRICS::default()], 0);
            _ = layout.GetLineMetrics(Some(&mut line), &mut count); // there may be more of them
            #[cfg(feature = "dev")]
            if line[0].isTrimmed.as_bool() {
                self.cut_off.borrow_mut().insert(text.into());
            }
            Ok(Shaped {
                layout: Some(layout),
                width: m.widthIncludingTrailingWhitespace,
                height: m.height,
                baseline: line[0].baseline,
                natural: (max_width >= UNLIMITED).then_some(m.width),
                text: text.into(),
                used: Cell::new(0),
            })
        }
    }
    pub fn measure_in(&self, text: &str, style: impl Into<TextStyle>, max_width: f32) -> Size {
        let s = self.shape(text, style, max_width);
        size(s.width.ceil(), s.height.ceil())
    }
    pub fn measure(&self, text: &str, style: impl Into<TextStyle>) -> Size {
        self.measure_in(text, style, UNLIMITED)
    }

    /// Shortens the middle so that the start and the end (the file name) both stay readable.
    pub fn fit_middle(&self, text: &str, kind: Type, width: f32) -> String {
        let shaped = self.shape(text, kind.clipped(), UNLIMITED);
        let wide = utf16(text);
        let Some(layout) = shaped.layout.as_ref().filter(|_| shaped.width > width && wide.len() >= 5) else {
            return text.into();
        };
        let mut clusters = vec![DWRITE_CLUSTER_METRICS::default(); wide.len()];
        let mut count = 0;
        if unsafe { layout.GetClusterMetrics(Some(&mut clusters), &mut count) }.is_err() {
            return text.into();
        }
        clusters.truncate(count as usize);
        let room = width - self.measure("\u{2026}", kind.clipped()).w;
        // The end matters more than the start: it holds the file name and extension.
        let tail_room = room * 0.6;
        let (mut used, mut tail, mut tail_chars) = (0.0, clusters.len(), 0);
        while tail > 0 && used + clusters[tail - 1].width <= tail_room {
            tail -= 1;
            used += clusters[tail].width;
            tail_chars += usize::from(clusters[tail].length);
        }
        let (mut head, mut head_chars) = (0, 0);
        while head < tail && used + clusters[head].width <= room {
            used += clusters[head].width;
            head_chars += usize::from(clusters[head].length);
            head += 1;
        }
        let part = |s: &[u16]| String::from_utf16_lossy(s);
        part(&wide[..head_chars]) + "\u{2026}" + &part(&wide[wide.len() - tail_chars..])
    }

    pub fn icon(&self, icon: Icon) -> Option<IconGlyph> {
        let (face, ascent) = self.icons.as_ref().filter(|_| icon.is_some())?;
        let index = *self.glyphs.borrow_mut().entry(icon).or_insert_with(|| {
            let find = |icon: Icon| {
                let mut index = 0;
                _ = unsafe { face.GetGlyphIndices(&u32::from(icon.0), 1, &mut index) };
                Some(index).filter(|&index| index != 0)
            };
            find(icon).or_else(|| icon.stand_in().and_then(find)).unwrap_or(0)
        });
        Some(IconGlyph { face: face.clone(), index, ascent: *ascent })
    }

    /// Drops lines that have not been used for a while.
    pub fn end_frame(&self) {
        let frame = self.frame.get() + 1;
        self.frame.set(frame);
        let mut cache = self.cache.borrow_mut();
        // Scrolling a list touches a lot of text once; keep a few seconds' worth and sweep rarely.
        if cache.len() > 3000 {
            cache.retain(|_, s| s.used.get() + 120 >= frame);
        }
        if cache.len() > 12000 {
            cache.clear();
        }
    }
}
