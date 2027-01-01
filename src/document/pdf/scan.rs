//! Pages without text, such as scanned ones and those with drawn letters. The text recognition
//! of the app reads the words from a picture of the page, their lines become paragraphs like
//! those of real text, and the translation is set on areas in the color of the paper that
//! cover the original.
use super::{
    fonts::font_path,
    layout::{Span, Unit},
    page::{Graphics, Place, Source, Style, as_mark, sides},
    paragraphs::{Piece, unspaced},
    rtl,
    shot::{Color, Drawn, Ink, Shot, median, middle},
};
use crate::document::scan::{Lines, MAX_PIXELS, Picture, Reader, Word};
use anyhow::Result;
use pdfium_render::prelude::*;
use std::collections::HashSet;

/// 200 dpi: the recognition reads no better with more, and much slower.
const PIXELS_PER_POINT: f32 = 200. / 72.;
/// A page with more real text than this is no picture, also if it has a large one.
const FEW_CHARACTERS: usize = 100;

/// Areas in one color each, as [left, bottom, right, top].
type Areas = Vec<([f32; 4], Color)>;

/// Words side by side in one line, with the size and the baseline of their letters.
struct Part {
    words: Vec<Word>,
    size: f32,
    y: f32,
}

/// The words of a line, and the size and the baseline of each one with letters.
type Measured = (Vec<Word>, Vec<Option<(f32, f32)>>);

/// How much the lines of a page go down to the right. A scanned page is often a little turned.
fn slope(lines: &[Measured]) -> f32 {
    let of_line = |(words, measured): &Measured| {
        let points = words.iter().zip(measured);
        let points = points.filter_map(|(word, size)| Some((word.left, size.as_ref()?.1)));
        let points: Vec<_> = points.collect();
        let half = points.len() / 2;
        let pairs = points.iter().zip(&points[half..]);
        median(pairs.map(|(a, b)| (b.1 - a.1) / (b.0 - a.0)).collect())
    };
    let long = lines.iter().filter(|(words, _)| words.len() >= 5);
    let slopes = long.filter_map(of_line).filter(|slope| slope.abs() < 0.05);
    median(slopes.collect()).unwrap_or(0.)
}

/// The paragraph sign is read as "8", but no digit reaches below the line.
fn find_paragraph_signs(line: &mut [Word], slope: f32) {
    for i in 1..line.len() {
        let (before, next) = line.split_at_mut(i);
        let (word, next) = (&mut before[i - 1], &next[0]);
        let bottom = next.bottom - slope * (next.left - word.left);
        let deep = word.bottom - bottom > 0.1 * (word.bottom - word.top);
        if deep
            && word.text.len() <= 2
            && word.text.chars().all(|c| "8&$S".contains(c))
            && next.text.starts_with(|c: char| c.is_ascii_digit())
        {
            word.text = "§".repeat(word.text.len());
        }
    }
}

/// The text of a word without the raised number of a footnote behind it, which is too small
/// to be read well: "Ende.[16]" comes out as "Ende.ZQX". `letters` is how many signs stand in
/// front of it if none of them touch.
fn without_mark(text: &str, letters: usize) -> String {
    let signs: Vec<char> = text.chars().collect();
    let [.., before, last] = signs[..] else {
        return if text == "*" { "*" } else { "" }.into();
    };
    if letters == 0 {
        return String::new();
    }
    if before == 'm' && "2?".contains(last) {
        return signs[..signs.len() - 1].iter().chain(&['²']).collect();
    }
    if "*°“”‘’\"'".contains(last) {
        return text.into();
    }
    let near = signs.len().saturating_sub(7).max(1);
    let bracket = (near..signs.len()).find(|n| signs[*n] == '[');
    // The end of the sentence in front of the number, with its quotation marks.
    let sentence = (near.max(2)..=signs.len())
        .find(|n| ".,;:!?)“”‘’\"".contains(signs[n - 1]) && signs[n - 2].is_alphabetic());
    let sentence = sentence.map(|mut end| {
        let quote = |c: char| "“”‘’\"".contains(c);
        let closed = |c: char| c == ')' || quote(c);
        let more =
            |end: usize| quote(signs[end]) || closed(signs[end - 1]) && ".,;:".contains(signs[end]);
        while end < signs.len() && more(end) {
            end += 1;
        }
        end
    });
    let end = bracket.or(sentence);
    if end.is_none() && signs[0].is_ascii_digit() {
        // This one can also be an exponent, as in "10⁶".
        let (number, mark) = signs.split_at(letters.min(signs.len()));
        let mark = as_mark(&mark.iter().take(3).collect::<String>(), 0);
        let exponent = number.last().is_some_and(char::is_ascii_digit);
        let mark = mark.filter(|mark| exponent && mark.chars().count() < 3);
        let mark = mark.unwrap_or_default();
        return number.iter().collect::<String>() + &mark;
    }
    let end = end.or_else(|| Some(signs.iter().rposition(|c| c.is_alphabetic())? + 1));
    signs[..end.unwrap_or(signs.len())].iter().collect()
}

/// Cuts a line at `walls` and where a gap is wider than between two words, as between the
/// cells of a table. Bullets stay on the page as they are and go to `marks`.
fn parts(
    (mut line, measured): Measured,
    slope: f32,
    shot: &Shot,
    drawn: &Drawn,
    marks: &mut Vec<[f32; 4]>,
) -> Vec<Part> {
    find_paragraph_signs(&mut line, slope);
    // What is left of a border.
    line.retain(|word| {
        let near = |wall: &[f32; 4]| {
            wall[0] - 6. < word.right
                && word.left < wall[2] + 6.
                && wall[1] < word.bottom
                && word.top < wall[3]
        };
        let dirt = word.text.chars().all(|c| "|[].,:;'‘’`_".contains(c));
        !(dirt && drawn.walls.iter().any(near))
    });
    let border = |word: Option<&Word>| word.is_some_and(|word| word.text == "|");
    while border(line.last()) {
        line.pop();
    }
    while border(line.first()) {
        line.remove(0);
    }
    let Some(size) = median(measured.iter().flatten().map(|m| m.0).collect()) else {
        return Vec::new();
    };
    // In a long line a wide gap can come from justified text or an unread footnote.
    let characters: usize = line.iter().map(|word| word.text.chars().count()).sum();
    let widest = if characters >= 40 { 3. } else { 1.2 };
    let mut parts: Vec<Part> = Vec::new();
    for word in line {
        let between = |last: &Word, area: &[f32; 4]| {
            area[1] < word.bottom
                && area[3] > word.top
                && area[2] > last.left.min(word.left)
                && area[0] < last.right.max(word.right)
        };
        // Arabic words come in the order of reading, from right to left.
        let gap = |last: &Word| {
            let marks = drawn.marks.iter().filter(|mark| between(last, mark));
            let marks: f32 = marks.map(|mark| mark[2] - mark[0]).sum();
            (word.left - last.right).max(last.left - word.right) - marks
        };
        let wall = |last: &Word| drawn.walls.iter().any(|wall| between(last, wall));
        let joins = |last: &Word| gap(last) <= widest * size && !wall(last);
        match parts.last_mut() {
            Some(part) if joins(&part.words[part.words.len() - 1]) => part.words.push(word),
            _ => parts.push(Part {
                words: vec![word],
                size,
                y: 0.,
            }),
        }
    }
    for part in &mut parts {
        // A bullet is read as any letter or not at all.
        let first = &part.words[0];
        let front = Word {
            text: String::new(),
            left: first.left - 2.2 * size,
            right: first.left - 0.2 * size,
            ..first.clone()
        };
        let short = first.text.chars().count() == 1;
        if let Some(mark) = shot.bullet(first, size).filter(|_| short) {
            marks.push(mark);
            part.words.remove(0);
        } else if let Some(mark) = shot.bullet(&front, size) {
            marks.push(mark);
        }
        if !part.words.is_empty() {
            part.measure(slope, shot);
        }
    }
    parts.retain(|part| part.y > 0.);
    parts
}

impl Part {
    fn measure(&mut self, slope: f32, shot: &Shot) {
        let left = self.words[0].left;
        // Without the footnotes, which are higher than the letters.
        let mut letters = self.words.clone();
        for _ in 0..2 {
            let measured = letters.iter_mut().filter_map(|word| {
                let (size, line) = shot.fit(word)?;
                Some((size, line - slope * (word.left - left)))
            });
            let (sizes, lines) = measured.unzip();
            let (Some(size), Some(y)) = (median(sizes), median(lines)) else {
                return;
            };
            (self.size, self.y) = (size, y);
            let mut raised = false;
            for (word, letters) in self.words.iter_mut().zip(&mut letters) {
                let y = y + slope * (letters.left - left);
                if let Some((start, count)) = shot.raised(letters, y, size) {
                    letters.right = start;
                    word.text = without_mark(&word.text, count);
                    letters.text.clone_from(&word.text);
                    raised = true;
                }
            }
            if !raised {
                return;
            }
        }
    }
}

/// Joins two lines when only the number of a footnote stood between them. The gap that it
/// leaves is as wide as one between two columns.
fn join(lines: &mut Lines, marks: &[[f32; 4]]) {
    for &[left, top, right, bottom] in marks {
        let high = bottom - top;
        let level = |word: &Word| 2. * (word.bottom.min(bottom) - word.top.max(top)) >= high;
        let ends = |word: &Word| level(word) && (left - word.right).abs() <= 0.5 * high;
        let goes_on = |word: &Word| level(word) && (-2.0..=high).contains(&(word.left - right));
        let line = lines.iter().position(|l| l.last().is_some_and(ends));
        let next = lines.iter().position(|l| l.first().is_some_and(goes_on));
        if let (Some(line), Some(next)) = (line, next)
            && line != next
        {
            let words = std::mem::take(&mut lines[next]);
            lines[line].extend(words);
        }
    }
    lines.retain(|line| !line.is_empty());
}

/// Lines of one text differ a little in the measured size. They get the one in the middle.
fn same_sizes(parts: &mut [Part]) {
    let sizes: Vec<f32> = parts.iter().map(|part| part.size).collect();
    for part in parts {
        let near = |size: &f32| (size / part.size - 1.).abs() <= 0.12;
        let near = sizes.iter().copied().filter(near).collect();
        part.size = median(near).unwrap_or(part.size);
    }
}

fn text(words: &[Word]) -> String {
    let mut text = String::new();
    for word in words.iter().filter(|word| !word.text.is_empty()) {
        let joined = text.ends_with(unspaced) && word.text.starts_with(unspaced);
        if !text.is_empty() && !joined {
            text.push(' ');
        }
        text.push_str(&word.text);
    }
    text
}

/// What covers the original words. These areas and the places of the source are those on the
/// page as it is seen, in points from its lower left corner.
pub(super) struct Covers {
    /// The areas of each place of the source.
    areas: Vec<Areas>,
    /// The borders of tables.
    walls: Vec<[f32; 4]>,
    /// To the page as it is stored, which can be turned.
    to_page: PdfMatrix,
}

impl Covers {
    /// Reads the text of a page that has hardly any `units`, and what covers it. `None` for
    /// any other page. `failed` gets the reason when the picture of it cannot be read.
    pub(super) fn read(
        page: &PdfPage<'_>,
        units: &mut Vec<Unit>,
        reader: &mut Reader,
        failed: &mut Option<String>,
    ) -> Result<Option<(Source, Self)>> {
        let Some(shown) = seen(page, units)? else {
            return Ok(None);
        };
        let (width, height) = (page.width().value, page.height().value);
        let scale = PIXELS_PER_POINT.min((MAX_PIXELS as f32 / (width * height)).sqrt());
        let config = PdfRenderConfig::new()
            .set_target_size(
                ((width * scale) as i32).max(1),
                ((height * scale) as i32).max(1),
            )
            // They lie above everything that is written on the page.
            .render_annotations(false)
            .render_form_data(false);
        let bitmap = page.render_with_config(&config)?;
        let mut shot = Shot {
            width: bitmap.width() as usize,
            height: bitmap.height() as usize,
            pixels: bitmap.as_rgba_bytes(),
        };
        let drawn = shot.clean();
        let picture = Picture {
            width: shot.width as u32,
            height: shot.height as u32,
            grey: shot.contrast(),
        };
        let mut lines = reader(picture).unwrap_or_else(|error| {
            failed.get_or_insert(format!("{error:#}"));
            Lines::new()
        });
        let corner = |x, y| -> Result<[f32; 2]> {
            let (x, y) = page.pixels_to_points(x, y, &config)?;
            Ok([x.value, y.value])
        };
        let ([x, y], [right_x, right_y], [e, f]) = (
            corner(0, 0)?,
            corner(bitmap.width(), 0)?,
            corner(0, bitmap.height())?,
        );
        let to_page = PdfMatrix::new(
            (right_x - x) / width,
            (right_y - y) / width,
            (x - e) / height,
            (y - f) / height,
            e,
            f,
        );
        let back = to_page.invert();
        let (across, down) = (shot.width as f32 / width, shot.height as f32 / height);
        // Real text on the page is translated as such.
        let shown: Vec<[f32; 4]> = shown
            .into_iter()
            .map(|rect| {
                let [left, bottom, right, top] = sides(rect.transform(back));
                [
                    left * across,
                    (height - top) * down,
                    right * across,
                    (height - bottom) * down,
                ]
            })
            .collect();
        for line in &mut lines {
            line.retain(|word| {
                let (x, y) = ((word.left + word.right) / 2., (word.top + word.bottom) / 2.);
                !shown
                    .iter()
                    .any(|s| (s[0]..=s[2]).contains(&x) && (s[1]..=s[3]).contains(&y))
            });
        }
        let point = |x: f32, y: f32| (x / across, height - y / down);
        let (source, areas, walls) = source(&shot, &drawn, lines, point)?;
        let covers = Self {
            areas,
            walls,
            to_page,
        };
        Ok(Some((source, covers)))
    }

    pub(super) fn walls(&self) -> &[[f32; 4]] {
        &self.walls
    }

    /// Covers the words that get a translation, which is set above everything else then.
    pub(super) fn write<'d>(
        &self,
        document: &PdfDocument<'d>,
        page: &mut PdfPage<'d>,
        source: &mut Source,
        texts: &[Option<String>],
    ) -> Result<()> {
        let changed = source.groups.iter().zip(texts);
        let changed = changed.filter(|(_, text)| text.is_some());
        for &place in changed.flat_map(|(group, _)| group.iter().flatten()) {
            for &([left, bottom, right, top], [r, g, b]) in &self.areas[place] {
                let [left, bottom, right, top] = [left, bottom, right, top].map(PdfPoints::new);
                let area = PdfRect::new(bottom, left, top, right);
                let color = PdfColor::new(r, g, b, 255);
                let area = PdfPagePathObject::new_rect(document, area, None, None, Some(color))?;
                page.objects_mut().add_path_object(area)?;
            }
        }
        for style in &mut source.styles {
            style.index = page.objects().len();
        }
        Ok(())
    }

    /// Moves what has been added since the page had `count` objects to its place.
    pub(super) fn turn(&self, page: &PdfPage<'_>, count: usize) -> Result<()> {
        for index in count..page.objects().len() {
            page.objects().get(index)?.apply_matrix(self.to_page)?;
        }
        Ok(())
    }
}

/// Where the real text is on a page whose words have to be read from a picture of it, or
/// `None` for any other page. The text that nobody sees is taken out of `units`: a scanner
/// puts it behind or in front of its picture to make it searchable.
fn seen(page: &PdfPage<'_>, units: &mut Vec<Unit>) -> Result<Option<Vec<PdfRect>>> {
    let whole = page.width().value * page.height().value;
    let mut pictures = 0.;
    let mut hidden = HashSet::new();
    let mut texts: Vec<(usize, PdfRect)> = Vec::new();
    for (index, object) in page.objects().iter().enumerate() {
        let Ok(bounds) = object.bounds().map(|bounds| bounds.to_rect()) else {
            continue;
        };
        if let Some(text) = object.as_text_object() {
            if text.render_mode() == PdfPageTextRenderMode::Invisible {
                hidden.insert(index);
            }
            texts.push((index, bounds));
            continue;
        }
        let form = object.as_x_object_form_object();
        let picture = object.as_image_object().is_some()
            || form.is_some_and(|form| form.iter().any(|part| part.as_image_object().is_some()));
        if !picture {
            continue;
        }
        pictures += bounds.width().value * bounds.height().value;
        if !object.has_transparency() {
            let [left, bottom, right, top] = sides(bounds);
            let under = |text: [f32; 4]| {
                text[0] >= left && text[1] >= bottom && text[2] <= right && text[3] <= top
            };
            let under = texts.iter().filter(|(_, text)| under(sides(*text)));
            hidden.extend(under.map(|(index, _)| *index));
        }
    }
    let shown = |unit: &&Unit| !hidden.contains(&unit.members[0]);
    let text = units.iter().filter(shown).flat_map(|unit| &unit.spans);
    let characters = text.flat_map(|span| span.text.chars());
    let characters = characters.filter(|c| !c.is_whitespace());
    let read = match characters.take(FEW_CHARACTERS + 1).count() {
        // Some programs draw the letters: "Microsoft Print to PDF" does so for browsers.
        0 => !page.objects().is_empty(),
        count => count <= FEW_CHARACTERS && pictures >= whole / 2.,
    };
    if !read {
        return Ok(None);
    }
    units.retain(|unit| shown(&unit));
    let own: HashSet<usize> = units
        .iter()
        .flat_map(|u| u.members.iter().copied())
        .collect();
    let shown = texts.into_iter().filter(|(index, _)| own.contains(index));
    Ok(Some(shown.map(|(_, bounds)| bounds).collect()))
}

/// The text of the page from its recognized lines. `point` turns pixels into points.
fn source(
    shot: &Shot,
    drawn: &Drawn,
    mut lines: Lines,
    point: impl Fn(f32, f32) -> (f32, f32),
) -> Result<(Source, Vec<Areas>, Vec<[f32; 4]>)> {
    let walls = &drawn.walls;
    // Text that stands on its side stays as it is, like that of other pages.
    lines.retain(|line| {
        let words = line.iter().filter(|word| word.text.chars().count() > 2);
        let sides = words.map(|word| (word.right - word.left) - (word.bottom - word.top));
        median(sides.collect()).is_none_or(|wider| wider > 0.)
    });
    join(&mut lines, &drawn.marks);
    let measured = lines.into_iter().map(|mut line| {
        let sizes = line.iter_mut().map(|word| shot.fit(word)).collect();
        (line, sizes)
    });
    let lines: Vec<Measured> = measured.collect();
    let slope = slope(&lines);
    let mut marks = Vec::new();
    let mut parts: Vec<Part> = lines
        .into_iter()
        .flat_map(|line| parts(line, slope, shot, drawn, &mut marks))
        .collect();
    let paper = |part: &Part| -> Vec<Option<Color>> {
        part.words.iter().map(|word| shot.paper(word)).collect()
    };
    parts.retain(|part| {
        let paper = paper(part);
        paper.iter().flatten().count() * 2 >= paper.len()
    });
    same_sizes(&mut parts);
    let (mut places, mut covers, mut inks) = (Vec::new(), Vec::new(), Vec::new());
    let mut ends = Vec::new();
    for part in &parts {
        let paper = paper(part);
        let usual = middle(&paper.iter().copied().flatten().collect::<Vec<_>>());
        let usual = usual.unwrap_or([255; 3]);
        let words = &part.words;
        let margin = 0.06 * part.size + 1.;
        let beside = 0.12 * part.size + 1.;
        let area = |(n, word): (usize, &Word)| {
            let line = part.y + slope * (word.left - words[0].left);
            // Up to the next word: there can be one that was not recognized.
            let next = words.get(n + 1).filter(|next| next.left > word.right);
            let middle = (word.left + word.right) / 2.;
            let crossing = |w: &&[f32; 4]| w[1] < word.bottom && w[3] > word.top;
            let before = walls.iter().filter(crossing).filter(|w| w[0] < middle);
            let left = before.map(|wall| wall[2] + 1.);
            let left = left.fold(word.left - beside, f32::max);
            let behind = walls.iter().filter(crossing).filter(|w| w[0] >= middle);
            let end = behind.map(|wall| wall[0] - 1.);
            let end = end.fold(word.right + beside, f32::min);
            // Down to the line that can be below a word.
            let bottom = word.bottom.max(line + 0.26 * part.size) + margin;
            let (left, bottom) = point(left, bottom);
            // The number of a footnote can be in a gap, and it stands higher than a word.
            let gap = next.is_some_and(|next| next.left - word.right > 0.6 * part.size);
            let top = line - if gap { 1.02 } else { 0.75 } * part.size;
            let right = next.map_or(end, |next| next.left);
            let (right, top) = point(right, top.min(word.top) - margin);
            ([left, bottom, right, top], paper[n].unwrap_or(usual))
        };
        let mut own: Areas = words.iter().enumerate().map(area).collect();
        let last = words.iter().max_by(|a, b| a.right.total_cmp(&b.right));
        let last = last.unwrap_or(&words[0]);
        let line = part.y + slope * (last.left - words[0].left);
        // The numbers of footnotes, also when nothing stands behind them, and underlines.
        let mark = |mark: &&[f32; 4]| {
            mark[0] < last.right + 0.8 * part.size
                && mark[2] > words[0].left
                && mark[1] < line
                && mark[3] > line - part.size
        };
        let mut more: Vec<[f32; 4]> = drawn.marks.iter().filter(mark).copied().collect();
        // Borders of tables are longer than the text.
        let underline = |rule: &&[f32; 4]| {
            rule[0] > words[0].left - 0.3 * part.size
                && rule[2] < last.right + 0.3 * part.size
                && (-0.2..0.6).contains(&((rule[1] - line) / part.size))
        };
        more.extend(drawn.rules.iter().filter(underline));
        let wall = |left: f32, right: f32| walls.iter().any(|w| left < w[2] && w[0] < right);
        let rest = shot.rest(last, line, part.size, true);
        let rest = rest.filter(|(_, right, _)| !wall(last.right, *right));
        let front = shot.rest(&words[0], part.y, part.size, false);
        let sign = |right: f32| {
            let mut marks = marks.iter();
            marks.any(|m| {
                m[0] < right && right <= m[2] + 2. && m[1] < part.y && part.y - part.size < m[3]
            })
        };
        let front = front.filter(|(left, right, _)| !wall(*left, words[0].left) && !sign(*right));
        for (rest, y) in [(rest, line), (front, part.y)] {
            if let Some((left, right, true)) = rest {
                // With its blurred edges.
                let (top, bottom) = (y - 1.05 * part.size, y + 0.2 * part.size);
                more.push([left - 1., top, right + 1., bottom]);
            }
        }
        own.extend(more.iter().map(|&[left, top, right, bottom]| {
            let ((left, bottom), (right, top)) =
                (point(left - 1., bottom + 1.), point(right + 1., top - 1.));
            ([left, bottom, right, top], usual)
        }));
        covers.push(own);
        // Text that has not been read stays, and the translation ends in front of it.
        let end = rest.filter(|rest| !rest.2);
        ends.push(end.map(|(left, ..)| point(left, 0.).0));
        let ink = words.iter().zip(&paper);
        let ink = ink.filter_map(|(word, paper)| shot.ink(word, paper.unwrap_or(usual)));
        let ink: Vec<Ink> = ink.collect();
        inks.push(Ink {
            color: middle(&ink.iter().map(|ink| ink.color).collect::<Vec<_>>()).unwrap_or_default(),
            stroke: (median(ink.iter().map(|ink| ink.stroke).collect()).unwrap_or(0.) - 0.5)
                / part.size,
        });
        let left = words.iter().map(|word| word.left).fold(f32::MAX, f32::min);
        let right = words.iter().map(|word| word.right).fold(0., f32::max);
        let ((x, y), (right, _)) = (point(left, part.y), point(right, part.y));
        let size = point(part.size, 0.).0;
        let text = text(words);
        places.push(Place {
            unit: 0,
            translatable: super::layout::translatable(&text, false),
            horizontal: true,
            right: rtl::starts_right(&text),
            mark: false,
            span: Span {
                text: text.clone(),
                x,
                y,
                width: right - x,
                available: right - x,
            },
            piece: Piece {
                text,
                x,
                y,
                right,
                size,
            },
        });
    }
    // As [x, bottom, top] on the page.
    let walls: Vec<[f32; 3]> = walls
        .iter()
        .map(|&[left, top, right, bottom]| {
            let ((x, top), (_, bottom)) = (point((left + right) / 2., top), point(0., bottom));
            [x, bottom, top]
        })
        .collect();
    // A single line may use the blank part behind it.
    let edge = places.iter().map(|p| p.piece.right).fold(0., f32::max);
    for i in 0..places.len() {
        let own = &places[i].piece;
        let beside = places.iter().map(|p| &p.piece);
        let beside = beside.filter(|p| p.x >= own.right && (p.y - own.y).abs() < 0.7 * own.size);
        let walls = walls
            .iter()
            .filter(|w| w[0] >= own.right && (w[1]..=w[2]).contains(&own.y));
        let beside = beside.map(|p| p.x).chain(walls.map(|wall| wall[0]));
        let beside = beside.chain(ends[i]);
        let free = beside.map(|x| x - 0.4 * own.size).fold(edge, f32::min);
        places[i].span.available = (free - own.x).max(places[i].span.width);
    }
    let graphics = Graphics {
        walls: walls
            .iter()
            .map(|&[x, bottom, top]| [x, bottom, x, top])
            .collect(),
        marks: marks
            .iter()
            .map(|&[left, top, right, bottom]| {
                let ((left, bottom), (right, top)) = (point(left, bottom), point(right, top));
                [left, bottom, right, top]
            })
            .collect(),
    };
    let mut source = Source::new(Vec::new(), places, &graphics);
    // Without the half pixel that blur adds, strokes of regular text are up to 0.087 of its
    // size wide and those of bold text at least 0.092. A bad copy makes all of them wider.
    let usual = median(inks.iter().map(|ink| ink.stroke).collect()).unwrap_or(0.);
    let bold = |ink: &Ink| ink.stroke >= (usual + 0.028).max(0.09);
    // Each paragraph has one look.
    for (g, group) in source.groups.iter().enumerate() {
        let own: Vec<usize> = group.iter().flatten().copied().collect();
        let size = median(own.iter().map(|&i| source.places[i].piece.size).collect());
        let colors: Vec<Color> = own.iter().map(|&i| inks[i].color).collect();
        let [red, green, blue] = middle(&colors).unwrap_or_default();
        let ink = PdfColor::new(red, green, blue, 255);
        let bold = own.iter().all(|&i| bold(&inks[i]));
        for i in own {
            source.places[i].unit = g;
        }
        source.styles.push(Style {
            index: 0,
            members: Vec::new(),
            local: true,
            type3: false,
            bold,
            matrix: PdfMatrix::IDENTITY,
            size: PdfPoints::new(size.unwrap()),
            original_font: None,
            local_font: font_path("", bold, false)?,
            fill: ink,
            stroke: ink,
            stroke_width: PdfPoints::ZERO,
            render: PdfPageTextRenderMode::FilledUnstroked,
        });
    }
    Ok((source, covers, graphics.walls))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_goes_on_behind_the_number_of_a_footnote() {
        let word = |text: &str, left: f32, top: f32, right: f32| Word {
            text: text.into(),
            left,
            top,
            right,
            bottom: top + 14.,
        };
        let mut lines = vec![
            vec![word("(2025)", 60., 20., 110.)],
            vec![word("Jahr", 10., 43., 40.)],
            vec![word("pro", 140., 20., 165.)],
            vec![word("Neu", 260., 20., 290.)],
        ];
        join(
            &mut lines,
            &[[112., 12., 132., 28.], [210., 12., 230., 28.]],
        );
        let texts: Vec<Vec<&str>> = lines
            .iter()
            .map(|line| line.iter().map(|word| word.text.as_str()).collect())
            .collect();
        assert_eq!(texts, [vec!["(2025)", "pro"], vec!["Jahr"], vec!["Neu"]]);
    }

    #[test]
    fn the_number_of_a_footnote_is_no_part_of_a_word() {
        for (read, letters, word) in [
            ("Wirkung.ZQX", 8, "Wirkung."),
            ("Deutschlands“.[21]", 14, "Deutschlands“."),
            ("Vaterland).Z2]", 11, "Vaterland)."),
            ("Metern.!!", 7, "Metern."),
            ("Metern.)", 7, "Metern."),
            ("Metern.", 7, "Metern."),
            ("Art.‘Z&", 4, "Art.‘"),
            ("auf]", 4, "auf"),
            ("357.684121", 7, "357.684"),
            ("1840.23", 5, "1840."),
            ("106", 2, "10⁶"),
            ("22m2", 3, "22m²"),
            ("km?", 2, "km²"),
            ("1797“", 4, "1797“"),
            ("20°", 2, "20°"),
            ("17", 0, ""),
            ("1", 0, ""),
        ] {
            assert_eq!(without_mark(read, letters), word, "{read}");
        }
    }
}
