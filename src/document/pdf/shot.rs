//! A picture of a page: its paper and its letters, without the lines that are no text.
use super::paragraphs::unspaced;
use crate::document::scan::Word;
use std::ops::Range;

pub(super) type Color = [u8; 3];
/// An area in pixels, as [left, top, right, bottom].
pub(super) type Area = [f32; 4];

/// The page as it is seen, from the top left corner.
pub(super) struct Shot {
    pub width: usize,
    pub height: usize,
    /// Four bytes per pixel, the last one unused.
    pub pixels: Vec<u8>,
}

/// What has been taken out of a picture.
pub(super) struct Drawn {
    /// The borders of table cells, from top to bottom.
    pub walls: Vec<Area>,
    /// Lines across the page: underlines and other borders.
    pub rules: Vec<Area>,
    /// The numbers of footnotes in brackets.
    pub marks: Vec<Area>,
}

/// The letters of a word.
pub(super) struct Ink {
    pub color: Color,
    /// The width of the strokes in pixels.
    pub stroke: f32,
}

/// The size of the squares of a page that have paper and ink of their own.
const SIDE: usize = 32;

/// The letters that are only about half as high as the others.
const LOW: &str = "acegmnopqrsuvwxyzавгджзиклмнопрстухцчшщъыьэюяαγεηικμνοπρσςτυχωı";

impl Shot {
    fn at(&self, x: usize, y: usize) -> Color {
        let at = (y * self.width + x) * 4;
        [0, 1, 2].map(|color| self.pixels[at + color])
    }

    /// The colors in an area, which may reach over the edge.
    pub(super) fn area(&self, x: [f32; 2], y: [f32; 2]) -> Vec<Color> {
        let range = |[from, to]: [f32; 2], size: usize| {
            (from.max(0.) as usize).min(size)..(to.max(0.) as usize).min(size)
        };
        let rows = range(y, self.height);
        rows.flat_map(|y| range(x, self.width).map(move |x| self.at(x, y)))
            .collect()
    }

    /// The brightness of all pixels.
    fn light(&self) -> Vec<u8> {
        let light = |&[r, g, b, _]: &[u8; 4]| {
            ((u32::from(r) * 3 + u32::from(g) * 6 + u32::from(b)) / 10) as u8
        };
        self.pixels.as_chunks().0.iter().map(light).collect()
    }

    /// For each square of the page the brightness of the paper, and how far the ink is away
    /// from it: darker, or lighter on dark areas.
    fn levels(&self, light: &[u8]) -> Vec<[f32; 2]> {
        let (columns, rows) = (self.width.div_ceil(SIDE), self.height.div_ceil(SIDE));
        // The usual brightness, the darkest and the lightest one.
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
        let level = |n: usize| {
            let [usual, dark, light] = squares[n];
            // A dark square is a letter or a bar with white text on it, not the paper.
            let lightest = around(n).fold(0., f32::max);
            let paper = if usual < 0.6 * lightest {
                lightest
            } else {
                usual
            };
            [paper, (paper - dark).max(light - paper)]
        };
        (0..columns * rows).map(level).collect()
    }

    /// The brightness of all pixels, with pale text as black as any other: the recognition
    /// takes light gray for paper when there is black text on the page too.
    pub(super) fn contrast(&self) -> Vec<u8> {
        /// Dirt and the noise of a scanner stay below this, and are not made any darker.
        const NOISE: f32 = 12.;
        let (columns, rows) = (self.width.div_ceil(SIDE), self.height.div_ceil(SIDE));
        let light = self.light();
        let mut levels = self.levels(&light);
        for level in &mut levels {
            level[1] = (level[1] - NOISE).max(40.);
        }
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

    /// Takes out what is no text but is read as such, or hides the letters that it touches:
    /// the borders of tables, underlines and the numbers of footnotes in brackets. The text
    /// recognition of Windows leaves out whole words beside them.
    pub(super) fn clean(&mut self) -> Drawn {
        let light = self.light();
        let levels = self.levels(&light);
        let columns = self.width.div_ceil(SIDE);
        let ink = |(at, light): (usize, &u8)| {
            let (x, y) = (at % self.width, at / self.width);
            (levels[y / SIDE * columns + x / SIDE][0] - f32::from(*light)).abs() > 24.
        };
        let mut ink: Vec<bool> = light.iter().enumerate().map(ink).collect();
        let mut marks = self.take_marks(&mut ink);
        let walls = self.take_lines(&mut ink, false);
        let rules = self.take_lines(&mut ink, true);
        // Those that touched a line.
        marks.extend(self.take_marks(&mut ink));
        Drawn {
            walls,
            rules,
            marks,
        }
    }

    /// Takes out the thin lines that go `across` the page, or else down.
    fn take_lines(&mut self, ink: &mut [bool], across: bool) -> Vec<Area> {
        let width = self.width;
        let (length, sides) = match across {
            true => (width, self.height),
            false => (self.height, width),
        };
        let index = |along: usize, side: usize| match across {
            true => side * width + along,
            false => along * width + side,
        };
        let mut lines: Vec<[usize; 4]> = Vec::new();
        // Pieces of one pixel width, to both sides of a line up to the paper.
        let mut taken: Vec<(usize, usize, usize)> = Vec::new();
        for side in 0..sides {
            let mut end = 0;
            while end < length {
                let start = end;
                let run = |mut end: usize| {
                    while end < length && ink[index(end, side)] {
                        end += 1;
                    }
                    end
                };
                end = run(start);
                // The pale border of a scanned table has a few small gaps.
                let shortest = if across { 120 } else { 50 };
                let (mut far, mut gaps) = (end, 0);
                while far >= start + 24
                    && let Some(next) = (far..length.min(far + 4)).find(|a| ink[index(*a, side)])
                {
                    gaps += next - far;
                    far = run(next);
                    if 25 * gaps <= far - start && far - start >= shortest {
                        end = far;
                    }
                }
                let long = end - start;
                end += 1;
                if long < 10 {
                    continue;
                }
                let reach = |along: usize| {
                    let before = (0..side).rev().take(14);
                    let before = before.take_while(|s| ink[index(along, *s)]).count();
                    let behind = (side + 1..sides).take(14);
                    let behind = behind.take_while(|s| ink[index(along, *s)]).count();
                    (side - before, side + behind + 1)
                };
                let reach: Vec<(usize, usize)> = (start..start + long).map(reach).collect();
                let usual = |mut of: Vec<usize>| {
                    of.sort_unstable();
                    of[long / 2]
                };
                let thick = usual(reach.iter().map(|(from, to)| to - from).collect());
                let from = usual(reach.iter().map(|(from, _)| *from).collect());
                let to = usual(reach.iter().map(|(_, to)| *to).collect());
                let thicker = |by: usize| {
                    let crossed = reach.iter().filter(|(from, to)| to - from > thick + by);
                    crossed.count()
                };
                let border = long >= shortest && long >= 20 * thick;
                let underline = || {
                    let letters = 4 * thicker(1) <= if long < 36 { 0 } else { long };
                    across && letters && self.underlines(ink, [start, from, start + long, to])
                };
                if thick > 5 || long < 6 * thick || !(border || underline()) {
                    continue;
                }
                // The edge of a scanned line is not straight. Any other piece that is thicker
                // belongs to a letter that touches the line or crosses it.
                let more = usize::from(4 * thicker(0) > long);
                taken.extend(reach.iter().enumerate().filter_map(|(n, &(first, last))| {
                    let along = start + n;
                    if last - first <= thick + more {
                        return Some((along, first, last));
                    }
                    match (first < from, last > to) {
                        (true, false) => Some((along, from, last)),
                        (false, true) => Some((along, first, to)),
                        _ => None,
                    }
                }));
                // The same line in the row before, which can be a little turned.
                let same = lines.iter_mut().rev().find(|line| {
                    side <= line[3] + 3 && start <= line[2] + 9 && line[0] <= start + long + 9
                });
                match same {
                    Some(line) => {
                        line[0] = line[0].min(start);
                        line[2] = line[2].max(start + long);
                        line[3] = side + 1;
                    }
                    None => lines.push([start, side, start + long, side + 1]),
                }
            }
        }
        for (along, from, to) in taken {
            // One pixel more, as the edge of a line is blurred.
            let before = from.checked_sub(1).filter(|s| !ink[index(along, *s)]);
            let behind = Some(to).filter(|s| *s < sides && !ink[index(along, *s)]);
            let beyond = |s: Option<usize>| {
                let s = s.filter(|s| *s < sides).map(|s| index(along, s));
                s.filter(|at| !ink[*at])
            };
            let paper = before.and_then(|s| beyond(s.checked_sub(1)));
            if let Some(paper) = paper.or_else(|| behind.and_then(|s| beyond(Some(s + 1)))) {
                for s in before.unwrap_or(from)..behind.map_or(to, |s| s + 1) {
                    let at = index(along, s);
                    self.pixels.copy_within(paper * 4..paper * 4 + 4, at * 4);
                    ink[at] = false;
                }
            }
        }
        let area = |[start, from, end, to]: [usize; 4]| match across {
            true => [start, from, end, to],
            false => [from, start, to, end],
        };
        let lines = lines.into_iter().map(area);
        lines.map(|line| line.map(|side| side as f32)).collect()
    }

    /// Whether a line stands below a word, as [left, top, right, bottom]. The lower line of
    /// "=", "旦" or "三" is a part of one sign.
    fn underlines(&self, ink: &[bool], [left, top, right, bottom]: [usize; 4]) -> bool {
        let long = right - left;
        let above = |x: usize, up: usize| ink[(top - up) * self.width + x];
        // From the line to the top of the letters above it.
        let mut high = 0;
        for up in 1..=top.min(60) {
            if (left..right).any(|x| above(x, up)) {
                high = up;
            } else if up > high + if high == 0 { 10 } else { 5 } {
                break;
            }
        }
        let zone = high.min(16);
        let filled = |x: &usize| (1..=zone).any(|up| above(*x, up));
        let ends = (left..right).find(filled).zip((left..right).rfind(filled));
        let Some((first, last)) = ends else {
            return false;
        };
        // A gap between two letters, upright or in italics.
        let gap = |x: usize| {
            [0, 1].into_iter().any(|slant| {
                (1..=zone).all(|up| {
                    let x = x + slant * up / 5;
                    x < last && !above(x, up)
                })
            })
        };
        if 5 * (last - first) < 2 * long || !(first..last).any(gap) {
            return false;
        }
        if long >= 36 {
            return 4 * long >= 5 * high;
        }
        // The bottom of a round letter is wider further up.
        let ends = [left.checked_sub(2), Some(right + 1)];
        let mut ends = ends.into_iter().flatten().filter(|x| *x < self.width);
        if ends.any(|x| (top..bottom).any(|y| ink[y * self.width + x])) {
            return false;
        }
        let below = long >= 16 && 12 * (first - left) <= long && 5 * (right - last) <= long;
        // As in the prints of web pages.
        let pale = || {
            let middle = left + long / 2;
            let paper = self.at(middle, (bottom + 1).min(self.height - 1));
            let most = |x: Range<usize>, y: Range<usize>| {
                let area = y.flat_map(|y| x.clone().map(move |x| (x, y)));
                let away = area.map(|(x, y)| u32::from(distance(self.at(x, y), paper)));
                away.max().unwrap_or(0)
            };
            5 * most(middle..middle + 1, top..bottom) <= 3 * most(left..right, top - high..top)
        };
        let longer = match long {
            ..16 => 10 * long >= 7 * high,
            _ => 4 * long >= 5 * high,
        };
        longer && (below || pale())
    }

    /// Takes out raised numbers in brackets, as in "Ende.[16]". They are too small to be read
    /// well, and the word before them suffers too.
    fn take_marks(&mut self, ink: &mut [bool]) -> Vec<Area> {
        let (width, height) = (self.width, self.height);
        let dark = |x: usize, y: usize| ink[y * width + x];
        // An upright line of a bracket with a foot at both ends, all to the right or all to the
        // left. An underline below makes it a little longer.
        let bracket = |x: usize, top: usize, bottom: usize, opens: bool| {
            let high = bottom - top;
            let at = |far: usize| {
                let x = if opens { x + far } else { x.checked_sub(far)? };
                (x < width).then_some(x)
            };
            let free = |x: usize| (top + high / 4..bottom - high / 3).all(|y| !dark(x, y));
            // A parenthesis goes on above and below its middle.
            let foot = |x: usize| {
                (dark(x, top) || dark(x, top + 1))
                    && (dark(x, bottom - 1) || dark(x, bottom - 2))
                    && !(top > 0 && dark(x, top - 1) || bottom < height && dark(x, bottom))
            };
            let mut feet = (1..=(high / 5).max(3))
                .map_while(at)
                .take_while(|x| foot(*x));
            feet.any(free)
        };
        let (mut opening, mut closing) = (Vec::new(), Vec::new());
        for x in 0..width {
            let mut end = 0;
            while end < height {
                let top = end;
                while end < height && dark(x, end) {
                    end += 1;
                }
                if (9..=44).contains(&(end - top)) {
                    if bracket(x, top, end, true) {
                        opening.push((x, top, end));
                    }
                    if bracket(x, top, end, false) {
                        closing.push((x, top, end));
                    }
                }
                end += 1;
            }
        }
        let mut marks: Vec<[usize; 4]> = Vec::new();
        for (left, top, bottom) in opening {
            let high = bottom - top;
            let mut closing = closing.iter().filter(|(x, t, b)| {
                (left + high / 2..left + 5 * high).contains(x)
                    && t.abs_diff(top) <= 2
                    && b.abs_diff(bottom) <= 2
            });
            let Some(&(near, ..)) = closing.next() else {
                continue;
            };
            let far = closing.take_while(|(x, ..)| *x <= near + 3).last();
            let right = far.map_or(near, |(x, ..)| *x) + 1;
            let full = |y: &usize| (left..right).all(|x| dark(x, *y));
            let line = (top..bottom).rev().take_while(full).count();
            let low = (bottom..(bottom + 5).min(height)).rev().find(full);
            let bottom = bottom - line;
            // The brackets reach lower than the number.
            let foot = |x: &usize| dark(*x, bottom - 1) || dark(*x, bottom - 2);
            let inside = left + (left..right).take_while(foot).count()
                ..right - (left..right).rev().take_while(foot).count();
            let filled = |y: &usize| inside.clone().any(|x| dark(x, *y));
            let rows = (top..bottom).filter(filled).count();
            let open = (top..top + 2).any(|y| !filled(&y) || !full(&y))
                && !(bottom - high / 8 - 1..bottom).any(|y| filled(&y));
            if !open
                || 5 * rows < 2 * high
                || marks
                    .iter()
                    .any(|mark| left < mark[2] && top < mark[3] && mark[1] < bottom)
            {
                continue;
            }
            // The word in front of it stands lower.
            let front = (left.saturating_sub(4 * high)..left.saturating_sub(3))
                .rev()
                .filter_map(|x| {
                    if !(top..bottom).any(|y| dark(x, y)) {
                        return None;
                    }
                    // Not the letters of the next line.
                    let rows = (top..(bottom + high / 2).min(height)).rev();
                    let stand = rows.skip_while(|y| dark(x, *y)).find(|y| dark(x, *y))?;
                    Some((stand, x))
                });
            let mut front: Vec<(usize, usize)> = front.collect();
            if 3 * front.len() < high || front[0].1 + 2 * high < left {
                continue;
            }
            front.sort_unstable_by(|a, b| b.cmp(a));
            let raised = |(stand, _): &(usize, usize)| 8 * (stand + 1) >= 8 * bottom + high;
            if front.get(front.len() / 4).is_some_and(raised) {
                let low = low.map_or(bottom + line, |low| low + 1);
                // One pixel more, as the edge is blurred.
                marks.push([left, top, (right + 1).min(width), low]);
            }
        }
        let mut areas = Vec::new();
        for [left, top, right, bottom] in marks {
            let area = [left, top, right, bottom].map(|side| side as f32);
            let around = (top.saturating_sub(2)..(bottom + 2).min(height))
                .flat_map(|y| (y * width + left)..(y * width + right));
            let paper: Vec<Color> = around
                .filter(|at| !ink[*at])
                .map(|at| {
                    self.pixels[at * 4..at * 4 + 3]
                        .try_into()
                        .unwrap_or_default()
                })
                .collect();
            if let Some([red, green, blue]) = middle(&paper) {
                // The end of a letter in the line above stays: what is connected to it there.
                let sides = left.saturating_sub(2)..(right + 3).min(width);
                let dark = |x: usize, y: usize| ink[y * width + x];
                let first = top.saturating_sub(3);
                let mut kept: Vec<bool> = sides.clone().map(|x| dark(x, first)).collect();
                let mut wipe = Vec::new();
                for y in first + 1..(bottom + 1).min(height) {
                    let from = |n: usize| &kept[n.saturating_sub(1)..(n + 2).min(kept.len())];
                    let mut next: Vec<bool> = (0..kept.len())
                        .map(|n| y < top + 2 && dark(sides.start + n, y) && from(n).contains(&true))
                        .collect();
                    for n in (1..next.len()).chain((0..next.len() - 1).rev()) {
                        let beside = next[n.saturating_sub(1)] || next[(n + 1).min(next.len() - 1)];
                        next[n] |= y < top + 2 && dark(sides.start + n, y) && beside;
                    }
                    kept = next;
                    for (x, kept) in sides.clone().zip(&kept) {
                        // Its underline can be a little longer.
                        let line = 4 * y > top + 3 * bottom;
                        // The blurred edge, but not of a letter that touches it.
                        let edge = x + 1 == left && !(x > 0 && dark(x - 1, y));
                        if !kept && ((left..right).contains(&x) || line || edge) {
                            wipe.push(y * width + x);
                        }
                    }
                }
                for at in wipe {
                    self.pixels[at * 4..at * 4 + 3].copy_from_slice(&[red, green, blue]);
                    ink[at] = false;
                }
            }
            areas.push(area);
        }
        areas
    }

    /// The color of the paper around a word, unless the word is in a photo.
    pub(super) fn paper(&self, word: &Word) -> Option<Color> {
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
    pub(super) fn dark(&self, word: &Word, paper: Color) -> Vec<Vec<bool>> {
        let area = self.area([word.left, word.right], [word.top, word.bottom]);
        let away: Vec<u32> = area.iter().map(|c| distance(*c, paper).into()).collect();
        let most = away.iter().copied().max().unwrap_or(0).max(1);
        let dark: Vec<bool> = away.into_iter().map(|away| away * 2 >= most).collect();
        let width = (word.right as usize)
            .min(self.width)
            .saturating_sub(word.left as usize);
        dark.chunks(width.max(1)).map(<[bool]>::to_vec).collect()
    }

    /// Fits the sides of a word to its letters. Returns their size and the line that they
    /// stand on.
    pub(super) fn fit(&self, word: &mut Word) -> Option<(f32, f32)> {
        let rows = self.dark(word, self.paper(word)?);
        let ink: Vec<usize> = rows
            .iter()
            .map(|row| row.iter().filter(|dark| **dark).count())
            .collect();
        let first = ink.iter().position(|ink| *ink > 0)?;
        let last = ink.iter().rposition(|ink| *ink > 0)?;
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
    pub(super) fn ink(&self, word: &Word, paper: Color) -> Option<Ink> {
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
    pub(super) fn raised(&self, word: &Word, y: f32, size: f32) -> Option<(f32, usize)> {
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

    /// What stands `behind` or in front of a word but has not been read, as its left and its
    /// right side. And whether it can go: behind a word the raised number of a footnote, and
    /// in front of it signs such as "„…", which are not higher than a comma.
    pub(super) fn rest(
        &self,
        word: &Word,
        y: f32,
        size: f32,
        behind: bool,
    ) -> Option<(f32, f32, bool)> {
        let paper = self.paper(word)?;
        let rows = [y - 1.05 * size, y + 0.1 * size];
        // From the side of the word.
        let column = |far: usize| match behind {
            true => word.right + 2. + far as f32,
            false => word.left - 3. - far as f32,
        };
        let ink = |far: usize, rows: [f32; 2]| {
            let x = column(far);
            let column = self.area([x, x + 1.], rows);
            column.iter().any(|color| distance(*color, paper) > 60)
        };
        let near = |share: f32| (share * size) as usize;
        let start = (0..near(0.7)).find(|far| ink(*far, rows))?;
        let blank = |far: &usize| !(*far..far + near(0.3).max(1)).any(|far| ink(far, rows));
        let end = (start..start + near(3.)).find(blank)?;
        let within = |rows: [f32; 2]| (start..end).any(|far| ink(far, rows));
        // There can be an underline below it.
        let blank = |row: usize| {
            let row = y - 0.5 * size + row as f32;
            !within([row, row + 1.])
        };
        let raised = end - start <= near(1.3)
            && within([y - 1.05 * size, y - 0.8 * size])
            && (0..near(0.5)).any(blank);
        let low = !within([y - 1.05 * size, y - 0.25 * size]);
        let (from, to) = (column(start), column(end));
        let (left, right) = if behind {
            (from, to)
        } else {
            (to + 1., from + 1.)
        };
        Some((left, right, if behind { raised } else { low }))
    }

    /// The sides of the only thing in an area if it is a small dot or square.
    pub(super) fn bullet(&self, area: &Word, size: f32) -> Option<[f32; 4]> {
        let rows = self.dark(area, self.paper(area)?);
        let ink = |row: &usize| rows[*row].contains(&true);
        let (top, bottom) = ((0..rows.len()).find(ink)?, (0..rows.len()).rfind(ink)? + 1);
        let ink = |x: &usize| rows.iter().any(|row| row[*x]);
        let width = rows[0].len();
        let (left, right) = ((0..width).find(ink)?, (0..width).rfind(ink)? + 1);
        let (width, height) = (right - left, bottom - top);
        let dark = rows.iter().flatten().filter(|dark| **dark).count();
        let high = width.max(height) as f32 / size;
        let dot = high <= 0.62 && 3 * dark >= 2 * width * height;
        // Filled, with straight or round sides, as no letter is. So are the red and green
        // triangles in front of a number.
        let side = |row: &Vec<bool>| {
            let ends = row
                .iter()
                .position(|d| *d)
                .zip(row.iter().rposition(|d| *d));
            ends.filter(|(from, to)| row[*from..=*to].iter().all(|dark| *dark))
        };
        let sides: Option<Vec<_>> = rows[top..bottom].iter().map(side).collect();
        let filled = sides.is_some_and(|sides| {
            (0..height).all(|a| {
                (a..height).step_by(2).all(|b| {
                    let (a, b, middle) = (sides[a], sides[b], sides[a + (b - a) / 2]);
                    2 * middle.0 <= a.0 + b.0 + 2 && 2 * middle.1 + 2 >= a.1 + b.1
                })
            })
        });
        let dot = (dot || filled && height >= 6 && high <= 0.9)
            && width.min(height) as f32 >= 0.12 * size
            && 2 * width.max(height) <= 3 * width.min(height);
        let (x, y) = (area.left.max(0.).floor(), area.top.max(0.).floor());
        let sides = [left, top, right, bottom].map(|side| side as f32);
        dot.then(|| [x + sides[0], y + sides[1], x + sides[2], y + sides[3]])
    }
}

fn distance(a: Color, b: Color) -> u8 {
    let away = a.iter().zip(b).map(|(a, b)| a.abs_diff(b));
    away.max().unwrap_or(0)
}

/// The median of each color. It is needed very often, and counting is faster than sorting.
pub(super) fn middle(colors: &[Color]) -> Option<Color> {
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

pub(super) fn median(mut values: Vec<f32>) -> Option<f32> {
    values.sort_by(f32::total_cmp);
    values.get(values.len() / 2).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Black areas on white paper, each as [left, top, right, bottom].
    fn drawn(areas: &[[usize; 4]]) -> Shot {
        let (width, height) = (240, 80);
        let mut pixels = vec![255; width * height * 4];
        for &[left, top, right, bottom] in areas {
            for at in (top..bottom).flat_map(|y| (y * width + left)..(y * width + right)) {
                pixels[at * 4..at * 4 + 3].fill(0);
            }
        }
        Shot {
            width,
            height,
            pixels,
        }
    }

    #[test]
    fn a_triangle_in_front_of_a_text_is_a_sign_and_a_letter_is_not() {
        let word = Word {
            text: "v".into(),
            left: 40.,
            top: 18.,
            right: 56.,
            bottom: 34.,
        };
        let sign = |areas: &[[usize; 4]]| drawn(areas).bullet(&word, 20.);
        let down: Vec<_> = (0..14)
            .map(|y| [41 + y / 2, 19 + y, 55 - y / 2, 20 + y])
            .collect();
        let right: Vec<_> = (0..14)
            .map(|x| [41 + x, 19 + x / 2, 42 + x, 33 - x / 2])
            .collect();
        let v: Vec<_> = (0..14)
            .flat_map(|y| {
                let (left, right) = (41 + y / 2, 55 - y / 2);
                [
                    [left, 19 + y, left + 3, 20 + y],
                    [right - 3, 19 + y, right, 20 + y],
                ]
            })
            .collect();
        assert_eq!(sign(&down), Some([41., 19., 55., 33.]));
        assert_eq!(sign(&right), Some([41., 19., 55., 33.]));
        assert_eq!(sign(&v), None);
        // "T", "L" and "7".
        assert_eq!(sign(&[[41, 19, 55, 23], [46, 19, 50, 33]]), None);
        assert_eq!(sign(&[[41, 19, 45, 33], [41, 29, 55, 33]]), None);
        assert_eq!(sign(&[[41, 19, 55, 23], [50, 19, 55, 33]]), None);
    }

    #[test]
    fn lines_and_the_numbers_of_footnotes_are_taken_out_and_letters_stay() {
        let mut text = Vec::new();
        for x in (10..94).step_by(14) {
            text.extend([
                [x, 20, x + 3, 36],
                [x + 8, 20, x + 11, 36],
                [x, 27, x + 11, 30],
            ]);
        }
        // A letter that goes down through the underline, "=" and "三".
        text.extend([[80, 20, 83, 44], [150, 24, 166, 26], [150, 30, 166, 32]]);
        text.extend([[122, 65, 146, 67], [125, 70, 143, 72], [120, 75, 148, 77]]);
        let mut all = text.clone();
        // An underline, "[1]" and the borders of a table.
        all.extend([
            [10, 39, 91, 41],
            [98, 14, 100, 30],
            [98, 14, 102, 16],
            [98, 28, 102, 30],
            [105, 17, 107, 26],
            [112, 14, 114, 30],
            [110, 14, 114, 16],
            [110, 28, 114, 30],
            [0, 60, 240, 62],
            [200, 0, 202, 80],
        ]);
        let mut shot = drawn(&all);
        let found = shot.clean();
        assert!(shot.pixels == drawn(&text).pixels);
        assert_eq!(found.marks, [[98., 14., 115., 30.]]);
        assert_eq!(found.walls, [[200., 0., 202., 80.]]);
        assert_eq!(found.rules, [[10., 39., 91., 41.], [0., 60., 240., 62.]]);
        // At the height of the text it is a part of it.
        let mut same = text.clone();
        same.extend(all[text.len() + 1..all.len() - 2].iter().map(|area| {
            let [left, top, right, bottom] = *area;
            [left, top + 8, right, bottom + 8]
        }));
        let mut shot = drawn(&same);
        assert!(shot.clean().marks.is_empty());
        assert!(shot.pixels == drawn(&same).pixels);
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
