//! Local screen selection and OCR; no screenshot is uploaded.
use crate::document::scan::{Lines, Picture, Word};
use anyhow::Result;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "linux")]
use tauri::Manager;
static CAPTURING: AtomicBool = AtomicBool::new(false);
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
#[cfg(target_os = "linux")]
const MAX_SNAPSHOT_BYTES: usize = 32 * 1024 * 1024;
#[cfg(any(target_os = "linux", test))]
fn bundled_tesseract(
    executable: &std::path::Path,
) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let directory = executable.parent()?;
    let binary = directory.join("tesseract");
    let data = directory.parent()?.join("share/open-translate/tessdata");
    (binary.is_file() && data.is_dir()).then_some((binary, data))
}
fn image_permit(
    gate: std::sync::Arc<tokio::sync::Semaphore>,
) -> Result<tokio::sync::OwnedSemaphorePermit> {
    gate.try_acquire_owned()
        .map_err(|_| anyhow::anyhow!("Text recognition is already running."))
}
// Inspect headers only: compressed-byte limits do not bound decoded pixel memory.
fn check_image_dimensions(bytes: &[u8]) -> Result<()> {
    check_dimensions(
        bytes,
        16_000_000,
        16_384,
        "The image is too large for text recognition (maximum 16 million pixels).",
    )
}
#[cfg(target_os = "linux")]
fn check_snapshot_dimensions(bytes: &[u8]) -> Result<()> {
    check_dimensions(
        bytes,
        64_000_000,
        30_000,
        "The desktop snapshot is too large (maximum 64 million pixels).",
    )
}
fn check_dimensions(bytes: &[u8], max_pixels: u64, max_axis: u32, message: &str) -> Result<()> {
    let invalid = || anyhow::anyhow!("Invalid PNG or JPEG image header.");
    let (width, height) = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        anyhow::ensure!(
            bytes.len() >= 33 && bytes[8..16] == *b"\0\0\0\rIHDR",
            "Invalid PNG image header."
        );
        (
            u32::from_be_bytes(bytes[16..20].try_into()?),
            u32::from_be_bytes(bytes[20..24].try_into()?),
        )
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        let mut at = 2;
        loop {
            anyhow::ensure!(bytes.get(at) == Some(&0xff), "Invalid JPEG image header.");
            while bytes.get(at) == Some(&0xff) {
                at += 1;
            }
            let marker = *bytes.get(at).ok_or_else(invalid)?;
            at += 1;
            // No image data or stand-alone markers may precede the frame header.
            anyhow::ensure!(
                !matches!(marker, 0 | 0x01 | 0xd0..=0xda),
                "JPEG image size missing."
            );
            let length = bytes.get(at..at + 2).ok_or_else(invalid)?;
            let length = u16::from_be_bytes(length.try_into()?) as usize;
            anyhow::ensure!(length >= 2, "Invalid JPEG image header.");
            let segment = bytes.get(at..at + length).ok_or_else(invalid)?;
            if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
                anyhow::ensure!(
                    segment.len() >= 8
                        && segment.len() == 8 + 3 * segment[7] as usize
                        && segment[7] > 0,
                    "Invalid JPEG image header."
                );
                break (
                    u16::from_be_bytes([segment[5], segment[6]]) as u32,
                    u16::from_be_bytes([segment[3], segment[4]]) as u32,
                );
            }
            at += length;
        }
    } else {
        anyhow::bail!("Choose a PNG or JPEG image.");
    };
    anyhow::ensure!(
        width > 0
            && height > 0
            && width <= max_axis
            && height <= max_axis
            && u64::from(width) * u64::from(height) <= max_pixels,
        "{message}"
    );
    Ok(())
}
fn decode_image(encoded: &str) -> Result<Vec<u8>> {
    use base64::Engine;
    anyhow::ensure!(
        encoded.len() <= MAX_IMAGE_BYTES * 4 / 3 + 8,
        "The image is too large (maximum 8 MB)."
    );
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| anyhow::anyhow!("Invalid image."))?;
    anyhow::ensure!(
        bytes.len() <= MAX_IMAGE_BYTES,
        "The image is too large (maximum 8 MB)."
    );
    check_image_dimensions(&bytes)?;
    Ok(bytes)
}
fn ocr_permit() -> Result<tokio::sync::OwnedSemaphorePermit> {
    static IMAGE_GATE: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> =
        std::sync::OnceLock::new();
    image_permit(
        IMAGE_GATE
            .get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(1)))
            .clone(),
    )
}
// Screenshot selection and OCR share the image worker's reservation on every OS.
fn screenshot_permit() -> Result<tokio::sync::OwnedSemaphorePermit> {
    ocr_permit()
}
#[tauri::command]
pub async fn recognize_image(
    window: tauri::WebviewWindow,
    encoded: String,
    language: String,
) -> Result<String, String> {
    if window.label() != "main" {
        return Err("Invalid window.".into());
    }
    if !crate::core::LANGUAGES.contains(&language.as_str()) {
        return Err("Invalid language.".into());
    }
    let permit = ocr_permit().map_err(|e| e.to_string())?;
    let bytes = decode_image(&encoded).map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || {
        // Keep ownership in the worker even if the invoking future is dropped.
        let _permit = permit;
        read_image_text(&bytes, &language).map_err(|e| e.to_string())
    })
    .await
    .map_err(|_| "Image recognition failed.".to_string())?
}
#[cfg(target_os = "windows")]
fn read_image_text(bytes: &[u8], language: &str) -> Result<String> {
    use windows::{
        Graphics::Imaging::BitmapDecoder,
        Media::Ocr::OcrEngine,
        Storage::Streams::{DataWriter, InMemoryRandomAccessStream},
    };
    let _apartment = Apartment::new()?;
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(bytes)?;
    writer.StoreAsync()?.join()?;
    writer.DetachStream()?;
    stream.Seek(0)?;
    let decoder = BitmapDecoder::CreateAsync(&stream)?
        .join()
        .map_err(|_| anyhow::anyhow!("The image could not be read."))?;
    let max = OcrEngine::MaxImageDimension()?;
    anyhow::ensure!(
        decoder.PixelWidth()? > 0
            && decoder.PixelHeight()? > 0
            && decoder.PixelWidth()? <= max
            && decoder.PixelHeight()? <= max,
        "The image dimensions exceed the text recognition limit."
    );
    let bitmap = decoder
        .GetSoftwareBitmapConvertedAsync(
            windows::Graphics::Imaging::BitmapPixelFormat::Bgra8,
            windows::Graphics::Imaging::BitmapAlphaMode::Premultiplied,
        )?
        .join()?;
    recognize_bitmap(bitmap, language)
}
/// The models that read a language. Those for Latin letters cannot read another alphabet:
/// Russian "Привет" came out as "IpMBeT".
#[cfg(target_os = "linux")]
fn ocr_models(language: &str) -> Result<&'static str> {
    Ok(match language.split('-').next().unwrap_or(language) {
        "DE" => "deu",
        "FR" => "fra",
        "CS" => "ces",
        "IT" => "ita",
        "JA" => "jpn",
        "EN" => "eng",
        "RU" | "UK" | "BG" | "EL" | "ZH" | "KO" | "AR" => {
            anyhow::bail!("Text recognition cannot read this language on Linux yet.")
        }
        // Automatic detection: the English model alone reads "Grüße" as "GriiBe".
        _ => "eng+deu+fra+ces+ita+jpn",
    })
}
#[cfg(target_os = "linux")]
fn read_image_text(bytes: &[u8], language: &str) -> Result<String> {
    let timeout = std::time::Duration::from_secs(30);
    let out = ocr_process::run(tesseract(language)?, bytes, timeout, 64 * 1024, &mut || {
        Ok(())
    })?;
    checked_text(&String::from_utf8(out)?)
}
#[cfg(target_os = "linux")]
fn tesseract(language: &str) -> Result<std::process::Command> {
    let lang = ocr_models(language)?;
    let bundled = std::env::current_exe()
        .ok()
        .and_then(|path| bundled_tesseract(&path));
    let mut command = std::process::Command::new(
        bundled
            .as_ref()
            .map(|(binary, _)| binary.as_os_str())
            .unwrap_or_else(|| std::ffi::OsStr::new("tesseract")),
    );
    if let Some((_, data)) = &bundled {
        anyhow::ensure!(
            lang.split('+')
                .all(|lang| data.join(format!("{lang}.traineddata")).is_file()),
            "OCR language data is missing from the AppImage."
        );
        command.arg("--tessdata-dir").arg(data);
    }
    command.args(["stdin", "stdout", "-l", lang]);
    // Several threads wait for each other more than they work: a full screen of text took
    // 44 seconds with two of them and 8 with one.
    command.env("OMP_THREAD_LIMIT", "1");
    Ok(command)
}
/// Reads a page of a document, with the place of each word.
#[cfg(target_os = "linux")]
pub fn read_page(
    picture: &Picture,
    language: &str,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<Lines> {
    let mut command = tesseract(language)?;
    command.args(["--dpi", "200", "-c", "tessedit_create_tsv=1"]);
    let mut image = format!("P5\n{} {}\n255\n", picture.width, picture.height).into_bytes();
    image.extend(&picture.grey);
    let timeout = std::time::Duration::from_secs(120);
    let out = ocr_process::run(command, &image, timeout, 4 * 1024 * 1024, check)?;
    Ok(tesseract_lines(&String::from_utf8(out)?))
}
/// The lines in Tesseract's table of words. It also finds "words" in photos and dirt, but is
/// not sure about them. Lines and borders are read as signs.
#[cfg(target_os = "linux")]
fn tesseract_lines(table: &str) -> Lines {
    const SURE: f32 = 55.;
    let words = table.lines().filter_map(|row| {
        let columns: Vec<&str> = row.split('\t').collect();
        let [
            "5",
            _,
            block,
            paragraph,
            line,
            _,
            left,
            top,
            width,
            height,
            sure,
            text,
        ] = columns[..]
        else {
            return None;
        };
        let number = |text: &str| text.parse::<f32>().ok();
        let (left, top) = (number(left)?, number(top)?);
        let word = Word {
            text: text.trim().to_owned(),
            left,
            top,
            right: left + number(width)?,
            bottom: top + number(height)?,
        };
        let line = [block, paragraph, line].map(str::to_owned);
        (!word.text.is_empty()).then_some((line, number(sure)?, word))
    });
    let words: Vec<_> = words.collect();
    let paragraphs = words.chunk_by(|a, b| a.0[..2] == b.0[..2]);
    let sure = paragraphs.filter(|paragraph| {
        let words = paragraph
            .iter()
            .filter(|w| w.2.text.contains(char::is_alphanumeric));
        let sure: Vec<f32> = words.map(|word| word.1).collect();
        !sure.is_empty() && sure.iter().sum::<f32>() >= SURE * sure.len() as f32
    });
    let lines = sure.flat_map(|paragraph| paragraph.chunk_by(|a, b| a.0 == b.0));
    lines
        .map(|line| line.iter().map(|word| word.2.clone()).collect())
        .collect()
}
#[cfg(target_os = "linux")]
mod area;
#[cfg(target_os = "linux")]
mod ocr_process;
#[cfg(target_os = "linux")]
mod portal;
#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn read_image_text(_bytes: &[u8], _language: &str) -> Result<String> {
    anyhow::bail!("Text recognition is not supported on this system.")
}
#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub fn read_page(
    _picture: &Picture,
    _language: &str,
    _check: &mut dyn FnMut() -> Result<()>,
) -> Result<Lines> {
    anyhow::bail!("Text recognition is not supported on this system.")
}
#[cfg(target_os = "windows")]
mod native;
#[cfg(any(target_os = "windows", test))]
mod selection;

struct CaptureGuard(tauri::WebviewWindow);
impl Drop for CaptureGuard {
    fn drop(&mut self) {
        let _ = self.0.show();
        let _ = self.0.set_focus();
        CAPTURING.store(false, Ordering::Release);
    }
}

#[tauri::command]
pub async fn capture_screenshot(
    window: tauri::WebviewWindow,
    language: String,
    hint: Option<String>,
) -> Result<Option<String>, String> {
    if window.label() != "main" {
        return Err("Invalid window.".into());
    }
    if !crate::core::LANGUAGES.contains(&language.as_str()) {
        return Err("Invalid language.".into());
    }
    if hint.as_ref().is_some_and(|hint| hint.chars().count() > 200) {
        return Err("Invalid drag area.".into());
    }
    if CAPTURING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("A screenshot capture is already running.".into());
    }
    let _guard = CaptureGuard(window.clone());
    let permit = screenshot_permit().map_err(|e| e.to_string())?;
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = (language, hint);
        Err("Screenshot capture is currently available only on Windows.".into())
    }
    #[cfg(target_os = "linux")]
    {
        ocr_models(&language).map_err(|e| e.to_string())?;
        if !portal::permitted(&window.app_handle().config().identifier)
            .await
            .map_err(|e| e.to_string())?
        {
            return Ok(None);
        }
        window.hide().map_err(|e| e.to_string())?;
        tokio::time::sleep(std::time::Duration::from_millis(180)).await;
        let Some(bytes) = portal::snapshot().await.map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let hint = hint.unwrap_or_else(|| "Drag an area · Esc to cancel".into());
        let Some(bytes) = area::select(window.app_handle().clone(), bytes, hint)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(None);
        };
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            read_image_text(&bytes, &language)
                .map(Some)
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())?
    }
    #[cfg(target_os = "windows")]
    {
        window
            .hide()
            .map_err(|_| "The window could not be hidden.")?;
        tokio::time::sleep(std::time::Duration::from_millis(180)).await;
        tokio::task::spawn_blocking(move || {
            // The native worker retains the reservation if its caller is cancelled.
            let _permit = permit;
            windows_capture(
                &language,
                hint.as_deref().unwrap_or("Drag an area · Esc to cancel"),
            )
        })
        .await
        .map_err(|_| "Screenshot capture failed.".to_string())?
        .map_err(|e| e.to_string())
    }
}

#[cfg(target_os = "windows")]
fn windows_capture(language: &str, hint: &str) -> Result<Option<String>> {
    anyhow::ensure!(hint.chars().count() <= 200, "Invalid drag area.");
    let Some(image) = native::select(hint)? else {
        return Ok(None);
    };
    let _apartment = Apartment::new()?;
    recognize(image, language).map(Some)
}
#[cfg(target_os = "windows")]
struct Apartment;
#[cfg(target_os = "windows")]
impl Apartment {
    fn new() -> Result<Self> {
        use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }
            .map_err(|_| anyhow::anyhow!("Windows text recognition could not be initialized."))?;
        Ok(Self)
    }
}
#[cfg(target_os = "windows")]
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            windows::Win32::System::WinRT::RoUninitialize();
        }
    }
}

#[cfg(target_os = "windows")]
fn recognize(image: arboard::ImageData<'_>, language: &str) -> Result<String> {
    use windows::{
        Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
        Media::Ocr::OcrEngine,
        Storage::Streams::DataWriter,
    };
    let max = OcrEngine::MaxImageDimension()? as usize;
    anyhow::ensure!(
        image.width > 0
            && image.height > 0
            && image.width <= max
            && image.height <= max
            && image
                .width
                .checked_mul(image.height)
                .and_then(|p| p.checked_mul(4))
                == Some(image.bytes.len()),
        "The screenshot is too large or invalid. Please select a smaller area."
    );
    let mut bgra = image.bytes.into_owned();
    for pixel in bgra.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    let writer = DataWriter::new()?;
    writer.WriteBytes(&bgra)?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &writer.DetachBuffer()?,
        BitmapPixelFormat::Bgra8,
        image.width as i32,
        image.height as i32,
    )?;
    recognize_bitmap(bitmap, language)
}

#[cfg(target_os = "windows")]
fn recognize_bitmap(
    bitmap: windows::Graphics::Imaging::SoftwareBitmap,
    language: &str,
) -> Result<String> {
    let mut lines = Vec::new();
    for line in recognized(&bitmap, language)?.Lines()? {
        lines.push(line.Text()?.to_string_lossy());
    }
    checked_text(&lines.join("\n"))
}

/// Reads a page of a document, with the place of each word.
#[cfg(target_os = "windows")]
pub fn read_page(
    picture: &Picture,
    language: &str,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<Lines> {
    use windows::{
        Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
        Storage::Streams::DataWriter,
    };
    check()?;
    let _apartment = Apartment::new()?;
    let writer = DataWriter::new()?;
    writer.WriteBytes(&picture.grey)?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &writer.DetachBuffer()?,
        BitmapPixelFormat::Gray8,
        picture.width as i32,
        picture.height as i32,
    )?;
    let mut lines = Vec::new();
    for line in recognized(&bitmap, language)?.Lines()? {
        let mut words = Vec::new();
        for word in line.Words()? {
            let area = word.BoundingRect()?;
            words.push(Word {
                text: word.Text()?.to_string_lossy(),
                left: area.X,
                top: area.Y,
                right: area.X + area.Width,
                bottom: area.Y + area.Height,
            });
        }
        lines.push(words);
    }
    Ok(lines)
}

#[cfg(target_os = "windows")]
fn recognized(
    bitmap: &windows::Graphics::Imaging::SoftwareBitmap,
    language: &str,
) -> Result<windows::Media::Ocr::OcrResult> {
    use anyhow::Context;
    use windows::{Globalization::Language, Media::Ocr::OcrEngine};
    let engine = ocr_language(language).and_then(|code|Language::CreateLanguage(&code.into()).ok()).and_then(|lang|OcrEngine::TryCreateFromLanguage(&lang).ok()).or_else(||OcrEngine::TryCreateFromUserProfileLanguages().ok()).context("No Windows OCR language is installed. Please install a Windows language pack with text recognition.")?;
    engine
        .RecognizeAsync(bitmap)
        .context("Windows text recognition failed.")?
        .join()
        .context("Windows text recognition failed.")
}

#[cfg(target_os = "windows")]
fn ocr_language(code: &str) -> Option<String> {
    if code == "AUTO" {
        return None;
    }
    Some(
        match code {
            "EN" => "en-US",
            "DE" => "de-DE",
            "CS" | "CZ" => "cs-CZ",
            "JA" => "ja-JP",
            "ZH" | "ZH-HANS" => "zh-CN",
            "FR" => "fr-FR",
            "IT" => "it-IT",
            "ES" => "es-ES",
            "PT" => "pt-PT",
            _ => code,
        }
        .into(),
    )
}

#[cfg(any(target_os = "windows", target_os = "linux", test))]
fn checked_text(text: &str) -> Result<String> {
    let text = text.replace("\r\n", "\n").trim().to_string();
    anyhow::ensure!(
        !text.is_empty(),
        "No text was recognized in the screenshot."
    );
    anyhow::ensure!(
        text.chars().count() <= crate::core::MAX_CHARS,
        "The screenshot contains more than 100,000 characters."
    );
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    #[test]
    fn languages_without_a_model_for_their_alphabet_are_refused() {
        for language in crate::core::LANGUAGES {
            let refused = ["RU", "UK", "BG", "EL", "ZH", "KO", "AR"].contains(language);
            assert_eq!(ocr_models(language).is_err(), refused, "{language}");
        }
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn a_page_has_the_lines_that_tesseract_is_sure_of() {
        let row = |line: &str, sure: f32, text: &str| {
            format!("5\t1\t{line}\t1\t10\t20\t30\t12\t{sure}\t{text}\n")
        };
        let table = [
            "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\n".to_owned(),
            "4\t1\t1\t1\t1\t0\t10\t20\t90\t12\t-1\t\n".to_owned(),
            row("1\t1\t1", 96., "Guten"),
            row("1\t1\t1", 90.5, "Tag"),
            row("1\t1\t1", 95., " "),
            // Hard to read, but in the same paragraph as the line before.
            row("1\t1\t2", 20., "Ende.[!Q]"),
            // What it sees in a photo.
            row("2\t1\t1", 31., "ıY"),
            row("3\t1\t1", 95., "|"),
        ];
        let lines = tesseract_lines(&table.concat());
        let texts: Vec<Vec<&str>> = lines
            .iter()
            .map(|line| line.iter().map(|word| word.text.as_str()).collect())
            .collect();
        assert_eq!(texts, [vec!["Guten", "Tag"], vec!["Ende.[!Q]"]]);
        let word = &lines[0][0];
        let sides = [word.left, word.top, word.right, word.bottom];
        assert_eq!(sides, [10., 20., 40., 32.]);
    }
    #[test]
    fn screenshot_and_image_ocr_share_one_reservation_and_release_after_cancel() {
        let permit = ocr_permit().unwrap();
        assert!(
            screenshot_permit().is_err(),
            "image OCR must block screenshot OCR"
        );
        drop(permit);
        let screenshot = screenshot_permit().unwrap();
        assert!(ocr_permit().is_err(), "screenshot OCR must block image OCR");
        // Cancelling the selector, failing native capture, or completing OCR all
        // drop this reservation before another image worker can proceed.
        drop(screenshot);
        assert!(ocr_permit().is_ok());
    }
    #[test]
    fn appimage_ocr_paths_are_relative_to_the_running_binary() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("usr/bin");
        let data = root.path().join("usr/share/open-translate/tessdata");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(bin.join("tesseract"), b"fixture").unwrap();
        let (engine, models) = bundled_tesseract(&bin.join("open-translate")).unwrap();
        assert_eq!(engine, bin.join("tesseract"));
        assert_eq!(models, data);
        assert!(bundled_tesseract(&root.path().join("elsewhere/open-translate")).is_none());
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn automatic_detection_reads_german_umlauts() {
        if std::process::Command::new("tesseract")
            .arg("--version")
            .output()
            .is_err()
        {
            return eprintln!("skipped: tesseract is not installed");
        }
        let image = include_bytes!("../tests/fixtures/ocr-german.png");
        let text = read_image_text(image, "AUTO").unwrap();
        assert!(text.contains("Schöne Grüße aus Köln"), "{text}");
    }
    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        data.extend(width.to_be_bytes());
        data.extend(height.to_be_bytes());
        data.extend([8, 2, 0, 0, 0, 0, 0, 0, 0]);
        data
    }
    #[test]
    fn image_headers_bound_pixels_before_native_decode() {
        assert!(check_image_dimensions(&png(4000, 4000)).is_ok());
        assert!(check_image_dimensions(&png(4001, 4000)).is_err());
        assert!(check_image_dimensions(&png(0, 10)).is_err());
        assert!(check_image_dimensions(&png(16_385, 1)).is_err());
        assert!(check_image_dimensions(&png(u32::MAX, u32::MAX)).is_err());
        assert!(check_image_dimensions(b"\x89PNG\r\n\x1a\nfixture").is_err());
        let jpeg = [
            0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0, 0xff, 0xc0, 0, 11, 8, 0, 20, 0, 30, 1, 1, 0x11, 0,
        ];
        assert!(check_image_dimensions(&jpeg).is_ok());
        for end in 0..jpeg.len() {
            assert!(check_image_dimensions(&jpeg[..end]).is_err());
        }
        let mut oversized = jpeg;
        oversized[13..17].copy_from_slice(&[0xff, 0xff, 0xff, 0xff]);
        assert!(check_image_dimensions(&oversized).is_err());
        let mut invalid_segment = jpeg;
        invalid_segment[4..6].copy_from_slice(&[0, 1]);
        assert!(check_image_dimensions(&invalid_segment).is_err());
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn desktop_snapshot_can_exceed_ocr_crop_budget_but_stays_bounded() {
        let dual_4k = png(7680, 2160);
        assert!(check_snapshot_dimensions(&dual_4k).is_ok());
        assert!(check_image_dimensions(&dual_4k).is_err());
        assert!(check_snapshot_dimensions(&png(16000, 8000)).is_err());
    }
    #[tokio::test]
    async fn image_permit_rejects_overlap_and_releases_on_error() {
        let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let permit = image_permit(gate.clone()).unwrap();
        assert!(image_permit(gate.clone()).is_err());
        let error = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            decode_image("invalid base64")
        })
        .await
        .unwrap();
        assert!(error.is_err());
        assert!(image_permit(gate).is_ok());
    }
    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "Windows image decoder + local OCR on a generated synthetic PNG"]
    fn live_image_ocr() {
        let bytes = std::fs::read(".tools/image-ocr-fixture.png").unwrap();
        let text = read_image_text(&bytes, "EN").unwrap();
        assert!(text.contains("Hello"), "{text}");
        std::fs::write("docs/evidence/image-ocr-live.txt", text).unwrap();
    }
    #[test]
    fn image_input_rejects_nonimages_and_oversize_before_native_decode() {
        use base64::Engine;
        assert!(decode_image("file:///private.png").is_err());
        assert!(
            decode_image(&base64::engine::general_purpose::STANDARD.encode(b"<svg/>")).is_err()
        );
        assert!(decode_image(&"A".repeat(MAX_IMAGE_BYTES * 4 / 3 + 10)).is_err());
        assert!(
            decode_image(&base64::engine::general_purpose::STANDARD.encode(png(100, 100))).is_ok()
        );
    }
    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "interactive native selector; select the synthetic screenshot fixture"]
    fn live_native_selector() {
        use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
        let sequence = unsafe { GetClipboardSequenceNumber() };
        let image = native::select("Drag the test text · Esc to cancel")
            .unwrap()
            .expect("selection required");
        assert_eq!(
            sequence,
            unsafe { GetClipboardSequenceNumber() },
            "capture must not change clipboard"
        );
        let _apartment = Apartment::new().unwrap();
        let text = recognize(image, "EN").unwrap();
        assert!(text.contains("Screenshot test"), "{text}");
        std::fs::write("docs/evidence/native-private-capture.json",serde_json::to_vec_pretty(&serde_json::json!({"date":"2026-10-29","capture":"in-process Win32 GDI and own selector","ocr":"Windows.Media.Ocr","output":text,"clipboard_sequence_unchanged":true,"snipping_tool_invoked":false,"screenshot_file_written":false,"result":"passed"})).unwrap()).unwrap();
    }
    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "local Windows OCR on a generated synthetic bitmap fixture"]
    fn live_local_ocr() {
        let _apartment = Apartment::new().unwrap();
        let mut pixels = std::fs::read(".tools/capture-fixture.bgra").unwrap();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let text = recognize(
            arboard::ImageData {
                width: 1000,
                height: 180,
                bytes: pixels.into(),
            },
            "EN",
        )
        .unwrap();
        assert!(text.contains("Screenshot test"), "{text}");
        std::fs::write("docs/evidence/local-ocr-smoke.json",serde_json::to_vec_pretty(&serde_json::json!({"date":"2026-10-29","engine":"Windows.Media.Ocr","input":"Screenshot test 123 / Hello world","output":text,"network_ocr":false,"result":"passed"})).unwrap()).unwrap();
    }
    #[test]
    fn ocr_text_is_unicode_bounded_without_truncation() {
        assert_eq!(checked_text("  Grüße\r\n世界  ").unwrap(), "Grüße\n世界");
        assert!(checked_text(" \r\n ").is_err());
        assert!(checked_text(&"界".repeat(crate::core::MAX_CHARS)).is_ok());
        assert!(checked_text(&"界".repeat(crate::core::MAX_CHARS + 1)).is_err());
    }
}

#[derive(serde::Serialize)]
pub(crate) struct CaptureFrame {
    encoded: String,
    width: u32,
    height: u32,
    token: String,
    hint: String,
    /// Interface language, so the selection window can translate errors.
    language: String,
}
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(crate) struct CaptureRect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

#[tauri::command]
pub fn capture_area_state(window: tauri::WebviewWindow) -> Result<CaptureFrame, String> {
    if window.label() != "capture-select" {
        return Err("Invalid window.".into());
    }
    #[cfg(target_os = "linux")]
    {
        area::state().map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err("Capture unavailable.".into())
    }
}
#[tauri::command]
pub fn capture_area_finish(
    window: tauri::WebviewWindow,
    token: String,
    region: Option<CaptureRect>,
) -> Result<(), String> {
    if window.label() != "capture-select" {
        return Err("Invalid window.".into());
    }
    #[cfg(target_os = "linux")]
    {
        area::finish(&token, region).map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (token, region);
        Err("Capture unavailable.".into())
    }
}
