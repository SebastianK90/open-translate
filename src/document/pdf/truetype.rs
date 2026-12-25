//! Reads the characters of a TrueType font and their widths, to know whether a font can
//! show a text and how much room it takes. Reduces a large font to the characters in use.
use super::cff::Cff;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};

pub(super) fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(*data.get(at..)?.first_chunk()?))
}
fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*data.get(at..)?.first_chunk()?))
}

/// A font file, and which one of a collection (.ttc).
#[derive(Clone, Copy)]
pub(super) struct Font<'a>(pub &'a [u8], pub usize);

fn table<'a>(Font(font, number): Font<'a>, name: &[u8; 4]) -> Option<&'a [u8]> {
    let start = match font.starts_with(b"ttcf") {
        true => u32_at(font, 12 + 4 * number)? as usize,
        false => 0,
    };
    let entry = (0..usize::from(u16_at(font, start + 4)?))
        .map(|n| start + 12 + 16 * n)
        .find(|&at| font.get(at..at + 4) == Some(name))?;
    let (at, length) = (u32_at(font, entry + 8)?, u32_at(font, entry + 12)?);
    font.get(at as usize..at.checked_add(length)? as usize)
}

/// The width of each character of a font, in parts of the font size.
pub(super) type Widths = HashMap<char, f32>;

pub(super) fn widths(font: Font) -> Option<Widths> {
    let size = f32::from(u16_at(table(font, b"head")?, 18)?);
    // The last width is that of all further glyphs too.
    let last = u16_at(table(font, b"hhea")?, 34)?.checked_sub(1)?;
    let advances = table(font, b"hmtx")?;
    let width = |glyph: u16| u16_at(advances, 4 * usize::from(glyph.min(last)));
    Some(
        glyphs(font)?
            .into_iter()
            .filter_map(|(c, glyph)| Some((c, f32::from(width(glyph)?) / size)))
            .collect(),
    )
}

/// The number of the glyph of each character.
fn glyphs(font: Font) -> Option<HashMap<char, u16>> {
    let mut glyphs = HashMap::new();
    let mut add = |code: u32, glyph: u32| {
        if glyph > 0
            && let Some(c) = char::from_u32(code)
            && let Ok(glyph) = u16::try_from(glyph)
        {
            glyphs.entry(c).or_insert(glyph);
        }
    };
    let maps = table(font, b"cmap")?;
    for entry in (0..usize::from(u16_at(maps, 2)?)).map(|n| 4 + 8 * n) {
        // Only tables for Unicode: platform 0, or Windows with encoding 1 or 10.
        let encoding = (u16_at(maps, entry)?, u16_at(maps, entry + 2)?);
        if !matches!(encoding, (0, _) | (3, 1 | 10)) {
            continue;
        }
        let map = maps.get(u32_at(maps, entry + 4)? as usize..)?;
        match u16_at(map, 0)? {
            4 => {
                let segments = usize::from(u16_at(map, 6)? / 2);
                for n in 0..segments {
                    let end = u16_at(map, 14 + 2 * n)?;
                    let start = u16_at(map, 16 + 2 * (segments + n))?;
                    let delta = u16_at(map, 16 + 2 * (2 * segments + n))?;
                    let at = 16 + 2 * (3 * segments + n);
                    let offset = usize::from(u16_at(map, at)?);
                    for code in start..=end {
                        let glyph = match offset {
                            0 => code.wrapping_add(delta),
                            _ => match u16_at(map, at + offset + 2 * usize::from(code - start)) {
                                None | Some(0) => 0,
                                Some(glyph) => glyph.wrapping_add(delta),
                            },
                        };
                        add(code.into(), glyph.into());
                    }
                }
            }
            12 => {
                for group in (0..u32_at(map, 12)? as usize).map(|n| 16 + 12 * n) {
                    let (start, end) = (u32_at(map, group)?, u32_at(map, group + 4)?);
                    let glyph = u32_at(map, group + 8)?;
                    for code in start..=end.min(char::MAX.into()) {
                        add(code, glyph.saturating_add(code - start));
                    }
                }
            }
            _ => {}
        }
    }
    Some(glyphs)
}

const POSTSCRIPT_NAME: u16 = 6;

/// The name of a font such as "MicrosoftYaHei-Bold".
fn postscript_name(font: Font) -> Option<String> {
    let names = table(font, b"name")?;
    let record = (0..usize::from(u16_at(names, 2)?))
        .map(|n| 6 + 12 * n)
        .find(|&at| {
            u16_at(names, at) == Some(3) && u16_at(names, at + 6) == Some(POSTSCRIPT_NAME)
        })?;
    let start = usize::from(u16_at(names, 4)?) + usize::from(u16_at(names, record + 10)?);
    let text = names.get(start..start + usize::from(u16_at(names, record + 8)?))?;
    let units: Vec<u16> = text
        .as_chunks()
        .0
        .iter()
        .map(|v| u16::from_be_bytes(*v))
        .collect();
    String::from_utf16(&units).ok()
}

/// The font with only the given characters. The large fonts for Chinese, Japanese and Korean
/// would add 10 to 20 MB to a document. Glyphs keep their numbers, unused ones are empty.
/// PDFium takes two fonts of the same name on a page for one, so the name starts with a tag
/// that depends on the characters, as usual for such fonts ("ABCDEF+Name").
pub(super) fn subset(font: Font, characters: &BTreeSet<char>) -> Option<Vec<u8>> {
    let glyphs = glyphs(font)?;
    let characters: Vec<(char, u16)> = characters
        .iter()
        .filter_map(|c| Some((*c, *glyphs.get(c)?)))
        .collect();
    let mut head = table(font, b"head")?.to_vec();
    let count = u16_at(table(font, b"maxp")?, 4)?;
    let long = u16_at(&head, 50)? == 1;
    let cff = table(font, b"CFF ").and_then(Cff::new);
    let outline = |glyph: u16| -> Option<Cow<[u8]>> {
        if let Some(cff) = &cff {
            return cff.glyph(glyph).map(Cow::Owned);
        }
        let loca = table(font, b"loca")?;
        let start = |glyph: usize| match long {
            true => u32_at(loca, 4 * glyph).map(|at| at as usize),
            false => u16_at(loca, 2 * glyph).map(|at| 2 * usize::from(at)),
        };
        let range = start(glyph.into())?..start(usize::from(glyph) + 1)?;
        table(font, b"glyf")?.get(range).map(Cow::Borrowed)
    };

    let mut used = BTreeMap::new();
    let mut open: Vec<u16> = characters.iter().map(|&(_, glyph)| glyph).collect();
    open.push(0);
    while let Some(glyph) = open.pop() {
        if used.contains_key(&glyph) {
            continue;
        }
        let data = &*used.entry(glyph).or_insert(outline(glyph)?);
        // A negative number of contours: the glyph is put together from others.
        if u16_at(data, 0).is_none_or(|contours| contours < 0x8000) {
            continue;
        }
        let mut at = 10;
        loop {
            let flags = u16_at(data, at)?;
            open.push(u16_at(data, at + 2)?);
            at += if flags & 0x01 != 0 { 8 } else { 6 };
            at += match flags {
                f if f & 0x08 != 0 => 2,
                f if f & 0x40 != 0 => 4,
                f if f & 0x80 != 0 => 8,
                _ => 0,
            };
            if flags & 0x20 == 0 {
                break;
            }
        }
    }

    let mut new_glyf = Vec::new();
    let mut new_loca = Vec::new();
    let mut hmtx = table(font, b"hmtx")?.to_vec();
    let metrics = usize::from(u16_at(table(font, b"hhea")?, 34)?);
    for glyph in 0..count {
        new_loca.extend((new_glyf.len() as u32).to_be_bytes());
        let n = usize::from(glyph);
        if let Some(outline) = used.get(&glyph) {
            // Readers move a glyph so that it starts at the left edge given here.
            if cff.is_some()
                && let Some(left) = outline.get(2..4)
            {
                let at = 2 * n + 2 * (n + 1).min(metrics);
                hmtx.get_mut(at..at + 2)?.copy_from_slice(left);
            }
            new_glyf.extend_from_slice(outline);
            new_glyf.resize(new_glyf.len().next_multiple_of(4), 0);
        } else if n + 1 < metrics {
            hmtx.get_mut(4 * n..4 * n + 4)?.fill(0);
        }
    }
    new_loca.extend((new_glyf.len() as u32).to_be_bytes());
    head[50..52].copy_from_slice(&[0, 1]);
    let mut cmap: Vec<u8> = [0u16, 1, 3, 10, 0, 12, 12, 0]
        .iter()
        .flat_map(|v| v.to_be_bytes())
        .collect();
    let groups = characters.len() as u32;
    for value in [16 + 12 * groups, 0, groups] {
        cmap.extend(value.to_be_bytes());
    }
    for &(c, glyph) in &characters {
        for value in [c as u32, c as u32, glyph.into()] {
            cmap.extend(value.to_be_bytes());
        }
    }

    let mut hash = std::hash::DefaultHasher::new();
    characters.hash(&mut hash);
    let mut tag = hash.finish();
    let mut name = String::new();
    for _ in 0..6 {
        name.push(char::from(b'A' + (tag % 26) as u8));
        tag /= 26;
    }
    name.push('+');
    name.push_str(&postscript_name(font).unwrap_or_default());
    let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_be_bytes).collect();
    let length = name.len() as u16;
    let mut names: Vec<u8> = [0, 1, 18, 3, 1, 0x409, POSTSCRIPT_NAME, length, 0]
        .iter()
        .flat_map(|v| v.to_be_bytes())
        .collect();
    names.extend(name);

    let mut tables = BTreeMap::from([
        (*b"cmap", cmap),
        (*b"glyf", new_glyf),
        (*b"head", head),
        (*b"hmtx", hmtx),
        (*b"loca", new_loca),
        (*b"name", names),
    ]);
    for name in [b"OS/2", b"cvt ", b"fpgm", b"hhea", b"maxp", b"prep"] {
        if let Some(data) = table(font, name) {
            tables.insert(*name, data.to_vec());
        }
    }
    if cff.is_some() {
        // CFF fonts leave out how large the largest glyph is.
        let contours = |data: &[u8]| u16_at(data, 0).unwrap_or(0);
        let points = |data: &[u8]| {
            let last = usize::from(contours(data)).checked_sub(1)?;
            Some(u16_at(data, 10 + 2 * last)? + 1)
        };
        let most_points = used.values().filter_map(|data| points(data)).max();
        let most_contours = used.values().map(|data| contours(data)).max();
        let mut maxp = [0u16; 16];
        maxp[0] = 1;
        maxp[2] = count;
        maxp[3] = most_points.unwrap_or(0);
        maxp[4] = most_contours.unwrap_or(0);
        maxp[7] = 2; // The usual number of zones.
        let maxp = maxp.into_iter().flat_map(u16::to_be_bytes).collect();
        tables.insert(*b"maxp", maxp);
    }
    let number = tables.len() as u16;
    let log = number.ilog2() as u16;
    let mut out = vec![0, 1, 0, 0];
    for value in [number, 16 << log, log, 16 * number - (16 << log)] {
        out.extend(value.to_be_bytes());
    }
    let mut body = Vec::new();
    for (name, mut data) in tables {
        let length = data.len() as u32;
        data.resize(data.len().next_multiple_of(4), 0);
        let sum = data
            .as_chunks()
            .0
            .iter()
            .fold(0u32, |sum, v| sum.wrapping_add(u32::from_be_bytes(*v)));
        let at = 12 + 16 * u32::from(number) + body.len() as u32;
        out.extend(name);
        for value in [sum, at, length] {
            out.extend(value.to_be_bytes());
        }
        body.extend(data);
    }
    out.extend(body);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A font with 1000 units and glyphs 0 to 3, of which the last two are 600 wide.
    fn font(subtable: &[u16]) -> Vec<u8> {
        let words =
            |words: &[u16]| -> Vec<u8> { words.iter().flat_map(|w| w.to_be_bytes()).collect() };
        let mut head = vec![0; 27];
        head[9] = 1000;
        let mut hhea = vec![0; 18];
        hhea[17] = 3;
        let tables = [
            (b"cmap", [&[0, 1, 3, 1, 0, 12], subtable].concat()),
            (b"head", head),
            (b"hhea", hhea),
            (b"hmtx", vec![500, 0, 250, 0, 600, 0, 0]),
        ];
        let mut font = words(&[0, 0x100, 4, 0, 0, 0]);
        let mut body = Vec::new();
        for (name, table) in tables {
            let at = 12 + 16 * 4 + body.len() as u32;
            font.extend(
                [
                    &name[..],
                    &[0; 4],
                    &at.to_be_bytes(),
                    &(2 * table.len() as u32).to_be_bytes(),
                ]
                .concat(),
            );
            body.extend(words(&table));
        }
        [font, body].concat()
    }

    #[test]
    fn reads_both_kinds_of_character_tables() {
        // A is found by adding a number, X and Y by a list with a missing glyph for X.
        let list = [
            4,
            44,
            0,
            6,
            0,
            0,
            0,
            65,
            89,
            0xffff,
            0,
            65,
            88,
            0xffff,
            0u16.wrapping_sub(64),
            0,
            1,
            0,
            4,
            0,
            0,
            3,
        ];
        assert_eq!(
            widths(Font(&font(&list), 0)).unwrap(),
            Widths::from([('A', 0.25), ('Y', 0.6)])
        );
        // Characters beyond 65,535 as in emoji fonts.
        let groups = [12, 0, 0, 28, 0, 0, 0, 1, 1, 0xf600, 1, 0xf601, 0, 1];
        let font = font(&groups);
        assert_eq!(
            widths(Font(&font, 0)).unwrap(),
            Widths::from([('\u{1f600}', 0.25), ('\u{1f601}', 0.6)])
        );
        // A damaged font gives no widths and does not crash.
        for length in 0..font.len() - 4 {
            assert!(
                widths(Font(&font[..length], 0)).is_none_or(|w| w.len() < 2),
                "{length}"
            );
        }
    }
}
