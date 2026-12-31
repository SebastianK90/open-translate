# Test fixtures

- `pdf-positioned-cells.pdf`: synthetic Helvetica table using positioned glyph runs inside TJ text objects. Covers independent translation of headings and descriptions while numeric cells retain their coordinates.
- `pdf-positioned-cid-cells.pdf`: synthetic two-page counterpart with an embedded subset of DejaVu Sans, including an unchanged numeric row. Covers reuse of the original subset font when another cell in the same text object changes.
- `ocr-german.png`: a German sentence with umlauts, set in DejaVu Sans. Covers text recognition without a chosen language.
- `DEJAVU-LICENSE`: license for the subset font in the CID fixture.
- `pdf/`: invented texts for `src/document/pdf/pictures.rs`, which compares their translated pages with the PNG files beside them. Each picture shows the original, a longer text, Cyrillic and Arabic. `rental-chrome.pdf` and `bilingual.pdf` were printed by Chrome from the HTML files, `rental-libreoffice.pdf` was exported by LibreOffice from `rental.html`, `article.pdf` was set by pdfLaTeX from `article.tex`, and `turned.pdf` was written by hand. `without-text.pdf` has a turned and noisy picture of `without-text.html` with hidden text on its first page, and drawn letters on the second one; `without-text.json` has the words that Tesseract found on them.

These files contain synthetic examples only. Private documents used for local comparison are not included.
