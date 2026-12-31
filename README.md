<img src="assets/icon.png" alt="" width="96">

# Open Translate

A desktop translator for **Windows** and **Linux**. It translates text, images, PDF, Word and PowerPoint files, and text you select in other programs. You choose the translation service, and you can start without an account or a key.

![Main window with an English text and its Spanish translation](docs/images/main-window.png)

Open Translate is an independent project. It is not affiliated with or endorsed by DeepL, Google or Microsoft.

## What it does

- **Text:** translates between 30 languages, with alternatives for single words and a dictionary.
- **Write:** improves a text in its own language, in nine languages and several styles.
- **Quick Assist:** select text in any program and press a shortcut. The translation opens in a small window, where you can copy it or put it in place of the original.
- **Images and screenshots:** the text is read on your computer and then translated.
- **Documents:** PDF, DOCX and PPTX files of up to 32 MB keep their layout. The text of scanned PDFs is recognized on your computer.
- **More:** reading aloud, a history with favorites, light and dark themes, and an interface in English, German, Czech, French, Japanese, Italian, Turkish and Spanish.

<img src="docs/images/quick-assist.png" alt="Quick Assist with a translated sentence and the buttons Copy, Open in editor and Replace" width="560">

## Download

Get the file for your system from [Releases](https://github.com/SebastianK90/open-translate/releases). There is no installer: the app is this one file.

| System | File | Requirements |
| --- | --- | --- |
| Windows 10 or 11, x64 | `Open-Translate-Windows-x86_64.exe` | [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/), included in Windows 11 |
| Linux, x64 | `Open-Translate-Linux-x86_64.AppImage` | glibc 2.35 or newer, such as Ubuntu 22.04, Linux Mint 21 or Debian 12, and FUSE |

- **Windows:** the EXE is not signed, so Windows may warn you before the first start.
- **Linux:** make the file executable first, in its properties or with `chmod +x`. Without FUSE, start it with `APPIMAGE_EXTRACT_AND_RUN=1`.
- `SHA256SUMS.txt` in each release has the checksums of both files.

## First start

1. **The app starts in the tray.** Open the main window with a left click on the tray icon, or from its menu. GNOME shows no tray icons without an extension, so the main window opens there. To always see the main window, turn off **Start in tray** in Settings; it applies from the next start.
2. **The interface uses the language of your system**, or English if it does not have it. To change it, open the menu (☰), then **Settings** → **General** → **Interface language**.
3. **You can translate at once.** The app starts with the experimental DeepL web service, which needs no key. You can choose another service in Settings.

Closing the main window hides it in the tray. To exit, use **Quit** in the tray menu or the app menu.

## Translation services

Text, Write and documents each have their own service in Settings:

| Service | Text | Write | Documents | Key |
| --- | --- | --- | --- | --- |
| DeepL web (experimental) | yes | yes | yes | none |
| DeepL API | yes | yes, if your plan includes it | yes | DeepL API key, free or paid |
| Google Cloud Translation (Basic, v2) | yes | no | yes | Google Cloud API key with the Cloud Translation API enabled |
| Google Gemini | yes, up to 15,000 characters | yes | no | Google AI Studio API key |
| Azure Translator | yes | no | yes | Key of a Translator resource, plus its region unless it is global |

- **DeepL web** is not an official interface. DeepL can refuse requests or change it at any time.
- **Google Cloud Translation** charges by character. At the time of writing, the first 500,000 characters per month are free ([pricing](https://cloud.google.com/translate/pricing)).
- **Gemini** is an AI model and can occasionally change the meaning. The model is a setting (default `gemini-3.5-flash-lite`). The free tier has low limits, and its terms differ by region.
- **Azure Translator** includes 2 million characters per month in its free tier F0 at the time of writing ([pricing](https://azure.microsoft.com/en-us/pricing/details/translator/)). With a European region other than Switzerland, the app uses Microsoft's European endpoint.

Keys are kept in the credential store of the operating system, never in a file of the app.

## Quick Assist shortcut

| System | Default |
| --- | --- |
| Windows | Hold Ctrl and press C twice (**Ctrl+C+C**) |
| Linux | **Ctrl+Alt+D** |

You can set another shortcut in Settings. On Linux it works in X11 sessions, and under Wayland in GNOME 48 or newer, KDE Plasma and Cinnamon 6.8 or newer. The status line of the main window shows whether it is active.

How permissions, **Replace** and window positions work on each desktop is described in [Desktop notes](docs/DESKTOPS.md).

## Limits

- **PDF:** signed files and nested forms are not translated. Pages without text, such as scanned ones and those with drawn letters ("Microsoft Print to PDF"), go through the text recognition: it takes a few seconds per page, can misread a word, and leaves out the numbers of footnotes and text that stands on its side. A long translation has to fit in the space of the original; if it cannot stay readable, the file is rejected. Tables keep their columns but are not laid out again.
- **PDF in Chinese, Japanese or Korean:** Linux needs the font Noto Sans CJK (`sudo apt install fonts-noto-cjk` or `sudo pacman -S noto-fonts-cjk`). The app tells you before the translation if it is missing.
- **PDF in Arabic:** the text has joined letters and no vowel marks. Columns stay in their order.
- **Word and PowerPoint:** the result also depends on the fonts and the program that opens it.
- **Text in images and scanned PDFs:** Linux reads English, German, French, Czech, Italian and Japanese. Windows reads the languages whose text recognition is installed.

## Privacy

Images and documents are read on your computer. The text in them goes to the translation service you chose. Two features use other services: reading aloud sends the text to Microsoft, and alternatives and the dictionary use DeepL's web service, whichever service translates. The history stays on your computer, unencrypted, and can be turned off.

Details are in [Data handling](docs/PRIVACY.md).

## Problems

Please [open an issue](https://github.com/SebastianK90/open-translate/issues) with your system and the version of the app, but without private texts or keys.

To see what a service answered, start the app from a terminal with `OPEN_TRANSLATE_DEBUG=1`. It prints the status and the first 4,000 characters of each response. This includes translated text but never the key.

## Development

The app is built with Rust and Tauri 2. See [build and verification](docs/BUILD.md), [architecture](docs/ARCHITECTURE.md), [contributing](CONTRIBUTING.md) and [security reporting](SECURITY.md).

CI builds and tests every push on Windows and Linux. Raising the version on `main` publishes a release.

## License

The code of this project is under the [MIT License](LICENSE). Third-party code, fonts and components keep their own licenses, see [third-party notices](docs/THIRD_PARTY.md). The translation and speech services have their own terms.
