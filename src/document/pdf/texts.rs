//! Translates the paragraphs of a page, and on their own the parts of them that stand out
//! (bold names, links), to find these again in the translation.
use super::{layout, links::Link, page::Source, paragraphs::Spot};
use anyhow::{Result, ensure};

/// A part in another font or color than its paragraph.
pub(super) struct Styled {
    pub unit: usize,
    /// The texts to look for in the translation; the last one is the original.
    pub candidates: Vec<String>,
    pub spot: Spot,
}

/// Both per group of the page.
pub(super) struct Translated {
    /// The translation, or `None` when nothing changes.
    pub texts: Vec<Option<String>>,
    pub styled: Vec<Vec<Styled>>,
    /// How many groups have text to translate.
    pub count: usize,
}

pub(super) fn translate(
    source: &Source,
    links: &mut [Link],
    translator: &mut impl FnMut(&str) -> Result<String>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Translated> {
    let mut out = Translated {
        texts: Vec::with_capacity(source.groups.len()),
        styled: Vec::with_capacity(source.groups.len()),
        count: 0,
    };
    for g in 0..source.groups.len() {
        check()?;
        let text = source.text(g);
        let translatable = match source.single(g) {
            true => source.first(g).translatable,
            false => layout::translatable(&text, false),
        };
        if !translatable {
            out.styled.push(Vec::new());
            out.texts.push(None);
            continue;
        }
        out.count += 1;
        let translated = translator(&text)?;
        ensure!(!translated.trim().is_empty(), "Empty PDF translation.");
        ensure!(
            translated.len() <= crate::document::MAX_TRANSLATION_BYTES,
            "Document too large."
        );
        let mut own = |text: &str| -> Result<Option<String>> {
            let own = translator(text)?;
            check()?;
            let usable =
                !own.trim().is_empty() && own.len() <= crate::document::MAX_TRANSLATION_BYTES;
            Ok(usable.then_some(own))
        };
        // Styled parts are collected before the unchanged check: the collecting pass
        // returns every text unchanged and must still see them to batch them.
        let mut styled = Vec::new();
        for (unit, words, start) in runs(source, g, &text) {
            let words = words.trim().to_owned();
            if words.is_empty() || words == text {
                continue;
            }
            let mut candidates = Vec::new();
            // A symbol or number (a colored arrow) stays as it is.
            if words.chars().any(char::is_alphabetic) && layout::translatable(&words, false) {
                candidates.extend(own(&words)?);
            }
            let spot = Spot::new(&text, &text[..start], &words);
            // Names often stay as they are.
            candidates.push(words);
            styled.push(Styled {
                unit,
                candidates,
                spot,
            });
        }
        out.styled.push(styled);
        // Link texts are translated too, to find them again in the translation.
        for link in links.iter_mut().filter(|link| link.group == g) {
            if link.text == text.trim() {
                link.candidates.push(translated.clone());
            } else if layout::translatable(&link.text, false) {
                link.candidates.extend(own(&link.text)?);
            }
            link.candidates.push(link.text.clone());
        }
        out.texts.push((translated != text).then_some(translated));
    }
    Ok(out)
}

/// Runs of consecutive pieces sharing one look other than the paragraph's: the unit, the
/// words and where they start in the text of the group.
fn runs(source: &Source, g: usize, text: &str) -> Vec<(usize, String, usize)> {
    if source.single(g) {
        return Vec::new();
    }
    let main = source.look(source.main_unit(g));
    // The last piece of each run comes with it.
    let mut runs: Vec<(usize, String, usize, usize)> = Vec::new();
    let mut previous: Option<usize> = None;
    let mut end = 0;
    for &i in source.groups[g].iter().flatten() {
        let piece = &source.reading[i];
        // Where the piece is in the text; one that ends in a removed hyphen is not found,
        // and the next one is.
        let words = piece.text.trim();
        let found = text[end..].find(words);
        let start = end + found.unwrap_or(0);
        if found.is_some() {
            end = start + words.len();
        }
        // The character itself is raised, not its style.
        if source.places[i].mark {
            continue;
        }
        let unit = source.places[i].unit;
        let look = source.look(unit);
        let same = |p: usize| source.look(source.places[p].unit) == look;
        let continues = previous.filter(|&p| same(p) && runs.last().is_some_and(|r| r.3 == p));
        if look != main {
            if let Some(p) = continues {
                let run = runs.last_mut().unwrap();
                let last = &source.reading[p];
                if piece.y != last.y || piece.x - last.right > 0.18 * piece.size {
                    run.1.push(' ');
                }
                run.1.push_str(&piece.text);
                run.3 = i;
            } else {
                runs.push((unit, piece.text.clone(), start, i));
            }
        }
        previous = Some(i);
    }
    runs.into_iter()
        .map(|(unit, words, start, _)| (unit, words, start))
        .collect()
}
