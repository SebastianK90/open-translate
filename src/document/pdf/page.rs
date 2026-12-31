//! The text of a page before anything changes: its parts with their look and place, and the
//! paragraphs they form.
use super::{
    fonts::{font_path, font_style},
    layout,
    paragraphs::{self, Paragraph, Piece},
    rtl,
};
use anyhow::{Result, ensure};
use pdfium_render::prelude::*;
use std::path::PathBuf;

/// The look of one or more text objects that are one unit, read before any is removed.
pub(super) struct Style {
    /// The first of its objects.
    pub index: usize,
    pub members: Vec<usize>,
    /// Set again in the replacement font: the parts of several objects.
    pub local: bool,
    pub type3: bool,
    pub bold: bool,
    pub matrix: PdfMatrix,
    pub size: PdfPoints,
    /// `None` for text that is not in the document but only in a picture.
    pub original_font: Option<PdfFontToken>,
    pub local_font: PathBuf,
    pub fill: PdfColor,
    pub stroke: PdfColor,
    pub stroke_width: PdfPoints,
    pub render: PdfPageTextRenderMode,
}

/// One span of a unit, with its place on the page.
pub(super) struct Place {
    pub unit: usize,
    pub span: layout::Span,
    pub translatable: bool,
    pub horizontal: bool,
    /// Its line is written from right to left.
    pub right: bool,
    /// Its piece has a raised or lowered number, as a character of that kind.
    pub mark: bool,
    pub piece: Piece,
}

pub(super) struct Source {
    pub styles: Vec<Style>,
    pub places: Vec<Place>,
    /// The pieces of all places in the direction of reading. Everything about a line in
    /// Arabic is the other way round, so its places are turned and x grows from right to left.
    pub reading: Vec<Piece>,
    pub groups: Vec<Paragraph>,
}

/// The sides [left, bottom, right, top] of an object.
pub(super) fn sides(bounds: PdfRect) -> [f32; 4] {
    [bounds.left(), bounds.bottom(), bounds.right(), bounds.top()].map(|side| side.value)
}

/// The same sides in the direction of reading.
pub(super) fn turned(right: bool, [left, bottom, end, top]: [f32; 4]) -> [f32; 4] {
    match right {
        true => [-end, bottom, -left, top],
        false => [left, bottom, end, top],
    }
}

impl Source {
    pub(super) fn read(
        page: &PdfPage<'_>,
        units: Vec<layout::Unit>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Self> {
        let (styles, mut places) = parts(page, units, check)?;
        find_marks(&mut places);
        let graphics = Graphics::read(page);
        find_directions(&mut places, &graphics);
        Ok(Self::new(styles, places, &graphics))
    }

    pub(super) fn new(styles: Vec<Style>, places: Vec<Place>, graphics: &Graphics) -> Self {
        let reading: Vec<Piece> = places
            .iter()
            .map(|place| match place.right {
                true => place.piece.clone().turned(),
                false => place.piece.clone(),
            })
            .collect();
        let groups = groups(graphics, &places, &reading);
        Self {
            styles,
            places,
            reading,
            groups,
        }
    }

    pub(super) fn text(&self, g: usize) -> String {
        paragraphs::text(&self.reading, &self.groups[g])
    }

    pub(super) fn first(&self, g: usize) -> &Place {
        &self.places[self.groups[g][0][0]]
    }

    /// Whether a group is a single span.
    pub(super) fn single(&self, g: usize) -> bool {
        self.groups[g].len() == 1 && self.groups[g][0].len() == 1
    }

    /// The unit holding most of a group's characters gives the paragraph its style.
    pub(super) fn main_unit(&self, g: usize) -> usize {
        let mut weight = std::collections::HashMap::new();
        for &i in self.groups[g].iter().flatten() {
            let place = &self.places[i];
            *weight.entry(place.unit).or_insert(0) += place.span.text.len();
        }
        weight
            .into_iter()
            .max_by_key(|&(unit, w)| (w, std::cmp::Reverse(unit)))
            .unwrap()
            .0
    }

    /// What makes a unit look different from another one.
    pub(super) fn look(&self, unit: usize) -> (&PathBuf, [u8; 4], i32) {
        let style = &self.styles[unit];
        let f = style.fill;
        (
            &style.local_font,
            [f.red(), f.green(), f.blue(), f.alpha()],
            // Smaller parts (a rank "(3.)", a footnote mark) keep their size.
            (style.size.value * style.matrix.d().abs() * 10.).round() as i32,
        )
    }

    /// Text that is set again as it was. Arabic letters get their joined forms back.
    pub(super) fn kept_text(&self, place: &Place) -> String {
        if place.mark {
            return place.span.text.clone();
        }
        let text = &place.piece.text;
        if !rtl::contains(text) {
            return text.clone();
        }
        rtl::Text::new(text, place.right || rtl::starts_right(text)).shown()
    }
}

/// Every unit with its style, and all of their spans.
fn parts(
    page: &PdfPage<'_>,
    units: Vec<layout::Unit>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<(Vec<Style>, Vec<Place>)> {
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
                .all(|span| span.text.chars().count() <= crate::document::MAX_SECTION_CHARS),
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
            let (right, _) =
                matrix.apply_to_points(PdfPoints::new(span.x + span.width), PdfPoints::new(span.y));
            places.push(Place {
                unit,
                translatable: layout::translatable(&span.text, table_codes),
                horizontal,
                right: false,
                mark: false,
                piece: Piece {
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
            original_font: Some(font.token()),
            local_font,
            fill: text.fill_color()?,
            stroke: text.stroke_color()?,
            stroke_width: text.stroke_width()?,
            render: text.render_mode(),
        });
    }
    Ok((styles, places))
}

/// Graphics that tell how the text beside them belongs together, as [left, bottom, right, top].
pub(super) struct Graphics {
    /// Thin vertical lines are table cell borders: text does not join across them.
    pub walls: Vec<[f32; 4]>,
    /// Small ones can be drawn list bullets.
    pub marks: Vec<[f32; 4]>,
}

impl Graphics {
    fn read(page: &PdfPage<'_>) -> Self {
        let mut found = Self {
            walls: Vec::new(),
            marks: Vec::new(),
        };
        for object in page.objects().iter() {
            let Ok(bounds) = object.bounds() else {
                continue;
            };
            let rect = bounds.to_rect();
            let (width, height) = (rect.width().value, rect.height().value);
            if object.as_path_object().is_some() && width <= 2. && height >= 4. {
                found.walls.push(sides(rect));
            }
            if object.as_text_object().is_none() && width.max(height) <= 20. {
                found.marks.push(sides(rect));
            }
        }
        found
    }

    /// The walls as (x, bottom, top) in the direction of reading.
    fn walls(&self, right: bool) -> Vec<(f32, f32, f32)> {
        let walls = self.walls.iter().map(|wall| turned(right, *wall));
        walls
            .map(|[left, bottom, end, top]| ((left + end) / 2., bottom, top))
            .collect()
    }
}

/// A number that stands higher or lower than the larger text it touches, as in "10⁶", "H₂O" or
/// a footnote. The translation is set on one line, where it would become "106", so it gets
/// characters that say so.
fn find_marks(places: &mut [Place]) {
    let marks: Vec<(usize, String)> = places
        .iter()
        .enumerate()
        .filter(|(_, place)| place.horizontal)
        .filter_map(|(i, place)| {
            let (raised, lowered) = (
                as_mark(&place.piece.text, 0)?,
                as_mark(&place.piece.text, 1)?,
            );
            let p = &place.piece;
            let height = places.iter().filter(|q| q.horizontal).find_map(|q| {
                let q = &q.piece;
                let height = (p.y - q.y) / q.size;
                let gap = (p.x - q.right).max(q.x - p.right) / q.size;
                let beside = p.size <= 0.85 * q.size
                    && (0.1..=0.6).contains(&height.abs())
                    && (-0.3..=0.3).contains(&gap);
                (beside && !q.text.trim().is_empty()).then_some(height)
            })?;
            Some((i, if height > 0. { raised } else { lowered }))
        })
        .collect();
    for (i, text) in marks {
        places[i].piece.text = text;
        places[i].mark = true;
    }
}

const PLAIN: &str = "0123456789+-−";
const MARKS: [&str; 2] = ["⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁻", "₀₁₂₃₄₅₆₇₈₉₊₋₋"];

/// The raised (0) or lowered (1) characters for a number with its signs.
pub(super) fn as_mark(text: &str, kind: usize) -> Option<String> {
    let text = text.trim();
    let mark = |c| {
        let place = PLAIN.chars().position(|plain| plain == c)?;
        MARKS[kind].chars().nth(place)
    };
    let number = text.contains(|c: char| c.is_ascii_digit());
    let marks: Option<String> = text.chars().map(mark).collect();
    marks.filter(|_| number)
}

/// Without a font for a raised or lowered number it is better set as a normal one than not.
pub(super) fn without_missing_marks(text: &str, has: impl Fn(char) -> bool) -> String {
    let plain = |c: char| {
        let place = MARKS
            .iter()
            .find_map(|marks| marks.chars().position(|mark| mark == c));
        let plain = place.filter(|_| !has(c)).and_then(|n| PLAIN.chars().nth(n));
        plain.unwrap_or(c)
    };
    text.chars().map(plain).collect()
}

/// Finds out whether each line is written from right to left, and puts Arabic text into the
/// order of reading. A page can have both kinds, such as a
/// contract with an English and an Arabic column.
fn find_directions(places: &mut [Place], graphics: &Graphics) {
    if !places.iter().any(|place| rtl::contains(&place.piece.text)) {
        return;
    }
    let shown: String = places.iter().map(|p| p.piece.text.as_str()).collect();
    let page = rtl::starts_right(&shown);
    let own: Vec<usize> = (0..places.len())
        .filter(|&i| places[i].horizontal)
        .collect();
    let pieces: Vec<Piece> = own.iter().map(|&i| places[i].piece.clone()).collect();
    let lines = paragraphs::lines(&pieces, &graphics.walls(false));
    let directions = line_directions(&pieces, &lines, page);
    for place in places.iter_mut() {
        place.right = page;
    }
    for (line, right) in lines.iter().zip(directions) {
        for &i in line {
            places[own[i]].right = right;
        }
    }
    for place in places {
        let text = &mut place.piece.text;
        *text = match rtl::contains(text) {
            true => rtl::read(text, place.right),
            // The paragraph does this for text with Arabic letters.
            false => rtl::paired(text),
        };
    }
}

/// A line with letters of one kind has their direction, unless it is in the middle of text
/// of the other kind: names in Latin letters can fill a line of an Arabic paragraph. Any
/// other line has that of most letters in it and in the lines above and below.
fn line_directions(pieces: &[Piece], lines: &[Vec<usize>], page: bool) -> Vec<bool> {
    struct Line {
        left: f32,
        right: f32,
        y: f32,
        size: f32,
        text: String,
    }
    let lines: Vec<Line> = lines
        .iter()
        .map(|line| {
            let parts = line.iter().map(|&i| &pieces[i]);
            Line {
                left: parts.clone().map(|p| p.x).fold(f32::MAX, f32::min),
                right: parts.clone().map(|p| p.right).fold(f32::MIN, f32::max),
                y: pieces[line[0]].y,
                size: parts.clone().map(|p| p.size).fold(0., f32::max),
                text: parts.map(|p| p.text.as_str()).collect(),
            }
        })
        .collect();
    let kind = |text: &str| {
        let letters = text.chars().any(char::is_alphabetic);
        letters.then(|| rtl::starts_right(text))
    };
    // The closest line above (1) or below (-1) with letters.
    let next = |line: &Line, side: f32| {
        lines
            .iter()
            .filter(|other| {
                let away = (other.y - line.y) * side;
                away > 0.4 * line.size
                    && away <= 2.5 * line.size
                    && other.left < line.right
                    && line.left < other.right
                    && kind(&other.text).is_some()
            })
            .min_by(|a, b| (a.y - line.y).abs().total_cmp(&(b.y - line.y).abs()))
    };
    lines
        .iter()
        .map(|line| {
            let own = kind(&line.text);
            let (above, below) = (next(line, 1.), next(line, -1.));
            let mixed = rtl::contains(&line.text) && own == Some(false)
                || own == Some(true) && line.text.chars().any(|c| c.is_ascii_alphabetic());
            if let Some(own) = own.filter(|_| !mixed) {
                let other = |line: Option<&Line>| line.is_some_and(|l| kind(&l.text) == Some(!own));
                return own != (other(above) && other(below));
            }
            let around = [above, Some(line), below].into_iter().flatten();
            let text: String = around.map(|line| line.text.as_str()).collect();
            kind(&text).unwrap_or(page)
        })
        .collect()
}

/// Horizontal text is translated paragraph by paragraph: a sentence split by links, bold
/// words or font fallbacks is one text for the translator. Turned text stays as it is.
fn groups(graphics: &Graphics, places: &[Place], reading: &[Piece]) -> Vec<Paragraph> {
    let mut groups = Vec::new();
    for right in [false, true] {
        let own: Vec<usize> = (0..places.len())
            .filter(|&i| places[i].horizontal && places[i].right == right)
            .collect();
        let pieces: Vec<_> = own.iter().map(|&i| reading[i].clone()).collect();
        let marks: Vec<_> = graphics.marks.iter().map(|m| turned(right, *m)).collect();
        let found = paragraphs::paragraphs(&pieces, &graphics.walls(right), &marks);
        groups.extend(found.into_iter().map(|paragraph| -> Paragraph {
            let lines = paragraph.into_iter();
            lines
                .map(|line| line.into_iter().map(|i| own[i]).collect())
                .collect()
        }));
    }
    groups.extend(
        (0..places.len())
            .filter(|&i| !places[i].horizontal)
            .map(|i| vec![vec![i]]),
    );
    groups
}
