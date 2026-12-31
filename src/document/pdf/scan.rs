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
};
use crate::document::scan::{Lines, MAX_PIXELS, Picture, Reader, Word};
use anyhow::Result;
use pdfium_render::prelude::*;
use std::collections::HashSet;

/// 200 dpi: the recognition reads no better with more, and much slower.
const PIXELS_PER_POINT: f32 = 200. / 72.;
/// A page with more real text than this is no picture, also if it has a large one.
const FEW_CHARACTERS: usize = 100;

type Color = [u8; 3];
/// Areas in one color each, as [left, bottom, right, top].
type Areas = Vec<([f32; 4], Color)>;

/// The page as it is seen, from the top left corner.
struct Shot {
    width: usize,
    height: usize,
    /// Four bytes per pixel, the last one unused.
    pixels: Vec<u8>,
}

impl Shot {
    fn at(&self, x: usize, y: usize) -> Color {
        let at = (y * self.width + x) * 4;
        [0, 1, 2].map(|color| self.pixels[at + color])
    }

    /// The colors in an area, which may reach over the edge.
    fn area(&self, x: [f32; 2], y: [f32; 2]) -> Vec<Color> {
        let range = |[from, to]: [f32; 2], size: usize| {
            (from.max(0.) as usize).min(size)..(to.max(0.) as usize).min(size)
        };
        let rows = range(y, self.height);
        rows.flat_map(|y| range(x, self.width).map(move |x| self.at(x, y)))
            .collect()
    }

    /// The brightness of all pixels, with pale text as black as any other: the recognition
    /// takes light gray for paper when there is black text on the page too.
    fn contrast(&self) -> Vec<u8> {
        const SIDE: usize = 32;
        /// Dirt and the noise of a scanner stay below this, and are not made any darker.
        const NOISE: f32 = 12.;
        let (columns, rows) = (self.width.div_ceil(SIDE), self.height.div_ceil(SIDE));
        let light: Vec<u8> = self
            .pixels
            .as_chunks()
            .0
            .iter()
            .map(|&[r, g, b, _]| ((u32::from(r) * 3 + u32::from(g) * 6 + u32::from(b)) / 10) as u8)
            .collect();
        // For each square of the page the usual brightness, the darkest and the lightest one.
        let mut squares = Vec::with_capacity(columns * rows);
        for n in 0..columns * rows {
            let (left, top) = (n % columns * SIDE, n / columns * SIDE);
            let lines = (top..(top + SIDE).min(self.height)).map(|y| y * self.width);
            let lines = lines.map(|y| &light[y + left..y + (left + SIDE).min(self.width)]);
            let mut values = lines.collect::<Vec<_>>().concat();
            values.sort_unstable();
            let share = |percent| f32::from(values[(values.len() - 1) * percent / 100]);
            squares.push([share(80), share(1), share(99)]);
        }
        let around = |n: usize| {
            let near = |at: usize, count: usize| at.saturating_sub(2)..(at + 3).min(count);
            let (squares, across) = (&squares, near(n % columns, columns));
            near(n / columns, rows)
                .flat_map(move |y| across.clone().map(move |x| squares[y * columns + x][0]))
        };
        // The paper, and how far the ink is away from it: darker, or lighter on dark areas.
        let levels: Vec<[f32; 2]> = (0..columns * rows)
            .map(|n| {
                let [usual, dark, light] = squares[n];
                // A dark square is a letter or a bar with white text on it, not the paper.
                let lightest = around(n).fold(0., f32::max);
                let paper = if usual < 0.6 * lightest {
                    lightest
                } else {
                    usual
                };
                let ink = (paper - dark).max(light - paper);
                [paper, (ink - NOISE).max(40.)]
            })
            .collect();
        // Between the middles of the squares there is no step.
        let share = |at: usize, count: usize| {
            let at = ((at as f32 + 0.5) / SIDE as f32 - 0.5).clamp(0., count as f32 - 1.);
            let first = (at as usize).min(count.saturating_sub(2));
            (first, (first + 1).min(count - 1), at - first as f32)
        };
        let mut out = Vec::with_capacity(light.len());
        for (at, light) in light.iter().enumerate() {
            let (left, right, x) = share(at % self.width, columns);
            let (top, bottom, y) = share(at / self.width, rows);
            let level = |n: usize| {
                let row = |row: usize| {
                    levels[row * columns + left][n] * (1. - x)
                        + levels[row * columns + right][n] * x
                };
                row(top) * (1. - y) + row(bottom) * y
            };
            let ink = ((level(0) - f32::from(*light)).abs() - NOISE).max(0.) / level(1);
            out.push(match ink > 0. {
                true => 255 - (ink.min(1.).powf(0.7) * 255.) as u8,
                false => 255,
            });
        }
        out
    }

    /// The color of the paper around a word, unless the word is in a photo.
    fn paper(&self, word: &Word) -> Option<Color> {
        let wide = |from: f32, to: f32| [from - 3., to + 3.];
        let around = self.area(wide(word.left, word.right), wide(word.top, word.bottom));
        let most = middle(&around)?;
        let like_most = |c: &Color| distance(*c, most) <= 40;
        if around.iter().filter(|c| like_most(c)).count() * 2 < around.len() {
            return None;
        }
        // Blurred letters make it darker, which shows. Above and below them is only paper.
        let x = [word.left, word.right];
        let mut paper = self.area(x, [word.top - 4., word.top - 1.]);
        paper.extend(self.area(x, [word.bottom + 2., word.bottom + 5.]));
        paper.retain(like_most);
        middle(&paper).or(Some(most))
    }

    /// Which pixels of a word have ink, in rows.
    fn dark(&self, word: &Word, paper: Color) -> Vec<Vec<bool>> {
        let area = self.area([word.left, word.right], [word.top, word.bottom]);
        let away: Vec<u32> = area.iter().map(|c| distance(*c, paper).into()).collect();
        let most = away.iter().copied().max().unwrap_or(0).max(1);
        let dark: Vec<bool> = away.into_iter().map(|away| away * 2 >= most).collect();
        let width = (word.right as usize)
            .min(self.width)
            .saturating_sub(word.left as usize);
        dark.chunks(width.max(1)).map(<[bool]>::to_vec).collect()
    }

    /// Fits the sides of a word to its letters, without a line above or below it, which the
    /// recognition takes for a part of the word. Returns the size of the letters and the line
    /// that they stand on.
    fn fit(&self, word: &mut Word) -> Option<(f32, f32)> {
        let rows = self.dark(word, self.paper(word)?);
        let line = |row: &usize| {
            let longest = rows[*row].split(|dark| !dark).map(<[bool]>::len).max();
            word.text.chars().count() > 2 && longest.unwrap_or(0) * 20 >= rows[*row].len() * 17
        };
        let above = (0..rows.len() / 2).rev().find(line);
        let below = (rows.len() / 2..rows.len()).find(line);
        let ink: Vec<usize> = rows
            .iter()
            .map(|row| row.iter().filter(|dark| **dark).count())
            .collect();
        let mut letters = above.map_or(0, |row| row + 1)..below.unwrap_or(rows.len());
        let first = letters.clone().find(|row| ink[*row] > 0)?;
        let last = letters.rfind(|row| ink[*row] > 0)?;
        // Many letters end there, and few go below it.
        let next = |row: usize| if row < last { ink[row + 1] } else { 0 };
        let line =
            (first.midpoint(last)..=last).max_by_key(|row| ink[*row].saturating_sub(next(*row)))?;
        let top = word.top.max(0.).floor();
        (word.top, word.bottom) = (top + first as f32, top + last as f32 + 1.);
        let ink = |column: &usize| rows[first..=last].iter().any(|row| row[*column]);
        let columns = 0..rows[first].len();
        let left = word.left.max(0.).floor();
        word.right = left + columns.clone().rfind(ink)? as f32 + 1.;
        word.left = left + columns.clone().find(ink)? as f32;
        let mut letters = word.text.chars().filter(|c| c.is_alphanumeric()).peekable();
        letters.peek()?;
        if word.text.contains(unspaced) {
            let size = (word.bottom - word.top) / 0.92;
            return Some((size, word.bottom - 0.1 * size));
        }
        let line = top + line as f32 + 1.;
        let height = if letters.any(|c| !LOW.contains(c)) {
            0.73
        } else {
            0.54
        };
        Some(((line - word.top) / height, line))
    }

    /// The color of a word: that of the pixels that differ most from the paper. And how wide
    /// its strokes are: the pixels with ink and in how many pieces a row cuts them.
    fn ink(&self, word: &Word, paper: Color) -> Option<Ink> {
        let mut inside = self.area([word.left, word.right], [word.top, word.bottom]);
        let most: u32 = inside.iter().map(|c| distance(*c, paper)).max()?.into();
        inside.retain(|c| u32::from(distance(*c, paper)) * 10 >= most * 9);
        let rows = self.dark(word, paper);
        let pixels = rows.iter().flatten().filter(|dark| **dark).count();
        let pieces = rows.iter().flat_map(|row| row.split(|dark| !dark));
        let pieces = pieces.filter(|piece| !piece.is_empty()).count();
        Some(Ink {
            color: middle(&inside)?,
            stroke: pixels as f32 / pieces.max(1) as f32,
        })
    }

    /// Where the number of a footnote starts that stands raised right behind a word, and how
    /// many signs that do not touch each other are in front of it. That is none for a word
    /// that is nothing else.
    fn raised(&self, word: &Word, y: f32, size: f32) -> Option<(f32, usize)> {
        let rows = self.dark(word, self.paper(word)?);
        let line = (y - (0.06 * size).max(1.5) - word.top) as usize;
        let width = rows.first()?.len();
        let row = |x: usize| (0..rows.len()).rev().find(|row| rows[*row][x]);
        let low = |x: &usize| row(*x).is_some_and(|row| row >= line);
        // The gap behind the last letter on the line, and what comes after it.
        let start = (0..width).rev().find(low).map_or(0, |x| x + 1);
        let start = (start..width).find(|x| start == 0 || row(*x).is_none())?;
        let start = (start..width).find(|x| row(*x).is_some())?;
        let ink = |row: &usize| rows[*row][start..].contains(&true);
        let height = (0..rows.len()).rev().find(ink)? + 1 - (0..rows.len()).find(ink)?;
        // Quotation marks are lower.
        let ink = |x: usize| row(x).is_some();
        let signs = (0..start).filter(|x| ink(*x) && (*x == 0 || !ink(x - 1)));
        (height as f32 >= 0.38 * size).then_some((word.left + start as f32, signs.count()))
    }

    /// The sides of the only thing in an area if it is a small dot or square.
    fn bullet(&self, area: &Word, size: f32) -> Option<[f32; 4]> {
        let rows = self.dark(area, self.paper(area)?);
        let ink = |row: &usize| rows[*row].contains(&true);
        let (top, bottom) = ((0..rows.len()).find(ink)?, (0..rows.len()).rfind(ink)? + 1);
        let ink = |x: &usize| rows.iter().any(|row| row[*x]);
        let width = rows[0].len();
        let (left, right) = ((0..width).find(ink)?, (0..width).rfind(ink)? + 1);
        let (width, height) = (right - left, bottom - top);
        let dark = rows.iter().flatten().filter(|dark| **dark).count();
        let dot = width.max(height) as f32 <= 0.62 * size
            && width.min(height) as f32 >= 0.12 * size
            && 2 * width.max(height) <= 3 * width.min(height)
            && 3 * dark >= 2 * width * height;
        let (x, y) = (area.left.max(0.).floor(), area.top.max(0.).floor());
        let sides = [left, top, right, bottom].map(|side| side as f32);
        dot.then(|| [x + sides[0], y + sides[1], x + sides[2], y + sides[3]])
    }

    /// Vertical lines, such as the borders of table cells, as [left, top, right, bottom].
    /// They are darker than what is beside them, and longer than letters.
    fn walls(&self) -> Vec<[f32; 4]> {
        const BESIDE: usize = 5;
        const LONG: usize = 50;
        /// Dirt or a line across.
        const HIDDEN: usize = 7;
        let light = |x, y| i32::from(self.at(x, y)[1]);
        let mut walls: Vec<[f32; 4]> = Vec::new();
        for x in BESIDE..self.width.saturating_sub(BESIDE) {
            // Where the line starts and ends.
            let (mut start, mut end) = (0, 0);
            for y in 0..=self.height {
                let line = y < self.height && {
                    let own = light(x, y) + 40;
                    own <= light(x - BESIDE, y) && own <= light(x + BESIDE, y)
                };
                if line {
                    if y > end + HIDDEN {
                        start = y;
                    }
                    end = y;
                } else if (y == end + HIDDEN + 1 || y == self.height) && end - start >= LONG {
                    let [left, top, bottom] = [x, start, end].map(|side| side as f32);
                    // The columns of pixels of one line, which can be a little turned.
                    let same = walls.iter_mut().rev().find(|wall| {
                        left - wall[2] <= 3. && top <= wall[3] + 9. && wall[1] <= bottom + 9.
                    });
                    match same {
                        Some(wall) => {
                            (wall[1], wall[3]) = (wall[1].min(top), wall[3].max(bottom));
                            wall[2] = left;
                        }
                        None => walls.push([left, top, left, bottom]),
                    }
                }
            }
        }
        walls
    }
}

struct Ink {
    color: Color,
    /// The width of the strokes in pixels.
    stroke: f32,
}

fn distance(a: Color, b: Color) -> u8 {
    let away = a.iter().zip(b).map(|(a, b)| a.abs_diff(b));
    away.max().unwrap_or(0)
}

/// The median of each color. It is needed very often, and counting is faster than sorting.
fn middle(colors: &[Color]) -> Option<Color> {
    let mut counts = [[0; 256]; 3];
    for color in colors {
        for (counts, value) in counts.iter_mut().zip(color) {
            counts[usize::from(*value)] += 1;
        }
    }
    let middle = |counts: [usize; 256]| {
        let mut below = 0;
        let value = counts.iter().position(|count| {
            below += count;
            below > colors.len() / 2
        });
        value.map(|value| value as u8)
    };
    let [red, green, blue] = counts.map(middle);
    Some([red?, green?, blue?])
}

fn median(mut values: Vec<f32>) -> Option<f32> {
    values.sort_by(f32::total_cmp);
    values.get(values.len() / 2).copied()
}

/// The letters that are only about half as high as the others.
const LOW: &str = "acegmnopqrsuvwxyzавгджзиклмнопрстухцчшщъыьэюяαγεηικμνοπρσςτυχωı";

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

/// The border of a table cell is read as a letter, or as one more letter of a word.
fn without_walls(line: &mut Vec<Word>, walls: &[[f32; 4]]) {
    for word in line.iter_mut() {
        let (y, middle) = ((word.top + word.bottom) / 2., (word.left + word.right) / 2.);
        for wall in walls.iter().filter(|w| (w[1]..=w[3]).contains(&y)) {
            let sign = ['|', '[', ']'];
            let near = 0.3 * (word.bottom - word.top);
            if word.right - word.left <= 2. * near && wall[0] <= word.right && wall[2] >= word.left
            {
                word.text.clear();
            } else if (word.left - 2. ..word.left + near).contains(&wall[0]) && wall[0] < middle {
                word.left = wall[2] + 2.;
                word.text = word
                    .text
                    .strip_prefix(sign)
                    .unwrap_or(&word.text)
                    .to_owned();
            } else if (word.right - near..word.right + 2.).contains(&wall[2]) && wall[2] > middle {
                word.right = wall[0] - 2.;
                word.text = word
                    .text
                    .strip_suffix(sign)
                    .unwrap_or(&word.text)
                    .to_owned();
            }
        }
    }
    line.retain(|word| !word.text.trim_matches('|').is_empty() && word.right > word.left);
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
    let sentence = (near.max(2)..signs.len())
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
    walls: &[[f32; 4]],
    marks: &mut Vec<[f32; 4]>,
) -> Vec<Part> {
    find_paragraph_signs(&mut line, slope);
    let Some(size) = median(measured.iter().flatten().map(|m| m.0).collect()) else {
        return Vec::new();
    };
    // In a long line a wide gap can come from justified text or an unread footnote.
    let characters: usize = line.iter().map(|word| word.text.chars().count()).sum();
    let widest = if characters >= 40 { 3. } else { 1.2 };
    let mut parts: Vec<Part> = Vec::new();
    for word in line {
        // Arabic words come in the order of reading, from right to left.
        let gap = |last: &Word| (word.left - last.right).max(last.left - word.right);
        let wall = |last: &Word| {
            let between = last.left.min(word.left)..last.right.max(word.right);
            let mut walls = walls
                .iter()
                .filter(|w| w[1] < word.bottom && w[3] > word.top);
            walls.any(|wall| between.contains(&wall[0]))
        };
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
        let shot = Shot {
            width: bitmap.width() as usize,
            height: bitmap.height() as usize,
            pixels: bitmap.as_rgba_bytes(),
        };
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
        let (source, areas, walls) = source(&shot, lines, point)?;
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
    mut lines: Lines,
    point: impl Fn(f32, f32) -> (f32, f32),
) -> Result<(Source, Vec<Areas>, Vec<[f32; 4]>)> {
    let walls = shot.walls();
    // Text that stands on its side stays as it is, like that of other pages.
    lines.retain(|line| {
        let words = line.iter().filter(|word| word.text.chars().count() > 2);
        let sides = words.map(|word| (word.right - word.left) - (word.bottom - word.top));
        median(sides.collect()).is_none_or(|wider| wider > 0.)
    });
    let measured = lines.into_iter().map(|mut line| {
        without_walls(&mut line, &walls);
        let sizes = line.iter_mut().map(|word| shot.fit(word)).collect();
        (line, sizes)
    });
    let lines: Vec<Measured> = measured.collect();
    let slope = slope(&lines);
    let mut marks = Vec::new();
    let mut parts: Vec<Part> = lines
        .into_iter()
        .flat_map(|line| parts(line, slope, shot, &walls, &mut marks))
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
        covers.push(words.iter().enumerate().map(area).collect());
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
    fn the_number_of_a_footnote_is_no_part_of_a_word() {
        for (read, letters, word) in [
            ("Wirkung.ZQX", 8, "Wirkung."),
            ("Deutschlands“.[21]", 14, "Deutschlands“."),
            ("Vaterland).Z2]", 11, "Vaterland)."),
            ("Metern.!!", 7, "Metern."),
            ("Metern.)", 7, "Metern."),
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

    /// Light gray letters beside black ones, on noisy paper, and white ones on a dark bar.
    #[test]
    fn pale_letters_become_as_dark_as_black_ones() {
        let (width, height) = (320, 320);
        let color = |x: usize, y: usize| -> u8 {
            let letter = x % 16 < 3 && y % 32 < 20;
            match y {
                0..96 if letter => 0,
                96..192 if letter => 205,
                224..288 if letter => 255,
                224..288 => 60,
                _ => 250 - (x * 7 + y * 13) as u8 % 9,
            }
        };
        let pixels = (0..width * height).flat_map(|at| [color(at % width, at / width); 4]);
        let shot = Shot {
            width,
            height,
            pixels: pixels.collect(),
        };
        let grey = shot.contrast();
        let at = |x: usize, y: usize| grey[y * width + x];
        for (y, letter, paper) in [(40, 0..60, 230..=255), (136, 0..60, 230..=255)] {
            assert!(letter.contains(&at(161, y)), "{y}: {}", at(161, y));
            assert!(paper.contains(&at(169, y)), "{y}: {}", at(169, y));
        }
        assert!(at(161, 260).abs_diff(at(169, 260)) > 150);
    }
}
