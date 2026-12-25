use anyhow::{Context, Result, ensure};
use pdfium_render::prelude::*;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
mod cff;
mod keep;
mod layout;
mod paragraphs;
mod rtl;
mod truetype;
pub fn library() -> Result<&'static Pdfium> {
    crate::embedded_pdfium::library()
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
fn noto_cjk(weight: &str) -> Option<PathBuf> {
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

fn font_path(family: &str, bold: bool, italic: bool) -> Result<PathBuf> {
    #[cfg(target_os = "windows")]
    let root = windows_fonts();
    #[cfg(not(target_os = "windows"))]
    let root = {
        let bundled = std::env::current_exe().ok().and_then(|p| {
            p.parent()?
                .parent()
                .map(|dir| dir.join("share/fonts/truetype/dejavu"))
        });
        bundled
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
fn font_style(font: &PdfFont) -> (bool, bool) {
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
fn name_type3_fonts(bytes: &mut [u8]) {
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

#[cfg(test)]
pub fn translate(
    bytes: Vec<u8>,
    translator: impl FnMut(&str) -> Result<String>,
) -> Result<Vec<u8>> {
    translate_cancellable(bytes, translator, &mut || Ok(()))
}
pub fn translate_cancellable(
    mut bytes: Vec<u8>,
    mut translator: impl FnMut(&str) -> Result<String>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<u8>> {
    check()?;
    ensure!(bytes.starts_with(b"%PDF-"), "Invalid PDF file.");
    name_type3_fonts(&mut bytes);
    let pdfium = library()?;
    let mut document = pdfium
        .load_pdf_from_byte_vec(bytes, None)
        .context("The PDF could not be opened (it may be encrypted).")?;
    ensure!(
        document.signatures().is_empty(),
        "Signed PDFs are not modified."
    );
    ensure!(
        document.pages().len() <= 500,
        "The PDF has more than 500 pages."
    );
    // Embed full Unicode TrueType fonts rather than reuse an incomplete source subset.
    let mut paths = std::collections::HashSet::new();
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
    type Font = (PdfFontToken, truetype::Widths);
    let mut fonts: HashMap<PathBuf, Font> = HashMap::new();
    // A further font of the system, and the parts of it that are in the document.
    struct Further {
        data: Vec<u8>,
        widths: truetype::Widths,
        parts: Vec<Font>,
    }
    let mut further: HashMap<(PathBuf, usize), Option<Further>> = HashMap::new();
    for path in paths {
        check()?;
        let widths = truetype::widths(truetype::Font(&std::fs::read(&path)?, 0))
            .context("Invalid PDF font.")?;
        let token = document.fonts_mut().load_true_type_from_file(&path, true)?;
        fonts.insert(path, (token, widths));
    }
    let mut count = 0;
    let mut layout_work = 0usize;
    let mut layout_spans = 0usize;
    let mut keep_work = keep::Work::default();
    for page_index in 0..document.pages().len() {
        let mut page = document.pages().get(page_index)?;
        check()?;
        // Write the page content once, not after each of possibly thousands of object edits.
        page.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
        // Do not silently return a partly translated page containing Form XObjects.
        ensure!(
            !page
                .objects()
                .iter()
                .any(|o| o.as_x_object_form_object().is_some()),
            "The PDF contains nested form objects; lossless editing is not supported yet."
        );
        let regions: Vec<_> = page
            .objects()
            .iter()
            .enumerate()
            .filter(|(_, object)| object.as_text_object().is_some())
            .map(|(index, object)| object.bounds().map(|bounds| (index, bounds.to_rect())))
            .collect::<std::result::Result<_, _>>()?;
        let content_right = regions
            .iter()
            .map(|(_, rect)| rect.right().value)
            .fold(0f32, f32::max);
        let units = layout::plan_page(&page, &mut layout_work, check)?;
        // A page without editable text (a picture, a scanned page, text kept only in
        // annotations) stays as it is. Only a document with no such text at all fails.
        if units.is_empty() {
            continue;
        }
        layout_spans += units.iter().map(|unit| unit.spans.len()).sum::<usize>();
        ensure!(layout_spans <= 100_000, "Document too large.");
        // Facts about every unit, read before any object is removed.
        struct Style {
            index: usize,
            members: Vec<usize>,
            // Set again in the replacement font: the parts of several objects.
            local: bool,
            type3: bool,
            bold: bool,
            matrix: PdfMatrix,
            size: PdfPoints,
            original_font: PdfFontToken,
            local_font: PathBuf,
            fill: PdfColor,
            stroke: PdfColor,
            stroke_width: PdfPoints,
            render: PdfPageTextRenderMode,
        }
        // One span of one unit, with its place on the page.
        struct Place {
            unit: usize,
            span: layout::Span,
            translatable: bool,
            horizontal: bool,
            piece: paragraphs::Piece,
        }
        let mut styles = Vec::with_capacity(units.len());
        let mut places = Vec::new();
        for (unit, layout::Unit { members, mut spans }) in units.into_iter().enumerate() {
            check()?;
            let index = members[0];
            let original = page.objects().get(index)?;
            let text = original.as_text_object().unwrap();
            ensure!(
                spans
                    .iter()
                    .all(|span| span.text.chars().count() <= super::MAX_SECTION_CHARS),
                "A PDF text object exceeds 15,000 characters."
            );
            let matrix = text.matrix()?;
            let size = text.unscaled_font_size();
            let horizontal = matrix.b().abs() < 0.0001
                && matrix.c().abs() < 0.0001
                && matrix.a() > 0.
                && matrix.d() > 0.;
            if spans.len() > 1 && horizontal {
                let last = spans.last_mut().unwrap();
                let (left, baseline) =
                    matrix.apply_to_points(PdfPoints::new(last.x), PdfPoints::new(last.y));
                let tolerance = size.value * matrix.d() * 0.4;
                let right = regions
                    .iter()
                    .filter(|(other, rect)| {
                        !members.contains(other)
                            && rect.left().value > left.value + 0.1
                            && rect.bottom().value <= baseline.value + tolerance
                            && rect.top().value >= baseline.value - tolerance
                    })
                    .map(|(_, rect)| rect.left().value)
                    .fold(content_right, f32::min);
                let (right, _) = matrix
                    .invert()
                    .apply_to_points(PdfPoints::new(right), baseline);
                last.available = (right.value - last.x - size.value * 0.3).max(last.width);
            }
            let table_codes = spans.len() > 1
                && spans
                    .iter()
                    .any(|span| span.text.chars().any(|c| c.is_ascii_digit()));
            let font = text.font();
            let (bold, italic) = font_style(&font);
            let local_font = font_path(&font.name(), bold, italic)?;
            for span in spans {
                let (x, y) = matrix.apply_to_points(PdfPoints::new(span.x), PdfPoints::new(span.y));
                let (right, _) = matrix
                    .apply_to_points(PdfPoints::new(span.x + span.width), PdfPoints::new(span.y));
                places.push(Place {
                    unit,
                    translatable: layout::translatable(&span.text, table_codes),
                    horizontal,
                    piece: paragraphs::Piece {
                        // PDFs made with the fonts of Windows name brackets like this.
                        text: span.text.replace('\u{fd3e}', "(").replace('\u{fd3f}', ")"),
                        x: x.value,
                        y: y.value,
                        right: right.value,
                        size: size.value * matrix.d().abs(),
                    },
                    span,
                });
            }
            styles.push(Style {
                index,
                local: members.len() > 1,
                type3: ["Regular", "Bold", "Italic", "BoldItalic"].contains(&font.name().as_str()),
                bold,
                members,
                matrix,
                size,
                original_font: font.token(),
                local_font,
                fill: text.fill_color()?,
                stroke: text.stroke_color()?,
                stroke_width: text.stroke_width()?,
                render: text.render_mode(),
            });
        }
        // Everything about the lines of a page in Arabic is the other way round. So their
        // places are turned, and x grows in the direction of reading.
        let shown: String = places.iter().map(|p| p.span.text.as_str()).collect();
        let source_right = rtl::starts_right(&shown);
        let turned = |[left, bottom, right, top]: [f32; 4]| match source_right {
            true => [-right, bottom, -left, top],
            false => [left, bottom, right, top],
        };
        for place in &mut places {
            place.piece.text = rtl::read(&place.piece.text, source_right);
        }
        let read = |place: &Place| match source_right {
            true => place.piece.clone().turned(),
            false => place.piece.clone(),
        };
        // Horizontal text is translated paragraph by paragraph: a sentence split by
        // links, bold words or font fallbacks is one text for the translator.
        let horizontal: Vec<usize> = (0..places.len())
            .filter(|&i| places[i].horizontal)
            .collect();
        let pieces: Vec<_> = horizontal.iter().map(|&i| read(&places[i])).collect();
        // Thin vertical lines are table cell borders: text does not join across them.
        let walls: Vec<(f32, f32, f32)> = page
            .objects()
            .iter()
            .filter(|object| object.as_path_object().is_some())
            .filter_map(|object| object.bounds().ok())
            .map(|b| b.to_rect())
            .filter(|r| r.width().value <= 2. && r.height().value >= 4.)
            .map(|r| {
                let middle = (r.left().value + r.right().value) / 2.;
                let [x, bottom, _, top] = turned([middle, r.bottom().value, middle, r.top().value]);
                (x, bottom, top)
            })
            .collect();
        // Small graphics can be drawn list bullets.
        let marks: Vec<[f32; 4]> = page
            .objects()
            .iter()
            .filter(|object| object.as_text_object().is_none())
            .filter_map(|object| object.bounds().ok())
            .map(|b| b.to_rect())
            .filter(|r| r.width().value.max(r.height().value) <= 20.)
            .map(|r| turned([r.left(), r.bottom(), r.right(), r.top()].map(|side| side.value)))
            .collect();
        let mut groups: Vec<Vec<Vec<usize>>> = paragraphs::paragraphs(&pieces, &walls, &marks)
            .into_iter()
            .map(|p| {
                p.into_iter()
                    .map(|line| line.into_iter().map(|i| horizontal[i]).collect())
                    .collect()
            })
            .collect();
        groups.extend(
            (0..places.len())
                .filter(|&i| !places[i].horizontal)
                .map(|i| vec![vec![i]]),
        );
        let all: Vec<_> = places.iter().map(read).collect();
        // The unit holding most of a group's characters gives the paragraph its style.
        let main_unit = |group: &[Vec<usize>]| {
            let mut weight = std::collections::HashMap::new();
            for &i in group.iter().flatten() {
                *weight.entry(places[i].unit).or_insert(0) += places[i].span.text.len();
            }
            weight
                .into_iter()
                .max_by_key(|&(unit, w)| (w, std::cmp::Reverse(unit)))
                .unwrap()
                .0
        };
        let look = |u: usize| {
            let f = styles[u].fill;
            (
                &styles[u].local_font,
                [f.red(), f.green(), f.blue(), f.alpha()],
                // Smaller parts (a rank "(3.)", a footnote mark) keep their size.
                (styles[u].size.value * styles[u].matrix.d().abs() * 10.).round() as i32,
            )
        };
        // Clickable link areas and the thin underline paths below them, read before
        // anything moves. A link that wraps over two lines has one area per line.
        struct Link {
            annotations: Vec<usize>,
            uri: Option<String>,
            text: String,
            group: usize,
            line: usize,
            x: f32,
            right: f32,
            y: f32,
            spot: paragraphs::Spot,
            // Bottom and top of the area, relative to the baseline of its text.
            drop: (f32, f32),
            // Bottom (relative to the baseline), height and color of the underline.
            underline: Option<(f32, f32, PdfColor)>,
            // The same for a line that is longer than the area, with its sides [left, bottom,
            // right, top]. Firefox draws the halves of a wrapped link so and cuts them off.
            longer: Vec<([f32; 4], (f32, f32, PdfColor))>,
            candidates: Vec<String>,
        }
        let mut links: Vec<Link> = Vec::new();
        {
            let thin: Vec<(PdfRect, PdfColor)> = page
                .objects()
                .iter()
                .filter_map(|object| {
                    let path = object.as_path_object()?;
                    let rect = object.bounds().ok()?.to_rect();
                    let filled = path.fill_mode().ok()? != PdfPathFillMode::None;
                    let color = if filled {
                        object.fill_color()
                    } else {
                        object.stroke_color()
                    };
                    (rect.height().value <= 2.).then_some((rect, color.ok()?))
                })
                .collect();
            let page_text = page.text()?;
            for (index, annotation) in page.annotations().iter().enumerate() {
                check()?;
                let Some(link) = annotation.as_link_annotation() else {
                    continue;
                };
                let Ok(rect) = annotation.bounds() else {
                    continue;
                };
                let (left, right) = (rect.left().value, rect.right().value);
                let (bottom, top) = (rect.bottom().value, rect.top().value);
                let found = groups.iter().enumerate().find_map(|(g, group)| {
                    group.iter().enumerate().find_map(|(l, line)| {
                        line.iter()
                            .find(|&&i| {
                                let p = &places[i].piece;
                                p.x < right - 0.5
                                    && p.right > left + 0.5
                                    && (bottom - 1. ..=top).contains(&p.y)
                                    && top - bottom <= 2.5 * p.size
                            })
                            .map(|&i| (g, l, all[i].y))
                    })
                });
                let Some((group, line, baseline)) = found else {
                    continue;
                };
                // The middle of the area: neighbors above, below and beside stay out.
                let inset = (top - bottom) / 4.;
                let text = page_text
                    .inside_rect(PdfRect::new(
                        PdfPoints::new(bottom + inset),
                        PdfPoints::new(left + 0.5),
                        PdfPoints::new(top - inset),
                        PdfPoints::new(right - 0.5),
                    ))
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                if !text.chars().any(char::is_alphanumeric) {
                    continue;
                }
                // Before the link are the lines above and the text left of it in its line.
                let lines = &groups[group];
                let mut before: Vec<String> = lines[..line]
                    .iter()
                    .flatten()
                    .map(|&i| all[i].text.clone())
                    .collect();
                let start = &places[lines[line][0]].piece;
                let (from, to) = match source_right {
                    true => (right + 0.5, start.right + 1.),
                    false => (start.x - 1., left - 0.5),
                };
                before.push(page_text.inside_rect(PdfRect::new(
                    PdfPoints::new(bottom + inset),
                    PdfPoints::new(from),
                    PdfPoints::new(top - inset),
                    PdfPoints::new(to),
                )));
                let spot =
                    paragraphs::Spot::new(&paragraphs::text(&all, lines), &before.join(" "), &text);
                let below: Vec<_> = thin
                    .iter()
                    .filter(|(u, _)| u.bottom().value >= bottom - 1. && u.top().value <= top)
                    .collect();
                // The lowest one: the line under the text above can touch the area.
                let lowest = |wanted: &dyn Fn(f32, f32) -> bool| {
                    let lines = below.iter().copied();
                    lines
                        .filter(|(u, _)| wanted(u.left().value, u.right().value))
                        .min_by(|a, b| a.0.bottom().value.total_cmp(&b.0.bottom().value))
                };
                let place = |(u, color): &(PdfRect, PdfColor)| {
                    (u.bottom().value - baseline, u.height().value, *color)
                };
                let underline =
                    lowest(&|start, end| (left..=right).contains(&((start + end) / 2.))).map(place);
                let longer = lowest(&|start, end| {
                    let (start, end) = (start - left, end - right);
                    start <= 1. && end >= -1. && (start < -1. || end > 1.)
                });
                let longer = longer.map(|line| {
                    let sides = [line.0.left(), line.0.bottom(), line.0.right(), line.0.top()];
                    (sides.map(|side| side.value), place(line))
                });
                let uri = link
                    .link()
                    .ok()
                    .and_then(|l| l.action()?.as_uri_action()?.uri().ok());
                links.push(Link {
                    annotations: vec![index],
                    uri,
                    text,
                    group,
                    line,
                    x: left,
                    right,
                    y: baseline,
                    spot,
                    drop: (bottom - baseline, top - baseline),
                    underline,
                    longer: longer.into_iter().collect(),
                    candidates: Vec::new(),
                });
            }
            links.sort_by(|a, b| {
                (a.group, a.line)
                    .cmp(&(b.group, b.line))
                    .then(a.x.total_cmp(&b.x))
            });
            // It is longer where the link goes on: to the right if it does so on a line below,
            // and to the left if it began above. Otherwise it is a table border or a rule.
            let halves: Vec<bool> = links
                .iter()
                .map(|link| {
                    let on = |from: f32, to: f32| {
                        let near = 3. * (link.drop.1 - link.drop.0);
                        let same = links.iter().filter(|other| other.uri == link.uri);
                        same.map(|other| other.y - link.y)
                            .any(|away| from * near < away && away < to * near && away != 0.)
                    };
                    let (left, right) = (link.x, link.right);
                    link.uri.is_some()
                        && link.longer.iter().all(|([start, _, end, _], _)| {
                            (*end <= right + 1. || on(-1., 0.))
                                && (*start >= left - 1. || on(0., 1.))
                        })
                })
                .collect();
            for (link, half) in links.iter_mut().zip(halves) {
                link.longer.retain(|_| half);
                link.underline = link.underline.or(link.longer.first().map(|l| l.1));
            }
            // The two halves of a wrapped link become one link again.
            let mut merged: Vec<Link> = Vec::new();
            for link in links {
                match merged.last_mut() {
                    Some(last)
                        if last.uri.is_some()
                            && last.uri == link.uri
                            && last.group == link.group
                            && last.line + 1 == link.line =>
                    {
                        last.annotations.extend(link.annotations);
                        last.longer.extend(link.longer);
                        match last.text.strip_suffix('-') {
                            Some(start) => last.text = format!("{start}{}", link.text),
                            None => last.text = format!("{} {}", last.text, link.text),
                        }
                        last.line = link.line;
                    }
                    _ => merged.push(link),
                }
            }
            links = merged;
        }
        // Where each found link is after translation: (left, right, baseline) per line.
        type Areas = Vec<(f32, f32, f32)>;
        let mut moves: Vec<(usize, Areas)> = Vec::new();
        // Per group: the translation, or None when nothing changes.
        let mut replaced: Vec<Option<String>> = Vec::with_capacity(groups.len());
        // Per group: parts in another font or color (bold, italic, links), each with its
        // unit, the texts to look for in the translation and its place in the paragraph.
        let mut styled: Vec<Vec<(usize, Vec<String>, paragraphs::Spot)>> =
            Vec::with_capacity(groups.len());
        for (g, group) in groups.iter().enumerate() {
            check()?;
            let source = paragraphs::text(&all, group);
            let single = group.len() == 1 && group[0].len() == 1;
            let translatable = if single {
                places[group[0][0]].translatable
            } else {
                layout::translatable(&source, false)
            };
            styled.push(Vec::new());
            if !translatable {
                replaced.push(None);
                continue;
            }
            count += 1;
            let translated = translator(&source)?;
            ensure!(!translated.trim().is_empty(), "Empty PDF translation.");
            ensure!(
                translated.len() <= super::MAX_TRANSLATION_BYTES,
                "Document too large."
            );
            // Styled parts are collected before the unchanged check: the collecting pass
            // returns every text unchanged and must still see them to batch them.
            if !single {
                let main = look(main_unit(group));
                // Runs of consecutive pieces sharing one look other than the paragraph's.
                let mut runs: Vec<(usize, String, usize, usize)> = Vec::new();
                let mut previous: Option<usize> = None;
                let mut end = 0;
                for line in group {
                    for &i in line {
                        // Where the piece is in the source; one that ends in a removed
                        // hyphen is not found, and the next one is.
                        let words = all[i].text.trim();
                        let found = source[end..].find(words);
                        let start = end + found.unwrap_or(0);
                        if found.is_some() {
                            end = start + words.len();
                        }
                        let unit = places[i].unit;
                        let continues = previous.is_some_and(|p| {
                            look(places[p].unit) == look(unit)
                                && runs.last().is_some_and(|r| r.2 == p)
                        });
                        if look(unit) != main {
                            if continues {
                                let run = runs.last_mut().unwrap();
                                let p = &all[run.2];
                                if all[i].y != p.y || all[i].x - p.right > 0.18 * all[i].size {
                                    run.1.push(' ');
                                }
                                run.1.push_str(&all[i].text);
                                run.2 = i;
                            } else {
                                runs.push((unit, all[i].text.clone(), i, start));
                            }
                        }
                        previous = Some(i);
                    }
                }
                for (unit, text, _, start) in runs {
                    let text = text.trim().to_owned();
                    if text.is_empty() || text == source {
                        continue;
                    }
                    let mut candidates = Vec::new();
                    // A symbol or number (a colored arrow) stays as it is.
                    if text.chars().any(char::is_alphabetic) && layout::translatable(&text, false) {
                        let own = translator(&text)?;
                        check()?;
                        if !own.trim().is_empty() && own.len() <= super::MAX_TRANSLATION_BYTES {
                            candidates.push(own);
                        }
                    }
                    let spot = paragraphs::Spot::new(&source, &source[..start], &text);
                    // Names often stay as they are.
                    candidates.push(text);
                    styled.last_mut().unwrap().push((unit, candidates, spot));
                }
            }
            // Link texts are translated too, to find them again in the translation.
            for link in links.iter_mut().filter(|l| l.group == g) {
                if link.text == source.trim() {
                    link.candidates.push(translated.clone());
                } else if layout::translatable(&link.text, false) {
                    let own = translator(&link.text)?;
                    check()?;
                    if !own.trim().is_empty() && own.len() <= super::MAX_TRANSLATION_BYTES {
                        link.candidates.push(own);
                    }
                }
                link.candidates.push(link.text.clone());
            }
            if translated == source {
                replaced.push(None);
                continue;
            }
            replaced.push(Some(translated));
        }
        // Units with changed text are rebuilt; each changed group is written once, at the
        // first of its units, in the style of the unit holding most of its text.
        let mut owner = vec![None; places.len()];
        for (g, group) in groups.iter().enumerate() {
            for &i in group.iter().flatten() {
                owner[i] = Some(g);
            }
        }
        let mut anchored: Vec<Vec<usize>> = vec![Vec::new(); styles.len()];
        let mut changed_units = vec![false; styles.len()];
        for (g, group) in groups.iter().enumerate() {
            if replaced[g].is_none() {
                continue;
            }
            let units: Vec<usize> = group.iter().flatten().map(|&i| places[i].unit).collect();
            for &u in &units {
                changed_units[u] = true;
            }
            anchored[*units.iter().min_by_key(|&&u| styles[u].index).unwrap()].push(g);
        }
        // An unchanged page is not written at all.
        if replaced.iter().all(Option::is_none) {
            continue;
        }
        // Paragraphs that are now written in the other direction start at the other edge of
        // their column, with their bullet in front. Read before anything on the page changes.
        let texts: String = replaced.iter().flatten().map(String::as_str).collect();
        let mostly_right = rtl::starts_right(&texts);
        let mut fields: Vec<Option<Vec<paragraphs::Field>>> = vec![None; groups.len()];
        let mut moved: HashMap<usize, f32> = HashMap::new();
        let mut moved_objects = std::collections::HashSet::new();
        if source_right || rtl::contains(&texts) {
            let line_box = |line: &Vec<usize>| {
                let right = line.iter().map(|&i| all[i].right).fold(f32::MIN, f32::max);
                let first = &all[line[0]];
                [first.x, right, first.y, first.size]
            };
            let level = groups.iter().filter(|group| places[group[0][0]].horizontal);
            let prose = level.clone().filter(|group| group.len() > 1);
            let prose: Vec<_> = prose.flatten().map(line_box).collect();
            let lines: Vec<_> = level.flatten().map(line_box).collect();
            let objects: Vec<[f32; 4]> = page
                .objects()
                .iter()
                .map(|object| {
                    let b = object.bounds()?.to_rect();
                    let sides = [b.left(), b.bottom(), b.right(), b.top()];
                    Ok(turned(sides.map(|side| side.value)))
                })
                .collect::<Result<_>>()?;
            // The edge of the text on this page.
            let edge = lines.iter().map(|line| line[1]).fold(f32::MIN, f32::max);
            for (g, group) in groups.iter().enumerate() {
                check()?;
                let Some(text) = &replaced[g] else {
                    continue;
                };
                let right = rtl::contains(text) && (mostly_right || rtl::starts_right(text));
                if right == source_right || !places[group[0][0]].horizontal {
                    continue;
                }
                let own: Vec<_> = group.iter().map(line_box).collect();
                // The bullet in front is a text or a small graphic.
                let [start, _, y, size] = own[0];
                let in_front = |right: f32| (-0.1..=3.).contains(&((start - right) / size));
                let text = (0..places.len()).find(|&i| {
                    let p = &all[i];
                    paragraphs::is_bullet(&p.text)
                        && in_front(p.right)
                        && (p.y - y).abs() <= 0.4 * size
                        && places.iter().filter(|p| p.unit == places[i].unit).count() == 1
                });
                let mark = || {
                    objects.iter().enumerate().position(|(n, o)| {
                        let (width, height) = (o[2] - o[0], o[3] - o[1]);
                        in_front(o[2])
                            && width.max(height) <= 0.8 * size
                            && width.min(height) >= 0.12 * size
                            && (y - 0.1 * size..=y + 0.8 * size).contains(&((o[1] + o[3]) / 2.))
                            && !styles.iter().any(|style| style.members.contains(&n))
                    })
                };
                let bullet = match text {
                    Some(i) => Some((
                        [all[i].x, all[i].right],
                        styles[places[i].unit].members.clone(),
                    )),
                    None => mark().map(|n| ([objects[n][0], objects[n][2]], vec![n])),
                };
                let bullet = bullet.filter(|(_, members)| moved_objects.insert(members[0]));
                let item = bullet.is_some();
                let mut lines = paragraphs::fields(&own, item, &prose, &lines, &objects, edge);
                let Some((bullet, members)) = bullet else {
                    fields[g] = Some(lines);
                    continue;
                };
                let away = lines[0].right - bullet[1];
                let away = if source_right { -away } else { away };
                for n in members {
                    page.objects()
                        .get(n)?
                        .translate(PdfPoints::new(away), PdfPoints::ZERO)?;
                }
                if let Some(i) = text {
                    moved.insert(i, away);
                }
                // The line behind the bullet, and those below it that are as far in.
                for (line, own) in lines.iter_mut().zip(&own) {
                    if own[0] > start - 0.5 * size {
                        line.right -= start - bullet[0];
                    }
                    line.free = line.right;
                }
                fields[g] = Some(lines);
            }
        }
        // Text that is set again as it was. Arabic letters get their joined forms back.
        let kept_text = |place: &Place| -> String {
            let text = &place.piece.text;
            if !rtl::contains(text) {
                return place.span.text.clone();
            }
            let line = rtl::Text::new(text, source_right || rtl::starts_right(text));
            line.line(0..text.len())
                .into_iter()
                .map(|(_, c)| c)
                .collect()
        };
        // A character that the replacement font of a style lacks comes from a further font.
        // Each one is added to the document only once.
        let mut order: [Vec<(PathBuf, usize)>; 2] = Default::default();
        for bold in [false, true] {
            let has = |i: usize| styles[places[i].unit].bold == bold;
            let changed = groups
                .iter()
                .zip(&replaced)
                .filter(|(group, _)| group.iter().flatten().any(|&i| has(i)))
                .filter_map(|(_, text)| Some(rtl::written(text.as_deref()?)))
                .collect::<String>();
            let kept = (0..places.len())
                .filter(|&i| {
                    has(i) && (styles[places[i].unit].type3 || styles[places[i].unit].local)
                })
                .map(|i| kept_text(&places[i]))
                .collect::<String>();
            let paths: BTreeSet<_> = styles
                .iter()
                .filter(|s| s.bold == bold)
                .map(|s| &s.local_font)
                .collect();
            let mut missing: BTreeSet<char> = kept.chars().chain(changed.chars()).collect();
            missing.retain(|c| {
                !c.is_control() && paths.iter().any(|path| !fonts[*path].1.contains_key(c))
            });
            if missing.is_empty() {
                continue;
            }
            for key in further_fonts(&texts, bold) {
                check()?;
                let font = further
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
                let Some(Further {
                    data,
                    widths,
                    parts,
                }) = font
                else {
                    continue;
                };
                let mut new = missing.clone();
                new.retain(|c| widths.contains_key(c));
                missing.retain(|c| !new.contains(c));
                new.retain(|c| !parts.iter().any(|(_, widths)| widths.contains_key(c)));
                if !new.is_empty()
                    && let Some(part) = truetype::subset(truetype::Font(data, key.1), &new)
                    && let Some(widths) = truetype::widths(truetype::Font(&part, 0))
                {
                    let token = document
                        .fonts_mut()
                        .load_true_type_from_bytes(&part, true)?;
                    parts.push((token, widths));
                }
                order[usize::from(bold)].push(key);
            }
        }
        let font_of = |style: &Style, c: char| -> Option<&Font> {
            let font = &fonts[&style.local_font];
            std::iter::once(font)
                .chain(
                    order[usize::from(style.bold)]
                        .iter()
                        .filter_map(|key| further[key].as_ref())
                        .flat_map(|font| &font.parts),
                )
                .find(|(_, widths)| widths.contains_key(&c))
                .or(c.is_whitespace().then_some(font))
        };
        // The width of a text at the size of its style.
        let measure = |style: &Style, text: &str| -> f32 {
            text.chars()
                .filter_map(|c| font_of(style, c)?.1.get(&c))
                .sum::<f32>()
                * style.size.value
                * style.matrix.a()
        };
        let original = keep::Original::new(&document, page_index)?;
        // Text in a Type 3 font cannot be written again. Browsers use such fonts for normal
        // text, which is set in the replacement font if that has all of its characters.
        for u in 0..styles.len() {
            let style = &styles[u];
            let known = style.type3
                && places
                    .iter()
                    .filter(|p| p.unit == u)
                    .all(|p| kept_text(p).chars().all(|c| font_of(style, c).is_some()));
            changed_units[u] |= known;
            styles[u].local |= known;
        }
        // One object per font: the characters its font lacks follow in another one.
        let make = |style: &Style,
                    text: &str,
                    local: bool,
                    origin: (f32, f32),
                    room: f32,
                    scale: Option<f32>|
         -> Result<Vec<PdfPageTextObject<'_>>> {
            let mut runs: Vec<(PdfFontToken, String, f32)> = Vec::new();
            if local {
                for c in text.chars() {
                    let (token, widths) = font_of(style, c).context(
                        "The local PDF font does not contain all characters of the target language.",
                    )?;
                    if runs.last().is_none_or(|run| run.0 != *token) {
                        runs.push((*token, String::new(), 0.));
                    }
                    let run = runs.last_mut().unwrap();
                    run.1.push(c);
                    run.2 += widths.get(&c).unwrap_or(&0.) * style.size.value;
                }
            } else {
                runs.push((style.original_font, text.to_owned(), 0.));
            }
            let mut objects = Vec::new();
            for (font, text, _) in &runs {
                let mut object = PdfPageTextObject::new(&document, text, *font, style.size)?;
                object.set_fill_color(style.fill)?;
                object.set_render_mode(style.render)?;
                object.set_stroke_color(style.stroke)?;
                object.set_stroke_width(style.stroke_width)?;
                objects.push(object);
            }
            let width = match &objects[..] {
                [object] => object.bounds()?.width().value,
                _ => runs.iter().map(|run| run.2).sum(),
            };
            let fit = match scale {
                Some(scale) => scale,
                None if local => (room / width.max(0.1)).min(1.0),
                None => 1.,
            };
            // Condense the text to 75 % at most, then make the font smaller. Below 35 %
            // the text may run past its field instead of failing the whole document.
            let condense = fit.max(0.75);
            let shrink = (fit / condense).max(0.35);
            let m = style.matrix;
            let (a, b) = (m.a() * condense * shrink, m.b() * condense * shrink);
            let mut x = 0.;
            for (object, (_, _, advance)) in objects.iter_mut().zip(&runs) {
                object.reset_matrix(PdfMatrix::new(
                    a,
                    b,
                    m.c() * shrink,
                    m.d() * shrink,
                    origin.0 + x * a,
                    origin.1 + x * b,
                ))?;
                x += advance;
            }
            Ok(objects)
        };
        // Units are disjoint, ascending index ranges; work backwards so indices stay valid.
        for u in (0..styles.len()).rev() {
            check()?;
            if !changed_units[u] {
                continue;
            }
            let style = &styles[u];
            let mut objects = Vec::new();
            // Text of this unit outside changed groups is set again as it was.
            for (i, place) in places.iter().enumerate().filter(|(_, p)| p.unit == u) {
                if owner[i].is_some_and(|g| replaced[g].is_some()) {
                    continue;
                }
                let shown = match style.local {
                    true => kept_text(place),
                    false => place.span.text.clone(),
                };
                objects.extend(make(
                    style,
                    &shown,
                    style.local,
                    (place.piece.x + moved.get(&i).unwrap_or(&0.), place.piece.y),
                    place.span.width,
                    None,
                )?);
            }
            for &g in &anchored[u] {
                let group = &groups[g];
                let main = &styles[main_unit(group)];
                let translated = replaced[g].as_deref().unwrap();
                let source = paragraphs::text(&all, group);
                // The styled parts found in the translation, in a font that has their glyphs.
                // A symbol or number is only safe to style when it occurs once.
                let parts: Vec<_> = styled[g]
                    .iter()
                    .filter(|(_, candidates, _)| {
                        let mut letters = candidates.iter().flat_map(|c| c.chars());
                        letters.any(char::is_alphabetic)
                            || paragraphs::count(translated, &candidates[0]) == 1
                    })
                    .collect();
                let words: Vec<_> = parts
                    .iter()
                    .map(|(_, words, spot)| (&words[..], *spot))
                    .collect();
                let (range_units, ranges): (Vec<usize>, Vec<std::ops::Range<usize>>) = parts
                    .iter()
                    .zip(paragraphs::find(&source, translated, &words, true))
                    .filter_map(|((unit, ..), range)| Some((*unit, range?)))
                    .filter(|(unit, range)| {
                        let letters = rtl::written(&translated[range.clone()]);
                        letters
                            .chars()
                            .all(|c| font_of(&styles[*unit], c).is_some())
                    })
                    .unzip();
                let style_of = |token: &paragraphs::Token| {
                    token.style.map_or(main, |s| &styles[range_units[s]])
                };
                // A link is the same occurrence of its words as in the original: the same
                // word may occur elsewhere in the paragraph without being a link.
                let own: Vec<usize> = (0..links.len()).filter(|&n| links[n].group == g).collect();
                let parts: Vec<_> = own
                    .iter()
                    .map(|&n| (&links[n].candidates[..], links[n].spot))
                    .collect();
                let found: Vec<(usize, std::ops::Range<usize>)> = own
                    .into_iter()
                    .zip(paragraphs::find(&source, translated, &parts, false))
                    .filter_map(|(n, range)| Some((n, range?)))
                    .collect();
                let first = &places[group[0][0]];
                let from_right = (source_right || rtl::contains(translated))
                    .then(|| rtl::Text::new(translated, fields[g].is_some() != source_right));
                if let Some(text) = from_right.as_ref().filter(|_| first.horizontal) {
                    let tokens = paragraphs::tokens(translated, &ranges);
                    let width: Vec<f32> = tokens
                        .iter()
                        .map(|t| {
                            let word = rtl::written(&translated[t.start..t.end]);
                            measure(style_of(t), &word)
                        })
                        .collect();
                    let space: Vec<f32> =
                        tokens.iter().map(|t| measure(style_of(t), " ")).collect();
                    let mut lines = fields[g].clone().unwrap_or_else(|| {
                        // Such as a sentence from left to right with a few Arabic words.
                        let rooms = paragraphs::rooms(&all, group).into_iter().zip(group);
                        let field = |(room, line): (f32, &Vec<usize>)| {
                            let (left, y) = (all[line[0]].x, all[line[0]].y);
                            let free = left + first.span.available * main.matrix.a();
                            let (right, centered) = (left + room, false);
                            paragraphs::Field {
                                left,
                                right,
                                centered,
                                free,
                                y,
                            }
                        };
                        rooms.map(field).collect()
                    });
                    if let [line] = &mut lines[..] {
                        let gaps = tokens.iter().zip(&space).filter(|(t, _)| t.spaced);
                        let whole = width.iter().sum::<f32>() + gaps.map(|(_, w)| w).sum::<f32>();
                        line.right = line.right.max((line.left + whole).min(line.free));
                    }
                    let rooms: Vec<f32> = lines.iter().map(|l| l.right - l.left).collect();
                    let (words, scale) = paragraphs::fill(&tokens, &width, &space, &rooms, 0.26);
                    let mut areas: Vec<Areas> = vec![Vec::new(); found.len()];
                    for (line, range) in lines.iter().zip(words) {
                        if range.is_empty() {
                            continue;
                        }
                        let line_text = tokens[range.start].start..tokens[range.end - 1].end;
                        // From left to right on the page, each with its style and width.
                        let characters: Vec<_> = text
                            .line(line_text)
                            .into_iter()
                            .map(|(at, c)| {
                                let range = ranges.iter().position(|r| r.contains(&at));
                                let unit = range.map(|n| range_units[n]);
                                let style = unit.map_or(main, |u| &styles[u]);
                                let width = measure(style, c.encode_utf8(&mut [0; 4])) * scale;
                                (at, c, unit, width)
                            })
                            .collect();
                        let total: f32 = characters.iter().map(|c| c.3).sum();
                        let start = match fields[g] {
                            _ if line.centered => {
                                line.left + ((line.right - line.left - total) / 2.).max(0.)
                            }
                            Some(_) => line.right - total,
                            None => line.left,
                        };
                        let mut x = if source_right { -start - total } else { start };
                        for run in characters.chunk_by(|a, b| a.2 == b.2) {
                            let style = run[0].2.map_or(main, |u| &styles[u]);
                            let shown: String = run.iter().map(|c| c.1).collect();
                            let origin = (x, line.y);
                            objects.extend(make(style, &shown, true, origin, 0., Some(scale))?);
                            for (at, _, _, width) in run {
                                let links = found.iter().zip(&mut areas);
                                for (_, areas) in links.filter(|((_, r), _)| r.contains(at)) {
                                    match areas.last_mut() {
                                        Some(area)
                                            if area.2 == line.y && (x - area.1).abs() < 0.01 =>
                                        {
                                            area.1 = x + width;
                                        }
                                        _ => areas.push((x, x + width, line.y)),
                                    }
                                }
                                x += width;
                            }
                        }
                    }
                    let links = found.into_iter().map(|(n, _)| n).zip(areas);
                    moves.extend(links.filter(|(_, areas)| !areas.is_empty()));
                    continue;
                }
                if group.len() == 1 && group[0].len() == 1 {
                    // Turned text only gets its letters and their order.
                    let shown = from_right.map(|text| {
                        let line = text.line(0..translated.len());
                        line.into_iter().map(|(_, c)| c).collect::<String>()
                    });
                    let translated = shown.as_deref().unwrap_or(translated);
                    let made = make(
                        main,
                        translated,
                        true,
                        (first.piece.x, first.piece.y),
                        first.span.available,
                        None,
                    )?;
                    // A link lies at its share of the width.
                    let (Some(first_part), Some(last_part)) = (made.first(), made.last()) else {
                        continue;
                    };
                    let left = first_part.bounds()?.left().value;
                    let width = last_part.bounds()?.right().value - left;
                    let unit = width / measure(main, translated).max(0.1);
                    let found = found.into_iter().filter(|_| shown.is_none());
                    for (n, range) in found {
                        let to = |end: usize| left + measure(main, &translated[..end]) * unit;
                        moves.push((n, vec![(to(range.start), to(range.end), first.piece.y)]));
                    }
                    objects.extend(made);
                    continue;
                }
                // Set the paragraph like a text editor: measured words, lines filled left
                // to right, one scale for all lines so they look alike.
                let tokens = paragraphs::tokens(translated, &ranges);
                let width: Vec<f32> = tokens
                    .iter()
                    .map(|t| measure(style_of(t), &translated[t.start..t.end]))
                    .collect();
                let space: Vec<f32> = tokens.iter().map(|t| measure(style_of(t), " ")).collect();
                let rooms = paragraphs::rooms(&all, group);
                // 26 % is the smallest size the single-line rule reaches (75 % x 35 %).
                let (lines, scale) = paragraphs::fill(&tokens, &width, &space, &rooms, 0.26);
                // Where each token starts, and the baseline of its line.
                let mut at = vec![(0f32, 0f32); tokens.len()];
                for (line, range) in group.iter().zip(lines) {
                    let first = &places[line[0]];
                    let mut x = first.piece.x;
                    // Consecutive tokens of one style form one text object.
                    let mut segment: Option<(usize, f32, String)> = None;
                    for i in range {
                        let token = &tokens[i];
                        let gap = if token.spaced && segment.is_some() {
                            space[i]
                        } else {
                            0.
                        };
                        let key = token.style.map_or(usize::MAX, |s| range_units[s]);
                        match &mut segment {
                            Some((k, _, text)) if *k == key => {
                                if gap > 0. {
                                    text.push(' ');
                                }
                            }
                            _ => {
                                if let Some((k, start, text)) = segment.take() {
                                    let style = if k == usize::MAX { main } else { &styles[k] };
                                    objects.extend(make(
                                        style,
                                        &text,
                                        true,
                                        (start, first.piece.y),
                                        0.,
                                        Some(scale),
                                    )?);
                                }
                                segment = Some((key, x + gap * scale, String::new()));
                            }
                        }
                        segment
                            .as_mut()
                            .unwrap()
                            .2
                            .push_str(&translated[token.start..token.end]);
                        at[i] = (x + gap * scale, first.piece.y);
                        x += (gap + width[i]) * scale;
                    }
                    if let Some((k, start, text)) = segment {
                        let style = if k == usize::MAX { main } else { &styles[k] };
                        objects.extend(make(
                            style,
                            &text,
                            true,
                            (start, first.piece.y),
                            0.,
                            Some(scale),
                        )?);
                    }
                }
                for (n, range) in found {
                    let mut areas: Vec<(f32, f32, f32)> = Vec::new();
                    for (i, token) in tokens.iter().enumerate() {
                        if token.start >= range.end || range.start >= token.end {
                            continue;
                        }
                        let part = |to: usize| {
                            measure(style_of(token), &translated[token.start..to]) * scale
                        };
                        let left = at[i].0 + part(range.start.max(token.start));
                        let right = at[i].0 + part(range.end.min(token.end));
                        match areas.last_mut() {
                            Some(area) if area.2 == at[i].1 => area.1 = right,
                            _ => areas.push((left, right, at[i].1)),
                        }
                    }
                    if !areas.is_empty() {
                        moves.push((n, areas));
                    }
                }
            }
            for &member in style.members.iter().rev() {
                page.objects_mut().remove_object_at_index(member)?;
            }
            // Keep paint order: appending would move text above later graphics.
            for object in objects.into_iter().rev() {
                page.objects_mut()
                    .insert_object_at_index(style.index, object.into())?;
            }
        }
        // Link underlines (also under raised footnote marks) are separate thin paths. Under
        // text that was set anew they would mark the wrong words, so those within changed
        // lines are removed. Wider rules (such as under headings) stay.
        let changed_lines: Vec<(f32, f32, f32, f32)> = groups
            .iter()
            .zip(&replaced)
            .filter(|(_, lines)| lines.is_some())
            .flat_map(|(group, _)| group.iter())
            .map(|line| {
                let pieces = line.iter().map(|&i| &places[i].piece);
                let left = pieces.clone().map(|p| p.x).fold(f32::MAX, f32::min);
                let right = pieces.clone().map(|p| p.right).fold(f32::MIN, f32::max);
                let size = pieces.map(|p| p.size).fold(0., f32::max);
                (left, right, all[line[0]].y, size)
            })
            .collect();
        let underlines: Vec<usize> = page
            .objects()
            .iter()
            .enumerate()
            .filter(|(_, object)| object.as_path_object().is_some())
            .filter_map(|(index, object)| Some((index, object.bounds().ok()?.to_rect())))
            .filter(|(_, rect)| {
                let (left, right) = (rect.left().value, rect.right().value);
                let (bottom, top) = (rect.bottom().value, rect.top().value);
                let longer = links.iter().filter(|link| replaced[link.group].is_some());
                let same = |(sides, _): &([f32; 4], _)| *sides == [left, bottom, right, top];
                longer.flat_map(|link| &link.longer).any(same)
                    || changed_lines.iter().any(|&(x, end, y, size)| {
                        top - bottom <= 0.15 * size + 0.5
                            && left >= x - 1.
                            && right <= end + 1.
                            && bottom >= y - 0.4 * size
                            && top <= y + 0.5 * size
                    })
            })
            .map(|(index, _)| index)
            .collect();
        for index in underlines.into_iter().rev() {
            page.objects_mut().remove_object_at_index(index)?;
        }
        // Found links get their underline and their clickable area at the new place.
        for (n, mut areas) in moves {
            let link = &links[n];
            if let Some((offset, height, color)) = link.underline {
                for &(left, right, y) in &areas {
                    page.objects_mut().create_path_object_rect(
                        PdfRect::new(
                            PdfPoints::new(y + offset),
                            PdfPoints::new(left),
                            PdfPoints::new(y + offset + height),
                            PdfPoints::new(right),
                        ),
                        None,
                        None,
                        Some(color),
                    )?;
                }
            }
            // shortcut: no new link areas are created (PDFium gives them a visible border),
            // so a link that now wraps over more lines than before is clickable on its
            // widest parts only; create areas once the border can be set to none.
            areas.sort_by(|a, b| (b.1 - b.0).total_cmp(&(a.1 - a.0)));
            for (k, &index) in link.annotations.iter().enumerate() {
                // A link that needs fewer lines than before keeps its spare areas empty.
                let (left, right, y) = match areas.get(k) {
                    Some(&area) => area,
                    None => (areas[0].0, areas[0].0, areas[0].2),
                };
                page.annotations().get(index)?.set_bounds(PdfRect::new(
                    PdfPoints::new(y + link.drop.0),
                    PdfPoints::new(left),
                    PdfPoints::new(y + link.drop.1),
                    PdfPoints::new(right),
                ))?;
            }
        }
        original.write(&document, page_index, &mut page, &mut keep_work, check)?;
    }
    ensure!(
        count > 0,
        "The PDF contains no editable text. Scanned PDFs need layout OCR and are not supported yet."
    );
    Ok(document.save_to_bytes()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Requires embedded PDFium and replacement fonts"]
    fn subset_cid_fonts_keep_untranslated_numeric_rows_visible() -> Result<()> {
        let pdfium = library()?;
        let input = include_bytes!("../../tests/fixtures/pdf-positioned-cid-cells.pdf").to_vec();
        let output = translate(input.clone(), |source| {
            Ok(match source {
                "Green tea" => "Vihreä tee",
                "Product" => "Tuote",
                _ => source,
            }
            .to_owned())
        })?;
        fn ink(pdfium: &Pdfium, bytes: Vec<u8>) -> Result<usize> {
            let doc = pdfium.load_pdf_from_byte_vec(bytes, None)?;
            let page = doc.pages().get(0)?;
            let bitmap =
                page.render_with_config(&PdfRenderConfig::new().set_target_size(595, 842))?;
            let pixels = bitmap.as_raw_bytes();
            let mut count = 0;
            for y in 158..180 {
                for x in 295..490 {
                    let at = (y * bitmap.width() as usize + x) * 4;
                    if pixels[at..at + 3].iter().all(|v| *v < 180) {
                        count += 1;
                    }
                }
            }
            Ok(count)
        }
        let before = ink(pdfium, input)?;
        let after = ink(pdfium, output)?;
        assert!(before > 40);
        assert!(
            after * 10 >= before * 8,
            "unchanged numeric row disappeared: {before} → {after}"
        );
        Ok(())
    }
    #[test]
    #[ignore = "Requires embedded PDFium and replacement fonts"]
    fn positioned_table_cells_keep_columns_and_numeric_values() -> Result<()> {
        let pdfium = library()?;
        let input = include_bytes!("../../tests/fixtures/pdf-positioned-cells.pdf").to_vec();
        let mut calls = Vec::new();
        let output = translate(input, |source| {
            calls.push(source.to_string());
            ensure!(
                !source.contains("12.50"),
                "numeric cells must not be sent for translation"
            );
            Ok(match source {
                "Product" => "Tuote",
                "Quantity" => "Määrä",
                "VAT" => "ALV",
                "Unit price" => "Yksikköhinta",
                "Total" => "Yhteensä",
                "Green tea" => "Vihreä tee",
                _ => anyhow::bail!("Unexpected combined cell: {source}"),
            }
            .into())
        })?;
        assert_eq!(calls.len(), 6);
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        let text = page.text()?;
        for (value, x, right) in [
            ("2", 300., 340.),
            ("B", 350., 400.),
            ("12.50 EUR", 420., 500.),
            ("25.00 EUR", 510., 580.),
        ] {
            let region = PdfRect::new(
                PdfPoints::new(690.),
                PdfPoints::new(x - 1.),
                PdfPoints::new(710.),
                PdfPoints::new(right),
            );
            assert_eq!(
                text.inside_rect(region).trim(),
                value,
                "cell {value} moved into another column"
            );
            assert!(
                text.chars()
                    .iter()
                    .any(|c| c.unicode_char() == value.chars().next()
                        && c.origin_x().is_ok_and(|v| (v.value - x).abs() < 0.1)
                        && c.origin_y().is_ok_and(|v| (v.value - 700.).abs() < 0.1)),
                "cell {value} origin moved"
            );
        }
        assert!(
            text.all()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .contains("Vihreä tee"),
            "Translated cell text: {:?}",
            text.all()
        );
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement fonts"]
    fn overlapping_objects_with_identical_matrices_keep_separate_text() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        {
            let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
            for value in ["Hello", "World"] {
                page.objects_mut().create_text_object(
                    PdfPoints::new(50.),
                    PdfPoints::new(700.),
                    value,
                    font,
                    PdfPoints::new(18.),
                )?;
            }
        }
        let mut calls = Vec::new();
        let output = translate(doc.save_to_bytes()?, |source| {
            calls.push(source.to_string());
            Ok(match source {
                "Hello" => "Hallo",
                "World" => "Welt",
                _ => anyhow::bail!("Objects merged"),
            }
            .into())
        })?;
        calls.sort();
        assert_eq!(calls, ["Hello", "World"]);
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        // PDFium's page extractor may suppress overlapping output glyphs. Check
        // independent ownership before translation and separate objects afterward.
        assert_eq!(page.objects().len(), 2);
        for object in page.objects().iter() {
            let matrix = object.as_text_object().unwrap().matrix()?;
            assert!((matrix.e() - 50.).abs() < 0.1);
            assert!((matrix.f() - 700.).abs() < 0.1);
        }
        Ok(())
    }

    #[test]
    #[ignore = "Local private PDF inspection; requires OPEN_TRANSLATE_PDF_INSPECT and OPEN_TRANSLATE_PDF_JSON"]
    fn inspect_private_pdf_objects() -> Result<()> {
        let bytes = std::fs::read(std::env::var("OPEN_TRANSLATE_PDF_INSPECT")?)?;
        let pdfium = library()?;
        let doc = pdfium.load_pdf_from_byte_vec(bytes, None)?;
        let mut pages = Vec::new();
        for page in doc.pages().iter() {
            let text_page = page.text()?;
            let mut objects = Vec::new();
            for (index, object) in page.objects().iter().enumerate() {
                if let Some(text) = object.as_text_object() {
                    let matrix = text.matrix()?;
                    let mut chars = Vec::new();
                    for c in text.chars(&text_page)?.iter() {
                        let (x, y) = matrix
                            .invert()
                            .apply_to_points(c.origin_x()?, c.origin_y()?);
                        let bounds = c.loose_bounds()?.transform(matrix.invert());
                        chars.push(serde_json::json!({"c":c.unicode_char(),"x":x.value,"y":y.value,"right":bounds.right().value,"generated":c.is_generated()?}));
                    }
                    let color = text.fill_color()?;
                    objects.push(serde_json::json!({"index":index,"text":text.text(),"matrix":[matrix.a(),matrix.b(),matrix.c(),matrix.d(),matrix.e(),matrix.f()],"font":text.font().name(),"size":text.unscaled_font_size().value,"mode":format!("{:?}",text.render_mode()),"color":[color.red(),color.green(),color.blue(),color.alpha()],"chars":chars}));
                }
            }
            pages.push(objects);
        }
        std::fs::write(
            std::env::var("OPEN_TRANSLATE_PDF_JSON")?,
            serde_json::to_vec_pretty(&pages)?,
        )?;
        Ok(())
    }

    #[test]
    #[ignore = "Local PDF replay; requires explicit OPEN_TRANSLATE_PDF_INPUT/OUTPUT/CALLS; never uses a network provider"]
    fn replay_private_pdf_with_local_translations() -> Result<()> {
        let bytes = std::fs::read(std::env::var("OPEN_TRANSLATE_PDF_INPUT")?)?;
        let translations: Option<std::collections::HashMap<String, String>> =
            std::env::var("OPEN_TRANSLATE_PDF_TRANSLATIONS")
                .ok()
                .map(|path| -> Result<_> { Ok(serde_json::from_slice(&std::fs::read(path)?)?) })
                .transpose()?;
        let mut calls = Vec::new();
        let result = translate(bytes, |source| {
            calls.push(source.to_owned());
            match &translations {
                Some(values) => values
                    .get(source)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("Missing local translation fixture")),
                None => Ok(source.to_owned()),
            }
        });
        std::fs::write(
            std::env::var("OPEN_TRANSLATE_PDF_CALLS")?,
            serde_json::to_vec_pretty(&calls)?,
        )?;
        std::fs::write(std::env::var("OPEN_TRANSLATE_PDF_OUTPUT")?, result?)?;
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn pdf_translation_preserves_text_and_graphics_paint_order() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        {
            let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
            page.objects_mut().create_text_object(
                PdfPoints::new(50.),
                PdfPoints::new(700.),
                "First",
                font,
                PdfPoints::new(18.),
            )?;
            page.objects_mut().create_path_object_rect(
                PdfRect::new(
                    PdfPoints::new(690.),
                    PdfPoints::new(40.),
                    PdfPoints::new(730.),
                    PdfPoints::new(140.),
                ),
                None,
                None,
                Some(PdfColor::WHITE),
            )?;
            page.objects_mut().create_text_object(
                PdfPoints::new(50.),
                PdfPoints::new(650.),
                "Second",
                font,
                PdfPoints::new(18.),
            )?;
        }
        let output = translate(doc.save_to_bytes()?, |text| Ok(format!("T{text}")))?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        let objects: Vec<_> = page
            .objects()
            .iter()
            .map(|object| {
                object
                    .as_text_object()
                    .map(|text| text.text())
                    .unwrap_or_else(|| "[path]".into())
            })
            .collect();
        assert_eq!(objects, ["TFirst", "[path]", "TSecond"]);
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn pdf_translation_preserves_invisible_and_stroked_text() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        {
            let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
            for (y, mode) in [
                (700., PdfPageTextRenderMode::Invisible),
                (650., PdfPageTextRenderMode::StrokedUnfilled),
            ] {
                let mut text = page.objects_mut().create_text_object(
                    PdfPoints::new(50.),
                    PdfPoints::new(y),
                    "Hello",
                    font,
                    PdfPoints::new(18.),
                )?;
                text.as_text_object_mut().unwrap().set_render_mode(mode)?;
                text.set_stroke_color(PdfColor::RED)?;
                text.set_stroke_width(PdfPoints::new(2.))?;
            }
            page.regenerate_content()?;
        }
        let output = translate(doc.save_to_bytes()?, |_| Ok("Hallo".to_string()))?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        let hidden = page.objects().get(0)?;
        assert_eq!(
            hidden.as_text_object().unwrap().render_mode(),
            PdfPageTextRenderMode::Invisible
        );
        let stroked = page.objects().get(1)?;
        assert_eq!(
            stroked.as_text_object().unwrap().render_mode(),
            PdfPageTextRenderMode::StrokedUnfilled
        );
        let color = stroked.stroke_color()?;
        assert_eq!((color.red(), color.green(), color.blue()), (255, 0, 0));
        assert!((stroked.stroke_width()?.value - 2.).abs() < 0.01);
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn picture_pages_stay_unchanged_while_text_pages_are_translated() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        let picture = PdfPageImageObject::new_from_jpeg_reader(
            &doc,
            std::io::Cursor::new(include_bytes!("../../tests/fixtures/pixel.jpg")),
        )?;
        let mut cover = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
        cover.objects_mut().add_image_object(picture)?;
        // A page number is text, but nothing to translate.
        cover.objects_mut().create_text_object(
            PdfPoints::new(290.),
            PdfPoints::new(30.),
            "1",
            font,
            PdfPoints::new(10.),
        )?;
        drop(cover);
        let mut body = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
        body.objects_mut().create_text_object(
            PdfPoints::new(50.),
            PdfPoints::new(700.),
            "Hallo Welt",
            font,
            PdfPoints::new(18.),
        )?;
        drop(body);
        let output = translate(doc.save_to_bytes()?, |text| {
            assert_eq!(text, "Hallo Welt");
            Ok("Hello world".into())
        })?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let cover = read.pages().get(0)?;
        assert!(
            cover
                .objects()
                .iter()
                .any(|o| o.as_image_object().is_some())
        );
        assert_eq!(cover.text()?.all().trim(), "1");
        // Windows fonts extract the space as a no-break space.
        let body = read.pages().get(1)?.text()?.all().replace('\u{a0}', " ");
        assert!(body.contains("Hello world"), "{body:?}");
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn unchanged_glyph_runs_never_need_the_replacement_font() -> Result<()> {
        // A Japanese browser PDF: the replacement fonts (DejaVu, Segoe UI) have no
        // Japanese glyphs, which must not matter while nothing is replaced.
        let Some(path) = [
            "/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf",
            "/usr/share/fonts/truetype/fonts-japanese-gothic.ttf",
        ]
        .into_iter()
        .find(|p| std::path::Path::new(p).is_file()) else {
            eprintln!("skipped: no Japanese TrueType font installed");
            return Ok(());
        };
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().load_true_type_from_file(path, true)?;
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
        let mut x = 50.;
        for c in "日本語の文章です".chars() {
            let object = page.objects_mut().create_text_object(
                PdfPoints::new(x),
                PdfPoints::new(700.),
                c.to_string(),
                font,
                PdfPoints::new(18.),
            )?;
            x = object.bounds()?.right().value;
        }
        drop(page);
        let input = doc.save_to_bytes()?;
        let mut seen = Vec::new();
        let output = translate(input, |text| {
            seen.push(text.to_owned());
            Ok(text.to_owned())
        })?;
        assert_eq!(seen, ["日本語の文章です"]);
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        assert_eq!(read.pages().get(0)?.objects().len(), 8);
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn browser_pdfs_with_one_object_per_glyph_translate_whole_lines() -> Result<()> {
        // Firefox and Chrome print every glyph as its own text object.
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
        let mut x = 50.;
        for c in "Guten Tag 2026".chars() {
            if c != ' ' {
                let object = page.objects_mut().create_text_object(
                    PdfPoints::new(x),
                    PdfPoints::new(700.),
                    c.to_string(),
                    font,
                    PdfPoints::new(18.),
                )?;
                x = object.bounds()?.right().value;
            } else {
                x += 5.;
            }
        }
        // A separate column far to the right stays its own request.
        page.objects_mut().create_text_object(
            PdfPoints::new(400.),
            PdfPoints::new(700.),
            "Preis",
            font,
            PdfPoints::new(18.),
        )?;
        drop(page);
        let input = doc.save_to_bytes()?;
        // The collecting pass of document translation: unchanged lines keep their
        // original glyph objects and never touch the replacement font.
        let same = translate(input.clone(), |text| Ok(text.to_owned()))?;
        let objects = |bytes: Vec<u8>| -> Result<usize> {
            Ok(pdfium
                .load_pdf_from_byte_vec(bytes, None)?
                .pages()
                .get(0)?
                .objects()
                .len())
        };
        assert_eq!(objects(same)?, objects(input.clone())?);
        let mut calls = Vec::new();
        let output = translate(input, |text| {
            calls.push(text.to_owned());
            Ok(match text {
                "Guten Tag 2026" => "Dzień dobry 2026",
                "Preis" => "Cena",
                other => other,
            }
            .into())
        })?;
        assert_eq!(calls, ["Guten Tag 2026", "Preis"]);
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let text = read.pages().get(0)?.text()?.all();
        // Windows fonts extract other separators; compare letters and digits only.
        let plain: String = text.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        assert!(plain.contains("dobry2026"), "{text:?}");
        assert!(
            plain.contains("Cena") && !plain.contains("Guten"),
            "{text:?}"
        );
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn a_font_reduced_to_some_characters_draws_them_the_same() -> Result<()> {
        // É is put together from two glyphs. Two parts of one font are on the same page.
        let arial = font_path("Arial", false, false)?;
        #[cfg_attr(target_os = "windows", allow(unused_mut))]
        let mut cases = vec![(arial, ["ÉA", "(½) x"], 0)];
        // The outlines of this font are converted, which moves lines by less than a pixel.
        #[cfg(not(target_os = "windows"))]
        cases.push((
            noto_cjk("Regular").context("Noto Sans CJK is missing.")?,
            ["語く", "국 中"],
            80,
        ));
        let pdfium = library()?;
        for (path, texts, tolerance) in cases {
            let full = std::fs::read(path)?;
            let font = truetype::Font(&full, 0);
            let parts = texts.map(|text| truetype::subset(font, &text.chars().collect()).unwrap());
            for (part, text) in parts.iter().zip(texts) {
                assert!(part.len() < full.len() / 4, "{}", part.len());
                let widths = truetype::widths(truetype::Font(part, 0)).unwrap();
                assert_eq!(widths.len(), text.chars().count());
            }
            let mut pictures = Vec::new();
            for fonts in [[&full, &full], [&parts[0], &parts[1]]] {
                let mut doc = pdfium.create_new_pdf()?;
                let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
                for ((font, text), y) in fonts.into_iter().zip(texts).zip([700., 600.]) {
                    let token = doc.fonts_mut().load_true_type_from_bytes(font, true)?;
                    page.objects_mut().create_text_object(
                        PdfPoints::new(50.),
                        PdfPoints::new(y),
                        text,
                        token,
                        PdfPoints::new(40.),
                    )?;
                }
                drop(page);
                let read = pdfium.load_pdf_from_byte_vec(doc.save_to_bytes()?, None)?;
                let page = read.pages().get(0)?;
                let picture =
                    page.render_with_config(&PdfRenderConfig::new().set_target_width(800))?;
                pictures.push((picture.as_raw_bytes(), page.text()?.all()));
            }
            assert!(pictures[0].0.iter().any(|v| *v < 100));
            let difference = std::iter::zip(&pictures[0].0, &pictures[1].0)
                .map(|(a, b)| a.abs_diff(*b))
                .max();
            assert!(difference <= Some(tolerance), "{texts:?}: {difference:?}");
            let read = &pictures[1].1;
            assert!(texts.iter().all(|text| read.contains(text)), "{read:?}");
        }
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and fonts for Chinese, Japanese and Korean"]
    fn chinese_japanese_and_korean_translations_use_fonts_of_the_system() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let regular = doc.fonts_mut().helvetica();
        let bold = doc.fonts_mut().helvetica_bold();
        for lines in [
            &[
                (700., "The first line of a paragraph about Rust", regular),
                (680., "goes on in the second line (2026).", regular),
                (600., "A bold title", bold),
            ][..],
            // A page with some characters of the first one and some new ones.
            &[(700., "Second page", regular)],
        ] {
            let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
            for (y, text, font) in lines {
                page.objects_mut().create_text_object(
                    PdfPoints::new(50.),
                    PdfPoints::new(*y),
                    text,
                    *font,
                    PdfPoints::new(16.),
                )?;
            }
        }
        let input = doc.save_to_bytes()?;
        let usual = translate(input.clone(), |text| Ok(text.to_uppercase()))?.len();
        for texts in [
            [
                "这是关于Rust的段落的第一行，它在第二行继续，这里有足够的文字来换行（2026年）。",
                "粗体标题",
                "第二页有新的内容",
            ],
            [
                "これはRustについての段落の最初の行で、二行目に続きます。改行に十分な長さです（2026年）。",
                "太字の見出し",
                "二ページ目の新しい内容",
            ],
            [
                "이것은 Rust에 대한 단락의 첫 번째 줄이며 두 번째 줄에서 계속됩니다 (2026).",
                "굵은 제목",
                "두 번째 페이지의 새 내용",
            ],
        ] {
            let output = translate(input.clone(), |text| {
                Ok(match &text[..3] {
                    "The" => texts[0],
                    "A b" => texts[1],
                    _ => texts[2],
                }
                .into())
            })?;
            // Only the characters in use are added, not a whole font of 10 to 20 MB.
            let added = output.len().saturating_sub(usual);
            assert!(added < 200_000, "{texts:?}: {added}");
            // Every character is drawn, and "Rust" stays in the usual font.
            let read = pdfium.load_pdf_from_byte_vec(output, None)?;
            let mut written = String::new();
            for page in read.pages().iter() {
                written.push_str(&page.text()?.all());
                let picture =
                    page.render_with_config(&PdfRenderConfig::new().set_target_width(1190))?;
                let (pixels, row) = (picture.as_raw_bytes(), 4 * picture.width() as usize);
                let scale = picture.width() as f32 / page.width().value;
                let mut names = BTreeSet::new();
                for object in page.objects().iter() {
                    let text = object.as_text_object().unwrap();
                    names.insert(text.font().name());
                    let bounds = object.bounds()?.to_rect();
                    let top = ((page.height() - bounds.top()).value * scale) as usize;
                    let bottom = ((page.height() - bounds.bottom()).value * scale) as usize;
                    let (left, right) = (
                        (bounds.left().value * scale) as usize,
                        (bounds.right().value * scale) as usize,
                    );
                    let ink = (top..bottom)
                        .flat_map(|y| &pixels[y * row + 4 * left..y * row + 4 * right])
                        .any(|v| *v < 128);
                    assert!(ink || text.text().trim().is_empty(), "{:?}", text.text());
                }
                assert!(names.iter().any(|name| name.contains('+')), "{names:?}");
            }
            let plain = |text: &str| text.split_whitespace().collect::<String>();
            for text in texts {
                assert!(plain(&written).contains(&plain(text)), "{text}: {written}");
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn arabic_is_written_from_right_to_left_and_read_again() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let regular = doc.fonts_mut().helvetica();
        let bold = doc.fonts_mut().helvetica_bold();
        let italic = doc.fonts_mut().helvetica_oblique();
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
        for (x, y, text, font) in [
            (50., 760., "A bold title", bold),
            (
                50.,
                700.,
                "The first line of a paragraph about the city",
                regular,
            ),
            (
                50.,
                684.,
                "of Berlin goes on in the second line (1949)",
                regular,
            ),
            (50., 668., "and ends in the third one.", regular),
            (50., 640., "Words in italics", italic),
            (54., 610., "\u{2022}", bold),
            (66., 610., "An item", regular),
            (54., 594., "\u{2022}", bold),
            (66., 594., "Another item", regular),
        ] {
            page.objects_mut().create_text_object(
                PdfPoints::new(x),
                PdfPoints::new(y),
                text,
                font,
                PdfPoints::new(12.),
            )?;
        }
        drop(page);
        let paragraph = "السطر الأول من فقرة عن مدينة Berlin يستمر في السطر الثاني (1949) ثم ينتهي في السطر الثالث، وهو لا يزال قصيرا.";
        let texts = [
            ("A bold", "عنوان عريض"),
            ("The", paragraph),
            ("Words", "كلمات مائلة"),
            ("An item", "بند أول"),
            ("Another", "البند الآخر"),
        ];
        let output = translate(doc.save_to_bytes()?, |text| {
            let found = texts.iter().find(|(start, _)| text.starts_with(start));
            Ok(found.map_or(text, |(_, arabic)| arabic).to_owned())
        })?;
        let read = pdfium.load_pdf_from_byte_vec(output.clone(), None)?;
        let page = read.pages().get(0)?;
        // The fonts of Windows give a space the name of the one that does not break.
        let plain = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        // All lines end at the right edge of the paragraph, the items after their bullets.
        let mut ends: std::collections::BTreeMap<i32, (f32, String)> = Default::default();
        let picture = page.render_with_config(&PdfRenderConfig::new().set_target_width(1190))?;
        let (pixels, row) = (picture.as_raw_bytes(), 4 * picture.width() as usize);
        let scale = picture.width() as f32 / page.width().value;
        for object in page.objects().iter() {
            let text = object.as_text_object().unwrap();
            let (y, bounds) = (text.matrix()?.f() as i32, object.bounds()?.to_rect());
            let right = bounds.right().value;
            if ends.get(&y).is_none_or(|end| end.0 < right) {
                ends.insert(y, (right, text.text()));
            }
            let at = |side: f32| (side * scale) as usize;
            let height = page.height().value;
            let ink = (at(height - bounds.top().value)..at(height - bounds.bottom().value))
                .flat_map(|y| {
                    &pixels[y * row + 4 * at(bounds.left().value)
                        ..y * row + 4 * at(bounds.right().value)]
                })
                .any(|v| *v < 128);
            assert!(ink || text.text().trim().is_empty(), "{:?}", text.text());
        }
        for y in [760, 684, 610, 594] {
            assert!((ends[&y].0 - ends[&700].0).abs() < 3., "{y}: {ends:?}");
        }
        assert!([610, 594].iter().all(|y| ends[y].1.trim() == "\u{2022}"));
        // Joined letters are narrower than single ones, and the first is on the right.
        let title = texts[0].1;
        let data = std::fs::read(font_path("Helvetica", true, false)?)?;
        let widths = truetype::widths(truetype::Font(&data, 0)).unwrap();
        let single: f32 = title.chars().map(|c| 12. * widths[&c]).sum();
        let objects = page.objects();
        let object = objects.iter().find(|o| {
            o.as_text_object()
                .is_some_and(|text| plain(&text.text()) == title)
        });
        assert!(object.unwrap().bounds()?.width().value < 0.9 * single);
        let page_text = page.text()?;
        let line = page_text.chars();
        let place = |c| {
            line.iter()
                .find(|a| a.unicode_char() == Some(c))
                .unwrap()
                .origin_x()
        };
        assert!(place('ع')? > place('و')? && place('و')? > place('ض')?);
        // The app can read its own Arabic PDF, and German text starts on the left again.
        let mut calls = Vec::new();
        let back = translate(output, |text| {
            calls.push(plain(text));
            Ok("Deutscher Text".into())
        })?;
        for (_, text) in texts {
            assert!(calls.iter().any(|call| call == text), "{text}: {calls:?}");
        }
        let read = pdfium.load_pdf_from_byte_vec(back, None)?;
        for object in read.pages().get(0)?.objects().iter() {
            let bounds = object.bounds()?.to_rect();
            let blank = bounds.width().value < 0.1;
            assert!(
                blank || (45. ..80.).contains(&bounds.left().value),
                "{bounds:?}"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn bold_words_keep_their_font_in_translated_paragraphs() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let regular = doc.fonts_mut().helvetica();
        let bold = doc.fonts_mut().helvetica_bold();
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
        let mut x = 50.;
        for (text, font) in [
            ("Die", regular),
            ("Volksfront", bold),
            ("ist eine Partei", regular),
        ] {
            let object = page.objects_mut().create_text_object(
                PdfPoints::new(x),
                PdfPoints::new(700.),
                text,
                font,
                PdfPoints::new(12.),
            )?;
            x = object.bounds()?.right().value + 3.;
        }
        drop(page);
        let input = doc.save_to_bytes()?;
        // The collecting pass sees the bold part too, so it is batched with the rest.
        let mut seen = Vec::new();
        translate(input.clone(), |text| {
            seen.push(text.to_owned());
            Ok(text.to_owned())
        })?;
        assert_eq!(seen, ["Die Volksfront ist eine Partei", "Volksfront"]);
        let output = translate(input, |text| Ok(text.to_uppercase()))?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        let mut styled = Vec::new();
        for object in page.objects().iter() {
            if let Some(text) = object.as_text_object() {
                let name = text.font().name().to_lowercase();
                styled.push((
                    text.text().trim().replace('\u{a0}', " "),
                    name.contains("bold"),
                ));
            }
        }
        assert!(styled.contains(&("VOLKSFRONT".into(), true)), "{styled:?}");
        assert!(
            styled.iter().any(|(t, b)| t.starts_with("DIE") && !b),
            "{styled:?}"
        );
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn type3_fonts_of_browser_pdfs_keep_bold_and_italic() -> Result<()> {
        // Firefox and Chrome embed OpenType fonts (Nimbus Roman on Linux Mint) as Type 3,
        // with the name only in the descriptor and the same weight for all of them.
        let mut input = String::from(
            "%PDF-1.4\n1 0 obj\n<</Type /Catalog\n/Pages 2 0 R>>\nendobj\n\
             2 0 obj\n<</Type /Pages\n/Kids [3 0 R]\n/Count 1>>\nendobj\n\
             3 0 obj\n<</Type /Page\n/Parent 2 0 R\n/MediaBox [0 0 595 842]\n/Contents 4 0 R\n\
             /Resources <</Font <</F10 10 0 R\n/F20 20 0 R\n/F30 30 0 R>>>>>>\nendobj\n",
        );
        let stream = |number: usize, data: &str| {
            format!(
                "{number} 0 obj\n<</Length {}>> stream\n{data}\nendstream\nendobj\n",
                data.len()
            )
        };
        let mut content = String::new();
        let mut x = 50;
        for (font, text) in [
            (10, "Erst dann kam"),
            (20, "Teutschland"),
            (10, "neben dem"),
            (30, "Reich"),
            (10, "in Gebrauch"),
        ] {
            content += &format!("BT /F{font} 12 Tf {x} 700 Td ({text}) Tj ET\n");
            x += 6 * (text.len() + 1);
        }
        content += "BT /F10 12 Tf 50 600 Td (47 11) Tj ET\n";
        input += &stream(4, &content);
        input += &stream(5, "500 0 0 0 450 700 d1 0 0 450 700 re f");
        input += &stream(
            6,
            "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
             1 begincodespacerange <00> <FF> endcodespacerange\n\
             1 beginbfrange <20> <7E> <0020> endbfrange\n\
             endcmap end end",
        );
        for (number, name) in [(10, "Regular"), (20, "Bold"), (30, "Italic")] {
            input += &format!(
                "{number} 0 obj\n<</Type /Font\n/Subtype /Type3\n/FontMatrix [.001 0 0 .001 0 0]\n\
                 /FirstChar 32\n/LastChar 126\n/FontBBox [0 0 450 700]\n/CIDToGIDMap /Identity\n\
                 /ToUnicode 6 0 R\n/FontDescriptor {} 0 R\n/Widths [{}]\n\
                 /Encoding <</Type /Encoding\n/Differences [32{}]>>\n/CharProcs <</g0 5 0 R>>>>\nendobj\n\
                 {} 0 obj\n<</Type /FontDescriptor\n/FontWeight 400\n\
                 /FontName /AAAAAA+NimbusRoman-{name}\n/Flags 4>>\nendobj\n",
                number + 1,
                "500 ".repeat(95),
                " /g0".repeat(95),
                number + 1,
            );
        }
        input += "trailer\n<</Size 32\n/Root 1 0 R>>\nstartxref\n0\n%%EOF\n";
        let output = translate(input.into_bytes(), |text| Ok(text.to_uppercase()))?;
        let read = library()?.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        let styled: Vec<_> = page
            .objects()
            .iter()
            .filter_map(|object| {
                let text = object.as_text_object()?;
                Some((text.text().trim().to_owned(), font_style(&text.font())))
            })
            .collect();
        for (text, style) in [
            ("ERST", (false, false)),
            ("TEUTSCHLAND", (true, false)),
            ("NEBEN", (false, false)),
            ("REICH", (false, true)),
        ] {
            assert!(
                styled
                    .iter()
                    .any(|(t, s)| t.starts_with(text) && *s == style),
                "{text}: {styled:?}"
            );
        }
        // PDFium cannot write Type 3 text, so what is not translated must be set again too.
        assert!(styled.iter().any(|(t, _)| t == "47 11"), "{styled:?}");
        Ok(())
    }
    #[test]
    #[ignore = "Requires embedded PDFium and replacement fonts"]
    fn everything_pdfium_cannot_write_stays_visible() -> Result<()> {
        let stream = |number: usize, entries: &str, data: &str| {
            let length = data.len();
            format!(
                "{number} 0 obj\n<<{entries} /Length {length}>> stream\n{data}\nendstream\nendobj\n"
            )
        };
        let shading = |color: &str, from: &str, to: &str| {
            format!(
                "<</ShadingType 2 /ColorSpace /{color} /Coords [50 0 250 0] /Extend [true true]\
                 /Function <</FunctionType 2 /Domain [0 1] /C0 [{from}] /C1 [{to}] /N 1>>>>"
            )
        };
        let tiles = "0 0 10 10 re f 10 10 10 10 re f";
        let document = |content: &str, page: &str| -> Vec<u8> {
            let mut pdf = String::from(
                "%PDF-1.7\n1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n\
                 2 0 obj\n<</Type /Pages /Kids [3 0 R] /Count 1>>\nendobj\n",
            );
            pdf += &format!(
                "3 0 obj\n<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] {page} /Contents 4 0 R\
                 /Resources <</Font <</F1 5 0 R /T3 6 0 R>> /Shading <</S 8 0 R>>\
                 /Pattern <</P 9 0 R /T 10 0 R /U 11 0 R>> /ExtGState <</M 12 0 R /H 13 0 R>>\
                 /ColorSpace <</CU [/Pattern /DeviceRGB] /Spot [/Separation /Spot /DeviceCMYK\
                 <</FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 1 1 0] /N 1>>]>>>>>>\nendobj\n\
                 5 0 obj\n<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>\nendobj\n\
                 6 0 obj\n<</Type /Font /Subtype /Type3 /FontBBox [0 0 750 750]\
                 /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs <</sq 7 0 R>> /FirstChar 97 /LastChar 97\
                 /Encoding <</Type /Encoding /Differences [97 /sq]>> /Widths [1000]>>\nendobj\n\
                 8 0 obj\n{}\nendobj\n9 0 obj\n<</PatternType 2 /Shading 8 0 R>>\nendobj\n\
                 12 0 obj\n<</SMask <</S /Luminosity /G 14 0 R>>>>\nendobj\n\
                 13 0 obj\n<</ca 0.5>>\nendobj\n",
                shading("DeviceRGB", "1 0 0", "0 0 1"),
            );
            pdf += &stream(
                4,
                "",
                &format!("{content}\nBT /F1 12 Tf 0 g 50 250 Td (Farbe) Tj ET"),
            );
            pdf += &stream(7, "", "1000 0 0 0 750 750 d1 0 0 750 750 re f");
            let tile = "/PatternType 1 /TilingType 1 /BBox [0 0 20 20] /XStep 20 /YStep 20";
            let colors = "1 0 0 rg 0 0 10 10 re f 0 1 0 rg 10 10 10 10 re f";
            pdf += &stream(10, &format!("{tile} /PaintType 1 /Resources <<>>"), colors);
            pdf += &stream(11, &format!("{tile} /PaintType 2 /Resources <<>>"), tiles);
            let mask = shading("DeviceGray", "0", "1");
            let group = "/Type /XObject /Subtype /Form /BBox [0 0 300 300]\
                         /Group <</S /Transparency /CS /DeviceGray>>";
            let group = format!("{group} /Resources <</Shading <</S {mask}>>>>");
            pdf += &stream(14, &group, "/S sh");
            pdf += "trailer\n<</Size 15 /Root 1 0 R>>\nstartxref\n0\n%%EOF\n";
            pdf.into_bytes()
        };
        let pdfium = library()?;
        // Mean colors of small squares, which blurred edges do not change much, without the
        // squares around the translated word.
        let draw = |pdf: Vec<u8>, turned: bool| -> Result<Vec<[i32; 3]>> {
            let read = pdfium.load_pdf_from_byte_vec(pdf, None)?;
            let page = read.pages().get(0)?;
            let bitmap =
                page.render_with_config(&PdfRenderConfig::new().scale_page_by_factor(1.))?;
            let (width, height) = (bitmap.width() as usize, bitmap.height() as usize);
            let pixels = bitmap.as_rgba_bytes();
            let mut squares = Vec::new();
            for (y, x) in (0..height / 5).flat_map(|y| (0..width / 5).map(move |x| (y, x))) {
                // Turned by 90 degrees, the word at the top is on the right.
                if if turned { x > 40 } else { y < 20 } {
                    continue;
                }
                let mut sum = [0; 3];
                for at in (0..25).map(|n| ((y * 5 + n / 5) * width + x * 5 + n % 5) * 4) {
                    for (sum, value) in sum.iter_mut().zip(&pixels[at..]) {
                        *sum += i32::from(*value);
                    }
                }
                squares.push(sum.map(|sum| sum / 25));
            }
            Ok(squares)
        };
        let area = "50 50 200 60 re f";
        for (name, content) in [
            ("gradient", format!("/Pattern cs /P scn {area}")),
            (
                "gradient line",
                "/Pattern CS /P SCN 12 w 60 60 180 40 re S".into(),
            ),
            ("tiles", format!("/Pattern cs /T scn {area}")),
            ("hatching", format!("/CU cs 0 0 1 /U scn {area}")),
            ("shading", "q 50 50 200 60 re W n /S sh Q".into()),
            (
                "inline image",
                "q 200 0 0 60 50 50 cm BI /W 2 /H 1 /BPC 8 /CS /RGB /F /AHx ID ff000000ff00> EI Q"
                    .into(),
            ),
            ("soft mask", format!("q /M gs 0 0 1 rg {area} Q")),
            (
                "half transparent mask",
                format!("q /H gs /M gs 0 0 1 rg {area} Q"),
            ),
            ("print color", format!("0.9 0.2 0 0.1 k {area}")),
            ("light print gray", format!("0 0 0 0.25 k {area}")),
            ("spot color", format!("/Spot cs 0.7 scn {area}")),
            (
                "symbol font",
                "BT 0 0 1 rg /T3 40 Tf 50 60 Td (aaa) Tj ET".into(),
            ),
            (
                "print color text",
                "BT 0 1 1 0 k /F1 40 Tf 50 60 Td (123) Tj ET".into(),
            ),
            (
                "gradient text",
                "BT /Pattern cs /P scn /F1 40 Tf 50 60 Td (123) Tj ET".into(),
            ),
            (
                "text as cutter",
                format!("q BT /F1 40 Tf 7 Tr 50 60 Td (123) Tj ET 0 1 0 rg {area} Q"),
            ),
        ] {
            for page in ["", "/Rotate 90", "/CropBox [20 20 290 290]"] {
                let input = document(&content, page);
                let output = translate(input.clone(), |text| {
                    Ok(if text == "Farbe" { "Color" } else { text }.into())
                })?;
                let turned = page.contains("Rotate");
                let (before, after) = (draw(input, turned)?, draw(output, turned)?);
                let painted = before.iter().filter(|color| **color != [255; 3]).count();
                assert!(painted > 30, "{name} {page}: nothing to compare");
                let different = before
                    .iter()
                    .zip(&after)
                    .filter(|(a, b)| (0..3).any(|c| (a[c] - b[c]).abs() > 60))
                    .count();
                assert!(
                    different * 20 <= painted,
                    "{name} {page}: {different} of {painted} squares differ"
                );
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn links_and_their_underlines_follow_the_translated_words() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
        let (mut x, mut link) = (50., (0., 0.));
        for text in ["Die Stadt Berlin und", "Berlin", "sind bekannt"] {
            let object = page.objects_mut().create_text_object(
                PdfPoints::new(x),
                PdfPoints::new(700.),
                text,
                font,
                PdfPoints::new(12.),
            )?;
            let right = object.bounds()?.right().value;
            if text == "Berlin" {
                link = (x, right);
            }
            // Wide enough to read as a space with any font metrics.
            x = right + 5.;
        }
        let area = |bottom: f32, top: f32| {
            PdfRect::new(
                PdfPoints::new(bottom),
                PdfPoints::new(link.0),
                PdfPoints::new(top),
                PdfPoints::new(link.1),
            )
        };
        page.objects_mut().create_path_object_rect(
            area(697., 697.75),
            None,
            None,
            Some(PdfColor::new(170, 170, 170, 255)),
        )?;
        page.annotations_mut()
            .create_link_annotation("https://example.org/berlin")?
            .set_bounds(area(697., 712.))?;
        drop(page);
        // The text in front of the link changes, so the link moves; the second "Berlin"
        // is the link, not the first.
        let output = translate(doc.save_to_bytes()?, |text| {
            Ok(match text {
                "Berlin" => "Berlin".into(),
                other => other.replace("Die Stadt", "Das schöne große Dorf"),
            })
        })?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        let bounds = page.annotations().get(0)?.bounds()?;
        // Everything before the link, including the first "Berlin", is left of it.
        let before = page.text()?.inside_rect(PdfRect::new(
            bounds.bottom(),
            PdfPoints::new(0.),
            bounds.top(),
            bounds.left(),
        ));
        assert!(
            before.contains("Berlin") && before.contains("und"),
            "{before:?} {bounds:?}"
        );
        let inside = page.text()?.inside_rect(PdfRect::new(
            bounds.bottom() + PdfPoints::new(4.),
            bounds.left() + PdfPoints::new(0.5),
            bounds.top() - PdfPoints::new(4.),
            bounds.right() - PdfPoints::new(0.5),
        ));
        assert_eq!(inside.trim(), "Berlin");
        let underlines: Vec<_> = page
            .objects()
            .iter()
            .filter(|o| o.as_path_object().is_some())
            .map(|o| o.bounds().map(|b| b.to_rect()))
            .collect::<std::result::Result<_, _>>()?;
        assert_eq!(underlines.len(), 1);
        assert!(
            (underlines[0].left().value - bounds.left().value).abs() < 0.5
                && (underlines[0].right().value - bounds.right().value).abs() < 0.5,
            "{underlines:?} {bounds:?}"
        );
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn pdf_translation_keeps_numeric_pages_without_rejecting_the_document() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        for source in ["2026", "Hello"] {
            let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
            page.objects_mut().create_text_object(
                PdfPoints::new(50.),
                PdfPoints::new(700.),
                source,
                font,
                PdfPoints::new(18.),
            )?;
        }
        let output = translate(doc.save_to_bytes()?, |text| {
            assert_eq!(text, "Hello");
            Ok("Hallo".into())
        })?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        assert_eq!(read.pages().len(), 2);
        assert_eq!(read.pages().get(0)?.text()?.all().trim(), "2026");
        assert_eq!(read.pages().get(1)?.text()?.all().trim(), "Hallo");
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn rotated_pdf_text_shrinks_a_translation_that_exceeds_its_baseline() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        {
            let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
            let mut text = page.objects_mut().create_text_object(
                PdfPoints::ZERO,
                PdfPoints::ZERO,
                "Hello",
                font,
                PdfPoints::new(18.),
            )?;
            text.reset_matrix(PdfMatrix::new(0., 1., -1., 0., 100., 100.))?;
            page.regenerate_content()?;
        }
        let bytes = doc.save_to_bytes()?;
        let output = translate(bytes.clone(), |_| Ok("Hallo".to_string()))?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        let object = page.objects().get(0)?;
        let matrix = object.matrix()?;
        assert_eq!(object.as_text_object().unwrap().text(), "Hallo");
        assert!(matrix.a().abs() < 0.001 && matrix.b() > 0.5);
        assert!((matrix.c() + 1.).abs() < 0.001 && matrix.d().abs() < 0.001);
        // A much longer translation is condensed and set smaller, never rejected.
        let output = translate(bytes, |_| Ok("Hello Hello Hello Hello Hello Hello".into()))?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        let object = page.objects().get(0)?;
        let matrix = object.matrix()?;
        // Windows fonts extract the spaces as no-break spaces.
        assert_eq!(
            object
                .as_text_object()
                .unwrap()
                .text()
                .replace('\u{a0}', " "),
            "Hello Hello Hello Hello Hello Hello"
        );
        // Rotated by 90°: b scales along the baseline, c across it.
        assert!(matrix.b() < 0.75 && matrix.b() > 0.2, "{matrix:?}");
        assert!(-matrix.c() < 1. && -matrix.c() >= 0.35, "{matrix:?}");
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn pdf_roundtrip_preserves_page_and_graphics_and_translates_unicode() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        {
            let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
            page.objects_mut().create_text_object(
                PdfPoints::new(50.),
                PdfPoints::new(700.),
                "Hello world",
                font,
                PdfPoints::new(18.),
            )?;
            page.objects_mut().create_path_object_rect(
                PdfRect::new(
                    PdfPoints::new(100.),
                    PdfPoints::new(50.),
                    PdfPoints::new(150.),
                    PdfPoints::new(300.),
                ),
                Some(PdfColor::BLUE),
                Some(PdfPoints::new(1.)),
                Some(PdfColor::GREEN),
            )?;
        }
        let input = doc.save_to_bytes()?;
        let output = translate(input, |text| {
            assert_eq!(text, "Hello world");
            Ok("Grüße světe".into())
        })?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        assert_eq!(page.width(), PdfPagePaperSize::a4().width());
        assert!(
            page.text()?.all().split_whitespace().collect::<Vec<_>>() == ["Grüße", "světe"],
            "Actual text: {:?}",
            page.text()?.all()
        );
        assert_eq!(
            page.objects()
                .iter()
                .filter(|o| o.as_path_object().is_some())
                .count(),
            1
        );
        let text = page
            .objects()
            .iter()
            .find(|o| o.as_text_object().is_some())
            .unwrap();
        let m = text.matrix()?;
        assert!((m.e() - 50.).abs() < 0.01);
        assert!((m.f() - 700.).abs() < 0.01);
        Ok(())
    }
}
