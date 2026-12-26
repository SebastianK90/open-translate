//! The fonts that translations are written in. The fonts inside a PDF only have the
//! characters it uses, so the text is set in similar ones of the system.
use super::{page::Style, truetype};
use anyhow::{Context, Result, ensure};
use pdfium_render::prelude::*;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

/// A font in the document and the width of its characters.
type Font = (PdfFontToken, truetype::Widths);

/// A further font of the system, and the parts of it that are in the document.
struct Further {
    data: Vec<u8>,
    widths: truetype::Widths,
    parts: Vec<Font>,
}

pub(super) struct Fonts {
    /// The replacement for each font of the document.
    usual: HashMap<PathBuf, Font>,
    further: HashMap<(PathBuf, usize), Option<Further>>,
    /// The further fonts for the regular and the bold text of the current page.
    order: [Vec<(PathBuf, usize)>; 2],
}

impl Fonts {
    /// Embeds full Unicode TrueType fonts rather than reuse an incomplete source subset.
    pub(super) fn load(
        document: &mut PdfDocument<'_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Self> {
        let mut paths = BTreeSet::new();
        for page in document.pages().iter() {
            check()?;
            for object in page.objects().iter() {
                check()?;
                if let Some(text) = object.as_text_object() {
                    let font = text.font();
                    let (bold, italic) = font_style(&font);
                    paths.insert(font_path(&font.name(), bold, italic)?);
                }
            }
        }
        let mut usual = HashMap::new();
        for path in paths {
            check()?;
            let widths = truetype::widths(truetype::Font(&std::fs::read(&path)?, 0))
                .context("Invalid PDF font.")?;
            let token = document.fonts_mut().load_true_type_from_file(&path, true)?;
            usual.insert(path, (token, widths));
        }
        Ok(Self {
            usual,
            further: HashMap::new(),
            order: Default::default(),
        })
    }

    /// Prepares the regular or bold text of a page: a character that the replacement font of
    /// one of the `styles` lacks comes from a further font. Each one is added to the document
    /// only once. `texts` is all of the page, which tells its language.
    pub(super) fn complete(
        &mut self,
        document: &mut PdfDocument<'_>,
        bold: bool,
        styles: &[Style],
        written: &str,
        texts: &str,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        self.order[usize::from(bold)].clear();
        let paths: BTreeSet<_> = styles
            .iter()
            .filter(|s| s.bold == bold)
            .map(|s| &s.local_font)
            .collect();
        let mut missing: BTreeSet<char> = written.chars().collect();
        missing.retain(|c| {
            !c.is_control()
                && paths
                    .iter()
                    .any(|path| !self.usual[*path].1.contains_key(c))
        });
        if missing.is_empty() {
            return Ok(());
        }
        for key in further_fonts(texts, bold) {
            check()?;
            let font = self
                .further
                .entry(key.clone())
                .or_insert_with_key(|(path, number)| {
                    let data = std::fs::read(path).ok()?;
                    let widths = truetype::widths(truetype::Font(&data, *number))?;
                    let parts = Vec::new();
                    Some(Further {
                        data,
                        widths,
                        parts,
                    })
                });
            let Some(font) = font else {
                continue;
            };
            let mut new = missing.clone();
            new.retain(|c| font.widths.contains_key(c));
            missing.retain(|c| !new.contains(c));
            new.retain(|c| !font.parts.iter().any(|(_, widths)| widths.contains_key(c)));
            if !new.is_empty()
                && let Some(part) = truetype::subset(truetype::Font(&font.data, key.1), &new)
                && let Some(widths) = truetype::widths(truetype::Font(&part, 0))
            {
                let token = document
                    .fonts_mut()
                    .load_true_type_from_bytes(&part, true)?;
                font.parts.push((token, widths));
            }
            self.order[usize::from(bold)].push(key);
        }
        Ok(())
    }

    /// The first font of a style that has a character.
    pub(super) fn of(&self, style: &Style, c: char) -> Option<&Font> {
        let font = &self.usual[&style.local_font];
        std::iter::once(font)
            .chain(
                self.order[usize::from(style.bold)]
                    .iter()
                    .filter_map(|key| self.further[key].as_ref())
                    .flat_map(|font| &font.parts),
            )
            .find(|(_, widths)| widths.contains_key(&c))
            .or(c.is_whitespace().then_some(font))
    }

    pub(super) fn have(&self, style: &Style, text: &str) -> bool {
        text.chars().all(|c| self.of(style, c).is_some())
    }

    /// The width of a text at the size of its style.
    pub(super) fn measure(&self, style: &Style, text: &str) -> f32 {
        text.chars()
            .filter_map(|c| self.of(style, c)?.1.get(&c))
            .sum::<f32>()
            * style.size.value
            * style.matrix.a()
    }
}

#[cfg(target_os = "windows")]
fn windows_fonts() -> PathBuf {
    PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into())).join("Fonts")
}

/// Noto Sans CJK, which has the characters of Chinese, Japanese and Korean. Every
/// distribution puts it in another folder.
/// shortcut: no other font and none in the home folder, which the PDF process cannot see;
/// ask fontconfig in the app and pass the path on when someone needs it.
#[cfg(not(target_os = "windows"))]
pub(super) fn noto_cjk(weight: &str) -> Option<PathBuf> {
    let name = format!("NotoSansCJK-{weight}.ttc");
    let mut folders = vec![
        PathBuf::from("/usr/local/share/fonts"),
        PathBuf::from("/usr/share/fonts"),
    ];
    while let Some(folder) = folders.pop() {
        let file = folder.join(&name);
        if file.is_file() {
            return Some(file);
        }
        let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
        folders.extend(
            entries
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| entry.path()),
        );
    }
    None
}

/// Whether PDFs can be translated into Chinese, Japanese and Korean.
pub fn has_east_asian_font() -> bool {
    #[cfg(target_os = "windows")]
    return true;
    #[cfg(not(target_os = "windows"))]
    noto_cjk("Regular").is_some()
}

/// Fonts for the characters of a text that the replacement font lacks, the best one first,
/// and which one of the file. Italic fonts often have no Arabic, which has no italic letters.
fn further_fonts(text: &str, bold: bool) -> Vec<(PathBuf, usize)> {
    let upright = font_path("", bold, false).map(|path| (path, 0));
    upright
        .into_iter()
        .chain(east_asian_fonts(text, bold))
        .collect()
}

fn east_asian_fonts(text: &str, bold: bool) -> Vec<(PathBuf, usize)> {
    let count =
        |range: std::ops::RangeInclusive<char>| text.chars().filter(|c| range.contains(c)).count();
    // Chinese and Japanese draw the same characters differently. Japanese text always has
    // kana; Chinese and Korean text can have a Japanese name in it.
    let (han, kana, hangul) = (
        count('\u{4e00}'..='\u{9fff}'),
        count('\u{3040}'..='\u{30ff}'),
        count('\u{ac00}'..='\u{d7a3}'),
    );
    const CHINESE: usize = 0;
    const JAPANESE: usize = 1;
    const KOREAN: usize = 2;
    let order = if hangul > kana.max(han) {
        [KOREAN, CHINESE, JAPANESE]
    } else if 5 * kana > han {
        [JAPANESE, CHINESE, KOREAN]
    } else {
        [CHINESE, JAPANESE, KOREAN]
    };
    #[cfg(target_os = "windows")]
    {
        let names = match bold {
            true => ["msyhbd.ttc", "YuGothB.ttc", "malgunbd.ttf"],
            false => ["msyh.ttc", "YuGothR.ttc", "malgun.ttf"],
        };
        order
            .map(|language| (windows_fonts().join(names[language]), 0))
            .into()
    }
    #[cfg(not(target_os = "windows"))]
    {
        // The file has all characters in the style of each language: Japanese, Korean, Chinese.
        let number = [2, 0, 1][order[0]];
        [bold.then_some("Bold"), Some("Regular")]
            .into_iter()
            .flatten()
            .filter_map(|weight| Some((noto_cjk(weight)?, number)))
            .collect()
    }
}

/// The folder of the AppImage with the fonts of the app.
#[cfg(not(target_os = "windows"))]
pub fn bundled_fonts() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    let usr = program.parent()?.parent()?;
    Some(usr.join("share/fonts/truetype/dejavu"))
}

pub(super) fn font_path(family: &str, bold: bool, italic: bool) -> Result<PathBuf> {
    #[cfg(target_os = "windows")]
    let root = windows_fonts();
    #[cfg(not(target_os = "windows"))]
    let root = {
        bundled_fonts()
            .into_iter()
            .chain([
                PathBuf::from("/usr/share/fonts/truetype/dejavu"),
                PathBuf::from("/usr/share/fonts/TTF"),
            ])
            .find(|p| p.is_dir())
            .unwrap_or_else(|| PathBuf::from("/usr/share/fonts/truetype/dejavu"))
    };
    #[cfg(target_os = "windows")]
    let name = match (family.to_lowercase().as_str(), bold, italic) {
        (f, b, i) if f.contains("arial") || f.contains("helvetica") => match (b, i) {
            (true, true) => "arialbi.ttf",
            (true, false) => "arialbd.ttf",
            (false, true) => "ariali.ttf",
            _ => "arial.ttf",
        },
        (f, b, i) if f.contains("times") => match (b, i) {
            (true, true) => "timesbi.ttf",
            (true, false) => "timesbd.ttf",
            (false, true) => "timesi.ttf",
            _ => "times.ttf",
        },
        (f, b, i) if f.contains("calibri") => match (b, i) {
            (true, true) => "calibriz.ttf",
            (true, false) => "calibrib.ttf",
            (false, true) => "calibrii.ttf",
            _ => "calibri.ttf",
        },
        (_, true, true) => "segoeuiz.ttf",
        (_, true, false) => "segoeuib.ttf",
        (_, false, true) => "segoeuii.ttf",
        _ => "segoeui.ttf",
    };
    #[cfg(not(target_os = "windows"))]
    let _ = family;
    #[cfg(not(target_os = "windows"))]
    let name = match (bold, italic) {
        (true, true) => "DejaVuSans-BoldOblique.ttf",
        (true, false) => "DejaVuSans-Bold.ttf",
        (false, true) => "DejaVuSans-Oblique.ttf",
        _ => "DejaVuSans.ttf",
    };
    let path = root.join(name);
    ensure!(
        path.is_file(),
        "PDF replacement font missing: {}",
        path.display()
    );
    Ok(path)
}

/// Bold and italic of a font. The flags are empty for Type 3 fonts, so the name counts too.
pub(super) fn font_style(font: &PdfFont) -> (bool, bool) {
    let name = font.name().to_lowercase();
    (
        name.contains("bold"),
        font.is_italic() || name.contains("italic") || name.contains("oblique"),
    )
}

/// Firefox and Chrome embed OpenType fonts (Nimbus Roman, the serif font of Linux Mint) as
/// Type 3. PDFium reads a font name only from /BaseFont, which these lack, so bold and
/// italic text looked like regular text. The style from the name in the font descriptor is
/// written over an entry that has no meaning in a Type 3 font; no byte moves, so the
/// cross-reference table stays valid.
/// shortcut: only for uncompressed objects as browsers write them, others need a PDF parser.
pub(super) fn name_type3_fonts(bytes: &mut [u8]) {
    const UNUSED: &[u8] = b"/CIDToGIDMap /Identity";
    fn find(data: &[u8], word: &[u8]) -> Option<usize> {
        data.windows(word.len()).position(|w| w == word)
    }
    // The word after a key: a name or an object number.
    fn value<'a>(object: &'a [u8], key: &[u8]) -> Option<&'a str> {
        let rest = object[find(object, key)? + key.len()..].trim_ascii_start();
        let end = rest.iter().position(|b| b" \r\n\t>".contains(b))?;
        std::str::from_utf8(&rest[..end]).ok()
    }
    if find(bytes, b"/Type3").is_none() {
        return;
    }
    let mut styles = std::collections::HashMap::new();
    let mut fonts = Vec::new();
    let mut start = 0;
    while let Some(length) = find(&bytes[start..], b"endobj") {
        let object = &bytes[start..start + length];
        if let Some(name) = value(object, b"/FontName ") {
            let name = name.to_lowercase();
            let style: &[u8] = match (
                name.contains("bold"),
                name.contains("italic") || name.contains("oblique"),
            ) {
                (true, true) => b"/BaseFont /BoldItalic",
                (true, false) => b"/BaseFont /Bold",
                (false, true) => b"/BaseFont /Italic",
                _ => b"/BaseFont /Regular",
            };
            let number = object.trim_ascii_start().split(|b| *b == b' ').next();
            styles.insert(number.unwrap_or_default().to_vec(), style);
        } else if find(object, b"/Type3").is_some()
            && let Some(at) = find(object, UNUSED)
            && let Some(descriptor) = value(object, b"/FontDescriptor ")
        {
            fonts.push((start + at, descriptor.as_bytes().to_vec()));
        }
        start += length + b"endobj".len();
    }
    for (at, descriptor) in fonts {
        if let Some(style) = styles.get(&descriptor) {
            bytes[at..at + UNUSED.len()].fill(b' ');
            bytes[at..at + style.len()].copy_from_slice(style);
        }
    }
}
