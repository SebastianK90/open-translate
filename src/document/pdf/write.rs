//! Sets the translated paragraphs in place of the original text.
use super::{
    fonts::Fonts,
    links::{Areas, Link},
    page::{Place, Source, Style, sides, turned},
    paragraphs::{self, Field, Token},
    rtl,
    texts::Translated,
};
use anyhow::{Context, Result};
use pdfium_render::prelude::*;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// Where paragraphs go that are now written in the other direction: to the other edge of
/// their column, with their bullet in front.
pub(super) struct Turned {
    /// Per group, whether its translation is written from right to left.
    right: Vec<bool>,
    /// Per group; `None` for one that keeps its direction.
    fields: Vec<Option<Vec<Field>>>,
    /// How far the text of a bullet has moved.
    moved: HashMap<usize, f32>,
}

impl Turned {
    /// Reads the page before anything on it changes, and moves the bullets. On a picture of a
    /// page there are only the walls of tables, and bullets stay where they are.
    pub(super) fn new(
        place: std::result::Result<&PdfPage<'_>, &[[f32; 4]]>,
        source: &Source,
        translated: &Translated,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Self> {
        let texts: String = translated
            .texts
            .iter()
            .flatten()
            .map(String::as_str)
            .collect();
        let mostly_right = rtl::starts_right(&texts);
        let right = translated.texts.iter().map(|text| {
            let text = text.as_ref().filter(|text| rtl::contains(text));
            text.is_some_and(|text| mostly_right || rtl::starts_right(text))
        });
        let mut out = Self {
            right: right.collect(),
            fields: vec![None; source.groups.len()],
            moved: HashMap::new(),
        };
        if !rtl::contains(&texts) && !source.places.iter().any(|place| place.right) {
            return Ok(out);
        }
        let objects: Vec<[f32; 4]> = match place {
            Ok(page) => page
                .objects()
                .iter()
                .map(|object| Ok(sides(object.bounds()?.to_rect())))
                .collect::<Result<_>>()?,
            Err(walls) => walls.to_vec(),
        };
        let mut used = HashSet::new();
        // Seen in the direction of the original, for each of the two.
        for source_right in [false, true] {
            let level = (0..source.groups.len())
                .filter(|&g| source.first(g).horizontal && source.first(g).right == source_right);
            let boxes = |g: usize| source.groups[g].iter().map(|line| line_box(source, line));
            let prose = level.clone().filter(|&g| source.groups[g].len() > 1);
            let prose: Vec<_> = prose.flat_map(boxes).collect();
            let lines: Vec<_> = level.clone().flat_map(boxes).collect();
            let objects: Vec<_> = objects.iter().map(|o| turned(source_right, *o)).collect();
            // The edge of the text on this page.
            let edge = lines.iter().map(|line| line[1]).fold(f32::MIN, f32::max);
            for g in level {
                check()?;
                if translated.texts[g].is_none() || out.right[g] == source_right {
                    continue;
                }
                let own: Vec<_> = boxes(g).collect();
                let bullet = bullet(source, &objects, own[0], source_right);
                let bullet = bullet.filter(|_| place.is_ok());
                let bullet = bullet.filter(|bullet| used.insert(bullet.objects[0]));
                let item = bullet.is_some();
                let mut fields = paragraphs::fields(&own, item, &prose, &lines, &objects, edge);
                if let (Ok(page), Some(bullet)) = (place, bullet) {
                    let away = fields[0].right - bullet.right;
                    let away = if source_right { -away } else { away };
                    for n in bullet.objects {
                        page.objects()
                            .get(n)?
                            .translate(PdfPoints::new(away), PdfPoints::ZERO)?;
                    }
                    if let Some(i) = bullet.place {
                        out.moved.insert(i, away);
                    }
                    // The line behind the bullet, and those below it that are as far in.
                    let [start, _, _, size] = own[0];
                    for (field, own) in fields.iter_mut().zip(&own) {
                        if own[0] > start - 0.5 * size {
                            field.right -= start - bullet.left;
                        }
                        field.free = field.right;
                    }
                }
                out.fields[g] = Some(fields);
            }
        }
        Ok(out)
    }
}

/// A line in the direction of reading as [left, right, baseline, size].
fn line_box(source: &Source, line: &[usize]) -> [f32; 4] {
    let pieces = line.iter().map(|&i| &source.reading[i]);
    let right = pieces.map(|p| p.right).fold(f32::MIN, f32::max);
    let first = &source.reading[line[0]];
    [first.x, right, first.y, first.size]
}

struct Bullet {
    left: f32,
    right: f32,
    objects: Vec<usize>,
    /// Its place if it is a text.
    place: Option<usize>,
}

/// The bullet in front of a line is a text or a small graphic.
fn bullet(
    source: &Source,
    objects: &[[f32; 4]],
    [start, _, y, size]: [f32; 4],
    right: bool,
) -> Option<Bullet> {
    let in_front = |end: f32| (-0.1..=3.).contains(&((start - end) / size));
    let text = (0..source.places.len()).find(|&i| {
        let (place, p) = (&source.places[i], &source.reading[i]);
        place.right == right
            && paragraphs::is_bullet(&p.text)
            && in_front(p.right)
            && (p.y - y).abs() <= 0.4 * size
            && source
                .places
                .iter()
                .filter(|p| p.unit == place.unit)
                .count()
                == 1
    });
    if let Some(i) = text {
        return Some(Bullet {
            left: source.reading[i].x,
            right: source.reading[i].right,
            objects: source.styles[source.places[i].unit].members.clone(),
            place: Some(i),
        });
    }
    let n = objects.iter().enumerate().position(|(n, o)| {
        let (width, height) = (o[2] - o[0], o[3] - o[1]);
        in_front(o[2])
            && width.max(height) <= 0.8 * size
            && width.min(height) >= 0.12 * size
            && (y - 0.1 * size..=y + 0.8 * size).contains(&((o[1] + o[3]) / 2.))
            && !source.styles.iter().any(|style| style.members.contains(&n))
    })?;
    Some(Bullet {
        left: objects[n][0],
        right: objects[n][2],
        objects: vec![n],
        place: None,
    })
}

/// A translated group with the parts of it that were found again.
struct Paragraph<'a> {
    g: usize,
    text: &'a str,
    main: &'a Style,
    /// The parts in another style and the unit each one has it from.
    ranges: Vec<Range<usize>>,
    units: Vec<usize>,
    /// The links and where their words are.
    links: Vec<(usize, Range<usize>)>,
}

pub(super) struct Writer<'a, 'd> {
    pub document: &'a PdfDocument<'d>,
    pub fonts: &'a Fonts,
    pub source: &'a Source,
    pub translated: &'a Translated,
    pub links: &'a [Link],
    pub turned: Turned,
    /// Where the found links are now.
    pub moves: Vec<(usize, Areas)>,
}

impl<'a, 'd> Writer<'a, 'd> {
    /// Units with changed text are rebuilt; each changed group is written once, at the first
    /// of its units, in the style of the unit holding most of its text. `again` are units
    /// that are rebuilt although their text stays.
    pub(super) fn write(
        &mut self,
        page: &mut PdfPage<'d>,
        again: &[bool],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let source = self.source;
        let mut owner = vec![None; source.places.len()];
        let mut anchored: Vec<Vec<usize>> = vec![Vec::new(); source.styles.len()];
        let mut changed = again.to_vec();
        for (g, group) in source.groups.iter().enumerate() {
            if self.translated.texts[g].is_none() {
                continue;
            }
            for &i in group.iter().flatten() {
                owner[i] = Some(g);
                changed[source.places[i].unit] = true;
            }
            let units = group.iter().flatten().map(|&i| source.places[i].unit);
            let first = units.min_by_key(|&u| source.styles[u].index).unwrap();
            anchored[first].push(g);
        }
        // Units are disjoint, ascending index ranges; work backwards so indices stay valid.
        for u in (0..source.styles.len()).rev() {
            check()?;
            if !changed[u] {
                continue;
            }
            let style = &source.styles[u];
            let mut objects = Vec::new();
            // Text of this unit outside changed groups is set again as it was.
            for (i, place) in source.places.iter().enumerate() {
                if place.unit == u && owner[i].is_none() {
                    objects.extend(self.kept(i, place, style)?);
                }
            }
            for &g in &anchored[u] {
                objects.extend(self.group(g)?);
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
        Ok(())
    }

    fn kept(&self, i: usize, place: &Place, style: &Style) -> Result<Vec<PdfPageTextObject<'d>>> {
        let shown = match style.local {
            true => self.source.kept_text(place),
            false => place.span.text.clone(),
        };
        let x = place.piece.x + self.turned.moved.get(&i).unwrap_or(&0.);
        let room = Room::Width(place.span.width);
        self.make(style, &shown, style.local, (x, place.piece.y), room)
    }

    fn group(&mut self, g: usize) -> Result<Vec<PdfPageTextObject<'d>>> {
        let source = self.source;
        let text = self.translated.texts[g].as_deref().unwrap();
        let original = source.text(g);
        // The styled parts found in the translation, in a font that has their glyphs.
        // A symbol or number is only safe to style when it occurs once.
        let styled = self.translated.styled[g].iter().filter(|part| {
            let mut letters = part.candidates.iter().flat_map(|c| c.chars());
            letters.any(char::is_alphabetic) || paragraphs::count(text, &part.candidates[0]) == 1
        });
        let parts: Vec<_> = styled
            .clone()
            .map(|p| (&p.candidates[..], p.spot))
            .collect();
        let (units, ranges) = styled
            .zip(paragraphs::find(&original, text, &parts, true))
            .filter_map(|(part, range)| Some((part.unit, range?)))
            .filter(|(unit, range)| {
                let letters = rtl::written(&text[range.clone()]);
                self.fonts.have(&source.styles[*unit], &letters)
            })
            .unzip();
        // A link is the same occurrence of its words as in the original: the same word may
        // occur elsewhere in the paragraph without being a link.
        let own = (0..self.links.len()).filter(|&n| self.links[n].group == g);
        let parts: Vec<_> = own
            .clone()
            .map(|n| (&self.links[n].candidates[..], self.links[n].spot))
            .collect();
        let links = own
            .zip(paragraphs::find(&original, text, &parts, false))
            .filter_map(|(n, range)| Some((n, range?)))
            .collect();
        let paragraph = Paragraph {
            g,
            text,
            main: &source.styles[source.main_unit(g)],
            ranges,
            units,
            links,
        };
        let first = source.first(g);
        if first.horizontal && (first.right || rtl::contains(text)) {
            self.by_character(paragraph)
        } else if source.single(g) {
            self.single(paragraph)
        } else {
            self.lines(paragraph)
        }
    }

    /// The style of a unit found in a paragraph, or else its own.
    fn style(&self, paragraph: &Paragraph<'a>, unit: Option<usize>) -> &'a Style {
        unit.map_or(paragraph.main, |u| &self.source.styles[u])
    }

    /// The width of each token as it is written, and of a space in its style.
    fn widths(&self, paragraph: &Paragraph<'a>, tokens: &[Token]) -> (Vec<f32>, Vec<f32>) {
        let width = |token: &Token| {
            let style = self.style(paragraph, token.style.map(|s| paragraph.units[s]));
            let word = rtl::written(&paragraph.text[token.start..token.end]);
            let measure = |text: &str| self.fonts.measure(style, text);
            (measure(&word), measure(" "))
        };
        tokens.iter().map(width).unzip()
    }

    /// A paragraph from right to left, or one with some words of that kind. Their order on
    /// the page differs from that in the text, so each character is placed on its own.
    fn by_character(&mut self, paragraph: Paragraph<'a>) -> Result<Vec<PdfPageTextObject<'d>>> {
        let (source, g) = (self.source, paragraph.g);
        let (first, fields) = (source.first(g), &self.turned.fields[g]);
        let turned = fields.is_some();
        let text = rtl::Text::new(paragraph.text, self.turned.right[g]);
        let tokens = paragraphs::tokens(paragraph.text, &paragraph.ranges);
        let (width, space) = self.widths(&paragraph, &tokens);
        let mut fields = fields.clone().unwrap_or_else(|| {
            // Such as a sentence from left to right with a few Arabic words.
            let rooms = paragraphs::rooms(&source.reading, &source.groups[g]);
            let field = |(room, line): (f32, &Vec<usize>)| {
                let piece = &source.reading[line[0]];
                Field {
                    left: piece.x,
                    right: piece.x + room,
                    centered: false,
                    free: piece.x + first.span.available * paragraph.main.matrix.a(),
                    y: piece.y,
                }
            };
            rooms
                .into_iter()
                .zip(&source.groups[g])
                .map(field)
                .collect()
        });
        if let [line] = &mut fields[..] {
            let gaps = tokens.iter().zip(&space).filter(|(t, _)| t.spaced);
            let whole = width.iter().sum::<f32>() + gaps.map(|(_, w)| w).sum::<f32>();
            line.right = line.right.max((line.left + whole).min(line.free));
        }
        let rooms: Vec<f32> = fields.iter().map(|l| l.right - l.left).collect();
        let (lines, scale) = paragraphs::fill(&tokens, &width, &space, &rooms, SMALLEST);
        let mut objects = Vec::new();
        let mut areas: Vec<Areas> = vec![Vec::new(); paragraph.links.len()];
        for (line, range) in fields.iter().zip(lines) {
            if range.is_empty() {
                continue;
            }
            // From left to right on the page, each with its style and width.
            let characters: Vec<_> = text
                .line(tokens[range.start].start..tokens[range.end - 1].end)
                .into_iter()
                .map(|(at, c)| {
                    let range = paragraph.ranges.iter().position(|r| r.contains(&at));
                    let unit = range.map(|n| paragraph.units[n]);
                    let style = self.style(&paragraph, unit);
                    let width = self.fonts.measure(style, c.encode_utf8(&mut [0; 4])) * scale;
                    (at, c, unit, width)
                })
                .collect();
            let total: f32 = characters.iter().map(|c| c.3).sum();
            let start = if line.centered {
                line.left + ((line.right - line.left - total) / 2.).max(0.)
            } else if turned {
                line.right - total
            } else {
                line.left
            };
            let mut x = if first.right { -start - total } else { start };
            for run in characters.chunk_by(|a, b| a.2 == b.2) {
                let style = self.style(&paragraph, run[0].2);
                let shown: String = run.iter().map(|c| c.1).collect();
                objects.extend(self.make(style, &shown, true, (x, line.y), Room::Scale(scale))?);
                for (at, _, _, width) in run {
                    let links = paragraph.links.iter().zip(&mut areas);
                    for (_, areas) in links.filter(|((_, r), _)| r.contains(at)) {
                        match areas.last_mut() {
                            Some(area) if area.2 == line.y && (x - area.1).abs() < 0.01 => {
                                area.1 = x + width;
                            }
                            _ => areas.push((x, x + width, line.y)),
                        }
                    }
                    x += width;
                }
            }
        }
        let links = paragraph.links.into_iter().map(|(n, _)| n).zip(areas);
        self.moves
            .extend(links.filter(|(_, areas)| !areas.is_empty()));
        Ok(objects)
    }

    /// A single span starts where it did and may use the blank part behind it.
    fn single(&mut self, paragraph: Paragraph<'a>) -> Result<Vec<PdfPageTextObject<'d>>> {
        let (place, main) = (self.source.first(paragraph.g), paragraph.main);
        // Turned text only gets its letters and their order.
        let shown = rtl::contains(paragraph.text)
            .then(|| rtl::Text::new(paragraph.text, self.turned.right[paragraph.g]).shown());
        let text = shown.as_deref().unwrap_or(paragraph.text);
        let origin = (place.piece.x, place.piece.y);
        let made = self.make(main, text, true, origin, Room::Width(place.span.available))?;
        // A link lies at its share of the width.
        if let (Some(first), Some(last), None) = (made.first(), made.last(), &shown) {
            let left = first.bounds()?.left().value;
            let width = last.bounds()?.right().value - left;
            let unit = width / self.fonts.measure(main, text).max(0.1);
            for (n, range) in paragraph.links {
                let to = |end: usize| left + self.fonts.measure(main, &text[..end]) * unit;
                let area = (to(range.start), to(range.end), place.piece.y);
                self.moves.push((n, vec![area]));
            }
        }
        Ok(made)
    }

    /// Sets a paragraph like a text editor: measured words, lines filled left to right, one
    /// scale for all lines so they look alike.
    fn lines(&mut self, paragraph: Paragraph<'a>) -> Result<Vec<PdfPageTextObject<'d>>> {
        let (source, text) = (self.source, paragraph.text);
        let group = &source.groups[paragraph.g];
        let tokens = paragraphs::tokens(text, &paragraph.ranges);
        let (width, space) = self.widths(&paragraph, &tokens);
        let mut rooms = paragraphs::rooms(&source.reading, group);
        // In a narrow table cell the lines may use the blank part behind them.
        let short =
            |line: &Vec<usize>| paragraphs::line_text(&source.reading, line).chars().count() < 30;
        if group.iter().all(short) {
            for (room, line) in rooms.iter_mut().zip(group) {
                let last = &source.places[line[line.len() - 1]];
                let free = last.span.available * paragraph.main.matrix.a();
                *room = room.max(last.piece.x + free - source.places[line[0]].piece.x);
            }
        }
        let (lines, scale) = paragraphs::fill(&tokens, &width, &space, &rooms, SMALLEST);
        let mut objects = Vec::new();
        // Where each token starts, and the baseline of its line.
        let mut at = vec![(0f32, 0f32); tokens.len()];
        for (line, range) in group.iter().zip(lines) {
            let first = &source.places[line[0]].piece;
            let mut x = first.x;
            // Consecutive tokens of one style form one text object.
            let mut segments: Vec<(Option<usize>, f32, String)> = Vec::new();
            for i in range {
                let token = &tokens[i];
                let gap = match token.spaced && !segments.is_empty() {
                    true => space[i],
                    false => 0.,
                };
                let unit = token.style.map(|s| paragraph.units[s]);
                match segments.last_mut() {
                    Some((last, _, words)) if *last == unit => {
                        if gap > 0. {
                            words.push(' ');
                        }
                    }
                    _ => segments.push((unit, x + gap * scale, String::new())),
                }
                let words = &mut segments.last_mut().unwrap().2;
                words.push_str(&text[token.start..token.end]);
                at[i] = (x + gap * scale, first.y);
                x += (gap + width[i]) * scale;
            }
            for (unit, start, words) in segments {
                let style = self.style(&paragraph, unit);
                let origin = (start, first.y);
                objects.extend(self.make(style, &words, true, origin, Room::Scale(scale))?);
            }
        }
        for (n, range) in &paragraph.links {
            let mut areas: Areas = Vec::new();
            for (i, token) in tokens.iter().enumerate() {
                if token.start >= range.end || range.start >= token.end {
                    continue;
                }
                let style = self.style(&paragraph, token.style.map(|s| paragraph.units[s]));
                let part = |to: usize| self.fonts.measure(style, &text[token.start..to]) * scale;
                let left = at[i].0 + part(range.start.max(token.start));
                let right = at[i].0 + part(range.end.min(token.end));
                match areas.last_mut() {
                    Some(area) if area.2 == at[i].1 => area.1 = right,
                    _ => areas.push((left, right, at[i].1)),
                }
            }
            if !areas.is_empty() {
                self.moves.push((*n, areas));
            }
        }
        Ok(objects)
    }

    /// One object per font: the characters its font lacks follow in another one. `local` sets
    /// the text in the replacement font.
    fn make(
        &self,
        style: &Style,
        text: &str,
        local: bool,
        origin: (f32, f32),
        room: Room,
    ) -> Result<Vec<PdfPageTextObject<'d>>> {
        let mut runs: Vec<(PdfFontToken, String, f32)> = Vec::new();
        if let Some(font) = style.original_font.filter(|_| !local) {
            runs.push((font, text.to_owned(), 0.));
        } else {
            for c in text.chars() {
                let (token, widths) = self.fonts.of(style, c).context(
                    "The local PDF font does not contain all characters of the target language.",
                )?;
                if runs.last().is_none_or(|run| run.0 != *token) {
                    runs.push((*token, String::new(), 0.));
                }
                let run = runs.last_mut().unwrap();
                run.1.push(c);
                run.2 += widths.get(&c).unwrap_or(&0.) * style.size.value;
            }
        }
        let mut objects = Vec::new();
        for (font, text, _) in &runs {
            let mut object = PdfPageTextObject::new(self.document, text, *font, style.size)?;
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
        let fit = match room {
            Room::Scale(scale) => scale,
            Room::Width(room) if local => (room / width.max(0.1)).min(1.0),
            Room::Width(_) => 1.,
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
    }
}

/// How large a text is set: at a scale, or as large as fits into a width.
enum Room {
    Scale(f32),
    Width(f32),
}

/// The smallest scale that a single span reaches (75 % x 35 %).
const SMALLEST: f32 = 0.26;
