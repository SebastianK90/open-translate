//! Reads the characters of a TrueType font and their widths, to know whether a font can
//! show a text and how much room it takes.
use std::collections::HashMap;

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(*data.get(at..)?.first_chunk()?))
}
fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*data.get(at..)?.first_chunk()?))
}

fn table<'a>(font: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    let entry = (0..usize::from(u16_at(font, 4)?))
        .map(|n| 12 + 16 * n)
        .find(|&at| font.get(at..at + 4) == Some(name))?;
    font.get(u32_at(font, entry + 8)? as usize..)
}

/// The width of each character of a font, in parts of the font size.
pub(super) type Widths = HashMap<char, f32>;

pub(super) fn widths(font: &[u8]) -> Option<Widths> {
    let size = f32::from(u16_at(table(font, b"head")?, 18)?);
    // The last width is that of all further glyphs too.
    let last = u16_at(table(font, b"hhea")?, 34)?.checked_sub(1)?;
    let advances = table(font, b"hmtx")?;
    let mut widths = HashMap::new();
    let mut add = |code: u32, glyph: u32| {
        if glyph > 0
            && let Some(c) = char::from_u32(code)
            && let Some(advance) = u16_at(advances, 4 * glyph.min(u32::from(last)) as usize)
        {
            widths.entry(c).or_insert(f32::from(advance) / size);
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
    Some(widths)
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
            widths(&font(&list)).unwrap(),
            Widths::from([('A', 0.25), ('Y', 0.6)])
        );
        // Characters beyond 65,535 as in emoji fonts.
        let groups = [12, 0, 0, 28, 0, 0, 0, 1, 1, 0xf600, 1, 0xf601, 0, 1];
        let font = font(&groups);
        assert_eq!(
            widths(&font).unwrap(),
            Widths::from([('\u{1f600}', 0.25), ('\u{1f601}', 0.6)])
        );
        // A damaged font gives no widths and does not crash.
        for length in 0..font.len() - 4 {
            assert!(
                widths(&font[..length]).is_none_or(|w| w.len() < 2),
                "{length}"
            );
        }
    }
}
