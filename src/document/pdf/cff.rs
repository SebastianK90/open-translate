//! Turns glyphs of an OpenType font with CFF outlines, such as Noto Sans CJK on Linux, into
//! TrueType glyphs. Only those may be embedded the way PDFium does it.
use super::truetype::u16_at;
use std::collections::HashMap;

type Index<'a> = Vec<&'a [u8]>;

/// A list of byte strings, and where the data after it starts.
fn index(data: &[u8], at: usize) -> Option<(Index<'_>, usize)> {
    let count = usize::from(u16_at(data, at)?);
    if count == 0 {
        return Some((Vec::new(), at + 2));
    }
    let size = usize::from(*data.get(at + 2)?);
    let offsets = data.get(at + 3..at + 3 + (count + 1) * size)?;
    let start = at + 2 + (count + 1) * size;
    let ends: Vec<usize> = offsets
        .chunks_exact(size)
        .map(|v| start + v.iter().fold(0, |n, &b| n << 8 | usize::from(b)))
        .collect();
    let items = ends.windows(2).map(|w| data.get(w[0]..w[1]));
    Some((items.collect::<Option<_>>()?, *ends.last()?))
}

/// The entries of a dictionary: the numbers before each operator. Fractions are left out.
fn dictionary(mut data: &[u8]) -> Option<HashMap<u16, Vec<i32>>> {
    let mut entries = HashMap::new();
    let mut numbers = Vec::new();
    while let Some((&byte, rest)) = data.split_first() {
        data = rest;
        match byte {
            12 => {
                let (&second, rest) = data.split_first()?;
                data = rest;
                entries.insert(1200 + u16::from(second), std::mem::take(&mut numbers));
            }
            0..=21 => {
                entries.insert(byte.into(), std::mem::take(&mut numbers));
            }
            30 => {
                let end = data.iter().position(|b| b & 0x0f == 0x0f)?;
                data = &data[end + 1..];
            }
            _ => numbers.push(match byte {
                28 => {
                    let value = i16::from_be_bytes(*data.first_chunk()?);
                    data = &data[2..];
                    value.into()
                }
                29 => {
                    let value = i32::from_be_bytes(*data.first_chunk()?);
                    data = &data[4..];
                    value
                }
                _ => small_number(byte, &mut data)?,
            }),
        }
    }
    Some(entries)
}

/// The numbers of one or two bytes, which dictionaries and outlines have in common.
fn small_number(byte: u8, data: &mut &[u8]) -> Option<i32> {
    let first = i32::from(byte);
    if byte < 247 {
        return Some(first - 139);
    }
    let (&second, rest) = data.split_first()?;
    *data = rest;
    Some(match byte {
        ..251 => (first - 247) * 256 + i32::from(second) + 108,
        _ => -(first - 251) * 256 - i32::from(second) - 108,
    })
}

pub(super) struct Cff<'a> {
    glyphs: Index<'a>,
    global: Index<'a>,
    /// The local subroutines of each part of the font.
    local: Vec<Index<'a>>,
    /// Which part each glyph belongs to; empty if there is only one.
    parts: Vec<u8>,
}

impl<'a> Cff<'a> {
    pub(super) fn new(data: &'a [u8]) -> Option<Self> {
        let (_, at) = index(data, usize::from(*data.get(2)?))?;
        let (top, at) = index(data, at)?;
        let (_, at) = index(data, at)?;
        let (global, _) = index(data, at)?;
        let top = dictionary(top.first()?)?;
        let offset = |key: u16| usize::try_from(*top.get(&key)?.first()?).ok();
        let (glyphs, _) = index(data, offset(17)?)?;
        let subroutines = |part: &HashMap<u16, Vec<i32>>| -> Option<Index<'a>> {
            let [size, start] = part.get(&18)?[..] else {
                return None;
            };
            let start = usize::try_from(start).ok()?;
            let private = dictionary(data.get(start..start + usize::try_from(size).ok()?)?)?;
            Some(match private.get(&19) {
                Some(at) => index(data, start + usize::try_from(*at.first()?).ok()?)?.0,
                None => Vec::new(),
            })
        };
        let Some(array) = offset(1236) else {
            let local = vec![subroutines(&top)?];
            return Some(Self {
                glyphs,
                global,
                local,
                parts: Vec::new(),
            });
        };
        let local = index(data, array)?.0;
        let local = local
            .into_iter()
            .map(|part| subroutines(&dictionary(part)?));
        let local = local.collect::<Option<_>>()?;
        let select = data.get(offset(1237)?..)?;
        let mut parts = Vec::new();
        match select.first()? {
            0 => parts.extend(select.get(1..1 + glyphs.len())?),
            _ => {
                for range in 0..usize::from(u16_at(select, 1)?) {
                    let end = u16_at(select, 3 + 3 * (range + 1))?;
                    parts.resize(usize::from(end), *select.get(5 + 3 * range)?);
                }
            }
        }
        Some(Self {
            glyphs,
            global,
            local,
            parts,
        })
    }

    /// The outline as a TrueType glyph.
    pub(super) fn glyph(&self, glyph: u16) -> Option<Vec<u8>> {
        let glyph = usize::from(glyph);
        let part = self.parts.get(glyph).copied().unwrap_or(0);
        let mut outline = Outline::default();
        let local = self.local.get(usize::from(part))?;
        outline.run(self.glyphs.get(glyph)?, &self.global, local, 0)?;
        outline.write()
    }
}

type Point = (f32, f32);

#[derive(Default)]
struct Outline {
    /// The points of each closed line, and whether the line goes through them.
    contours: Vec<Vec<(Point, bool)>>,
    at: Point,
    stack: Vec<f32>,
    hints: usize,
    done: bool,
}

impl Outline {
    fn move_by(&mut self, dx: f32, dy: f32) {
        self.at = (self.at.0 + dx, self.at.1 + dy);
        self.contours.push(vec![(self.at, true)]);
    }
    fn line(&mut self, dx: f32, dy: f32) -> Option<()> {
        self.at = (self.at.0 + dx, self.at.1 + dy);
        self.contours.last_mut()?.push((self.at, true));
        Some(())
    }
    /// A cubic curve, as quadratic ones that differ by less than half a unit.
    fn curve(&mut self, d: [f32; 6]) -> Option<()> {
        let a = self.at;
        let b = (a.0 + d[0], a.1 + d[1]);
        let c = (b.0 + d[2], b.1 + d[3]);
        let e = (c.0 + d[4], c.1 + d[5]);
        self.at = e;
        let bend = (e.0 - 3. * c.0 + 3. * b.0 - a.0).hypot(e.1 - 3. * c.1 + 3. * b.1 - a.1);
        let pieces = (bend * 0.0481 / 0.4).cbrt().ceil().clamp(1., 16.);
        let on = |p: [f32; 4], t: f32| {
            let u = 1. - t;
            u * u * u * p[0] + 3. * u * u * t * p[1] + 3. * u * t * t * p[2] + t * t * t * p[3]
        };
        let slope = |p: [f32; 4], t: f32| {
            let u = 1. - t;
            u * u * (p[1] - p[0]) + 2. * u * t * (p[2] - p[1]) + t * t * (p[3] - p[2])
        };
        let contour = self.contours.last_mut()?;
        let (x, y) = ([a.0, b.0, c.0, e.0], [a.1, b.1, c.1, e.1]);
        for n in 0..pieces as u8 {
            let (t, next) = (f32::from(n) / pieces, f32::from(n + 1) / pieces);
            let middle = |p| {
                let tilt = 3. * (slope(p, t) - slope(p, next)) / pieces;
                (2. * (on(p, t) + on(p, next)) + tilt) / 4.
            };
            contour.push(((middle(x), middle(y)), false));
            contour.push(((on(x, next), on(y, next)), true));
        }
        Some(())
    }

    /// Follows the drawing commands ("Type 2 charstring") of a glyph.
    fn run(&mut self, mut code: &[u8], global: &Index, local: &Index, depth: u8) -> Option<()> {
        while !self.done {
            let Some((&byte, rest)) = code.split_first() else {
                break;
            };
            code = rest;
            match byte {
                28 => {
                    self.stack
                        .push(i16::from_be_bytes(*code.first_chunk()?).into());
                    code = &code[2..];
                    continue;
                }
                255 => {
                    self.stack
                        .push(i32::from_be_bytes(*code.first_chunk()?) as f32 / 65536.);
                    code = &code[4..];
                    continue;
                }
                32.. => {
                    self.stack.push(small_number(byte, &mut code)? as f32);
                    continue;
                }
                10 | 29 => {
                    let list = if byte == 10 { local } else { global };
                    let bias = match list.len() {
                        ..1240 => 107,
                        1240..33900 => 1131,
                        _ => 32768,
                    };
                    let number = usize::try_from(self.stack.pop()? as i32 + bias).ok()?;
                    if depth > 10 {
                        return None;
                    }
                    self.run(list.get(number)?, global, local, depth + 1)?;
                    continue;
                }
                11 => return Some(()),
                _ => {}
            }
            let v = std::mem::take(&mut self.stack);
            match byte {
                // Hints. An odd first number is the width of the glyph.
                1 | 3 | 18 | 23 => self.hints += v.len() / 2,
                19 | 20 => {
                    self.hints += v.len() / 2;
                    code = code.get(self.hints.div_ceil(8)..)?;
                }
                21 => match v[..] {
                    [.., dx, dy] => self.move_by(dx, dy),
                    _ => return None,
                },
                22 => self.move_by(*v.last()?, 0.),
                4 => self.move_by(0., *v.last()?),
                5 => {
                    for d in v.as_chunks::<2>().0 {
                        self.line(d[0], d[1])?;
                    }
                }
                6 | 7 => {
                    for (n, &d) in v.iter().enumerate() {
                        let (dx, dy) = if (n % 2 == 0) == (byte == 6) {
                            (d, 0.)
                        } else {
                            (0., d)
                        };
                        self.line(dx, dy)?;
                    }
                }
                8 => {
                    for d in v.as_chunks::<6>().0 {
                        self.curve(*d)?;
                    }
                }
                24 => {
                    let (curves, line) = v.as_chunks::<6>();
                    for d in curves {
                        self.curve(*d)?;
                    }
                    self.line(*line.first()?, *line.get(1)?)?;
                }
                25 => {
                    let (lines, curve) = v.split_at_checked(v.len().checked_sub(6)?)?;
                    for d in lines.as_chunks::<2>().0 {
                        self.line(d[0], d[1])?;
                    }
                    self.curve(*curve.first_chunk()?)?;
                }
                26 | 27 => {
                    let (mut side, curves) = match v.len() % 4 {
                        1 => (v[0], &v[1..]),
                        _ => (0., &v[..]),
                    };
                    for &[a, b, c, d] in curves.as_chunks::<4>().0 {
                        self.curve(match byte {
                            26 => [side, a, b, c, 0., d],
                            _ => [a, side, b, c, d, 0.],
                        })?;
                        side = 0.;
                    }
                }
                30 | 31 => {
                    let (curves, last) = v.as_chunks::<4>();
                    for (n, &[a, b, c, d]) in curves.iter().enumerate() {
                        let end = match last {
                            [end] if n + 1 == curves.len() => *end,
                            _ => 0.,
                        };
                        self.curve(match (n % 2 == 0) == (byte == 31) {
                            true => [a, 0., b, c, end, d],
                            false => [0., a, b, c, d, end],
                        })?;
                    }
                }
                12 => {
                    let (&second, rest) = code.split_first()?;
                    code = rest;
                    let (first, then) = match (second, &v[..]) {
                        (34, &[a, b, c, d, e, f, g]) => {
                            ([a, 0., b, c, d, 0.], [e, 0., f, -c, g, 0.])
                        }
                        (35, &[a, b, c, d, e, f, g, h, i, j, k, l, _]) => {
                            ([a, b, c, d, e, f], [g, h, i, j, k, l])
                        }
                        (36, &[a, b, c, d, e, f, g, h, i]) => {
                            ([a, b, c, d, e, 0.], [f, 0., g, h, i, -(b + d + h)])
                        }
                        (37, &[a, b, c, d, e, f, g, h, i, j, k]) => {
                            let (dx, dy) = (a + c + e + g + i, b + d + f + h + j);
                            let (x, y) = if dx.abs() > dy.abs() {
                                (k, -dy)
                            } else {
                                (-dx, k)
                            };
                            ([a, b, c, d, e, f], [g, h, i, j, x, y])
                        }
                        _ => return None,
                    };
                    self.curve(first)?;
                    self.curve(then)?;
                }
                14 => self.done = true,
                _ => return None,
            }
        }
        Some(())
    }

    fn write(self) -> Option<Vec<u8>> {
        let mut contours = Vec::new();
        for contour in self.contours {
            // TrueType draws in the opposite direction.
            let mut points: Vec<(i16, i16, bool)> = contour
                .into_iter()
                .rev()
                .map(|((x, y), on)| (x.round() as i16, y.round() as i16, on))
                .collect();
            if points.len() > 1 && points.first() == points.last() {
                points.pop();
            }
            if points.len() > 2 {
                contours.push(points);
            }
        }
        let points: Vec<_> = contours.concat();
        let (Some(left), Some(right)) = (
            points.iter().map(|p| p.0).min(),
            points.iter().map(|p| p.0).max(),
        ) else {
            return Some(Vec::new()); // Nothing to draw, such as a space.
        };
        let bottom = points.iter().map(|p| p.1).min()?;
        let top = points.iter().map(|p| p.1).max()?;
        let mut out: Vec<u8> = [contours.len() as i16, left, bottom, right, top]
            .into_iter()
            .flat_map(i16::to_be_bytes)
            .collect();
        let mut end = 0;
        for contour in &contours {
            end += contour.len() as u16;
            out.extend((end - 1).to_be_bytes());
        }
        out.extend([0, 0]); // No instructions.
        let (mut flags, mut across, mut up) = (Vec::new(), Vec::new(), Vec::new());
        let mut last = (0, 0);
        for (x, y, on) in points {
            let mut flag = u8::from(on);
            // A flag instead of a difference of zero.
            for (new, old, same, list) in
                [(x, last.0, 0x10, &mut across), (y, last.1, 0x20, &mut up)]
            {
                match new - old {
                    0 => flag |= same,
                    d => list.extend(i16::to_be_bytes(d)),
                }
            }
            flags.push(flag);
            last = (x, y);
        }
        for list in [flags, across, up] {
            out.extend(list);
        }
        Some(out)
    }
}
