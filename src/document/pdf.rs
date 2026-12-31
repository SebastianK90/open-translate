//! Translates the text of a PDF in place. Each page is read (`page`, `layout`, `paragraphs`,
//! `links`), its paragraphs are translated (`texts`) and set again (`write`, `fonts`). What
//! PDFium cannot write is put back afterwards (`keep`).
use anyhow::{Context, Result, ensure};
use pdfium_render::prelude::*;
mod cff;
mod fonts;
mod keep;
mod layout;
mod links;
mod page;
mod paragraphs;
#[cfg(all(test, target_os = "linux"))]
mod pictures;
mod scan;
mod shot;
mod texts;
mod truetype;
mod write;
use super::{rtl, scan::Reader};
#[cfg(target_os = "linux")]
pub use fonts::bundled_fonts;
pub use fonts::has_east_asian_font;

pub fn library() -> Result<&'static Pdfium> {
    crate::embedded_pdfium::library()
}

#[cfg(test)]
pub fn translate(
    bytes: Vec<u8>,
    translator: impl FnMut(&str) -> Result<String>,
) -> Result<Vec<u8>> {
    translate_cancellable(bytes, translator, &mut |_| Ok(Vec::new()), &mut || Ok(()))
}
pub fn translate_cancellable(
    mut bytes: Vec<u8>,
    mut translator: impl FnMut(&str) -> Result<String>,
    reader: &mut Reader,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<u8>> {
    check()?;
    ensure!(bytes.starts_with(b"%PDF-"), "Invalid PDF file.");
    fonts::name_type3_fonts(&mut bytes);
    let pdfium = library()?;
    let mut document = pdfium
        .load_pdf_from_byte_vec(bytes, None)
        .context("The PDF could not be opened (it may be encrypted).")?;
    ensure!(
        document.signatures().is_empty(),
        "Signed PDFs are not modified."
    );
    ensure!(
        document.pages().len() <= 500,
        "The PDF has more than 500 pages."
    );
    let mut fonts = fonts::Fonts::default();
    let mut work = Work::default();
    for index in 0..document.pages().len() {
        translate_page(
            &mut document,
            index,
            &mut fonts,
            &mut work,
            &mut translator,
            reader,
            check,
        )?;
    }
    if work.translated == 0 {
        // Why no text was found, if there is a reason.
        let none = "No text to translate was found in the PDF.".to_owned();
        anyhow::bail!(work.unread.unwrap_or(none));
    }
    Ok(document.save_to_bytes()?)
}

/// What all pages together took, against the limits for a document.
#[derive(Default)]
struct Work {
    layout: usize,
    spans: usize,
    keep: keep::Work,
    /// Paragraphs that went to the translator.
    translated: usize,
    /// Why the text of a picture could not be read.
    unread: Option<String>,
}

fn translate_page(
    document: &mut PdfDocument<'_>,
    index: PdfPageIndex,
    fonts: &mut fonts::Fonts,
    work: &mut Work,
    translator: &mut impl FnMut(&str) -> Result<String>,
    reader: &mut Reader,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<()> {
    let page = document.pages().get(index)?;
    check()?;
    let mut units = layout::plan_page(&page, &mut work.layout, check)?;
    let scan = scan::Covers::read(&page, &mut units, reader, &mut work.unread)?;
    // Do not silently return a partly translated page containing Form XObjects.
    ensure!(
        scan.is_some()
            || !page
                .objects()
                .iter()
                .any(|o| o.as_x_object_form_object().is_some()),
        "The PDF contains nested form objects; lossless editing is not supported yet."
    );
    // A page without editable text (a picture, text kept only in annotations) stays as it is.
    // Only a document with no such text at all fails.
    if !units.is_empty() {
        work.spans += units.iter().map(|unit| unit.spans.len()).sum::<usize>();
        ensure!(work.spans <= 100_000, "Document too large.");
        let source = page::Source::read(&page, units, check)?;
        let links = links::read(&page, &source, check)?;
        drop(page);
        let text = (source, links, None);
        translate_text(document, index, text, fonts, work, translator, check)?;
    }
    if let Some((source, covers)) = scan {
        let text = (source, Vec::new(), Some(covers));
        translate_text(document, index, text, fonts, work, translator, check)?;
    }
    Ok(())
}

/// Translates the text of a page and sets it: real text with its links, or that of a picture.
fn translate_text(
    document: &mut PdfDocument<'_>,
    index: PdfPageIndex,
    (mut source, mut links, covers): (page::Source, Vec<links::Link>, Option<scan::Covers>),
    fonts: &mut fonts::Fonts,
    work: &mut Work,
    translator: &mut impl FnMut(&str) -> Result<String>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<()> {
    let mut translated = texts::translate(&source, &mut links, translator, check)?;
    work.translated += translated.count;
    // An unchanged page is not written at all.
    if translated.texts.iter().all(Option::is_none) {
        return Ok(());
    }
    let mut page = document.pages().get(index)?;
    // Write the page content once, not after each of possibly thousands of object edits.
    page.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
    let place = covers
        .as_ref()
        .map_or(Ok(&page), |covers| Err(covers.walls()));
    let turned = write::Turned::new(place, &source, &translated, check)?;
    let texts: String = translated
        .texts
        .iter()
        .flatten()
        .map(String::as_str)
        .collect();
    for style in &source.styles {
        check()?;
        fonts.add(document, &style.local_font)?;
    }
    for bold in [false, true] {
        let written = written(&source, &translated, bold);
        fonts.complete(document, bold, &source.styles, &written, &texts, check)?;
    }
    for (g, text) in translated.texts.iter_mut().enumerate() {
        if let Some(text) = text {
            let style = &source.styles[source.main_unit(g)];
            let has = |c: char| fonts.have(style, c.encode_utf8(&mut [0; 4]));
            *text = page::without_missing_marks(text, has);
        }
    }
    let again = type3_units(&mut source, fonts);
    let count = page.objects().len();
    if let Some(covers) = &covers {
        covers.write(document, &mut page, &mut source, &translated.texts)?;
    }
    let mut writer = write::Writer {
        document,
        fonts,
        source: &source,
        translated: &translated,
        links: &links,
        turned,
        moves: Vec::new(),
    };
    writer.write(&mut page, &again, check)?;
    let moves = writer.moves;
    if let Some(covers) = &covers {
        covers.turn(&page, count)?;
        // Everything new lies above the page, which itself stays as it is.
        return Ok(page.regenerate_content()?);
    }
    let original = keep::Original::new(document, index)?;
    links::remove_underlines(&mut page, &source, &links, &translated)?;
    links::place(&mut page, &links, moves)?;
    original.write(document, index, &mut page, &mut work.keep, check)
}

/// All regular or bold text that is set in a replacement font, to see what that one lacks.
fn written(source: &page::Source, translated: &texts::Translated, bold: bool) -> String {
    let style = |i: usize| &source.styles[source.places[i].unit];
    let changed = source.groups.iter().zip(&translated.texts);
    let changed = changed
        .filter(|(group, _)| group.iter().flatten().any(|&i| style(i).bold == bold))
        .filter_map(|(_, text)| Some(rtl::written(text.as_deref()?)));
    let kept = (0..source.places.len())
        .filter(|&i| style(i).bold == bold && (style(i).type3 || style(i).local))
        .map(|i| source.kept_text(&source.places[i]));
    changed.chain(kept).collect()
}

/// Text in a Type 3 font cannot be written again. Browsers use such fonts for normal text,
/// which is set in the replacement font if that has all of its characters. Returns which
/// units that applies to.
fn type3_units(source: &mut page::Source, fonts: &fonts::Fonts) -> Vec<bool> {
    let known: Vec<bool> = (0..source.styles.len())
        .map(|u| {
            let style = &source.styles[u];
            style.type3
                && source
                    .places
                    .iter()
                    .filter(|place| place.unit == u)
                    .all(|place| fonts.have(style, &source.kept_text(place)))
        })
        .collect();
    for (style, known) in source.styles.iter_mut().zip(&known) {
        style.local |= known;
    }
    known
}

#[cfg(test)]
mod tests {
    use super::fonts::{font_path, font_style};
    use super::*;
    use std::collections::BTreeSet;
    #[test]
    #[ignore = "Requires embedded PDFium and replacement fonts"]
    fn subset_cid_fonts_keep_untranslated_numeric_rows_visible() -> Result<()> {
        let pdfium = library()?;
        let input = include_bytes!("../../tests/fixtures/pdf-positioned-cid-cells.pdf").to_vec();
        let output = translate(input.clone(), |source| {
            Ok(match source {
                "Green tea" => "Vihreä tee",
                "Product" => "Tuote",
                _ => source,
            }
            .to_owned())
        })?;
        fn ink(pdfium: &Pdfium, bytes: Vec<u8>) -> Result<usize> {
            let doc = pdfium.load_pdf_from_byte_vec(bytes, None)?;
            let page = doc.pages().get(0)?;
            let bitmap =
                page.render_with_config(&PdfRenderConfig::new().set_target_size(595, 842))?;
            let pixels = bitmap.as_raw_bytes();
            let mut count = 0;
            for y in 158..180 {
                for x in 295..490 {
                    let at = (y * bitmap.width() as usize + x) * 4;
                    if pixels[at..at + 3].iter().all(|v| *v < 180) {
                        count += 1;
                    }
                }
            }
            Ok(count)
        }
        let before = ink(pdfium, input)?;
        let after = ink(pdfium, output)?;
        assert!(before > 40);
        assert!(
            after * 10 >= before * 8,
            "unchanged numeric row disappeared: {before} → {after}"
        );
        Ok(())
    }
    #[test]
    #[ignore = "Requires embedded PDFium and replacement fonts"]
    fn positioned_table_cells_keep_columns_and_numeric_values() -> Result<()> {
        let pdfium = library()?;
        let input = include_bytes!("../../tests/fixtures/pdf-positioned-cells.pdf").to_vec();
        let mut calls = Vec::new();
        let output = translate(input, |source| {
            calls.push(source.to_string());
            ensure!(
                !source.contains("12.50"),
                "numeric cells must not be sent for translation"
            );
            Ok(match source {
                "Product" => "Tuote",
                "Quantity" => "Määrä",
                "VAT" => "ALV",
                "Unit price" => "Yksikköhinta",
                "Total" => "Yhteensä",
                "Green tea" => "Vihreä tee",
                _ => anyhow::bail!("Unexpected combined cell: {source}"),
            }
            .into())
        })?;
        assert_eq!(calls.len(), 6);
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        let text = page.text()?;
        for (value, x, right) in [
            ("2", 300., 340.),
            ("B", 350., 400.),
            ("12.50 EUR", 420., 500.),
            ("25.00 EUR", 510., 580.),
        ] {
            let region = PdfRect::new(
                PdfPoints::new(690.),
                PdfPoints::new(x - 1.),
                PdfPoints::new(710.),
                PdfPoints::new(right),
            );
            assert_eq!(
                text.inside_rect(region).trim(),
                value,
                "cell {value} moved into another column"
            );
            assert!(
                text.chars()
                    .iter()
                    .any(|c| c.unicode_char() == value.chars().next()
                        && c.origin_x().is_ok_and(|v| (v.value - x).abs() < 0.1)
                        && c.origin_y().is_ok_and(|v| (v.value - 700.).abs() < 0.1)),
                "cell {value} origin moved"
            );
        }
        assert!(
            text.all()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .contains("Vihreä tee"),
            "Translated cell text: {:?}",
            text.all()
        );
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement fonts"]
    fn overlapping_objects_with_identical_matrices_keep_separate_text() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        {
            let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
            for value in ["Hello", "World"] {
                page.objects_mut().create_text_object(
                    PdfPoints::new(50.),
                    PdfPoints::new(700.),
                    value,
                    font,
                    PdfPoints::new(18.),
                )?;
            }
        }
        let mut calls = Vec::new();
        let output = translate(doc.save_to_bytes()?, |source| {
            calls.push(source.to_string());
            Ok(match source {
                "Hello" => "Hallo",
                "World" => "Welt",
                _ => anyhow::bail!("Objects merged"),
            }
            .into())
        })?;
        calls.sort();
        assert_eq!(calls, ["Hello", "World"]);
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        // PDFium's page extractor may suppress overlapping output glyphs. Check
        // independent ownership before translation and separate objects afterward.
        assert_eq!(page.objects().len(), 2);
        for object in page.objects().iter() {
            let matrix = object.as_text_object().unwrap().matrix()?;
            assert!((matrix.e() - 50.).abs() < 0.1);
            assert!((matrix.f() - 700.).abs() < 0.1);
        }
        Ok(())
    }

    #[test]
    #[ignore = "Local private PDF inspection; requires OPEN_TRANSLATE_PDF_INSPECT and OPEN_TRANSLATE_PDF_JSON"]
    fn inspect_private_pdf_objects() -> Result<()> {
        let bytes = std::fs::read(std::env::var("OPEN_TRANSLATE_PDF_INSPECT")?)?;
        let pdfium = library()?;
        let doc = pdfium.load_pdf_from_byte_vec(bytes, None)?;
        let mut pages = Vec::new();
        for page in doc.pages().iter() {
            let text_page = page.text()?;
            let mut objects = Vec::new();
            for (index, object) in page.objects().iter().enumerate() {
                if let Some(text) = object.as_text_object() {
                    let matrix = text.matrix()?;
                    let mut chars = Vec::new();
                    for c in text.chars(&text_page)?.iter() {
                        let (x, y) = matrix
                            .invert()
                            .apply_to_points(c.origin_x()?, c.origin_y()?);
                        let bounds = c.loose_bounds()?.transform(matrix.invert());
                        chars.push(serde_json::json!({"c":c.unicode_char(),"x":x.value,"y":y.value,"right":bounds.right().value,"generated":c.is_generated()?}));
                    }
                    let color = text.fill_color()?;
                    objects.push(serde_json::json!({"index":index,"text":text.text(),"matrix":[matrix.a(),matrix.b(),matrix.c(),matrix.d(),matrix.e(),matrix.f()],"font":text.font().name(),"size":text.unscaled_font_size().value,"mode":format!("{:?}",text.render_mode()),"color":[color.red(),color.green(),color.blue(),color.alpha()],"chars":chars}));
                }
            }
            pages.push(objects);
        }
        std::fs::write(
            std::env::var("OPEN_TRANSLATE_PDF_JSON")?,
            serde_json::to_vec_pretty(&pages)?,
        )?;
        Ok(())
    }

    #[test]
    #[ignore = "Local PDF replay; requires explicit OPEN_TRANSLATE_PDF_INPUT/OUTPUT/CALLS; never uses a network provider"]
    fn replay_private_pdf_with_local_translations() -> Result<()> {
        let bytes = std::fs::read(std::env::var("OPEN_TRANSLATE_PDF_INPUT")?)?;
        let translations: Option<std::collections::HashMap<String, String>> =
            std::env::var("OPEN_TRANSLATE_PDF_TRANSLATIONS")
                .ok()
                .map(|path| -> Result<_> { Ok(serde_json::from_slice(&std::fs::read(path)?)?) })
                .transpose()?;
        let mut calls = Vec::new();
        let result = translate(bytes, |source| {
            calls.push(source.to_owned());
            match &translations {
                Some(values) => values
                    .get(source)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("Missing local translation fixture")),
                None => Ok(source.to_owned()),
            }
        });
        std::fs::write(
            std::env::var("OPEN_TRANSLATE_PDF_CALLS")?,
            serde_json::to_vec_pretty(&calls)?,
        )?;
        std::fs::write(std::env::var("OPEN_TRANSLATE_PDF_OUTPUT")?, result?)?;
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn raised_and_lowered_numbers_stay_what_they_are() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
        let mut x = 50.;
        for (text, size, y) in [
            ("Das sind 10", 12., 700.),
            ("6", 8., 704.),
            ("Teile H", 12., 700.),
            ("2", 8., 698.),
            ("O, siehe unten.", 12., 700.),
            ("13", 8., 704.),
        ] {
            let gap = if text == "Teile H" { 3. } else { 0. };
            let (x_, y, size) = (
                PdfPoints::new(x + gap),
                PdfPoints::new(y),
                PdfPoints::new(size),
            );
            let object = page
                .objects_mut()
                .create_text_object(x_, y, text, font, size)?;
            x = object.bounds()?.right().value;
        }
        // The number of the footnote is a link.
        let area = PdfRect::new_from_values(702., x - 9., 712., x + 0.5);
        page.annotations_mut()
            .create_link_annotation("https://example.org/13")?
            .set_bounds(area)?;
        drop(page);
        let mut calls = Vec::new();
        let output = translate(doc.save_to_bytes()?, |text| {
            calls.push(text.to_owned());
            Ok("There are 10⁶ parts H₂O, see below.¹³".into())
        })?;
        assert_eq!(calls, ["Das sind 10⁶ Teile H₂O, siehe unten.¹³"]);
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        // The space of Windows fonts reads as one that does not break.
        let text = page.text()?.all().replace('\u{a0}', " ");
        assert!(text.contains("10⁶ parts H₂O, see below.¹³"), "{text:?}");
        let link = page.annotations().get(0)?.bounds()?;
        assert_eq!(page.text()?.inside_rect(link).trim(), "¹³");
        Ok(())
    }

    #[test]
    fn numbers_without_a_font_for_their_raised_form_become_normal_ones() {
        let has = |c: char| c != '⁶' && c != '₂';
        assert_eq!(page::without_missing_marks("10⁶ H₂O m²", has), "106 H2O m²");
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn pdf_translation_preserves_text_and_graphics_paint_order() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        {
            let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
            page.objects_mut().create_text_object(
                PdfPoints::new(50.),
                PdfPoints::new(700.),
                "First",
                font,
                PdfPoints::new(18.),
            )?;
            page.objects_mut().create_path_object_rect(
                PdfRect::new(
                    PdfPoints::new(690.),
                    PdfPoints::new(40.),
                    PdfPoints::new(730.),
                    PdfPoints::new(140.),
                ),
                None,
                None,
                Some(PdfColor::WHITE),
            )?;
            page.objects_mut().create_text_object(
                PdfPoints::new(50.),
                PdfPoints::new(650.),
                "Second",
                font,
                PdfPoints::new(18.),
            )?;
        }
        let output = translate(doc.save_to_bytes()?, |text| Ok(format!("T{text}")))?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        let objects: Vec<_> = page
            .objects()
            .iter()
            .map(|object| {
                object
                    .as_text_object()
                    .map(|text| text.text())
                    .unwrap_or_else(|| "[path]".into())
            })
            .collect();
        assert_eq!(objects, ["TFirst", "[path]", "TSecond"]);
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn pdf_translation_preserves_invisible_and_stroked_text() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        {
            let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
            for (y, mode) in [
                (700., PdfPageTextRenderMode::Invisible),
                (650., PdfPageTextRenderMode::StrokedUnfilled),
            ] {
                let mut text = page.objects_mut().create_text_object(
                    PdfPoints::new(50.),
                    PdfPoints::new(y),
                    "Hello",
                    font,
                    PdfPoints::new(18.),
                )?;
                text.as_text_object_mut().unwrap().set_render_mode(mode)?;
                text.set_stroke_color(PdfColor::RED)?;
                text.set_stroke_width(PdfPoints::new(2.))?;
            }
            page.regenerate_content()?;
        }
        let output = translate(doc.save_to_bytes()?, |_| Ok("Hallo".to_string()))?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        let hidden = page.objects().get(0)?;
        assert_eq!(
            hidden.as_text_object().unwrap().render_mode(),
            PdfPageTextRenderMode::Invisible
        );
        let stroked = page.objects().get(1)?;
        assert_eq!(
            stroked.as_text_object().unwrap().render_mode(),
            PdfPageTextRenderMode::StrokedUnfilled
        );
        let color = stroked.stroke_color()?;
        assert_eq!((color.red(), color.green(), color.blue()), (255, 0, 0));
        assert!((stroked.stroke_width()?.value - 2.).abs() < 0.01);
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn picture_pages_stay_unchanged_while_text_pages_are_translated() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        let picture = PdfPageImageObject::new_from_jpeg_reader(
            &doc,
            std::io::Cursor::new(include_bytes!("../../tests/fixtures/pixel.jpg")),
        )?;
        let mut cover = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
        cover.objects_mut().add_image_object(picture)?;
        // A page number is text, but nothing to translate.
        cover.objects_mut().create_text_object(
            PdfPoints::new(290.),
            PdfPoints::new(30.),
            "1",
            font,
            PdfPoints::new(10.),
        )?;
        drop(cover);
        let mut body = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
        body.objects_mut().create_text_object(
            PdfPoints::new(50.),
            PdfPoints::new(700.),
            "Hallo Welt",
            font,
            PdfPoints::new(18.),
        )?;
        drop(body);
        let output = translate(doc.save_to_bytes()?, |text| {
            assert_eq!(text, "Hallo Welt");
            Ok("Hello world".into())
        })?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let cover = read.pages().get(0)?;
        assert!(
            cover
                .objects()
                .iter()
                .any(|o| o.as_image_object().is_some())
        );
        assert_eq!(cover.text()?.all().trim(), "1");
        // Windows fonts extract the space as a no-break space.
        let body = read.pages().get(1)?.text()?.all().replace('\u{a0}', " ");
        assert!(body.contains("Hello world"), "{body:?}");
        Ok(())
    }

    /// A scanned page with hidden text, and one whose letters are drawn.
    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn pages_without_text_are_read_and_translated() -> Result<()> {
        let folder = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/pdf/without-text"
        );
        let input = std::fs::read(format!("{folder}.pdf"))?;
        let words = std::fs::read(format!("{folder}.json"))?;
        let words: Vec<crate::document::scan::Lines> = serde_json::from_slice(&words)?;
        let mut pages = words.into_iter();
        let mut texts = Vec::new();
        let output = translate_cancellable(
            input.clone(),
            |text| {
                texts.push(text.to_owned());
                Ok(text.replace("Miete", "Rent"))
            },
            &mut |_| Ok(pages.next().unwrap()),
            &mut || Ok(()),
        )?;
        // The footnote, the bullets and the borders of the table are not part of any text. The
        // edge of a colored area is read as an "f" once.
        for page in texts.chunks(texts.len() / 2) {
            let mut page: Vec<&str> = page.iter().map(|t| t.trim_start_matches("f ")).collect();
            page.sort_unstable();
            assert_eq!(
                page,
                [
                    "Betrag",
                    "Die Wohnung liegt im zweiten Obergeschoss und hat eine Größe von 74 Quadratmetern. Zu ihr gehört ein Kellerraum mit eigenem Schloss, den der Mieter allein benutzt.",
                    "Die monatliche Miete beträgt 890 Euro. Sie ist spätestens am dritten Werktag eines Monats zu überweisen. Nebenkosten werden einmal im Jahr abgerechnet.",
                    "Haustiere sind nach Absprache erlaubt.",
                    "Heizung",
                    "Kaltmiete",
                    "Mietvertrag",
                    "Posten",
                    "Schlüssel für den Keller und den Briefkasten im Hof",
                    "Schlüssel für die Haustür",
                    "§ 2 Miete",
                ]
            );
        }
        let output = library()?.load_pdf_from_byte_vec(output, None)?;
        let (scanned, drawn) = (output.pages().get(0)?, output.pages().get(1)?);
        // The hidden text stays, and only what has changed is written.
        let text = scanned.text()?.all().replace('\u{a0}', " ");
        assert!(
            text.contains("Mietvertrag") && text.contains("§ 2 Rent"),
            "{text}"
        );
        let text = drawn.text()?.all().replace('\u{a0}', " ");
        assert!(
            !text.contains("Mietvertrag") && text.contains("§ 2 Rent"),
            "{text}"
        );

        // Without words the document says why, and with other text the page stays as it is.
        let fails = |input| {
            let mut fail = |_| anyhow::bail!("No language is installed.");
            translate_cancellable(
                input,
                |text| Ok(text.to_uppercase()),
                &mut fail,
                &mut || Ok(()),
            )
        };
        let error = fails(input.clone()).unwrap_err().to_string();
        assert_eq!(error, "No language is installed.");
        let mut both = library()?.load_pdf_from_byte_vec(input, None)?;
        let font = both.fonts_mut().helvetica();
        both.pages_mut()
            .create_page_at_end(PdfPagePaperSize::a4())?
            .objects_mut()
            .create_text_object(
                PdfPoints::new(50.),
                PdfPoints::new(700.),
                "Hallo",
                font,
                PdfPoints::new(18.),
            )?;
        let output = library()?.load_pdf_from_byte_vec(fails(both.save_to_bytes()?)?, None)?;
        assert_eq!(output.pages().get(0)?.text()?.all().trim(), "Mietvertrag");
        assert_eq!(output.pages().get(2)?.text()?.all().trim(), "HALLO");
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn unchanged_glyph_runs_never_need_the_replacement_font() -> Result<()> {
        // A Japanese browser PDF: the replacement fonts (DejaVu, Segoe UI) have no
        // Japanese glyphs, which must not matter while nothing is replaced.
        let Some(path) = [
            "/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf",
            "/usr/share/fonts/truetype/fonts-japanese-gothic.ttf",
        ]
        .into_iter()
        .find(|p| std::path::Path::new(p).is_file()) else {
            eprintln!("skipped: no Japanese TrueType font installed");
            return Ok(());
        };
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().load_true_type_from_file(path, true)?;
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
        let mut x = 50.;
        for c in "日本語の文章です".chars() {
            let object = page.objects_mut().create_text_object(
                PdfPoints::new(x),
                PdfPoints::new(700.),
                c.to_string(),
                font,
                PdfPoints::new(18.),
            )?;
            x = object.bounds()?.right().value;
        }
        drop(page);
        let input = doc.save_to_bytes()?;
        let mut seen = Vec::new();
        let output = translate(input, |text| {
            seen.push(text.to_owned());
            Ok(text.to_owned())
        })?;
        assert_eq!(seen, ["日本語の文章です"]);
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        assert_eq!(read.pages().get(0)?.objects().len(), 8);
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn browser_pdfs_with_one_object_per_glyph_translate_whole_lines() -> Result<()> {
        // Firefox and Chrome print every glyph as its own text object.
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
        let mut x = 50.;
        for c in "Guten Tag 2026".chars() {
            if c != ' ' {
                let object = page.objects_mut().create_text_object(
                    PdfPoints::new(x),
                    PdfPoints::new(700.),
                    c.to_string(),
                    font,
                    PdfPoints::new(18.),
                )?;
                x = object.bounds()?.right().value;
            } else {
                x += 5.;
            }
        }
        // A separate column far to the right stays its own request.
        page.objects_mut().create_text_object(
            PdfPoints::new(400.),
            PdfPoints::new(700.),
            "Preis",
            font,
            PdfPoints::new(18.),
        )?;
        drop(page);
        let input = doc.save_to_bytes()?;
        // The collecting pass of document translation: unchanged lines keep their
        // original glyph objects and never touch the replacement font.
        let same = translate(input.clone(), |text| Ok(text.to_owned()))?;
        let objects = |bytes: Vec<u8>| -> Result<usize> {
            Ok(pdfium
                .load_pdf_from_byte_vec(bytes, None)?
                .pages()
                .get(0)?
                .objects()
                .len())
        };
        assert_eq!(objects(same)?, objects(input.clone())?);
        let mut calls = Vec::new();
        let output = translate(input, |text| {
            calls.push(text.to_owned());
            Ok(match text {
                "Guten Tag 2026" => "Dzień dobry 2026",
                "Preis" => "Cena",
                other => other,
            }
            .into())
        })?;
        assert_eq!(calls, ["Guten Tag 2026", "Preis"]);
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let text = read.pages().get(0)?.text()?.all();
        // Windows fonts extract other separators; compare letters and digits only.
        let plain: String = text.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        assert!(plain.contains("dobry2026"), "{text:?}");
        assert!(
            plain.contains("Cena") && !plain.contains("Guten"),
            "{text:?}"
        );
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn a_font_reduced_to_some_characters_draws_them_the_same() -> Result<()> {
        // É is put together from two glyphs. Two parts of one font are on the same page.
        let arial = font_path("Arial", false, false)?;
        #[cfg_attr(target_os = "windows", allow(unused_mut))]
        let mut cases = vec![(arial, ["ÉA", "(½) x"], 0)];
        // The outlines of this font are converted, which moves lines by less than a pixel.
        #[cfg(not(target_os = "windows"))]
        cases.push((
            super::fonts::noto_cjk("Regular").context("Noto Sans CJK is missing.")?,
            ["語く", "국 中"],
            80,
        ));
        let pdfium = library()?;
        for (path, texts, tolerance) in cases {
            let full = std::fs::read(path)?;
            let font = truetype::Font(&full, 0);
            let parts = texts.map(|text| truetype::subset(font, &text.chars().collect()).unwrap());
            for (part, text) in parts.iter().zip(texts) {
                assert!(part.len() < full.len() / 4, "{}", part.len());
                let widths = truetype::widths(truetype::Font(part, 0)).unwrap();
                assert_eq!(widths.len(), text.chars().count());
            }
            let mut pictures = Vec::new();
            for fonts in [[&full, &full], [&parts[0], &parts[1]]] {
                let mut doc = pdfium.create_new_pdf()?;
                let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
                for ((font, text), y) in fonts.into_iter().zip(texts).zip([700., 600.]) {
                    let token = doc.fonts_mut().load_true_type_from_bytes(font, true)?;
                    page.objects_mut().create_text_object(
                        PdfPoints::new(50.),
                        PdfPoints::new(y),
                        text,
                        token,
                        PdfPoints::new(40.),
                    )?;
                }
                drop(page);
                let read = pdfium.load_pdf_from_byte_vec(doc.save_to_bytes()?, None)?;
                let page = read.pages().get(0)?;
                let picture =
                    page.render_with_config(&PdfRenderConfig::new().set_target_width(800))?;
                pictures.push((picture.as_raw_bytes(), page.text()?.all()));
            }
            assert!(pictures[0].0.iter().any(|v| *v < 100));
            let difference = std::iter::zip(&pictures[0].0, &pictures[1].0)
                .map(|(a, b)| a.abs_diff(*b))
                .max();
            assert!(difference <= Some(tolerance), "{texts:?}: {difference:?}");
            let read = &pictures[1].1;
            assert!(texts.iter().all(|text| read.contains(text)), "{read:?}");
        }
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and fonts for Chinese, Japanese and Korean"]
    fn chinese_japanese_and_korean_translations_use_fonts_of_the_system() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let regular = doc.fonts_mut().helvetica();
        let bold = doc.fonts_mut().helvetica_bold();
        for lines in [
            &[
                (700., "The first line of a paragraph about Rust", regular),
                (680., "goes on in the second line (2026).", regular),
                (600., "A bold title", bold),
            ][..],
            // A page with some characters of the first one and some new ones.
            &[(700., "Second page", regular)],
        ] {
            let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
            for (y, text, font) in lines {
                page.objects_mut().create_text_object(
                    PdfPoints::new(50.),
                    PdfPoints::new(*y),
                    text,
                    *font,
                    PdfPoints::new(16.),
                )?;
            }
        }
        let input = doc.save_to_bytes()?;
        let usual = translate(input.clone(), |text| Ok(text.to_uppercase()))?.len();
        for texts in [
            [
                "这是关于Rust的段落的第一行，它在第二行继续，这里有足够的文字来换行（2026年）。",
                "粗体标题",
                "第二页有新的内容",
            ],
            [
                "これはRustについての段落の最初の行で、二行目に続きます。改行に十分な長さです（2026年）。",
                "太字の見出し",
                "二ページ目の新しい内容",
            ],
            [
                "이것은 Rust에 대한 단락의 첫 번째 줄이며 두 번째 줄에서 계속됩니다 (2026).",
                "굵은 제목",
                "두 번째 페이지의 새 내용",
            ],
        ] {
            let output = translate(input.clone(), |text| {
                Ok(match &text[..3] {
                    "The" => texts[0],
                    "A b" => texts[1],
                    _ => texts[2],
                }
                .into())
            })?;
            // Only the characters in use are added, not a whole font of 10 to 20 MB.
            let added = output.len().saturating_sub(usual);
            assert!(added < 200_000, "{texts:?}: {added}");
            // Every character is drawn, and "Rust" stays in the usual font.
            let read = pdfium.load_pdf_from_byte_vec(output, None)?;
            let mut written = String::new();
            for page in read.pages().iter() {
                written.push_str(&page.text()?.all());
                let picture =
                    page.render_with_config(&PdfRenderConfig::new().set_target_width(1190))?;
                let (pixels, row) = (picture.as_raw_bytes(), 4 * picture.width() as usize);
                let scale = picture.width() as f32 / page.width().value;
                let mut names = BTreeSet::new();
                for object in page.objects().iter() {
                    let text = object.as_text_object().unwrap();
                    names.insert(text.font().name());
                    let bounds = object.bounds()?.to_rect();
                    let top = ((page.height() - bounds.top()).value * scale) as usize;
                    let bottom = ((page.height() - bounds.bottom()).value * scale) as usize;
                    let (left, right) = (
                        (bounds.left().value * scale) as usize,
                        (bounds.right().value * scale) as usize,
                    );
                    let ink = (top..bottom)
                        .flat_map(|y| &pixels[y * row + 4 * left..y * row + 4 * right])
                        .any(|v| *v < 128);
                    assert!(ink || text.text().trim().is_empty(), "{:?}", text.text());
                }
                assert!(names.iter().any(|name| name.contains('+')), "{names:?}");
            }
            let plain = |text: &str| text.split_whitespace().collect::<String>();
            for text in texts {
                assert!(plain(&written).contains(&plain(text)), "{text}: {written}");
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn arabic_is_written_from_right_to_left_and_read_again() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let regular = doc.fonts_mut().helvetica();
        let bold = doc.fonts_mut().helvetica_bold();
        let italic = doc.fonts_mut().helvetica_oblique();
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
        for (x, y, text, font) in [
            (50., 760., "A bold title", bold),
            (
                50.,
                700.,
                "The first line of a paragraph about the city",
                regular,
            ),
            (
                50.,
                684.,
                "of Berlin goes on in the second line (1949)",
                regular,
            ),
            (50., 668., "and ends in the third one.", regular),
            (50., 640., "Words in italics", italic),
            (54., 610., "\u{2022}", bold),
            (66., 610., "An item", regular),
            (54., 594., "\u{2022}", bold),
            (66., 594., "Another item", regular),
        ] {
            page.objects_mut().create_text_object(
                PdfPoints::new(x),
                PdfPoints::new(y),
                text,
                font,
                PdfPoints::new(12.),
            )?;
        }
        drop(page);
        let paragraph = "السطر الأول من فقرة عن مدينة Berlin يستمر في السطر الثاني (1949) ثم ينتهي في السطر الثالث، وهو لا يزال قصيرا.";
        let texts = [
            ("A bold", "عنوان عريض"),
            ("The", paragraph),
            ("Words", "كلمات مائلة"),
            ("An item", "بند أول"),
            ("Another", "البند الآخر"),
        ];
        let output = translate(doc.save_to_bytes()?, |text| {
            let found = texts.iter().find(|(start, _)| text.starts_with(start));
            Ok(found.map_or(text, |(_, arabic)| arabic).to_owned())
        })?;
        let read = pdfium.load_pdf_from_byte_vec(output.clone(), None)?;
        let page = read.pages().get(0)?;
        // The fonts of Windows give a space the name of the one that does not break.
        let plain = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        // All lines end at the right edge of the paragraph, the items after their bullets.
        let mut ends: std::collections::BTreeMap<i32, (f32, String)> = Default::default();
        let picture = page.render_with_config(&PdfRenderConfig::new().set_target_width(1190))?;
        let (pixels, row) = (picture.as_raw_bytes(), 4 * picture.width() as usize);
        let scale = picture.width() as f32 / page.width().value;
        for object in page.objects().iter() {
            let text = object.as_text_object().unwrap();
            let (y, bounds) = (text.matrix()?.f() as i32, object.bounds()?.to_rect());
            let right = bounds.right().value;
            if ends.get(&y).is_none_or(|end| end.0 < right) {
                ends.insert(y, (right, text.text()));
            }
            let at = |side: f32| (side * scale) as usize;
            let height = page.height().value;
            let ink = (at(height - bounds.top().value)..at(height - bounds.bottom().value))
                .flat_map(|y| {
                    &pixels[y * row + 4 * at(bounds.left().value)
                        ..y * row + 4 * at(bounds.right().value)]
                })
                .any(|v| *v < 128);
            assert!(ink || text.text().trim().is_empty(), "{:?}", text.text());
        }
        for y in [760, 684, 610, 594] {
            assert!((ends[&y].0 - ends[&700].0).abs() < 3., "{y}: {ends:?}");
        }
        assert!([610, 594].iter().all(|y| ends[y].1.trim() == "\u{2022}"));
        // Joined letters are narrower than single ones, and the first is on the right.
        let title = texts[0].1;
        let data = std::fs::read(font_path("Helvetica", true, false)?)?;
        let widths = truetype::widths(truetype::Font(&data, 0)).unwrap();
        let single: f32 = title.chars().map(|c| 12. * widths[&c]).sum();
        let objects = page.objects();
        let object = objects.iter().find(|o| {
            o.as_text_object()
                .is_some_and(|text| plain(&text.text()) == title)
        });
        assert!(object.unwrap().bounds()?.width().value < 0.9 * single);
        let page_text = page.text()?;
        let line = page_text.chars();
        let place = |c| {
            line.iter()
                .find(|a| a.unicode_char() == Some(c))
                .unwrap()
                .origin_x()
        };
        assert!(place('ع')? > place('و')? && place('و')? > place('ض')?);
        // The app can read its own Arabic PDF, and German text starts on the left again.
        let mut calls = Vec::new();
        let back = translate(output, |text| {
            calls.push(plain(text));
            Ok("Deutscher Text".into())
        })?;
        for (_, text) in texts {
            assert!(calls.iter().any(|call| call == text), "{text}: {calls:?}");
        }
        let read = pdfium.load_pdf_from_byte_vec(back, None)?;
        for object in read.pages().get(0)?.objects().iter() {
            let bounds = object.bounds()?.to_rect();
            let blank = bounds.width().value < 0.1;
            assert!(
                blank || (45. ..80.).contains(&bounds.left().value),
                "{bounds:?}"
            );
        }
        Ok(())
    }

    /// Writes a line as browsers do, one object per character, and returns its left edge.
    /// `end` is the right edge of a line in Arabic.
    fn arabic_line(
        page: &mut PdfPage<'_>,
        font: PdfFontToken,
        widths: &truetype::Widths,
        text: &str,
        (end, y): (f32, f32),
    ) -> Result<f32> {
        let shown = rtl::Text::new(text, true).shown();
        let width = |c: char| 12. * widths[&c];
        let left = end - shown.chars().map(width).sum::<f32>();
        let mut x = left;
        for c in shown.chars() {
            if c != ' ' {
                page.objects_mut().create_text_object(
                    PdfPoints::new(x),
                    PdfPoints::new(y),
                    c,
                    font,
                    PdfPoints::new(12.),
                )?;
            }
            x += width(c);
        }
        Ok(left)
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn both_columns_of_a_bilingual_page_stay_whole() -> Result<()> {
        let path = font_path("Arial", false, false)?;
        let widths = truetype::widths(truetype::Font(&std::fs::read(&path)?, 0)).unwrap();
        let mut doc = library()?.create_new_pdf()?;
        let font = doc.fonts_mut().load_true_type_from_file(&path, true)?;
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
        let english = [
            "The contract starts on the first",
            "of May and ends after one",
            "year. Either side may end it",
            "earlier with notice.",
        ];
        let arabic = [
            "يبدأ العقد في اليوم الأول من شهر مايو",
            "وينتهي بعد سنة واحدة (Berlin Mitte) من",
            "تاريخ التوقيع. ويجوز لأي من الطرفين إنهاء",
            "العقد قبل ذلك بإشعار خطي إلى الطرف الآخر",
        ];
        for (n, (english, arabic)) in english.iter().zip(arabic).enumerate() {
            let y = 700. - 15. * n as f32;
            page.objects_mut().create_text_object(
                PdfPoints::new(40.),
                PdfPoints::new(y),
                english,
                font,
                PdfPoints::new(12.),
            )?;
            arabic_line(&mut page, font, &widths, arabic, (550., y))?;
        }
        drop(page);
        let mut calls = Vec::new();
        translate(doc.save_to_bytes()?, |text| {
            calls.push(text.split_whitespace().collect::<Vec<_>>().join(" "));
            Ok("Ein Text".into())
        })?;
        assert_eq!(calls, [english.join(" "), arabic.join(" ")]);
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn links_in_arabic_follow_their_words() -> Result<()> {
        let path = font_path("Arial", false, false)?;
        let widths = truetype::widths(truetype::Font(&std::fs::read(&path)?, 0)).unwrap();
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().load_true_type_from_file(&path, true)?;
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
        // The words of the link are in the middle of the line.
        let (before, link, after) = ("ألمانيا عضو في ", "الاتحاد الأوروبي", " منذ عام 1957.");
        let line = [before, link, after].concat();
        let left = arabic_line(&mut page, font, &widths, &line, (550., 700.))?;
        let width = |text: &str| -> f32 {
            let shown = rtl::written(text);
            shown.chars().map(|c| 12. * widths[&c]).sum()
        };
        let end = 550. - width(before);
        let area = |left: f32, right: f32| {
            PdfRect::new(
                PdfPoints::new(697.),
                PdfPoints::new(left),
                PdfPoints::new(711.),
                PdfPoints::new(right),
            )
        };
        assert!(left < end - width(link));
        page.annotations_mut()
            .create_link_annotation("https://example.org/eu")?
            .set_bounds(area(end - width(link), end))?;
        drop(page);
        let mut calls = Vec::new();
        let output = translate(doc.save_to_bytes()?, |text| {
            calls.push(text.to_owned());
            Ok(match text == link {
                true => "Europäische Union".into(),
                false => "Seit 1957 gehört Deutschland zur Europäische Union.".into(),
            })
        })?;
        assert_eq!(calls, [&line, link]);
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        let bounds = page.annotations().get(0)?.bounds()?;
        let inside = page
            .text()?
            .inside_rect(area(bounds.left().value + 0.5, bounds.right().value - 0.5));
        let words: Vec<_> = inside.split_whitespace().collect();
        assert_eq!(words, ["Europäische", "Union"]);
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn turned_arabic_text_reads_from_right_to_left() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
        let mut object = PdfPageTextObject::new(&doc, "Sales 2024.", font, PdfPoints::new(12.))?;
        object.rotate_counter_clockwise_degrees(90.)?;
        object.translate(PdfPoints::new(100.), PdfPoints::new(300.))?;
        page.objects_mut().add_text_object(object)?;
        drop(page);
        let output = translate(doc.save_to_bytes()?, |_| Ok("المبيعات 2024.".into()))?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        let text = page.text()?;
        let place = |c| {
            let chars = text.chars();
            let found = chars.iter().find(|a| a.unicode_char() == Some(c));
            found.unwrap().origin_y().map(|y| y.value)
        };
        // The line runs upwards: the first word is at its upper end and the period below.
        assert!(place('م')? > place('2')? && place('2')? > place('.')?);
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn bold_words_keep_their_font_in_translated_paragraphs() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let regular = doc.fonts_mut().helvetica();
        let bold = doc.fonts_mut().helvetica_bold();
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
        let mut x = 50.;
        for (text, font) in [
            ("Die", regular),
            ("Volksfront", bold),
            ("ist eine Partei", regular),
        ] {
            let object = page.objects_mut().create_text_object(
                PdfPoints::new(x),
                PdfPoints::new(700.),
                text,
                font,
                PdfPoints::new(12.),
            )?;
            x = object.bounds()?.right().value + 3.;
        }
        drop(page);
        let input = doc.save_to_bytes()?;
        // The collecting pass sees the bold part too, so it is batched with the rest.
        let mut seen = Vec::new();
        translate(input.clone(), |text| {
            seen.push(text.to_owned());
            Ok(text.to_owned())
        })?;
        assert_eq!(seen, ["Die Volksfront ist eine Partei", "Volksfront"]);
        let output = translate(input, |text| Ok(text.to_uppercase()))?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        let mut styled = Vec::new();
        for object in page.objects().iter() {
            if let Some(text) = object.as_text_object() {
                let name = text.font().name().to_lowercase();
                styled.push((
                    text.text().trim().replace('\u{a0}', " "),
                    name.contains("bold"),
                ));
            }
        }
        assert!(styled.contains(&("VOLKSFRONT".into(), true)), "{styled:?}");
        assert!(
            styled.iter().any(|(t, b)| t.starts_with("DIE") && !b),
            "{styled:?}"
        );
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn type3_fonts_of_browser_pdfs_keep_bold_and_italic() -> Result<()> {
        // Firefox and Chrome embed OpenType fonts (Nimbus Roman on Linux Mint) as Type 3,
        // with the name only in the descriptor and the same weight for all of them.
        let mut input = String::from(
            "%PDF-1.4\n1 0 obj\n<</Type /Catalog\n/Pages 2 0 R>>\nendobj\n\
             2 0 obj\n<</Type /Pages\n/Kids [3 0 R]\n/Count 1>>\nendobj\n\
             3 0 obj\n<</Type /Page\n/Parent 2 0 R\n/MediaBox [0 0 595 842]\n/Contents 4 0 R\n\
             /Resources <</Font <</F10 10 0 R\n/F20 20 0 R\n/F30 30 0 R>>>>>>\nendobj\n",
        );
        let stream = |number: usize, data: &str| {
            format!(
                "{number} 0 obj\n<</Length {}>> stream\n{data}\nendstream\nendobj\n",
                data.len()
            )
        };
        let mut content = String::new();
        let mut x = 50;
        for (font, text) in [
            (10, "Erst dann kam"),
            (20, "Teutschland"),
            (10, "neben dem"),
            (30, "Reich"),
            (10, "in Gebrauch"),
        ] {
            content += &format!("BT /F{font} 12 Tf {x} 700 Td ({text}) Tj ET\n");
            x += 6 * (text.len() + 1);
        }
        content += "BT /F10 12 Tf 50 600 Td (47 11) Tj ET\n";
        input += &stream(4, &content);
        input += &stream(5, "500 0 0 0 450 700 d1 0 0 450 700 re f");
        input += &stream(
            6,
            "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
             1 begincodespacerange <00> <FF> endcodespacerange\n\
             1 beginbfrange <20> <7E> <0020> endbfrange\n\
             endcmap end end",
        );
        for (number, name) in [(10, "Regular"), (20, "Bold"), (30, "Italic")] {
            input += &format!(
                "{number} 0 obj\n<</Type /Font\n/Subtype /Type3\n/FontMatrix [.001 0 0 .001 0 0]\n\
                 /FirstChar 32\n/LastChar 126\n/FontBBox [0 0 450 700]\n/CIDToGIDMap /Identity\n\
                 /ToUnicode 6 0 R\n/FontDescriptor {} 0 R\n/Widths [{}]\n\
                 /Encoding <</Type /Encoding\n/Differences [32{}]>>\n/CharProcs <</g0 5 0 R>>>>\nendobj\n\
                 {} 0 obj\n<</Type /FontDescriptor\n/FontWeight 400\n\
                 /FontName /AAAAAA+NimbusRoman-{name}\n/Flags 4>>\nendobj\n",
                number + 1,
                "500 ".repeat(95),
                " /g0".repeat(95),
                number + 1,
            );
        }
        input += "trailer\n<</Size 32\n/Root 1 0 R>>\nstartxref\n0\n%%EOF\n";
        let output = translate(input.into_bytes(), |text| Ok(text.to_uppercase()))?;
        let read = library()?.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        let styled: Vec<_> = page
            .objects()
            .iter()
            .filter_map(|object| {
                let text = object.as_text_object()?;
                Some((text.text().trim().to_owned(), font_style(&text.font())))
            })
            .collect();
        for (text, style) in [
            ("ERST", (false, false)),
            ("TEUTSCHLAND", (true, false)),
            ("NEBEN", (false, false)),
            ("REICH", (false, true)),
        ] {
            assert!(
                styled
                    .iter()
                    .any(|(t, s)| t.starts_with(text) && *s == style),
                "{text}: {styled:?}"
            );
        }
        // PDFium cannot write Type 3 text, so what is not translated must be set again too.
        assert!(styled.iter().any(|(t, _)| t == "47 11"), "{styled:?}");
        Ok(())
    }
    #[test]
    #[ignore = "Requires embedded PDFium and replacement fonts"]
    fn everything_pdfium_cannot_write_stays_visible() -> Result<()> {
        let stream = |number: usize, entries: &str, data: &str| {
            let length = data.len();
            format!(
                "{number} 0 obj\n<<{entries} /Length {length}>> stream\n{data}\nendstream\nendobj\n"
            )
        };
        let shading = |color: &str, from: &str, to: &str| {
            format!(
                "<</ShadingType 2 /ColorSpace /{color} /Coords [50 0 250 0] /Extend [true true]\
                 /Function <</FunctionType 2 /Domain [0 1] /C0 [{from}] /C1 [{to}] /N 1>>>>"
            )
        };
        let tiles = "0 0 10 10 re f 10 10 10 10 re f";
        let document = |content: &str, page: &str| -> Vec<u8> {
            let mut pdf = String::from(
                "%PDF-1.7\n1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n\
                 2 0 obj\n<</Type /Pages /Kids [3 0 R] /Count 1>>\nendobj\n",
            );
            pdf += &format!(
                "3 0 obj\n<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] {page} /Contents 4 0 R\
                 /Resources <</Font <</F1 5 0 R /T3 6 0 R>> /Shading <</S 8 0 R>>\
                 /Pattern <</P 9 0 R /T 10 0 R /U 11 0 R>> /ExtGState <</M 12 0 R /H 13 0 R>>\
                 /ColorSpace <</CU [/Pattern /DeviceRGB] /Spot [/Separation /Spot /DeviceCMYK\
                 <</FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 1 1 0] /N 1>>]>>>>>>\nendobj\n\
                 5 0 obj\n<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>\nendobj\n\
                 6 0 obj\n<</Type /Font /Subtype /Type3 /FontBBox [0 0 750 750]\
                 /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs <</sq 7 0 R>> /FirstChar 97 /LastChar 97\
                 /Encoding <</Type /Encoding /Differences [97 /sq]>> /Widths [1000]>>\nendobj\n\
                 8 0 obj\n{}\nendobj\n9 0 obj\n<</PatternType 2 /Shading 8 0 R>>\nendobj\n\
                 12 0 obj\n<</SMask <</S /Luminosity /G 14 0 R>>>>\nendobj\n\
                 13 0 obj\n<</ca 0.5>>\nendobj\n",
                shading("DeviceRGB", "1 0 0", "0 0 1"),
            );
            pdf += &stream(
                4,
                "",
                &format!("{content}\nBT /F1 12 Tf 0 g 50 250 Td (Farbe) Tj ET"),
            );
            pdf += &stream(7, "", "1000 0 0 0 750 750 d1 0 0 750 750 re f");
            let tile = "/PatternType 1 /TilingType 1 /BBox [0 0 20 20] /XStep 20 /YStep 20";
            let colors = "1 0 0 rg 0 0 10 10 re f 0 1 0 rg 10 10 10 10 re f";
            pdf += &stream(10, &format!("{tile} /PaintType 1 /Resources <<>>"), colors);
            pdf += &stream(11, &format!("{tile} /PaintType 2 /Resources <<>>"), tiles);
            let mask = shading("DeviceGray", "0", "1");
            let group = "/Type /XObject /Subtype /Form /BBox [0 0 300 300]\
                         /Group <</S /Transparency /CS /DeviceGray>>";
            let group = format!("{group} /Resources <</Shading <</S {mask}>>>>");
            pdf += &stream(14, &group, "/S sh");
            pdf += "trailer\n<</Size 15 /Root 1 0 R>>\nstartxref\n0\n%%EOF\n";
            pdf.into_bytes()
        };
        let pdfium = library()?;
        // Mean colors of small squares, which blurred edges do not change much, without the
        // squares around the translated word.
        let draw = |pdf: Vec<u8>, turned: bool| -> Result<Vec<[i32; 3]>> {
            let read = pdfium.load_pdf_from_byte_vec(pdf, None)?;
            let page = read.pages().get(0)?;
            let bitmap =
                page.render_with_config(&PdfRenderConfig::new().scale_page_by_factor(1.))?;
            let (width, height) = (bitmap.width() as usize, bitmap.height() as usize);
            let pixels = bitmap.as_rgba_bytes();
            let mut squares = Vec::new();
            for (y, x) in (0..height / 5).flat_map(|y| (0..width / 5).map(move |x| (y, x))) {
                // Turned by 90 degrees, the word at the top is on the right.
                if if turned { x > 40 } else { y < 20 } {
                    continue;
                }
                let mut sum = [0; 3];
                for at in (0..25).map(|n| ((y * 5 + n / 5) * width + x * 5 + n % 5) * 4) {
                    for (sum, value) in sum.iter_mut().zip(&pixels[at..]) {
                        *sum += i32::from(*value);
                    }
                }
                squares.push(sum.map(|sum| sum / 25));
            }
            Ok(squares)
        };
        let area = "50 50 200 60 re f";
        for (name, content) in [
            ("gradient", format!("/Pattern cs /P scn {area}")),
            (
                "gradient line",
                "/Pattern CS /P SCN 12 w 60 60 180 40 re S".into(),
            ),
            ("tiles", format!("/Pattern cs /T scn {area}")),
            ("hatching", format!("/CU cs 0 0 1 /U scn {area}")),
            ("shading", "q 50 50 200 60 re W n /S sh Q".into()),
            (
                "inline image",
                "q 200 0 0 60 50 50 cm BI /W 2 /H 1 /BPC 8 /CS /RGB /F /AHx ID ff000000ff00> EI Q"
                    .into(),
            ),
            ("soft mask", format!("q /M gs 0 0 1 rg {area} Q")),
            (
                "half transparent mask",
                format!("q /H gs /M gs 0 0 1 rg {area} Q"),
            ),
            ("print color", format!("0.9 0.2 0 0.1 k {area}")),
            ("light print gray", format!("0 0 0 0.25 k {area}")),
            ("spot color", format!("/Spot cs 0.7 scn {area}")),
            (
                "symbol font",
                "BT 0 0 1 rg /T3 40 Tf 50 60 Td (aaa) Tj ET".into(),
            ),
            (
                "print color text",
                "BT 0 1 1 0 k /F1 40 Tf 50 60 Td (123) Tj ET".into(),
            ),
            (
                "gradient text",
                "BT /Pattern cs /P scn /F1 40 Tf 50 60 Td (123) Tj ET".into(),
            ),
            (
                "text as cutter",
                format!("q BT /F1 40 Tf 7 Tr 50 60 Td (123) Tj ET 0 1 0 rg {area} Q"),
            ),
        ] {
            for page in ["", "/Rotate 90", "/CropBox [20 20 290 290]"] {
                let input = document(&content, page);
                let output = translate(input.clone(), |text| {
                    Ok(if text == "Farbe" { "Color" } else { text }.into())
                })?;
                let turned = page.contains("Rotate");
                let (before, after) = (draw(input, turned)?, draw(output, turned)?);
                let painted = before.iter().filter(|color| **color != [255; 3]).count();
                assert!(painted > 30, "{name} {page}: nothing to compare");
                let different = before
                    .iter()
                    .zip(&after)
                    .filter(|(a, b)| (0..3).any(|c| (a[c] - b[c]).abs() > 60))
                    .count();
                assert!(
                    different * 20 <= painted,
                    "{name} {page}: {different} of {painted} squares differ"
                );
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn links_and_their_underlines_follow_the_translated_words() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
        let (mut x, mut link) = (50., (0., 0.));
        for text in ["Die Stadt Berlin und", "Berlin", "sind bekannt"] {
            let object = page.objects_mut().create_text_object(
                PdfPoints::new(x),
                PdfPoints::new(700.),
                text,
                font,
                PdfPoints::new(12.),
            )?;
            let right = object.bounds()?.right().value;
            if text == "Berlin" {
                link = (x, right);
            }
            // Wide enough to read as a space with any font metrics.
            x = right + 5.;
        }
        let area = |bottom: f32, top: f32| {
            PdfRect::new(
                PdfPoints::new(bottom),
                PdfPoints::new(link.0),
                PdfPoints::new(top),
                PdfPoints::new(link.1),
            )
        };
        page.objects_mut().create_path_object_rect(
            area(697., 697.75),
            None,
            None,
            Some(PdfColor::new(170, 170, 170, 255)),
        )?;
        page.annotations_mut()
            .create_link_annotation("https://example.org/berlin")?
            .set_bounds(area(697., 712.))?;
        drop(page);
        // The text in front of the link changes, so the link moves; the second "Berlin"
        // is the link, not the first.
        let output = translate(doc.save_to_bytes()?, |text| {
            Ok(match text {
                "Berlin" => "Berlin".into(),
                other => other.replace("Die Stadt", "Das schöne große Dorf"),
            })
        })?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        let bounds = page.annotations().get(0)?.bounds()?;
        // Everything before the link, including the first "Berlin", is left of it.
        let before = page.text()?.inside_rect(PdfRect::new(
            bounds.bottom(),
            PdfPoints::new(0.),
            bounds.top(),
            bounds.left(),
        ));
        assert!(
            before.contains("Berlin") && before.contains("und"),
            "{before:?} {bounds:?}"
        );
        let inside = page.text()?.inside_rect(PdfRect::new(
            bounds.bottom() + PdfPoints::new(4.),
            bounds.left() + PdfPoints::new(0.5),
            bounds.top() - PdfPoints::new(4.),
            bounds.right() - PdfPoints::new(0.5),
        ));
        assert_eq!(inside.trim(), "Berlin");
        let underlines: Vec<_> = page
            .objects()
            .iter()
            .filter(|o| o.as_path_object().is_some())
            .map(|o| o.bounds().map(|b| b.to_rect()))
            .collect::<std::result::Result<_, _>>()?;
        assert_eq!(underlines.len(), 1);
        assert!(
            (underlines[0].left().value - bounds.left().value).abs() < 0.5
                && (underlines[0].right().value - bounds.right().value).abs() < 0.5,
            "{underlines:?} {bounds:?}"
        );
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn pdf_translation_keeps_numeric_pages_without_rejecting_the_document() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        for source in ["2026", "Hello"] {
            let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
            page.objects_mut().create_text_object(
                PdfPoints::new(50.),
                PdfPoints::new(700.),
                source,
                font,
                PdfPoints::new(18.),
            )?;
        }
        let output = translate(doc.save_to_bytes()?, |text| {
            assert_eq!(text, "Hello");
            Ok("Hallo".into())
        })?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        assert_eq!(read.pages().len(), 2);
        assert_eq!(read.pages().get(0)?.text()?.all().trim(), "2026");
        assert_eq!(read.pages().get(1)?.text()?.all().trim(), "Hallo");
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn rotated_pdf_text_shrinks_a_translation_that_exceeds_its_baseline() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        {
            let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
            let mut text = page.objects_mut().create_text_object(
                PdfPoints::ZERO,
                PdfPoints::ZERO,
                "Hello",
                font,
                PdfPoints::new(18.),
            )?;
            text.reset_matrix(PdfMatrix::new(0., 1., -1., 0., 100., 100.))?;
            page.regenerate_content()?;
        }
        let bytes = doc.save_to_bytes()?;
        let output = translate(bytes.clone(), |_| Ok("Hallo".to_string()))?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        let object = page.objects().get(0)?;
        let matrix = object.matrix()?;
        assert_eq!(object.as_text_object().unwrap().text(), "Hallo");
        assert!(matrix.a().abs() < 0.001 && matrix.b() > 0.5);
        assert!((matrix.c() + 1.).abs() < 0.001 && matrix.d().abs() < 0.001);
        // A much longer translation is condensed and set smaller, never rejected.
        let output = translate(bytes, |_| Ok("Hello Hello Hello Hello Hello Hello".into()))?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        let object = page.objects().get(0)?;
        let matrix = object.matrix()?;
        // Windows fonts extract the spaces as no-break spaces.
        assert_eq!(
            object
                .as_text_object()
                .unwrap()
                .text()
                .replace('\u{a0}', " "),
            "Hello Hello Hello Hello Hello Hello"
        );
        // Rotated by 90°: b scales along the baseline, c across it.
        assert!(matrix.b() < 0.75 && matrix.b() > 0.2, "{matrix:?}");
        assert!(-matrix.c() < 1. && -matrix.c() >= 0.35, "{matrix:?}");
        Ok(())
    }

    #[test]
    #[ignore = "Requires embedded PDFium and replacement system fonts"]
    fn pdf_roundtrip_preserves_page_and_graphics_and_translates_unicode() -> Result<()> {
        let pdfium = library()?;
        let mut doc = pdfium.create_new_pdf()?;
        let font = doc.fonts_mut().helvetica();
        {
            let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4())?;
            page.objects_mut().create_text_object(
                PdfPoints::new(50.),
                PdfPoints::new(700.),
                "Hello world",
                font,
                PdfPoints::new(18.),
            )?;
            page.objects_mut().create_path_object_rect(
                PdfRect::new(
                    PdfPoints::new(100.),
                    PdfPoints::new(50.),
                    PdfPoints::new(150.),
                    PdfPoints::new(300.),
                ),
                Some(PdfColor::BLUE),
                Some(PdfPoints::new(1.)),
                Some(PdfColor::GREEN),
            )?;
        }
        let input = doc.save_to_bytes()?;
        let output = translate(input, |text| {
            assert_eq!(text, "Hello world");
            Ok("Grüße světe".into())
        })?;
        let read = pdfium.load_pdf_from_byte_vec(output, None)?;
        let page = read.pages().get(0)?;
        assert_eq!(page.width(), PdfPagePaperSize::a4().width());
        assert!(
            page.text()?.all().split_whitespace().collect::<Vec<_>>() == ["Grüße", "světe"],
            "Actual text: {:?}",
            page.text()?.all()
        );
        assert_eq!(
            page.objects()
                .iter()
                .filter(|o| o.as_path_object().is_some())
                .count(),
            1
        );
        let text = page
            .objects()
            .iter()
            .find(|o| o.as_text_object().is_some())
            .unwrap();
        let m = text.matrix()?;
        assert!((m.e() - 50.).abs() < 0.01);
        assert!((m.f() - 700.).abs() < 0.01);
        Ok(())
    }
}
