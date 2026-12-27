//! Translates the PDFs in `tests/fixtures/pdf` and compares the pages with the saved pictures
//! beside them. Each picture shows the original, a longer text, Cyrillic and Arabic.
//!
//! After an intended change of the layout, write new pictures and look at them:
//! `UPDATE_PDF_PICTURES=1 cargo test pdf::pictures -- --ignored`
use super::*;
use image::{GrayImage, Luma, imageops};
use std::path::Path;

/// Changes every word on its own, so that a part of a sentence is changed in the same way.
fn words(text: &str, change: impl Fn(&str) -> String) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let letters = first.is_ascii_alphabetic() || "äöüßÄÖÜ".contains(first);
        let end = rest
            .find(|c: char| letters != (c.is_ascii_alphabetic() || "äöüßÄÖÜ".contains(c)))
            .unwrap_or(rest.len());
        out.push_str(&if letters {
            change(&rest[..end])
        } else {
            rest[..end].to_owned()
        });
        rest = &rest[end..];
    }
    out
}

fn longer(word: &str) -> String {
    let more = if word.chars().count() > 4 { "ing" } else { "" };
    format!("{word}{more}")
}

fn letters(word: &str, alphabet: &str) -> String {
    let alphabet: Vec<char> = alphabet.chars().collect();
    let letter = |c: char| match c.to_ascii_lowercase() {
        c @ 'a'..='z' => alphabet[c as usize - 'a' as usize],
        c => alphabet[c as usize % alphabet.len()],
    };
    word.chars().map(letter).collect()
}

fn cyrillic(word: &str) -> String {
    letters(word, "абцдефгхийклмнопярстувшжыз")
}

fn arabic(word: &str) -> String {
    letters(word, "ابتدهفغحيجكلمنوپقرسطعثشخصز")
}

fn render(pdf: Vec<u8>) -> Result<Vec<GrayImage>> {
    let doc = library()?.load_pdf_from_byte_vec(pdf, None)?;
    let config = PdfRenderConfig::new().set_target_width(600);
    let page = |page: PdfPage| -> Result<GrayImage> {
        let bitmap = page.render_with_config(&config)?;
        let (width, height) = (bitmap.width() as u32, bitmap.height() as u32);
        let pixels = bitmap.as_rgba_bytes();
        Ok(GrayImage::from_fn(width, height, |x, y| {
            let at = (y * width + x) as usize * 4;
            let [r, g, b] = [0, 1, 2].map(|color| u32::from(pixels[at + color]));
            Luma([((r + g + b) / 3) as u8])
        }))
    };
    doc.pages().iter().map(page).collect()
}

/// The pages of each version below each other, the versions side by side.
fn sheet(versions: &[Vec<GrayImage>]) -> GrayImage {
    let height = |pages: &Vec<GrayImage>| pages.iter().map(GrayImage::height).sum::<u32>();
    let width: u32 = versions.iter().map(|pages| pages[0].width()).sum();
    let mut sheet = GrayImage::new(width, versions.iter().map(height).max().unwrap_or(0));
    let mut x = 0;
    for pages in versions {
        let mut y = 0;
        for page in pages {
            imageops::replace(&mut sheet, page, x, y);
            y += i64::from(page.height());
        }
        x += i64::from(pages[0].width());
    }
    sheet
}

/// How many pixels differ visibly, and where the first one is.
fn differences(new: &GrayImage, saved: &GrayImage) -> (usize, Option<(u32, u32)>) {
    let differs = |x, y| new.get_pixel(x, y)[0].abs_diff(saved.get_pixel(x, y)[0]) > 40;
    let mut found = new
        .enumerate_pixels()
        .filter(|&(x, y, _)| differs(x, y))
        .map(|(x, y, _)| (x, y));
    let first = found.next();
    (found.count() + usize::from(first.is_some()), first)
}

#[test]
#[ignore = "Requires embedded PDFium and the DejaVu fonts"]
fn translated_pages_look_as_in_the_saved_pictures() -> Result<()> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pdf");
    let results = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/pdf-pictures");
    std::fs::create_dir_all(&results)?;
    let mut wrong = Vec::new();
    for name in [
        "article",
        "bilingual",
        "rental-chrome",
        "rental-libreoffice",
        "turned",
    ] {
        let pdf = std::fs::read(folder.join(name).with_extension("pdf"))?;
        let mut versions = vec![render(pdf.clone())?];
        for change in [longer, cyrillic, arabic] {
            let translated = translate(pdf.clone(), |text| Ok(words(text, change)))?;
            versions.push(render(translated)?);
        }
        let new = sheet(&versions);
        let saved = folder.join(name).with_extension("png");
        if std::env::var_os("UPDATE_PDF_PICTURES").is_some() {
            new.save(&saved)?;
            continue;
        }
        let saved = image::open(&saved)?.to_luma8();
        let (count, first) = match new.dimensions() == saved.dimensions() {
            true => differences(&new, &saved),
            false => (usize::MAX, None),
        };
        if count > 0 {
            new.save(results.join(name).with_extension("png"))?;
            wrong.push(format!("{name}: {count} pixels, the first at {first:?}"));
        }
    }
    ensure!(
        wrong.is_empty(),
        "These pages look different now, see {}:\n{}",
        results.display(),
        wrong.join("\n")
    );
    Ok(())
}
