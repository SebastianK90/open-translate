//! Recover independently positioned runs without flattening PDF table columns.
use anyhow::{Result, ensure};
use pdfium_render::prelude::*;
use std::collections::{HashMap, HashSet};

#[derive(Debug)]
pub(super) struct Span {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub available: f32,
}

fn spans(
    object: &PdfPageTextObject<'_>,
    page: &PdfPageText<'_>,
    arabic: bool,
) -> Result<Vec<Span>> {
    let chars = page.chars_for_object(object)?;
    build_spans(object, chars.iter().map(Ok), arabic)
}

fn matrix_key(matrix: PdfMatrix) -> [u32; 6] {
    [
        matrix.a(),
        matrix.b(),
        matrix.c(),
        matrix.d(),
        matrix.e(),
        matrix.f(),
    ]
    .map(f32::to_bits)
}

/// One or more consecutive text objects translated together. Browsers (Firefox,
/// Chrome) print every glyph as its own object, which alone cannot be translated.
#[derive(Debug)]
pub(super) struct Unit {
    pub members: Vec<usize>,
    pub spans: Vec<Span>,
}

/// Same-line neighbour that continues a run: same font, size, colour and
/// horizontal matrix, on the same baseline, starting where the previous one ends.
fn continues(previous: &PdfPageTextObject<'_>, next: &PdfPageTextObject<'_>) -> Result<bool> {
    let (a, b) = (previous.matrix()?, next.matrix()?);
    let size = previous.unscaled_font_size().value.abs().max(1.) * a.d().abs();
    let same = |x: f32, y: f32| (x - y).abs() <= 0.001 * x.abs().max(1.);
    if !(a.b() == 0. && a.c() == 0. && b.b() == 0. && b.c() == 0. && a.a() > 0. && a.d() > 0.)
        || !(same(a.a(), b.a()) && same(a.d(), b.d()))
        || previous.unscaled_font_size() != next.unscaled_font_size()
        || previous.font().name() != next.font().name()
        || previous.fill_color()?.to_hex() != next.fill_color()?.to_hex()
        || previous.render_mode() != next.render_mode()
        || (a.f() - b.f()).abs() > size * 0.4
    {
        return Ok(false);
    }
    let gap = next.bounds()?.left().value - previous.bounds()?.right().value;
    Ok(gap > -size * 0.5 && gap < size * 0.9)
}

pub(super) fn plan_page(
    page: &PdfPage<'_>,
    work: &mut usize,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<Unit>> {
    let text = page.text()?;
    let all = text.chars();
    *work = work.saturating_add(all.len());
    ensure!(*work <= 20_000_000, "Document too large.");
    let mut owners: HashMap<[u32; 6], Option<usize>> = HashMap::new();
    for (index, object) in page.objects().iter().enumerate() {
        if let Some(object) = object.as_text_object() {
            owners
                .entry(matrix_key(object.matrix()?))
                .and_modify(|owner| *owner = None)
                .or_insert(Some(index));
        }
    }
    // Objects that share a matrix need exact per-object ownership; never merge them.
    let unique = |object: &PdfPageTextObject<'_>| -> Result<bool> {
        Ok(owners[&matrix_key(object.matrix()?)].is_some())
    };
    let objects = page.objects();
    let mut runs: Vec<Vec<usize>> = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        if index % 256 == 0 {
            check()?;
        }
        let Some(current) = object.as_text_object() else {
            continue;
        };
        if let Some(run) = runs.last_mut()
            && *run.last().unwrap() + 1 == index
            && unique(current)?
        {
            let previous = objects.get(index - 1)?;
            let previous = previous.as_text_object().unwrap();
            if unique(previous)? && continues(previous, current)? {
                run.push(index);
                continue;
            }
        }
        runs.push(vec![index]);
    }
    let arabic = all
        .iter()
        .any(|c| c.unicode_char().is_some_and(super::rtl::from_right));
    let wanted: HashSet<usize> = runs.iter().flatten().copied().collect();
    let mut grouped: HashMap<usize, Vec<usize>> = HashMap::new();
    for (n, character) in all.iter().enumerate() {
        if n % 256 == 0 {
            check()?;
        }
        if character.is_generated()? {
            continue;
        }
        let owner = match character.text_object() {
            Ok(owner) => owner,
            Err(_) if character.unicode_char().is_some_and(char::is_whitespace) => continue,
            Err(error) => return Err(error.into()),
        };
        if let Some(Some(index)) = owners.get(&matrix_key(owner.matrix()?))
            && wanted.contains(index)
        {
            grouped.entry(*index).or_default().push(character.index());
        }
    }
    let mut result = Vec::new();
    for members in runs {
        check()?;
        let object = page.objects().get(members[0])?;
        let object = object.as_text_object().unwrap();
        let spans = if unique(object)? {
            // Positions are taken relative to the first object; members share a, b, c, d.
            let selected: Vec<_> = members
                .iter()
                .flat_map(|index| grouped.remove(index).unwrap_or_default())
                .collect();
            build_spans(object, selected.into_iter().map(|i| all.get(i)), arabic)?
        } else {
            // Overlapping objects may share a matrix; use exact ownership there.
            *work = work.saturating_add(all.len());
            ensure!(*work <= 20_000_000, "Document too large.");
            spans(object, &text, arabic)?
        };
        if !spans.is_empty() {
            result.push(Unit { members, spans });
        }
    }
    Ok(result)
}

#[derive(Clone, Copy)]
pub(super) struct Placed {
    c: char,
    x: f32,
    y: f32,
    right: f32,
}

/// Programs write Arabic text into a PDF in the order of reading or in that of the page.
/// Here it always gets the order of the page, and plain letters instead of joined forms.
fn left_to_right(characters: Vec<Placed>, size: f32) -> Vec<Placed> {
    let mut out: Vec<Placed> = Vec::new();
    for line in characters.chunk_by(|a, b| (a.y - b.y).abs() <= size * 0.4) {
        let start = out.len();
        for p in line {
            for c in super::rtl::letters(p.c) {
                out.push(Placed { c, ..*p });
            }
        }
        // Some programs give a space the place of the letter behind it. Both letters of the
        // sign "lam and alef" have its place, and lam is read first.
        let order = |p: &Placed| (!p.c.is_whitespace(), p.c == 'ل');
        out[start..].sort_by(|a, b| a.x.total_cmp(&b.x).then(order(a).cmp(&order(b))));
    }
    out
}

/// All characters of a page with their places on it.
pub(super) fn characters(page: &PdfPageText<'_>) -> Vec<Placed> {
    let place = |character: PdfPageTextChar<'_>| {
        let c = character.unicode_char().filter(|c| !c.is_control())?;
        Some(Placed {
            c,
            x: character.origin_x().ok()?.value,
            y: character.origin_y().ok()?.value,
            right: character.loose_bounds().ok()?.right().value,
        })
    };
    page.chars().iter().filter_map(place).collect()
}

/// Arabic text in an area, in the order of reading. PDFium mixes up its words when each
/// letter is an object of its own.
pub(super) fn arabic_inside(characters: &[Placed], [left, bottom, right, top]: [f32; 4]) -> String {
    let inside = characters.iter().filter(|p| {
        let middle = (p.x + p.right) / 2.;
        (left..right).contains(&middle) && (bottom..top).contains(&p.y)
    });
    let size = top - bottom;
    let mut shown = String::new();
    let mut end = f32::MAX;
    for p in left_to_right(inside.copied().collect(), size) {
        if p.x - end > 0.18 * size && !shown.ends_with(' ') {
            shown.push(' ');
        }
        shown.push(p.c);
        end = p.right;
    }
    super::rtl::read(&shown, true)
}

/// No spans means the text cannot be edited safely (zero-size text, glyphs without
/// Unicode such as icon fonts, control characters); the caller leaves it unchanged.
fn build_spans<'a>(
    object: &PdfPageTextObject<'_>,
    chars: impl Iterator<Item = std::result::Result<PdfPageTextChar<'a>, PdfiumError>>,
    arabic: bool,
) -> Result<Vec<Span>> {
    let matrix = object.matrix()?;
    if !(matrix.determinant().is_finite() && matrix.determinant().abs() > 0.000001) {
        return Ok(Vec::new());
    }
    let inverse = matrix.invert();
    let size = object.unscaled_font_size().value.abs().max(1.);
    let mut placed: Vec<Placed> = Vec::new();
    for (n, character) in chars.enumerate() {
        ensure!(n < 30_000, "A PDF text object exceeds 15,000 characters.");
        let character = character?;
        if character.is_generated()? {
            continue;
        }
        let Some(c) = character
            .unicode_char()
            .filter(|c| !c.is_control() || c.is_whitespace())
        else {
            return Ok(Vec::new());
        };
        if c.is_whitespace() {
            let (x, y) = placed
                .last()
                .map_or((f32::MIN, 0.), |last| (last.x, last.y));
            let origin = character
                .origin_x()
                .and_then(|x| Ok((x, character.origin_y()?)));
            let (x, y) = origin.map_or((x, y), |(at, line)| {
                let (at, line) = inverse.apply_to_points(at, line);
                (at.value, line.value)
            });
            placed.push(Placed { c, x, y, right: x });
            continue;
        }
        let (x, y) = inverse.apply_to_points(character.origin_x()?, character.origin_y()?);
        let bounds = character.loose_bounds()?.transform(inverse);
        let (x, y, right) = (x.value, y.value, bounds.right().value);
        ensure!(
            [x, y, right].iter().all(|v| v.is_finite()),
            "Invalid PDF file."
        );
        placed.push(Placed { c, x, y, right });
    }
    // PDFium also changes the order of Latin words that have Arabic ones beside them.
    if arabic {
        placed = left_to_right(placed, size);
    }
    let mut result: Vec<Span> = Vec::new();
    let mut whitespace = String::new();
    for Placed { c, x, y, right } in placed {
        if c.is_whitespace() {
            whitespace.push(c);
            continue;
        }
        let separate = result.last().is_none_or(|last| {
            (y - last.y).abs() > size * 0.4 || x - (last.x + last.width) > size * 0.9
        });
        if separate {
            result.push(Span {
                text: c.to_string(),
                x,
                y,
                width: (right - x).max(0.1),
                available: 0.,
            });
        } else {
            let last = result.last_mut().unwrap();
            if !whitespace.is_empty() {
                last.text.push_str(&whitespace);
            } else if x - (last.x + last.width) > size * 0.18 {
                last.text.push(' ');
            }
            last.text.push(c);
            last.width = last.width.max(right - last.x);
        }
        whitespace.clear();
    }
    for i in 0..result.len() {
        result[i].available = result[i].width;
        if i + 1 < result.len() && (result[i].y - result[i + 1].y).abs() < size * 0.4 {
            // Use the blank part of this cell, but never enter the next column.
            result[i].available = (result[i + 1].x - result[i].x - size * 0.4).max(result[i].width);
        }
    }
    Ok(result)
}

pub(super) fn translatable(text: &str, table_codes: bool) -> bool {
    let letters: String = text.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.is_empty() {
        return false;
    }
    // Tax codes, currency/measurement values and identifiers are data, not prose.
    if table_codes && letters.len() <= 2 && letters.chars().all(|c| c.is_ascii_uppercase()) {
        return false;
    }
    if text.contains('/') && letters.len() <= 2 && letters.chars().all(|c| c.is_ascii_uppercase()) {
        return false;
    }
    if text.chars().any(|c| c.is_ascii_digit()) {
        if letters.len() <= 2 && letters.chars().all(|c| c.is_ascii_uppercase()) {
            return false;
        }
        if letters.chars().all(|c| c.is_ascii_uppercase())
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ['-', '/', '_'].contains(&c))
        {
            return false;
        }
        if [
            "eur", "usd", "gbp", "chf", "jpy", "czk", "g", "kg", "mg", "l", "ml", "cl", "cm", "mm",
            "m", "st", "stk",
        ]
        .contains(&letters.to_lowercase().as_str())
        {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numeric_cells_and_codes_are_preserved_but_headers_and_descriptions_translate() {
        for source in [
            "2",
            "B",
            "A/B",
            "A = 19 %",
            "12,50\u{a0}€",
            "12.50 EUR",
            "968g",
            "DE8123456789",
        ] {
            assert!(!translatable(source, true), "{source}");
        }
        for source in [
            "Product",
            "Quantity",
            "VAT",
            "Unit price",
            "Green tea 500g",
            "Steuersatz",
            "PFAND 0,25",
        ] {
            assert!(translatable(source, true), "{source}");
        }
        for source in ["I", "ON", "EU"] {
            assert!(translatable(source, false));
        }
    }
}
