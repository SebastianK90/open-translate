//! PDFium writes a changed page anew from its own objects. What it cannot write it leaves
//! out without an error: text in Type 3 fonts, gradients, inline images and soft masks.
//! Colors other than RGB (CMYK in print files) and patterns become black. So the written
//! page is read again and compared with the original one, and what got lost is put back:
//! a color as RGB, anything else as a picture of itself.
use pdfium_render::prelude::*;

/// 288 dpi. A whole number, because PDFium shifts the tiles of a pattern at others.
const PIXELS_PER_POINT: f32 = 4.;
/// One megapixel is enough for a gradient on a whole page; small pictures get the full
/// resolution. Comparing two pictures needs far less.
const PICTURE_PIXELS: f32 = 1_000_000.;
const COARSE_PIXELS: f32 = 100_000.;

/// Limits for the whole document, which keep the PDF process within its memory and time.
/// Past them pictures become coarse, and what is only suspicious is no longer compared.
#[derive(Default)]
pub(super) struct Work {
    pixels: usize,
    compared: usize,
}
const MAX_PIXELS: usize = 48_000_000;
const MAX_COMPARED: usize = 20_000;

/// A color the object paints with: not used, or unreadable (a pattern) or readable.
type Paint = Option<Option<[u8; 4]>>;

#[derive(Clone, Debug)]
struct Look {
    kind: PdfPageObjectType,
    bounds: [f32; 4],
    fill: Paint,
    stroke: Paint,
    transparent: bool,
    /// Text that cuts out what is painted after it.
    clips: bool,
}

impl Look {
    fn at_place_of(&self, other: &Look, tolerance: f32) -> bool {
        self.kind == other.kind
            && self
                .bounds
                .iter()
                .zip(other.bounds)
                .all(|(a, b)| (a - b).abs() <= tolerance)
    }
}

fn looks(page: &PdfPage) -> Vec<Look> {
    use PdfPageTextRenderMode as Mode;
    page.objects()
        .iter()
        .map(|object| {
            let (mut fill, mut stroke, mut clips) = (false, false, false);
            if let Some(path) = object.as_path_object() {
                fill = path.fill_mode().is_ok_and(|m| m != PdfPathFillMode::None);
                stroke = path.is_stroked().unwrap_or(false);
            } else if let Some(text) = object.as_text_object() {
                (fill, stroke, clips) = match text.render_mode() {
                    Mode::FilledUnstroked => (true, false, false),
                    Mode::StrokedUnfilled => (false, true, false),
                    Mode::FilledThenStroked => (true, true, false),
                    Mode::FilledUnstrokedClipping => (true, false, true),
                    Mode::StrokedUnfilledClipping => (false, true, true),
                    Mode::FilledThenStrokedClipping => (true, true, true),
                    Mode::InvisibleClipping => (false, false, true),
                    _ => (false, false, false),
                };
            } else if let Some(image) = object.as_image_object() {
                // Only a one-bit image can be a stencil painted with the fill color.
                fill = image.bits_per_pixel().is_ok_and(|bits| bits == 1);
            }
            let read = |color: Result<PdfColor, PdfiumError>| {
                let color = color.ok()?;
                Some([color.red(), color.green(), color.blue(), color.alpha()])
            };
            Look {
                kind: object.object_type(),
                bounds: object.bounds().map_or([0.; 4], |bounds| {
                    let b = bounds.to_rect();
                    [b.left(), b.bottom(), b.right(), b.top()].map(|side| side.value)
                }),
                fill: fill.then(|| read(object.fill_color())),
                stroke: stroke.then(|| read(object.stroke_color())),
                transparent: object.has_transparency(),
                clips,
            }
        })
        .collect()
}

/// For each object the index of its counterpart in the written page, or `None` when it is
/// missing there. Writing keeps the order and adds nothing.
fn written_as(before: &[Look], after: &[Look]) -> Vec<Option<usize>> {
    let mut at = 0;
    before
        .iter()
        .enumerate()
        .map(|(index, old)| {
            let there = after.get(at).is_some_and(|new| old.at_place_of(new, 0.5));
            let missing = before.len() - index > after.len().saturating_sub(at);
            (there || !missing).then(|| {
                at += 1;
                at - 1
            })
        })
        .collect()
}

/// For each object of the changed page the index it had in the original one, or `None`
/// for a new object.
fn origins(original: &[Look], changed: &[Look]) -> Vec<Option<usize>> {
    let mut from = 0;
    changed
        .iter()
        .map(|look| {
            let found = original[from..]
                .iter()
                .position(|old| old.at_place_of(look, 0.01))?;
            from += found + 1;
            Some(from - 1)
        })
        .collect()
}

/// A page used only to draw its objects one at a time.
struct Stage<'a> {
    page: PdfPage<'a>,
    looks: Vec<Look>,
    hidden: bool,
}

impl<'a> Stage<'a> {
    fn new(document: &PdfDocument<'a>, index: PdfPageIndex) -> Result<Self, PdfiumError> {
        let mut page = document.pages().get(index)?;
        // It must never write its content.
        page.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
        Ok(Self {
            looks: looks(&page),
            page,
            hidden: false,
        })
    }

    fn view(&self, scale: f32, origin: (Pixels, Pixels), background: u8) -> PdfRenderConfig {
        PdfRenderConfig::new()
            .scale_page_by_factor(scale)
            .set_origin(-origin.0, -origin.1)
            .set_clear_color(PdfColor::new(background, background, background, 255))
            .set_reverse_byte_order(false)
            .render_annotations(false)
    }

    /// Scale and area (left, top, right, bottom in pixels) for a picture of these bounds.
    fn area(&self, bounds: [f32; 4], most: f32) -> Result<Option<(f32, [Pixels; 4])>, PdfiumError> {
        let (width, height) = (self.page.width().value, self.page.height().value);
        let longest = width.max(height);
        let size = (bounds[2] - bounds[0]).min(longest) * (bounds[3] - bounds[1]).min(longest);
        let scale = (most / size.max(1.)).sqrt().min(PIXELS_PER_POINT);
        let config = self.view(scale, (0, 0), 255);
        // Pages can be turned, so the corners are mapped and sorted.
        let corner = |x: f32, y: f32| {
            self.page
                .points_to_pixels(PdfPoints::new(x), PdfPoints::new(y), &config)
        };
        let (a, b) = (corner(bounds[0], bounds[1])?, corner(bounds[2], bounds[3])?);
        let end = |length: f32| (length * scale).round() as Pixels;
        let area = [
            (a.0.min(b.0) - 1).clamp(0, end(width)),
            (a.1.min(b.1) - 1).clamp(0, end(height)),
            (a.0.max(b.0) + 1).clamp(0, end(width)),
            (a.1.max(b.1) + 1).clamp(0, end(height)),
        ];
        Ok((area[0] < area[2] && area[1] < area[3]).then_some((scale, area)))
    }

    /// Blue, green, red and an unused byte per pixel of one object alone on a background.
    fn draw(
        &mut self,
        index: usize,
        (scale, area): (f32, [Pixels; 4]),
        background: u8,
    ) -> Result<Vec<u8>, PdfiumError> {
        if !self.hidden {
            for mut object in self.page.objects().iter() {
                object.set_inactive()?;
            }
            self.hidden = true;
        }
        let mut object = self.page.objects().get(index)?;
        object.set_active()?;
        let mut bitmap =
            PdfBitmap::empty(area[2] - area[0], area[3] - area[1], PdfBitmapFormat::BGRx)?;
        let view = self.view(scale, (area[0], area[1]), background);
        self.page
            .render_into_bitmap_with_config(&mut bitmap, &view)?;
        object.set_inactive()?;
        Ok(bitmap.as_raw_bytes())
    }

    /// A picture of one object at its place, or `None` when it shows nothing.
    fn picture(
        &mut self,
        document: &PdfDocument<'a>,
        index: usize,
        work: &mut Work,
    ) -> Result<Option<PdfPageImageObject<'a>>, PdfiumError> {
        let most = if work.pixels < MAX_PIXELS {
            PICTURE_PIXELS
        } else {
            COARSE_PIXELS
        };
        let Some((scale, area)) = self.area(self.looks[index].bounds, most)? else {
            return Ok(None);
        };
        // PDFium leaves the transparency of some patterns out, so it is taken from the
        // difference between the object on black and on white.
        let mut pixels = self.draw(index, (scale, area), 0)?;
        let white = self.draw(index, (scale, area), 255)?;
        let mut visible = false;
        for (pixel, white) in pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(white.as_chunks::<4>().0)
        {
            let through = (0..3).map(|c| white[c].saturating_sub(pixel[c])).max();
            let alpha = 255 - through.unwrap_or(255);
            for channel in &mut pixel[..3] {
                *channel = (u32::from(*channel) * 255 / u32::from(alpha.max(1))).min(255) as u8;
            }
            pixel[3] = alpha;
            visible |= alpha > 0;
        }
        if !visible {
            return Ok(None);
        }
        spread_colors(&mut pixels, (area[2] - area[0]) as usize);
        work.pixels += pixels.len() / 4;
        let config = self.view(scale, (0, 0), 255);
        let point = |x: Pixels, y: Pixels| self.page.pixels_to_points(x, y, &config);
        let origin = point(area[0], area[3])?;
        let (along, up) = (point(area[2], area[3])?, point(area[0], area[1])?);
        let mut image = PdfPageImageObject::new(document)?;
        image.set_bitmap(&PdfBitmap::from_bytes(
            area[2] - area[0],
            area[3] - area[1],
            PdfBitmapFormat::BGRA,
            &mut pixels,
        )?)?;
        image.reset_matrix(PdfMatrix::new(
            along.0.value - origin.0.value,
            along.1.value - origin.1.value,
            up.0.value - origin.0.value,
            up.1.value - origin.1.value,
            origin.0.value,
            origin.1.value,
        ))?;
        Ok(Some(image))
    }
}

/// Viewers mix neighboring pixels, so invisible ones get the color beside them. Left black
/// they would show as a dark edge.
fn spread_colors(pixels: &mut [u8], width: usize) {
    let mut colored: Vec<bool> = pixels.as_chunks::<4>().0.iter().map(|p| p[3] > 0).collect();
    let count = colored.len();
    let mut spread = |from: usize, to: usize| {
        if colored[from] && !colored[to] {
            pixels.copy_within(from * 4..from * 4 + 3, to * 4);
            colored[to] = true;
        }
    };
    for at in (1..count).filter(|at| at % width > 0) {
        spread(at - 1, at);
    }
    for at in (1..count).rev().filter(|at| at % width > 0) {
        spread(at, at - 1);
    }
    for at in width..count {
        spread(at - width, at);
    }
    for at in (width..count).rev() {
        spread(at, at - width);
    }
}

/// Whether an object looks the same on the original and on the written page.
fn same_picture(
    original: &mut Stage,
    old: usize,
    written: &mut Stage,
    new: usize,
) -> Result<bool, PdfiumError> {
    let Some(area) = original.area(original.looks[old].bounds, COARSE_PIXELS)? else {
        return Ok(true);
    };
    let (a, b) = (
        original.draw(old, area, 255)?,
        written.draw(new, area, 255)?,
    );
    let different = a
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .filter(|(a, b)| (0..3).any(|c| a[c].abs_diff(b[c]) > 32))
        .count();
    Ok(different * 500 <= a.len() / 4)
}

/// The original page, taken before the changed one is written.
pub(super) struct Original<'a>(Stage<'a>);

impl<'a> Original<'a> {
    pub(super) fn new(document: &PdfDocument<'a>, index: PdfPageIndex) -> anyhow::Result<Self> {
        Ok(Self(Stage::new(document, index)?))
    }

    /// Writes the changed page so that it still shows all of the original one that is not
    /// replaced on purpose.
    pub(super) fn write<'p>(
        self,
        document: &PdfDocument<'a>,
        index: PdfPageIndex,
        page: &mut PdfPage<'p>,
        work: &mut Work,
        check: &mut impl FnMut() -> anyhow::Result<()>,
    ) -> anyhow::Result<()>
    where
        'a: 'p,
    {
        let Self(mut original) = self;
        let changed_page = looks(page);
        let mut origin = origins(&original.looks, &changed_page);
        // Soft masks and text used as a cutter can get lost without a trace in the values
        // that PDFium reports, so such objects are compared as pictures.
        let mut cut = false;
        let mut doubt: Vec<bool> = changed_page
            .iter()
            .map(|look| {
                let doubt = look.transparent || cut;
                cut |= look.clips;
                doubt
            })
            .collect();
        // A round for what is missing or has another color, one that compares pictures, and
        // one to confirm.
        for _ in 0..4 {
            check()?;
            page.regenerate_content()?;
            let current = looks(page);
            let mut written = Stage::new(document, index)?;
            let counterparts = written_as(&current, &written.looks);
            let mut pictures = Vec::new();
            let mut changed = false;
            for (i, (old, new)) in current.iter().zip(counterparts).enumerate() {
                if i % 64 == 0 {
                    check()?;
                }
                let Some(source) = origin[i] else { continue };
                let Some(new) = new else {
                    pictures.push((i, source));
                    continue;
                };
                let look = &written.looks[new];
                if look.fill != old.fill || look.stroke != old.stroke {
                    if old.fill == Some(None) || old.stroke == Some(None) {
                        pictures.push((i, source));
                        continue;
                    }
                    let mut object = page.objects().get(i)?;
                    let color = |[r, g, b, a]: [u8; 4]| PdfColor::new(r, g, b, a);
                    if let Some(Some(fill)) = old.fill {
                        object.set_fill_color(color(fill))?;
                    }
                    if let Some(Some(stroke)) = old.stroke {
                        object.set_stroke_color(color(stroke))?;
                    }
                    // A pattern has a color too: white or light gray, or its own for a
                    // hatching, which text hardly ever has.
                    let pattern = |paint: Paint| {
                        paint
                            .flatten()
                            .is_some_and(|c| [[255; 3], [191; 3]].contains(&[c[0], c[1], c[2]]))
                    };
                    doubt[i] |= old.kind != PdfPageObjectType::Text
                        || pattern(old.fill)
                        || pattern(old.stroke);
                    changed = true;
                } else if std::mem::take(&mut doubt[i]) && work.compared < MAX_COMPARED {
                    work.compared += 1;
                    if !same_picture(&mut original, source, &mut written, new)? {
                        pictures.push((i, source));
                    }
                }
            }
            for (i, source) in pictures {
                check()?;
                origin[i] = None;
                if let Some(picture) = original.picture(document, source, work)? {
                    page.objects_mut().remove_object_at_index(i)?;
                    page.objects_mut()
                        .insert_object_at_index(i, picture.into())?;
                    changed = true;
                }
            }
            if !changed {
                return Ok(());
            }
        }
        page.regenerate_content()?;
        Ok(())
    }
}
