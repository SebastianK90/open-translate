//! Clickable link areas and the thin lines below them. Both are separate from the text, so
//! they have to move to the words of the translation.
use super::{
    layout::{self, Placed},
    page::{Source, sides},
    paragraphs::Spot,
    texts::Translated,
};
use anyhow::Result;
use pdfium_render::prelude::*;

/// Bottom (relative to the baseline), height and color of an underline.
type Underline = (f32, f32, PdfColor);

/// Where a link is after translation: (left, right, baseline) per line.
pub(super) type Areas = Vec<(f32, f32, f32)>;

pub(super) struct Link {
    /// A link that wraps over two lines has one area per line.
    annotations: Vec<usize>,
    uri: Option<String>,
    pub text: String,
    pub group: usize,
    line: usize,
    x: f32,
    right: f32,
    y: f32,
    pub spot: Spot,
    /// Bottom and top of the area, relative to the baseline of its text.
    drop: (f32, f32),
    underline: Option<Underline>,
    /// The same for a line that is longer than the area, with its sides. Firefox draws the
    /// halves of a wrapped link so and cuts them off.
    longer: Vec<([f32; 4], Underline)>,
    pub candidates: Vec<String>,
}

/// Read before anything on the page moves.
pub(super) fn read(
    page: &PdfPage<'_>,
    source: &Source,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<Link>> {
    let thin = thin_lines(page);
    let page_text = page.text()?;
    let arabic = source.places.iter().any(|place| place.right);
    let characters = match arabic {
        true => layout::characters(&page_text),
        false => Vec::new(),
    };
    let mut links = Vec::new();
    for (index, annotation) in page.annotations().iter().enumerate() {
        check()?;
        let Some(link) = annotation.as_link_annotation() else {
            continue;
        };
        let Ok(rect) = annotation.bounds() else {
            continue;
        };
        let area = sides(rect);
        let uri = || link.link().ok()?.action()?.as_uri_action()?.uri().ok();
        if let Some(mut link) = link_at(area, source, (&page_text, &characters), &thin) {
            link.annotations.push(index);
            link.uri = uri();
            links.push(link);
        }
    }
    links.sort_by(|a, b| {
        (a.group, a.line)
            .cmp(&(b.group, b.line))
            .then(a.x.total_cmp(&b.x))
    });
    check_longer(&mut links);
    Ok(join_halves(links))
}

/// Thin lines and their colors: underlines, table borders and rules.
fn thin_lines(page: &PdfPage<'_>) -> Vec<([f32; 4], PdfColor)> {
    page.objects()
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
            (rect.height().value <= 2.).then_some((sides(rect), color.ok()?))
        })
        .collect()
}

/// The link of an area, if there is text of the page in it.
fn link_at(
    [left, bottom, right, top]: [f32; 4],
    source: &Source,
    (page_text, characters): (&PdfPageText<'_>, &[Placed]),
    thin: &[([f32; 4], PdfColor)],
) -> Option<Link> {
    let (group, line, found) = source.groups.iter().enumerate().find_map(|(g, group)| {
        group.iter().enumerate().find_map(|(l, line)| {
            let found = line.iter().copied().find(|&i| {
                let p = &source.places[i].piece;
                p.x < right - 0.5
                    && p.right > left + 0.5
                    && (bottom - 1. ..=top).contains(&p.y)
                    && top - bottom <= 2.5 * p.size
            })?;
            Some((g, l, &source.places[found]))
        })
    })?;
    let lines = &source.groups[group];
    let start = &source.places[lines[line][0]];
    // The middle of the area: neighbors above, below and beside stay out.
    let inset = (top - bottom) / 4.;
    let inside = |left: f32, right: f32| {
        if start.right {
            return layout::arabic_inside(characters, [left, bottom, right, top]);
        }
        page_text.inside_rect(PdfRect::new(
            PdfPoints::new(bottom + inset),
            PdfPoints::new(left),
            PdfPoints::new(top - inset),
            PdfPoints::new(right),
        ))
    };
    // A raised number alone, such as the one of a footnote. It is set on the line from now on.
    let mark = found.mark && right <= found.piece.right + 1.;
    let mut level = lines[line].iter().map(|&i| &source.places[i]);
    let level = level.find(|place| !(mark && place.mark));
    let baseline = level.unwrap_or(found).piece.y;
    let text = match mark {
        true => found.piece.text.clone(),
        false => inside(left + 0.5, right - 0.5),
    };
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if !text.chars().any(char::is_alphanumeric) {
        return None;
    }
    // Before the link are the lines above and the text in front of it in its line.
    let above = lines[..line].iter().flatten();
    let mut before: Vec<String> = above.map(|&i| source.reading[i].text.clone()).collect();
    before.push(match start.right {
        true => inside(right + 0.5, start.piece.right + 1.),
        false => inside(start.piece.x - 1., left - 0.5),
    });
    // The lowest line: the one under the text above can touch the area.
    let lowest = |wanted: &dyn Fn(f32, f32) -> bool| {
        thin.iter()
            .filter(|([_, low, _, high], _)| *low >= bottom - 1. && *high <= top)
            .filter(|([start, _, end, _], _)| wanted(*start, *end))
            .min_by(|a, b| a.0[1].total_cmp(&b.0[1]))
    };
    let place = |(sides, color): &([f32; 4], PdfColor)| -> Underline {
        (sides[1] - baseline, sides[3] - sides[1], *color)
    };
    let underline = lowest(&|start, end| (left..=right).contains(&((start + end) / 2.)));
    let longer = lowest(&|start, end| {
        let (start, end) = (start - left, end - right);
        start <= 1. && end >= -1. && (start < -1. || end > 1.)
    });
    Some(Link {
        annotations: Vec::new(),
        uri: None,
        spot: Spot::new(&source.text(group), &before.join(" "), &text),
        text,
        group,
        line,
        x: left,
        right,
        y: baseline,
        drop: (bottom - baseline, top - baseline),
        underline: underline.map(place),
        longer: longer
            .map(|line| (line.0, place(line)))
            .into_iter()
            .collect(),
        candidates: Vec::new(),
    })
}

/// A line is longer than the area where the link goes on: to the right if it does so on a
/// line below, and to the left if it began above. Otherwise it is a table border or a rule.
fn check_longer(links: &mut [Link]) {
    let halves: Vec<bool> = links
        .iter()
        .map(|link| {
            let on = |from: f32, to: f32| {
                let near = 3. * (link.drop.1 - link.drop.0);
                let same = links.iter().filter(|other| other.uri == link.uri);
                same.map(|other| other.y - link.y)
                    .any(|away| from * near < away && away < to * near && away != 0.)
            };
            link.uri.is_some()
                && link.longer.iter().all(|([start, _, end, _], _)| {
                    (*end <= link.right + 1. || on(-1., 0.))
                        && (*start >= link.x - 1. || on(0., 1.))
                })
        })
        .collect();
    for (link, half) in links.iter_mut().zip(halves) {
        link.longer.retain(|_| half);
        link.underline = link.underline.or(link.longer.first().map(|l| l.1));
    }
}

/// The two halves of a wrapped link become one link again.
fn join_halves(links: Vec<Link>) -> Vec<Link> {
    let mut joined: Vec<Link> = Vec::new();
    for link in links {
        match joined.last_mut() {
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
            _ => joined.push(link),
        }
    }
    joined
}

/// Under text that was set anew the underlines (also of raised footnote marks) would mark the
/// wrong words, so those within changed lines are removed. Wider rules (such as under
/// headings) stay.
pub(super) fn remove_underlines(
    page: &mut PdfPage<'_>,
    source: &Source,
    links: &[Link],
    translated: &Translated,
) -> Result<()> {
    let changed = |g: usize| translated.texts[g].is_some();
    let changed_lines: Vec<[f32; 4]> = (0..source.groups.len())
        .filter(|&g| changed(g))
        .flat_map(|g| &source.groups[g])
        .map(|line| {
            let pieces = line.iter().map(|&i| &source.places[i].piece);
            let left = pieces.clone().map(|p| p.x).fold(f32::MAX, f32::min);
            let right = pieces.clone().map(|p| p.right).fold(f32::MIN, f32::max);
            let size = pieces.map(|p| p.size).fold(0., f32::max);
            [left, right, source.places[line[0]].piece.y, size]
        })
        .collect();
    let underlines: Vec<usize> = page
        .objects()
        .iter()
        .enumerate()
        .filter(|(_, object)| object.as_path_object().is_some())
        .filter_map(|(index, object)| Some((index, sides(object.bounds().ok()?.to_rect()))))
        .filter(|(_, line)| {
            let [left, bottom, right, top] = *line;
            let longer = links.iter().filter(|link| changed(link.group));
            longer
                .flat_map(|link| &link.longer)
                .any(|(sides, _)| sides == line)
                || changed_lines.iter().any(|&[x, end, y, size]| {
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
    Ok(())
}

/// Found links get their underline and their clickable area at the new place.
pub(super) fn place(
    page: &mut PdfPage<'_>,
    links: &[Link],
    moves: Vec<(usize, Areas)>,
) -> Result<()> {
    let rect = |left: f32, bottom: f32, right: f32, top: f32| {
        PdfRect::new(
            PdfPoints::new(bottom),
            PdfPoints::new(left),
            PdfPoints::new(top),
            PdfPoints::new(right),
        )
    };
    for (n, mut areas) in moves {
        let link = &links[n];
        if let Some((offset, height, color)) = link.underline {
            for &(left, right, y) in &areas {
                page.objects_mut().create_path_object_rect(
                    rect(left, y + offset, right, y + offset + height),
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
            page.annotations().get(index)?.set_bounds(rect(
                left,
                y + link.drop.0,
                right,
                y + link.drop.1,
            ))?;
        }
    }
    Ok(())
}
