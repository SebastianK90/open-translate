//! Rebuilds paragraphs from positioned text pieces, so a sentence split by links,
//! bold words or font fallbacks is translated as one text, then sets the
//! translation over the original lines at one size, like a text editor.
//! Page coordinates, y grows upwards.
use std::ops::Range;

#[derive(Clone, Debug)]
pub(super) struct Piece {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub right: f32,
    pub size: f32,
}
impl Piece {
    /// Seen from behind the page, where text from right to left starts on the left.
    pub fn turned(mut self) -> Self {
        (self.x, self.right) = (-self.right, -self.x);
        self
    }
}

/// Lines top to bottom, each with its pieces in reading order (indices into the input).
pub(super) type Paragraph = Vec<Vec<usize>>;

fn similar(a: f32, b: f32) -> bool {
    a <= b * 1.25 && b <= a * 1.25
}

/// Exactly the same size and baseline, as the stretched words of justified text have.
fn exact_line(a: &Piece, b: &Piece) -> bool {
    let big = a.size.max(b.size);
    (a.size - b.size).abs() <= 0.05 * big && (a.y - b.y).abs() <= 0.2 * big
}

/// Same baseline and size, or a smaller raised or lowered mark such as a footnote "[1]".
fn same_line(a: &Piece, b: &Piece) -> bool {
    let big = a.size.max(b.size);
    let dy = (a.y - b.y).abs();
    (similar(a.size, b.size) && dy <= 0.4 * big)
        || (a.size.min(b.size) >= 0.5 * big && dy <= 0.6 * big)
}

/// Appends each item, left to right, to the closest open group it continues.
fn chain<'a, T>(
    mut items: Vec<T>,
    first: impl Fn(&T) -> &'a Piece,
    last: impl Fn(&T) -> &'a Piece,
    same: impl Fn(&Piece, &Piece) -> bool,
    fits: impl Fn(&Piece, &Piece, f32) -> bool,
) -> Vec<Vec<T>> {
    items.sort_by(|a, b| first(a).x.total_cmp(&first(b).x));
    let mut groups: Vec<Vec<T>> = Vec::new();
    for item in items {
        let p = first(&item);
        let best = groups
            .iter()
            .enumerate()
            .filter(|(_, group)| {
                let end = last(group.last().unwrap());
                let big = end.size.max(p.size);
                same(end, p) && fits(end, p, big)
            })
            .min_by(|(_, a), (_, b)| {
                let dy = |g: &Vec<T>| (last(g.last().unwrap()).y - p.y).abs();
                dy(a).total_cmp(&dy(b))
            })
            .map(|(i, _)| i);
        match best {
            Some(i) => groups[i].push(item),
            None => groups.push(vec![item]),
        }
    }
    groups
}

/// A vertical rule (a table cell border) between the end of one piece and the next.
fn walled(walls: &[(f32, f32, f32)], end: &Piece, p: &Piece) -> bool {
    let middle = p.y + 0.3 * p.size;
    walls.iter().any(|&(x, bottom, top)| {
        x > end.right - 0.5 && x < p.x + 0.5 && bottom <= middle && middle <= top
    })
}

/// The lines of a page, before bullets are split off. Same baseline and a small gap: one line.
/// Columns, table cells and side boxes stay apart; the limit matches the one that splits text
/// objects into spans.
pub(super) fn lines(pieces: &[Piece], walls: &[(f32, f32, f32)]) -> Vec<Vec<usize>> {
    let lines: Vec<Vec<usize>> = chain(
        (0..pieces.len()).collect(),
        |&i| &pieces[i],
        |&i| &pieces[i],
        same_line,
        |end, p, big| {
            let gap = p.x - end.right;
            // A big heading does not reach further to the text in the column beside it.
            let small = end.size.min(p.size);
            gap > -0.5 * big && gap < 0.9 * small && !walled(walls, end, p)
        },
    );
    join_justified(pieces, lines, walls)
}

/// `walls` are thin vertical lines as (x, bottom, top): text never joins across one.
/// `marks` are small graphics as [left, bottom, right, top], such as drawn list bullets.
pub(super) fn paragraphs(
    pieces: &[Piece],
    walls: &[(f32, f32, f32)],
    marks: &[[f32; 4]],
) -> Vec<Paragraph> {
    // A list bullet in front of its text stays as it is: bullet and item text each
    // start a paragraph of their own.
    let mut lines: Vec<Vec<usize>> = lines(pieces, walls)
        .into_iter()
        .flat_map(|mut line| {
            let bullet =
                (line.len() > 1 && is_bullet(&pieces[line[0]].text)).then(|| vec![line.remove(0)]);
            bullet.into_iter().chain(std::iter::once(line))
        })
        .collect();
    let items = item_starts(pieces, &lines, marks);
    let metrics = |line: &[usize]| {
        let first = &pieces[line[0]];
        let right = line
            .iter()
            .map(|&i| pieces[i].right)
            .fold(f32::MIN, f32::max);
        let chars: usize = line.iter().map(|&i| pieces[i].text.chars().count()).sum();
        (first.x, right, first.y, first.size, chars)
    };
    lines.sort_by(|a, b| {
        let (a, b) = (metrics(a), metrics(b));
        b.2.total_cmp(&a.2).then(a.0.total_cmp(&b.0))
    });
    // The next line continues a paragraph when it starts at the same left edge right
    // below a full prose line. Short lines (table cells, headings) end a paragraph, unless
    // the words show that they go on.
    let mut result: Vec<(Paragraph, f32, f32, usize)> = Vec::new();
    for line in lines {
        let (left, right, y, size, chars) = metrics(&line);
        let open = result
            .iter_mut()
            .rev()
            .take(32)
            .find(|(paragraph, start, end, total)| {
                let (_, last_right, last_y, last_size, last_chars) =
                    metrics(paragraph.last().unwrap());
                !items.contains(&line[0])
                    && similar(last_size, size)
                    && last_y > y
                    && last_y - y <= 1.8 * size
                    && (left - *start).abs() <= 2.0 * size
                    && (last_chars >= 20 && last_right >= *end - 6.0 * size
                        || goes_on(
                            &line_text(pieces, paragraph.last().unwrap()),
                            &line_text(pieces, &line),
                        ))
                    && *total + chars <= 4_000
            });
        match open {
            Some((paragraph, _, end, total)) => {
                paragraph.push(line);
                *end = end.max(right);
                *total += chars;
            }
            None => result.push((vec![line], left, right, chars)),
        }
    }
    result
        .into_iter()
        .map(|(paragraph, ..)| paragraph)
        .collect()
}

/// Whether the words of a short line go on in the next one, as in a narrow table cell:
/// "Growth of the / Population", "Regierungs- / form" or "Staats- und / Regierungsform".
fn goes_on(line: &str, next: &str) -> bool {
    let (line, next) = (line.trim(), next.trim());
    let cut = |word: &str| {
        let word = word.strip_suffix('-');
        word.is_some_and(|word| word.ends_with(char::is_alphabetic))
    };
    let lower = |text: &str| text.starts_with(char::is_lowercase);
    // Hardly any line ends with a word like "the", but "5 km" can be the end.
    let mut words = line.split_whitespace().rev();
    let small = |word: &str| word.chars().count() <= 3 && word.chars().all(char::is_lowercase);
    let small = words.next().is_some_and(small)
        && words
            .next()
            .is_some_and(|word| !word.ends_with(|c: char| c.is_ascii_digit()))
        && next.starts_with(char::is_alphabetic);
    line.split_whitespace().rev().take(2).any(cut)
        || small && !lower(line)
        || lower(next) && !lower(line) && !line.ends_with(['.', ',', ';', ':', '!', '?'])
}

/// A list bullet: one mark such as "▪" or "–" on its own, before the item text. Word uses
/// symbol fonts, whose characters have codes from U+F000.
pub(super) fn is_bullet(text: &str) -> bool {
    let mark = text.trim();
    mark.chars().count() == 1
        && ("•▪▫◦‣●○■□·–—-*►▸➢✓✔→".contains(mark)
            || mark.starts_with(|c| ('\u{f000}'..='\u{f0ff}').contains(&c)))
}

/// The number or bullet a line of text begins with, as its style and position in the list:
/// "2) Text" is the second of the style "1)". Bullets all have the position 0.
fn label(text: &str) -> Option<(String, u32)> {
    let (word, _) = text.trim_start().split_once(char::is_whitespace)?;
    if is_bullet(word) {
        return Some((word.into(), 0));
    }
    let inner = word.strip_suffix(['.', ')'])?;
    let number = inner.strip_prefix('(').unwrap_or(inner);
    let mut letters = number.chars();
    let (style, position) = match (letters.next()?, letters.next()) {
        (c @ 'a'..='z', None) => ('a', c as u32 - 'a' as u32 + 1),
        (c @ 'A'..='Z', None) => ('A', c as u32 - 'A' as u32 + 1),
        _ if number.len() <= 3 => ('1', number.parse().ok()?),
        _ => return None,
    };
    Some((word.replace(number, &style.to_string()), position))
}

/// The first pieces of all lines that begin a list item or a table row: a bullet, a number
/// or another short text stands apart to the left, or the line begins with a label and
/// another line does so with the one before or after. A date at a line start ("12. Mai")
/// has no such neighbor.
fn item_starts(
    pieces: &[Piece],
    lines: &[Vec<usize>],
    marks: &[[f32; 4]],
) -> std::collections::HashSet<usize> {
    let texts: Vec<String> = lines.iter().map(|line| line_text(pieces, line)).collect();
    let labels: Vec<_> = texts.iter().map(|text| label(text)).collect();
    let level = |a: f32, b: f32, size: f32| (a - b).abs() <= 0.4 * size;
    // A text or graphic that ends here is right in front of this piece.
    let before = |right: f32, p: &Piece| (-0.1..=3.).contains(&((p.x - right) / p.size));
    // Short texts in front of another line, and the lines they stand before.
    let mut items = std::collections::HashSet::new();
    let short = lines.iter().zip(&texts);
    for (line, _) in short.filter(|(_, text)| text.trim().chars().count() <= 6) {
        let last = &pieces[*line.last().unwrap()];
        for other in lines {
            let first = &pieces[other[0]];
            if before(last.right, first) && level(last.y, first.y, first.size) {
                items.extend([line[0], other[0]]);
            }
        }
    }
    let mut places: std::collections::HashMap<_, Vec<f32>> = std::collections::HashMap::new();
    for (line, label) in lines.iter().zip(&labels) {
        if let Some(label) = label {
            let x = pieces[line[0]].x;
            places.entry(label.clone()).or_default().push(x);
        }
    }
    let begins = |line: &[usize], label: &Option<(String, u32)>| {
        let first = &pieces[line[0]];
        let labeled = label.as_ref().is_some_and(|(style, position)| {
            let near = |position: u32| {
                places
                    .get(&(style.clone(), position))
                    .into_iter()
                    .flatten()
                    .filter(|&&x| (x - first.x).abs() <= 1.5 * first.size)
                    .count()
            };
            match position {
                0 => near(0) > 1,
                _ => near(position + 1) + near(position - 1) > 0,
            }
        });
        labeled
            || is_bullet(&first.text)
            || marks.iter().any(|&[left, bottom, right, top]| {
                let (width, height) = (right - left, top - bottom);
                let middle = (bottom + top) / 2. - first.y;
                before(right, first)
                    && width.min(height) >= 0.12 * first.size
                    && width.max(height) <= 0.8 * first.size
                    && width.max(height) <= 2. * width.min(height)
                    && (-0.1..=0.8).contains(&(middle / first.size))
                    // An icon after a text belongs to that text.
                    && !pieces.iter().any(|p| {
                        level(p.y, first.y, first.size)
                            && (-0.5..=1.).contains(&((left - p.right) / first.size))
                    })
            })
    };
    items.extend(
        lines
            .iter()
            .zip(&labels)
            .filter(|(line, label)| begins(line, label))
            .map(|(line, _)| line[0]),
    );
    items
}

/// The ends and the baseline of a part of a line.
struct Segment {
    left: f32,
    right: f32,
    y: f32,
    chars: usize,
}

/// All parts of lines on a page, to tell the gap between two columns from a wide one between
/// two words of justified text.
struct Segments {
    all: Vec<Segment>,
    /// The left and right end of each column: at least two long lines have both.
    columns: Vec<(f32, f32)>,
}

impl Segments {
    fn new(pieces: &[Piece], segments: &[Vec<usize>]) -> Self {
        let segment = |segment: &Vec<usize>| Segment {
            left: pieces[segment[0]].x,
            right: pieces[segment[segment.len() - 1]].right,
            y: pieces[segment[0]].y,
            chars: line_text(pieces, segment).trim().chars().count(),
        };
        let all: Vec<Segment> = segments.iter().map(segment).collect();
        let (mut once, mut columns) = (Vec::new(), Vec::new());
        for line in all.iter().filter(|line| line.chars >= 30) {
            let same = |c: &(f32, f32)| level(c.0, line.left) && level(c.1, line.right);
            if columns.iter().any(same) {
                continue;
            }
            let found = if once.iter().any(same) {
                &mut columns
            } else {
                &mut once
            };
            found.push((line.left, line.right));
        }
        Self { all, columns }
    }

    /// Whether at least two other lines begin or end at a gap as well. A label in front of
    /// its text, such as "1.", is no column.
    fn at_columns(&self, end: &Piece, p: &Piece) -> bool {
        let near = |a: f32, b: f32| (a - b).abs() <= 0.05 * end.size.max(p.size);
        let others = |same: &dyn Fn(&Segment) -> bool| {
            let away = |line: &&Segment| (line.y - p.y).abs() > 0.4 * p.size && line.chars > 6;
            let lines = self.all.iter().filter(away).filter(|line| same(line));
            lines.take(2).count() == 2
        };
        // It is the first text of a line, while a stretched word has another one before it.
        let label = self.all.iter().any(|own| {
            let before = |line: &Segment| near(line.y, own.y) && line.right <= own.left;
            own.chars <= 6
                && near(own.right, end.right)
                && near(own.y, end.y)
                && (!self.all.iter().any(before) || others(&|line| near(line.left, own.left)))
        });
        !label
            && (others(&|line| near(line.left, p.x)) || others(&|line| near(line.right, end.right)))
    }

    /// Whether the line with this gap reaches from one end of a column to the other.
    fn stretched(&self, end: &Piece, p: &Piece) -> bool {
        let words = |piece: &Piece| piece.text.contains(char::is_alphabetic);
        let beside = self.all.iter().filter(|line| level(line.y, p.y));
        let line: Vec<&Segment> = beside.collect();
        words(end)
            && words(p)
            && self.columns.iter().any(|&(left, right)| {
                left - 1. <= end.x
                    && p.right <= right + 1.
                    && line.iter().any(|part| level(part.left, left))
                    && line.iter().any(|part| level(part.right, right))
            })
    }
}

/// The last letter of a line moves its end a little.
fn level(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1.
}

/// Justified text and removed footnote marks leave gaps beyond the line limit. Segments
/// on one baseline with gaps up to two font sizes and at least 30 characters together
/// are one line; short neighbours (such as table header cells) stay apart, and so do the
/// columns of an article, whose gap is not wider. In a narrow column the gaps can be wider
/// still.
fn join_justified(
    pieces: &[Piece],
    segments: Vec<Vec<usize>>,
    walls: &[(f32, f32, f32)],
) -> Vec<Vec<usize>> {
    let page = Segments::new(pieces, &segments);
    let chains = chain(
        segments,
        |s| &pieces[s[0]],
        |s| &pieces[*s.last().unwrap()],
        exact_line,
        |end, p, big| {
            let gap = p.x - end.right;
            gap >= 0.
                && (gap < 2. * big || gap < 5. * big && page.stretched(end, p))
                && !walled(walls, end, p)
                && !page.at_columns(end, p)
        },
    );
    let mut lines = Vec::new();
    for chain in chains {
        let chars: usize = chain
            .iter()
            .flatten()
            .map(|&i| pieces[i].text.chars().count())
            .sum();
        if chars >= 30 {
            lines.push(chain.concat());
        } else {
            lines.extend(chain);
        }
    }
    lines
}

/// The text of one line: pieces with a visible gap get a space between them.
pub(super) fn line_text(pieces: &[Piece], line: &[usize]) -> String {
    let mut text = String::new();
    for (n, &i) in line.iter().enumerate() {
        let p = &pieces[i];
        if n > 0 && p.x - pieces[line[n - 1]].right > 0.18 * p.size {
            text.push(' ');
        }
        text.push_str(&p.text);
    }
    text
}

/// The text of a paragraph; a word hyphenated at a line end is joined again.
pub(super) fn text(pieces: &[Piece], paragraph: &Paragraph) -> String {
    let mut text = String::new();
    for line in paragraph {
        let next = line_text(pieces, line);
        let hyphenated = text.ends_with('-')
            && text.chars().rev().nth(1).is_some_and(char::is_alphabetic)
            && next.chars().next().is_some_and(char::is_lowercase);
        if hyphenated {
            text.pop();
        } else if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&next);
    }
    match super::rtl::contains(&text) {
        true => super::rtl::paired(&text),
        false => text,
    }
}

/// The room of each line: its own width, so lines beside a picture stay short. The last
/// line of a paragraph is usually short and may grow to the line above it.
pub(super) fn rooms(pieces: &[Piece], paragraph: &Paragraph) -> Vec<f32> {
    let right = |line: &Vec<usize>| {
        line.iter()
            .map(|&i| pieces[i].right)
            .fold(f32::MIN, f32::max)
    };
    let mut rooms: Vec<f32> = paragraph
        .iter()
        .map(|line| right(line) - pieces[line[0]].x)
        .collect();
    if let [.., above, last] = paragraph.as_slice() {
        let n = rooms.len() - 1;
        rooms[n] = rooms[n].max(right(above) - pieces[last[0]].x);
    }
    rooms
}

/// Where a line of a paragraph that is now written in the other direction goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Field {
    pub left: f32,
    /// The line ends here on the right, unless it is `centered` between both sides.
    pub right: f32,
    pub centered: bool,
    /// How far to the right a single line may grow when it does not fit.
    pub free: f32,
    pub y: f32,
}

/// The original starts at the left edge of its column, and an Arabic translation starts at
/// the right edge. A page does not say where that is, so it is taken from the lines that
/// start at the same place, for a paragraph from those of other paragraphs, and for a list
/// `item` also from paragraphs further out. `own` are the lines of the paragraph, `prose`
/// those of all paragraphs with several lines and `lines` all of the page, each as [left,
/// right, baseline, size]; `objects` is everything on the page as [left, bottom, right,
/// top], which a line does not grow into.
pub(super) fn fields(
    own: &[[f32; 4]],
    item: bool,
    prose: &[[f32; 4]],
    lines: &[[f32; 4]],
    objects: &[[f32; 4]],
    page_right: f32,
) -> Vec<Field> {
    let near = |a: f32, b: f32| (a - b).abs() <= 1.;
    let middle = |line: &[f32; 4]| (line[0] + line[1]) / 2.;
    let first = own[0];
    let further = |line: &[f32; 4]| (first[0] - line[0]) / first[3];
    let column = |line: &&[f32; 4]| (-0.15..=0.15).contains(&further(line));
    let centered = match own.len() {
        // The line itself is one of those of the page.
        1 => !item && lines.iter().filter(column).count() < 2,
        _ => {
            own.iter().all(|line| near(middle(line), middle(&first)))
                && !own.iter().all(|line| near(line[0], first[0]))
        }
    };
    let same = if own.len() > 1 { prose } else { lines };
    let outer = prose
        .iter()
        .filter(|line| item && (0. ..=4.).contains(&further(line)));
    let around = same.iter().filter(column).chain(outer);
    let rights = own.iter().chain(around).map(|line| line[1]);
    let edge = rights.fold(f32::MIN, f32::max);
    own.iter()
        .map(|&[left, right, y, size]| {
            let free = objects
                .iter()
                .filter(|o| o[0] >= right - 0.5 && o[1] < y + 0.7 * size && o[3] > y)
                .map(|o| o[0] - 0.3 * size)
                .fold(page_right, f32::min)
                .max(right);
            let right = if centered { right } else { edge.min(free) };
            Field {
                left,
                right,
                centered,
                free,
                y,
            }
        })
        .collect()
}

/// A piece of a translation set as one unit: a word, or the part of a word on one side
/// of a style change (a bold name followed by a comma).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Token {
    pub start: usize,
    pub end: usize,
    /// A space precedes it in the text.
    pub spaced: bool,
    /// A line may break before it.
    pub breakable: bool,
    /// The style range it belongs to, if any.
    pub style: Option<usize>,
}

/// Japanese, Chinese and Thai are written without spaces between words.
pub(super) fn unspaced(c: char) -> bool {
    matches!(c, '\u{0e00}'..='\u{0e7f}' | '\u{3000}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ffef}')
}

/// Splits a translation into tokens: words, also cut where a style range begins or
/// ends. Scripts without spaces may break between any two characters.
pub(super) fn tokens(text: &str, styles: &[Range<usize>]) -> Vec<Token> {
    // Closing punctuation never starts a line.
    let closing = |c: char| "、。，．・：；！？）］｝」』】〉》〕".contains(c);
    let style = |at: usize| styles.iter().position(|r| r.contains(&at));
    let mut out: Vec<Token> = Vec::new();
    let (mut space, mut previous) = (false, ' ');
    for (i, c) in text.char_indices() {
        if c.is_whitespace() {
            space = true;
            continue;
        }
        let end = i + c.len_utf8();
        // Between two characters of a script without spaces a line may break, also when
        // the paragraph has spaces elsewhere (around a Latin name).
        let between = (unspaced(c) || unspaced(previous)) && !closing(c);
        let joins = out
            .last()
            .is_some_and(|last| last.end == i && !between && style(last.start) == style(i));
        if joins {
            out.last_mut().unwrap().end = end;
        } else {
            let first = out.is_empty();
            out.push(Token {
                start: i,
                end,
                spaced: space && !first,
                breakable: !first && (space || between),
                style: style(i),
            });
        }
        (space, previous) = (false, c);
    }
    out
}

/// Sets tokens (each with its width and the width of the space before it) into lines
/// left to right at one scale for the whole paragraph: the largest scale, at most 1 and
/// at least `min`, at which everything fits. Below `min` whatever is left goes on the
/// last line. Lines break only before breakable tokens. Returns the token range of each
/// line and the scale.
pub(super) fn fill(
    tokens: &[Token],
    width: &[f32],
    space: &[f32],
    rooms: &[f32],
    min: f32,
) -> (Vec<Range<usize>>, f32) {
    // Words: runs of tokens without a possible break inside.
    let mut words: Vec<(Range<usize>, f32)> = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        let gap = if token.spaced { space[i] } else { 0. };
        match words.last_mut() {
            Some((range, w)) if !token.breakable => {
                range.end = i + 1;
                *w += gap + width[i];
            }
            _ => words.push((i..i + 1, width[i])),
        }
    }
    let gap = |range: &Range<usize>| {
        if tokens[range.start].spaced {
            space[range.start]
        } else {
            0.
        }
    };
    let set = |scale: f32| -> (Vec<Range<usize>>, bool) {
        let mut lines: Vec<Range<usize>> = vec![0..0; rooms.len()];
        let (mut line, mut used, mut fits) = (0, 0f32, true);
        let mut started = false;
        for (range, w) in &words {
            loop {
                let next = if started { used + gap(range) + w } else { *w };
                // An empty line takes a word even when it is too wide on its own.
                if !started || next * scale <= rooms[line] || line + 1 == lines.len() {
                    if next * scale > rooms[line] {
                        fits = false;
                    }
                    if !started {
                        lines[line] = range.start..range.start;
                    }
                    lines[line].end = range.end;
                    used = next;
                    started = true;
                    break;
                }
                line += 1;
                started = false;
            }
        }

        for (n, range) in lines.iter_mut().enumerate() {
            if n > line {
                *range = tokens.len()..tokens.len();
            }
        }
        (lines, fits)
    };
    if set(1.).1 {
        return (set(1.).0, 1.);
    }
    let (mut low, mut high) = (min, 1.);
    if !set(low).1 {
        return (set(low).0, low);
    }
    for _ in 0..12 {
        let middle = (low + high) / 2.;
        if set(middle).1 {
            low = middle
        } else {
            high = middle
        }
    }
    (set(low).0, low)
}

/// Every place where `needle` stands in `text` as whole words, case-insensitive.
fn occurrences(text: &str, needle: &str) -> Vec<Range<usize>> {
    // Lowercasing can change byte lengths (İ); then positions would not match the
    // text, so search with case as it is.
    let exact = text.to_lowercase().len() != text.len();
    let fold = |s: &str| {
        if exact {
            s.to_owned()
        } else {
            s.to_lowercase()
        }
    };
    let (lower, needle) = (fold(text), fold(needle.trim()));
    if needle.is_empty() {
        return Vec::new();
    }
    // A letter or digit at either end must not continue into a longer word; a bracket
    // ("[3]" right after a year) or a script without spaces may touch anything.
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() && !unspaced(c));
    lower
        .match_indices(&needle)
        .map(|(start, _)| start..start + needle.len())
        .filter(|r| {
            !(word(needle.chars().next()) && word(lower[..r.start].chars().next_back()))
                && !(word(needle.chars().next_back()) && word(lower[r.end..].chars().next()))
                && text.is_char_boundary(r.start)
                && text.is_char_boundary(r.end)
        })
        .collect()
}

/// How often `needle` stands in `text` as whole words.
pub(super) fn count(text: &str, needle: &str) -> usize {
    occurrences(text, needle).len()
}

/// The words of a part without the quotation marks or brackets around them, which change
/// with the language; a mark such as "[3]" stays as it is.
fn bare(text: &str) -> &str {
    if text.chars().any(char::is_alphabetic) {
        text.trim_matches(|c: char| !c.is_alphanumeric())
    } else {
        text
    }
}

/// The texts between quotation marks. Languages use the same marks differently („a“, “a”,
/// »a«), so every second one ends a quotation.
fn quotes(text: &str) -> Vec<Range<usize>> {
    let mut marks = text.match_indices(QUOTATION_MARKS);
    std::iter::from_fn(|| {
        let (start, mark) = marks.next()?;
        Some(start + mark.len()..marks.next()?.0)
    })
    .collect()
}
const QUOTATION_MARKS: [char; 10] = ['„', '“', '”', '"', '«', '»', '「', '」', '『', '』'];

/// Pairs the places of `a` and `b` (0 to 1) in their order, so that together they are as
/// close as possible. When one has more places than the other, some stay without a partner.
fn pairs(a: &[f32], b: &[f32]) -> Vec<(usize, usize)> {
    if a.len() > b.len() {
        return pairs(b, a).into_iter().map(|(b, a)| (a, b)).collect();
    }
    if a.len() * b.len() > 1_000_000 {
        return Vec::new();
    }
    // away[i][j]: the distance of the first i places of `a` to their partners among the
    // first j of `b`.
    let mut away = vec![vec![0f32; b.len() + 1]];
    for i in 1..=a.len() {
        let mut row = vec![f32::INFINITY; b.len() + 1];
        for j in i..=b.len() {
            row[j] = row[j - 1].min(away[i - 1][j - 1] + (a[i - 1] - b[j - 1]).abs());
        }
        away.push(row);
    }
    let (mut i, mut j) = (a.len(), b.len());
    let mut found = Vec::new();
    while i > 0 {
        if away[i][j] < away[i][j - 1] {
            i -= 1;
            found.push((i, j - 1));
        }
        j -= 1;
    }
    found
}

/// Where a styled part (a bold name, a link) stands in the original paragraph.
#[derive(Clone, Copy, Default)]
pub(super) struct Spot {
    /// It is this one of `total` places with the same words.
    nth: usize,
    total: usize,
    /// How far into the paragraph it is (0 to 1).
    at: f32,
    /// It is all of this quotation of the paragraph.
    quotation: Option<usize>,
}
impl Spot {
    pub(super) fn new(paragraph: &str, before: &str, part: &str) -> Self {
        let n = quotes(before).len();
        let quotation = quotes(paragraph).into_iter().nth(n);
        Self {
            nth: count(before, bare(part)),
            total: count(paragraph, bare(part)),
            at: before.len() as f32 / paragraph.len().max(1) as f32,
            quotation: quotation
                .is_some_and(|words| bare(&paragraph[words]) == bare(part))
                .then_some(n),
        }
    }
}

fn overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

/// Where the parts of the original in another style (bold names, links) are in the
/// translation. Each part has the texts to look for: its own translation, which can differ
/// from the words in the paragraph, and the original. The surest ways to find a part come
/// first for all of them, so that none takes the place of another.
pub(super) fn find(
    source: &str,
    text: &str,
    parts: &[(&[String], Spot)],
    styled: bool,
) -> Vec<Option<Range<usize>>> {
    let share = |text: &str, places: &[Range<usize>]| -> Vec<f32> {
        let length = text.len().max(1) as f32;
        places.iter().map(|r| r.start as f32 / length).collect()
    };
    let there = quotes(text);
    let partners = pairs(&share(source, &quotes(source)), &share(text, &there));
    // Quotation marks that only the translation has: it puts them around words that the
    // original makes italic or bold.
    let added: Vec<_> = (0..there.len())
        .filter(|n| !partners.iter().any(|(_, to)| to == n))
        .map(|n| there[n].clone())
        .collect();
    let mut found: Vec<Option<Range<usize>>> = vec![None; parts.len()];
    for step in 0..4 {
        for (n, (candidates, spot)) in parts.iter().enumerate() {
            if found[n].is_some() {
                continue;
            }
            let free = |r: &Range<usize>| !found.iter().flatten().any(|taken| overlap(taken, r));
            let words = candidates
                .iter()
                .any(|c| c.chars().any(char::is_alphabetic));
            let place = match step {
                0 => exact(text, candidates, free, *spot),
                1 => spot.quotation.and_then(|quotation| {
                    let (_, to) = partners.iter().find(|(from, _)| *from == quotation)?;
                    let inside = there[*to].clone();
                    // The marks belong to the part if they did in the original.
                    let marked = candidates.last()?.starts_with(QUOTATION_MARKS);
                    let mark = |c: Option<char>| c.filter(|_| marked).map_or(0, char::len_utf8);
                    let (before, after) = (&text[..inside.start], &text[inside.end..]);
                    let start = inside.start - mark(before.chars().next_back());
                    Some(start..inside.end + mark(after.chars().next())).filter(free)
                }),
                2 => alike(text, candidates, free, *spot),
                _ if styled && words => {
                    let away =
                        |r: &Range<usize>| (r.start as f32 / text.len() as f32 - spot.at).abs();
                    let near = added.iter().filter(|r| free(r) && away(r) < 0.15);
                    near.min_by(|a, b| away(a).total_cmp(&away(b))).cloned()
                }
                _ => None,
            };
            found[n] = place;
        }
    }
    found
}

/// The place closest to the one in the original comes first.
fn closer(text: &str, spot: Spot, a: &Range<usize>, b: &Range<usize>) -> std::cmp::Ordering {
    let away = |r: &Range<usize>| (r.start as f32 - spot.at * text.len() as f32).abs();
    away(a).total_cmp(&away(b))
}

/// One of the `candidates` as whole words, case-insensitive. The same words may occur
/// elsewhere without the style, and a name that stayed ("Teutschland") can have its own
/// translation ("Alemania") elsewhere. So when there are as many places as in the original
/// their order decides, and otherwise the place closest to the original one wins.
fn exact(
    text: &str,
    candidates: &[String],
    free: impl Fn(&Range<usize>) -> bool,
    spot: Spot,
) -> Option<Range<usize>> {
    let words = candidates.iter().flat_map(|c| [c.as_str(), bare(c)]);
    let mut places: Vec<_> = words.flat_map(|words| occurrences(text, words)).collect();
    // The same words with and without their quotation marks are one place, the longer one.
    places.sort_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
    places.dedup_by(|next, last| overlap(next, last));
    let same = (places.len() == spot.total).then(|| places.get(spot.nth));
    same.flatten()
        .filter(|r| free(r))
        .or_else(|| {
            let places = places.iter().filter(|r| free(r));
            places.min_by(|a, b| closer(text, spot, a, b))
        })
        .cloned()
}

/// The free words spelled most like a candidate: a name written in another script or with
/// another ending.
fn alike(
    text: &str,
    candidates: &[String],
    free: impl Fn(&Range<usize>) -> bool,
    spot: Spot,
) -> Option<Range<usize>> {
    let (spans, free) = (words(text), &free);
    candidates
        .iter()
        .flat_map(|candidate| {
            let needle: String = words(candidate)
                .iter()
                .map(|r| latin(&candidate[r.clone()]))
                .collect();
            let n = words(candidate).len();
            let fits = needle.chars().count() >= 6;
            // One word less, too: an article or preposition can be missing ("de Alemania").
            let spans = &spans;
            (n.max(2) - 1..=n.max(1))
                .flat_map(move |n| spans.windows(n))
                .filter(move |_| fits)
                .map(|w| w[0].start..w[w.len() - 1].end)
                .filter(free)
                .map(|r| {
                    let found: String = words(&text[r.clone()])
                        .iter()
                        .map(|w| latin(&text[r.start..][w.clone()]))
                        .collect();
                    (likeness(&needle, &found), r)
                })
                .collect::<Vec<_>>()
        })
        .filter(|(score, _)| *score >= 0.6)
        .min_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then_with(|| closer(text, spot, &a.1, &b.1))
        })
        .map(|(_, r)| r)
}

/// The byte ranges of the words (letters and digits) in `text`.
fn words(text: &str) -> Vec<Range<usize>> {
    let mut spans: Vec<Range<usize>> = Vec::new();
    for (i, c) in text.char_indices() {
        let end = i + c.len_utf8();
        match spans.last_mut() {
            Some(last) if c.is_alphanumeric() && last.end == i => last.end = end,
            _ if c.is_alphanumeric() => spans.push(i..end),
            _ => {}
        }
    }
    spans
}

/// A word in lower-case Latin letters, so a name compares with its Cyrillic or Greek spelling.
fn latin(word: &str) -> String {
    let mut out = String::new();
    for c in word.to_lowercase().chars() {
        out.push_str(match c {
            'а' | 'α' | 'ά' => "a",
            'б' | 'β' => "b",
            'в' => "v",
            'г' | 'ґ' | 'γ' => "g",
            'д' | 'δ' => "d",
            'е' | 'є' | 'э' | 'ε' | 'έ' => "e",
            'ё' => "yo",
            'ж' => "zh",
            'з' | 'ζ' => "z",
            'и' | 'і' | 'ї' | 'й' | 'ι' | 'ί' | 'η' | 'ή' => "i",
            'к' | 'κ' => "k",
            'л' | 'λ' => "l",
            'м' | 'μ' => "m",
            'н' | 'ν' => "n",
            'о' | 'ο' | 'ό' | 'ω' | 'ώ' => "o",
            'п' | 'π' => "p",
            'р' | 'ρ' => "r",
            'с' | 'σ' | 'ς' => "s",
            'т' | 'τ' => "t",
            'у' | 'υ' | 'ύ' => "u",
            'ф' | 'φ' => "f",
            'х' | 'χ' => "h",
            'ц' => "ts",
            'ч' => "ch",
            'ш' => "sh",
            'щ' => "sht",
            'ъ' => "a",
            'ы' => "y",
            'ь' => "",
            'ю' => "yu",
            'я' => "ya",
            'θ' => "th",
            'ξ' => "x",
            'ψ' => "ps",
            _ => {
                out.push(c);
                continue;
            }
        });
    }
    out
}

/// How alike two spellings are: the share of letter pairs they have in common (0 to 1).
fn likeness(a: &str, b: &str) -> f32 {
    let pairs = |s: &str| {
        let chars: Vec<char> = s.chars().collect();
        chars.windows(2).map(|w| (w[0], w[1])).collect::<Vec<_>>()
    };
    let (a, mut b) = (pairs(a), pairs(b));
    let total = a.len() + b.len();
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let common = a
        .iter()
        .filter(|p| {
            b.iter()
                .position(|q| q == *p)
                .map(|i| b.swap_remove(i))
                .is_some()
        })
        .count();
    2.0 * common as f32 / total as f32
}

#[cfg(test)]
mod tests {
    use super::{find as find_parts, *};

    /// One part alone, by its words.
    fn find(
        text: &str,
        candidates: &[String],
        taken: &[Range<usize>],
        spot: Spot,
    ) -> Option<Range<usize>> {
        let free = |r: &Range<usize>| !taken.iter().any(|t| overlap(t, r));
        exact(text, candidates, free, spot).or_else(|| alike(text, candidates, free, spot))
    }
    fn piece(text: &str, x: f32, y: f32, size: f32) -> Piece {
        // About half an em per character is close enough for these layouts.
        let right = x + text.chars().count() as f32 * size * 0.5;
        Piece {
            text: text.into(),
            x,
            y,
            right,
            size,
        }
    }
    #[test]
    fn links_and_wrapped_lines_form_one_paragraph() {
        // "Die Partei ist eine der [größten] Oppositionsparteien in" / "Aserbaidschan."
        let a = piece("Die Partei ist eine der", 50., 700., 10.);
        let link = piece("größten", a.right + 2.5, 700., 10.);
        let b = piece("Oppositionsparteien in", link.right + 2.5, 700., 10.);
        let c = piece("Aserbaidschan.", 50., 686., 10.);
        let pieces = vec![c, b, a, link];
        let found = paragraphs(&pieces, &[], &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(
            text(&pieces, &found[0]),
            "Die Partei ist eine der größten Oppositionsparteien in Aserbaidschan."
        );
    }
    #[test]
    fn list_bullets_stay_apart_and_each_item_is_a_paragraph() {
        let mut pieces = Vec::new();
        for (i, item) in ["4,7 Billionen USD (3.)", "6,0 Billionen USD (6.)"]
            .iter()
            .enumerate()
        {
            let y = 700. - 11. * i as f32;
            let bullet = piece("▪", 480., y, 6.8);
            pieces.push(piece(item, bullet.right + 2.5, y, 6.8));
            pieces.push(bullet);
        }
        // A wrapped item continues on the next line, at the item's left edge.
        pieces.push(piece("und noch mehr", pieces[0].x, 700. - 22., 6.8));
        let mut found: Vec<String> = paragraphs(&pieces, &[], &[])
            .iter()
            .map(|p| text(&pieces, p))
            .collect();
        found.sort();
        assert_eq!(
            found,
            [
                "4,7 Billionen USD (3.)",
                "6,0 Billionen USD (6.) und noch mehr",
                "▪",
                "▪"
            ]
        );
    }
    #[test]
    fn items_of_numbered_and_drawn_lists_stay_apart() {
        let read = |pieces: &[Piece], marks: &[[f32; 4]]| -> Vec<String> {
            paragraphs(pieces, &[], marks)
                .iter()
                .map(|p| text(pieces, p))
                .collect()
        };
        let texts = ["Zuerst die Lampen abbauen", "Dann die Schränke zerlegen"];
        let lines = |x: f32, prefix: [&str; 2]| -> Vec<Piece> {
            (0..2)
                .map(|i| {
                    let line = format!("{}{}", prefix[i], texts[i]);
                    piece(&line, x, 700. - 14. * i as f32, 10.)
                })
                .collect()
        };
        for prefix in [
            ["1. ", "2. "],
            ["a) ", "b) "],
            ["(9) ", "(10) "],
            ["– ", "– "],
        ] {
            assert_eq!(read(&lines(50., prefix), &[]).len(), 2, "{prefix:?}");
        }
        // Without a list the same lines are one sentence, also with a date in front.
        assert_eq!(read(&lines(50., ["", ""]), &[]).len(), 1);
        assert_eq!(read(&lines(50., ["", "12. "]), &[]).len(), 1);
        assert_eq!(read(&lines(50., ["", "– "]), &[]).len(), 1);
        // Drawn bullets, but not an icon after a text in the column beside it.
        let marks = [[38., 702., 42., 706.], [38., 688., 42., 692.]];
        assert_eq!(read(&lines(50., ["", ""]), &marks).len(), 2);
        let mut beside = lines(50., ["", ""]);
        beside.extend([piece("Text davor", -13., 686., 10.)]);
        assert_eq!(read(&beside, &marks[1..]).len(), 2);
        // Numbers and the symbol bullets of Word, set apart from the text.
        for label in ["1.", "\u{f0b7}", "o"] {
            let mut pieces = lines(50., ["", ""]);
            pieces.extend([piece(label, 30., 700., 10.), piece(label, 30., 686., 10.)]);
            let found = read(&pieces, &[]);
            assert!(
                texts.iter().all(|t| found.contains(&t.to_string())),
                "{found:?}"
            );
        }
    }
    #[test]
    fn glyph_fallbacks_inside_a_word_join_without_spaces() {
        // Chrome sets "ə" in a fallback font: "Ə" "bülf" "ə" "z" are separate pieces.
        let mut x = 50.;
        let mut pieces = Vec::new();
        for part in ["Ə", "bülf", "ə", "z"] {
            let p = piece(part, x, 700., 10.);
            x = p.right;
            pieces.push(p);
        }
        let found = paragraphs(&pieces, &[], &[]);
        assert_eq!(text(&pieces, &found[0]), "Əbülfəz");
    }
    #[test]
    fn columns_table_cells_and_headings_stay_apart() {
        let pieces = vec![
            // Two columns on the same baselines, far apart.
            piece("Linke Spalte mit genug Fließtext hier", 50., 700., 10.),
            piece("Rechte Spalte mit genug Fließtext da", 400., 700., 10.),
            piece("weiter links", 50., 686., 10.),
            piece("weiter rechts", 400., 686., 10.),
            // A column of short table cells.
            piece("Preis", 50., 500., 10.),
            piece("Menge", 50., 486., 10.),
            // A heading above a paragraph, set larger.
            piece("Geschichte", 50., 400., 16.),
            piece("Die Front wurde 1989 gegründet und", 50., 380., 10.),
        ];
        let found: Vec<String> = paragraphs(&pieces, &[], &[])
            .iter()
            .map(|p| text(&pieces, p))
            .collect();
        assert!(found.contains(&"Linke Spalte mit genug Fließtext hier weiter links".into()));
        assert!(found.contains(&"Rechte Spalte mit genug Fließtext da weiter rechts".into()));
        for alone in [
            "Preis",
            "Menge",
            "Geschichte",
            "Die Front wurde 1989 gegründet und",
        ] {
            assert!(found.contains(&alone.to_string()), "{found:?}");
        }
    }
    #[test]
    fn the_close_columns_of_an_article_stay_apart() {
        // The gap between the columns is one font size, as in LaTeX articles. Two lines on the
        // left are stretched, and a larger heading stands in the right column.
        let line = |text: &str, x: f32, right: f32, y: f32, size: f32| Piece {
            right,
            ..piece(text, x, y, size)
        };
        let pieces = vec![
            line(
                "Viele Menschen glauben, dass man ohne",
                50.,
                290.,
                700.,
                10.,
            ),
            line("Pause am Nachmittag", 50., 150., 688., 10.),
            line("mehr", 162., 200., 688., 10.),
            line("und nicht", 212., 290., 688., 10.),
            line(
                "weniger schafft als mit vielen kurzen",
                50.,
                290.,
                676.,
                10.,
            ),
            // The gap after a sentence is even wider, here three font sizes.
            line("Pausen, und das stimmt oft. Das", 50., 220., 664., 10.),
            line("Gegenteil", 250., 290., 664., 10.),
            line(
                "ist aber genauso oft zu sehen, sagt man",
                50.,
                290.,
                652.,
                10.,
            ),
            line(
                "Der Versuch zeigte ein klares Bild vom",
                300.,
                540.,
                700.,
                10.,
            ),
            line(
                "Nutzen einer Pause für alle zwölf Leute",
                300.,
                540.,
                688.,
                10.,
            ),
            line("Ergebnis", 300., 370., 664., 14.),
        ];
        let found: Vec<String> = paragraphs(&pieces, &[], &[])
            .iter()
            .map(|p| text(&pieces, p))
            .collect();
        assert_eq!(
            found,
            [
                "Viele Menschen glauben, dass man ohne Pause am Nachmittag mehr und nicht \
                weniger schafft als mit vielen kurzen Pausen, und das stimmt oft. Das Gegenteil \
                ist aber genauso oft zu sehen, sagt man",
                "Der Versuch zeigte ein klares Bild vom Nutzen einer Pause für alle zwölf Leute",
                "Ergebnis",
            ]
        );
    }
    #[test]
    fn justified_lines_join_but_two_close_table_cells_do_not() {
        // Justified: every word is a piece, gaps of 1.3 font sizes.
        let mut x = 50.;
        let mut pieces = Vec::new();
        for word in [
            "Xalq",
            "Cəbhəsi",
            "Partiyası",
            "ist",
            "eine",
            "der",
            "größten",
        ] {
            let p = piece(word, x, 700., 10.);
            x = p.right + 13.;
            pieces.push(p);
        }
        // A smaller caption of a side box next to a prose line, slightly lower.
        let prose = piece(
            "demokratischen Wahlen 1992 wurde sie zur Regierungspartei",
            36.,
            643.,
            12.,
        );
        let caption = piece("Parteilogo", prose.right + 21., 639.4, 10.);
        pieces.extend([prose, caption]);
        // Table header cells with the same gap.
        let quantity = piece("Quantity", 50., 500., 10.);
        let vat = piece("VAT", quantity.right + 13., 500., 10.);
        pieces.extend([quantity, vat]);
        let found: Vec<String> = paragraphs(&pieces, &[], &[])
            .iter()
            .map(|p| text(&pieces, p))
            .collect();
        assert!(
            found.contains(&"Xalq Cəbhəsi Partiyası ist eine der größten".into()),
            "{found:?}"
        );
        assert!(
            found.contains(&"Quantity".into()) && found.contains(&"VAT".into()),
            "{found:?}"
        );
        assert!(found.contains(&"Parteilogo".into()), "{found:?}");
    }
    #[test]
    fn hyphenated_words_are_joined_across_lines() {
        let pieces = vec![
            piece("Die Volksfront ist eine Oppositions-", 50., 700., 10.),
            piece("partei.", 50., 686., 10.),
        ];
        assert_eq!(
            text(&pieces, &paragraphs(&pieces, &[], &[])[0]),
            "Die Volksfront ist eine Oppositionspartei."
        );
    }
    #[test]
    fn the_short_lines_of_a_table_cell_are_joined_when_the_words_go_on() {
        let cell = |lines: [&str; 2]| {
            let pieces = [
                piece(lines[0], 50., 700., 10.),
                piece(lines[1], 50., 688., 10.),
            ];
            let found = paragraphs(&pieces, &[], &[]);
            found.iter().map(|p| text(&pieces, p)).collect::<Vec<_>>()
        };
        assert_eq!(
            cell(["Bevölkerungs-", "entwicklung"]),
            ["Bevölkerungsentwicklung"]
        );
        assert_eq!(
            cell(["Staats- und", "Regierungsform"]),
            ["Staats- und Regierungsform"]
        );
        assert_eq!(
            cell(["233 Einwohner pro", "km²"]),
            ["233 Einwohner pro km²"]
        );
        assert_eq!(
            cell(["−0,13 % (2025) pro", "Jahr"]),
            ["−0,13 % (2025) pro Jahr"]
        );
        for apart in [
            ["Preis", "Menge"],
            ["Strecke 5 km", "Dauer"],
            ["Total (nom)", "Gesamt"],
            ["Tor", "Haus"],
            ["apples", "bananas"],
            ["Bundespräsident", "Frank Weber"],
            ["Siehe:", "a) Bild"],
            ["1990 -", "Ende"],
        ] {
            assert_eq!(cell(apart), apart);
        }
    }
    #[test]
    fn lines_beside_a_picture_keep_their_width_and_the_last_line_may_grow() {
        let pieces = vec![
            piece("Eine lange Zeile neben einem Bild", 50., 700., 10.),
            piece("und noch eine Zeile neben dem Bild", 50., 686., 10.),
            piece("Kurz", 50., 672., 10.),
        ];
        let paragraph = &paragraphs(&pieces, &[], &[])[0];
        let rooms = rooms(&pieces, paragraph);
        assert_eq!(rooms[0], pieces[0].right - 50.);
        assert_eq!(rooms[1], pieces[1].right - 50.);
        assert_eq!(rooms[2], rooms[1]);
    }
    #[test]
    fn a_table_cell_border_keeps_label_and_value_apart() {
        // Label and value of a table row: same size, a gap a justified line could have.
        let piece = |text: &str, x: f32, right: f32| Piece {
            text: text.into(),
            x,
            right,
            y: 270.,
            size: 9.2,
        };
        let pieces = [
            piece("Bevölkerungsentwicklung", 378.7, 466.8),
            piece("▼ −0,13 % (2025) pro Jahr gerechnet", 475.9, 560.),
        ];
        assert_eq!(paragraphs(&pieces, &[], &[]).len(), 1);
        assert_eq!(paragraphs(&pieces, &[(471.2, 36., 560.)], &[]).len(), 2);
        // A rule elsewhere on the page does not matter.
        assert_eq!(
            paragraphs(&pieces, &[(471.2, 300., 560.), (300., 36., 560.)], &[]).len(),
            1
        );
    }
    #[test]
    fn paragraphs_are_set_at_one_scale_and_keep_every_word() {
        let text = "jeden dwa trzy cztery pięć sześć siedem osiem";
        let tokens = tokens(text, &[]);
        let width: Vec<f32> = tokens
            .iter()
            .map(|t| text[t.start..t.end].chars().count() as f32 * 5.)
            .collect();
        let space = vec![5.; tokens.len()];
        let line = |r: &Range<usize>| {
            r.clone()
                .map(|i| text[tokens[i].start..tokens[i].end].to_string())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let size = |r: &Range<usize>| line(r).chars().count() as f32 * 5.;
        let all = |lines: &[Range<usize>]| {
            lines
                .iter()
                .map(line)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        };
        // Fits at full size: lines filled left to right, the last one stays short.
        let (lines, scale) = fill(&tokens, &width, &space, &[100., 100., 100.], 0.3);
        assert_eq!((scale, all(&lines).as_str()), (1., text));
        assert!(lines.iter().all(|l| size(l) <= 100.), "{lines:?}");
        // Too long for two lines: one smaller scale for all, every line within its room.
        let (lines, scale) = fill(&tokens, &width, &space, &[100., 60.], 0.3);
        assert!((0.3..1.).contains(&scale), "{scale}");
        assert_eq!(all(&lines), text);
        assert!(
            lines
                .iter()
                .zip([100., 60.])
                .all(|(l, r)| size(l) * scale <= r)
        );
        // Even the smallest scale is too large: the rest goes on the last line.
        let (lines, scale) = fill(&tokens, &width, &space, &[20.], 0.3);
        assert_eq!((lines.len(), scale, all(&lines).as_str()), (1, 0.3, text));
        // Scripts without spaces break between characters, also next to a Latin name,
        // but not before closing punctuation.
        assert_eq!(super::tokens("日本語の文章です", &[]).len(), 8);
        let mixed = "日本語 Ilham Aliyev です。";
        let parts = super::tokens(mixed, &[]);
        let words: Vec<_> = parts.iter().map(|t| &mixed[t.start..t.end]).collect();
        assert_eq!(words, ["日", "本", "語", "Ilham", "Aliyev", "で", "す。"]);
        assert!(parts[1].breakable && parts[3].breakable && parts[6].breakable);
        assert_eq!(super::tokens("tak", &[]).len(), 1);
    }
    #[test]
    fn styled_parts_are_found_and_split_off_their_punctuation() {
        let text = "Partia Frontu Ludowego Azerbejdżanu, (azer. Azərbaycan Xalq) jest partią.";
        let bold = find(
            text,
            &[
                "Front Ludowy".into(),
                "partia frontu ludowego azerbejdżanu".into(),
            ],
            &[],
            Spot::default(),
        )
        .unwrap();
        assert_eq!(&text[bold.clone()], "Partia Frontu Ludowego Azerbejdżanu");
        // A dotted capital İ changes length when lowercased: search with case instead.
        let name = "Prezydent İlham Alijew powiedział";
        assert_eq!(
            find(name, &["İlham Alijew".into()], &[], Spot::default()),
            Some(10..23)
        );
        // The same occurrence as in the original wins, also when the text before it grew.
        let link = Spot::new(
            "Die Stadt Berlin und Berlin sind",
            "Die Stadt Berlin und ",
            "Berlin",
        );
        let twice = "Das schöne große Dorf Berlin und Berlin sind";
        assert_eq!(find(twice, &["berlin".into()], &[], link), Some(35..41));
        // With another number of places the closest one wins.
        let more = "Berlin. Das schöne große Dorf Berlin und Berlin sind";
        assert_eq!(find(more, &["berlin".into()], &[], link), Some(32..38));
        // A name that stayed wins over its translation elsewhere, also in other quotes.
        let de = "Nach der „Nation“ kam in Alemannien die Bezeichnung „Teutschland“ auf.";
        let spot = Spot::new(de, &de[..de.find("„Teut").unwrap()], "„Teutschland“");
        let es = "Tras la «nación» surgió la denominación «Teutschland» en Alemania.";
        let names = ["«Alemania»".into(), "„Teutschland“".into()];
        assert_eq!(&es[find(es, &names, &[], spot).unwrap()], "Teutschland");
        let names = ["«Teutschland»".into(), "„Teutschland“".into()];
        assert_eq!(&es[find(es, &names, &[], spot).unwrap()], "«Teutschland»");
        // A name spelled in Cyrillic, or with a case ending, is found by its letters.
        let bg = "Едва през XVI век се появи наименованието „Теучланд“ за земите.";
        let range = find(
            bg,
            &["„Тевтония“".into(), "„Teutschland“".into()],
            &[],
            Spot::default(),
        )
        .unwrap();
        assert_eq!(&bg[range], "Теучланд");
        // Of equally alike places the closer one wins.
        let twice = "„Теучланд“ и „Теучланд“";
        assert_eq!(
            find(twice, &["Teutschland".into()], &[], Spot::default()),
            Some(3..19)
        );
        let pl = "Partia jest w Azerbejdżanie.";
        let range = find(pl, &["Azerbejdżan".into()], &[], Spot::default()).unwrap();
        assert_eq!(&pl[range], "Azerbejdżanie");
        let es = "La denominación «Alemania» se utiliza desde el siglo XV.";
        let range = find(es, &["de Alemania".into()], &[], Spot::default()).unwrap();
        assert_eq!(&es[range], "Alemania");
        // Unlike words and short ones are not styled.
        assert_eq!(
            find(
                bg,
                &["Reich".into(), "Империя".into()],
                &[],
                Spot::default()
            ),
            None
        );
        assert_eq!(
            find("Der Baum", &["Raum".into()], &[], Spot::default()),
            None
        );
        // A footnote mark may touch the word before it.
        assert_eq!(
            find("w 1992[3] roku", &["[3]".into()], &[], Spot::default()),
            Some(6..9)
        );
        // Whole words only, and not twice.
        assert_eq!(find(text, &["parti".into()], &[], Spot::default()), None);
        assert_eq!(
            find(
                text,
                &["Partia Frontu".into()],
                std::slice::from_ref(&bold),
                Spot::default()
            ),
            None
        );
        let tokens = tokens(text, &[bold]);
        let comma = tokens
            .iter()
            .find(|t| &text[t.start..t.end] == ",")
            .unwrap();
        assert!(!comma.breakable && !comma.spaced && comma.style.is_none());
        assert_eq!(tokens[3].style, Some(0));
        assert!(tokens[1].spaced && tokens[1].breakable);
    }
    #[test]
    fn a_styled_name_is_found_by_its_quotation_marks() {
        // On its own the name has another translation than in the paragraph, and the
        // translation puts quotation marks around the italic words as well.
        let de = "Das Heilige Römische Reich, ursprünglich nur als „Reich“ (lateinisch Imperium) bezeichnet, erhielt mehrere Namenszusätze: „heilig“ seit Mitte des 12. Jahrhunderts, „römisch“ seit Mitte des 13. Jahrhunderts, zudem etablierte sich im späten 15. bis 16. Jahrhundert zeitweise „deutscher Nation“ (Heiliges Römisches Reich Deutscher Nation). Erst im 16. Jahrhundert kam die Bezeichnung „Teutschland“ für die vorher so bezeichneten „deutschen Lande“ auf.[16] Bald bürgerte sich in der zeitgenössischen Literatur eine Gleichsetzung von Reich und Teutschland ein, die schließlich als Synonyma verwendet wurden (etwa durch den Hallenser Juristen Johann Peter von Ludewig 1735).[17]";
        let ru = "Священная Римская империя, первоначально называвшаяся просто «Империя» (лат. Imperium), получила несколько дополнительных названий: «священная» — с середины XII века, «римская» — с середины XIII века; кроме того, в конце XV — XVI веках временно утвердилось название «немецкой нации» (Священная Римская империя германской нации). Лишь в XVI веке появилось обозначение «Германия» для ранее так называемых «германских земель».[16] Вскоре в современной литературе укоренилось отождествление терминов «Империя» и «Германия», которые в конечном итоге стали использоваться как синонимы (например, галленским юристом Иоганном Петером фон Людвигом в 1735 году).[17]";
        let spot = |at: &str, part: &str| Spot::new(de, &de[..de.find(at).unwrap()], part);
        let quoted = ["«Тевтония»".into(), "„Teutschland“".into()];
        let empire = ["Империя".into(), "Reich".into()];
        let italic = ["Тевтония".into(), "Teutschland".into()];
        let parts = [
            (&quoted[..], spot("„Teutschland“", "„Teutschland“")),
            (&empire[..], spot("Reich und Teut", "Reich")),
            (&italic[..], spot("Teutschland ein", "Teutschland")),
        ];
        let found = find_parts(de, ru, &parts, true);
        let (first, second) = (
            ru.find("«Германия»").unwrap(),
            ru.rfind("«Германия»").unwrap(),
        );
        assert_eq!(found[0], Some(first..first + "«Германия»".len()));
        assert_eq!(&ru[found[1].clone().unwrap()], "Империя");
        assert!(found[1].as_ref().unwrap().start > first);
        let mark = "«".len();
        assert_eq!(found[2], Some(second + mark..second + "«Германия".len()));
        // A link is only placed where its words or its own quotation are.
        assert_eq!(find_parts(de, ru, &parts, false)[2], None);
    }
    #[test]
    fn a_word_that_stayed_wins_over_its_translation_further_away() {
        let de = "Das Adjektiv deutsch ist alt. Davor sind nur Fügungen von deutsch mit Land belegt, und die Bezeichnung wurde für Gebilde im Sprachgebiet verwendet.";
        let ru = "Прилагательное «немецкий» старое. До этого встречаются только сочетания «deutsch» и «Land», а обозначение использовалось для образований, где говорили на немецкий язык.";
        let words = ["немецкий".into(), "deutsch".into()];
        let spot = Spot::new(de, &de[..de.find("deutsch mit").unwrap()], "deutsch");
        let found = find_parts(de, ru, &[(&words[..], spot)], true);
        assert_eq!(&ru[found[0].clone().unwrap()], "deutsch");
    }
    #[test]
    fn quotations_are_paired_in_their_order() {
        assert_eq!(quotes("„a“ »b« “c” \"d\" 「e」 5\" x").len(), 5);
        let numbers = |found: Vec<(usize, usize)>| {
            let mut found = found;
            found.sort();
            found
        };
        assert_eq!(numbers(pairs(&[0.1, 0.5], &[0.4, 0.9])), [(0, 0), (1, 1)]);
        assert_eq!(numbers(pairs(&[0.5], &[0.1, 0.45, 0.9])), [(0, 1)]);
        assert_eq!(numbers(pairs(&[0.1, 0.45, 0.9], &[0.5])), [(1, 0)]);
        assert!(pairs(&[], &[0.5]).is_empty());
    }
    #[test]
    fn lines_from_right_to_left_start_at_the_right_edge_of_their_column() {
        // A heading, a paragraph with a picture beside its first line, and a caption.
        let heading = [40., 120., 700., 12.];
        let body = [
            [40., 200., 680., 10.],
            [40., 335., 668., 10.],
            [40., 150., 656., 10.],
        ];
        let caption = [250., 280., 600., 10.];
        let lines: Vec<_> = [heading, caption].into_iter().chain(body).collect();
        let picture = [210., 675., 340., 695.];
        let right = |own: &[[f32; 4]]| -> Vec<f32> {
            let fields = fields(own, false, &body, &lines, &[picture], 340.);
            fields.iter().map(|field| field.right).collect()
        };
        assert_eq!(right(&[heading]), [335.]);
        assert_eq!(right(&body), [207., 335., 335.]);
        // A list item starts further in, and a table has no paragraphs.
        let item = [[60., 90., 644., 10.]];
        assert_eq!(fields(&item, true, &body, &item, &[], 340.)[0].right, 335.);
        let table = [[40., 70., 80., 10.], [40., 95., 60., 10.]];
        assert_eq!(
            fields(&table[..1], false, &[], &table, &[], 340.)[0].right,
            95.
        );
        // Nothing else starts there: the caption stays below its picture.
        let field = fields(&[caption], false, &body, &lines, &[picture], 340.)[0];
        assert_eq!(
            (field.right, field.free, field.centered),
            (280., 340., true)
        );
        let title = [[100., 200., 500., 10.], [120., 180., 488., 10.]];
        assert!(
            fields(&title, false, &title, &title, &[], 340.)
                .iter()
                .all(|f| f.centered)
        );
    }
}
