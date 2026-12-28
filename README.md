<img src="assets/icon.png" alt="" width="96">

# Open Translate

Independent desktop translation client for **Windows x64** and **Linux x64**, built with Rust and Tauri 2. The interface supports English, German, Czech, French, Japanese, Italian, Turkish and Spanish. This project is not affiliated with or endorsed by DeepL, Google or Microsoft.

It was called DeepL Client up to version 0.1.51 ([old repository](https://github.com/SebastianK90/DeepL-Client)); settings, history and API keys of that version are copied on the first start.

## Features

- Translation through the DeepL API (any plan; the key selects the free or paid server), an experimental DeepL web provider, Google Cloud Translation (Basic), Google Gemini or Azure Translator.
- Write mode through DeepL or Gemini, contextual alternatives and dictionary lookup.
- Resizable Quick Assist with a searchable language menu, copy and edit actions.
- Local image OCR, screenshot area selection and file drag and drop.
- PDF, DOCX and PPTX translation with local document parsing.
- Microsoft Edge text-to-speech, history, favorites, tray controls and light/dark themes.

**Privacy:** OCR and document parsing run locally. Translation sends extracted text to the selected provider; speech sends text to Microsoft. Alternatives/dictionary features use DeepL's interactive web service even when API translation is selected. See [data handling](docs/PRIVACY.md).

## Getting started

Download the Windows EXE or Linux AppImage from [Releases](https://github.com/SebastianK90/open-translate/releases), or build from source using the [Windows and Linux instructions](docs/BUILD.md). Windows builds use MSVC and embed the WebView2 loader and C runtime; the **Microsoft Edge WebView2 Runtime** must still be installed on the system.

**The app starts in the tray by default.** Open the main window from the tray menu. Disable **Start in tray** in Settings to show the main window on future launches. The preference takes effect on the next application start.

The app starts with the experimental DeepL web provider, which needs no key. Choose another provider in Settings, where every change is saved at once. Official API translation requires your own DeepL API key, stored in the operating system's credential store. The experimental web provider requires no API key but uses an undocumented service interface and may stop working. Write availability depends on the selected service and account permissions.

Text translation, Write and documents each have their own service setting:

| Service | Text | Write | Documents | Key |
| --- | --- | --- | --- | --- |
| DeepL API | yes | yes (plan permitting) | yes | DeepL API key |
| DeepL web (experimental) | yes | yes | yes | none |
| Google Cloud Translation (Basic, v2) | yes | no | yes | Google Cloud API key with the Cloud Translation API enabled |
| Google Gemini | yes, up to 15,000 characters | yes | no | Google AI Studio API key |
| Azure Translator | yes | no | yes | Key of a Translator resource, plus its region unless it is global |

Google prices Cloud Translation by character; at the time of writing the first 500,000 characters per month are free (see [Cloud Translation pricing](https://cloud.google.com/translate/pricing)). Gemini translates and rewrites by instruction: the model name is a setting (default `gemini-3.5-flash-lite`), free-tier limits are low, and an AI model can occasionally change meaning. Google's terms for unpaid Gemini use differ by region; check them before using it for others. Azure Translator's free tier F0 includes 2 million characters per month at the time of writing (see [Azure Translator pricing](https://azure.microsoft.com/en-us/pricing/details/translator/)); with a European region other than Switzerland the app uses Microsoft's European endpoint. Each key is stored separately in the operating system's credential store.

To see what a service answered, start the app from a terminal with `OPEN_TRANSLATE_DEBUG=1`: each response's status and first 4,000 characters are printed there. Responses contain the translated text but never the key.

Quick Assist shortcuts:

| Desktop | Shortcut and behavior |
| --- | --- |
| Windows | Select text, hold Ctrl and press C twice (**Ctrl+C+C**). Uses clipboard text. This is the default, and another shortcut from Settings replaces it. |
| Linux: X11 (such as Cinnamon on Linux Mint), and GNOME 48+, KDE Plasma and Cinnamon 6.8 under Wayland | Select text and press the shortcut from Settings (**Shortcut for selected text**). The default is **Ctrl+Alt+D**. |

Click the field in Settings and press the combination: Super with any key, Ctrl or Alt with a function key, or two modifiers with a letter, digit or Space. It applies at once. The status line at the bottom of the main window shows the active shortcut, or why it is not available.

- **GNOME and KDE under Wayland** ask you once to allow the shortcut, and again when you change it. They only accept apps with a menu entry, so the app creates `~/.local/share/applications/dev.local.open-translate.desktop` with its icon and keeps it pointed at the AppImage. An entry you wrote yourself is left alone.
- **Cinnamon under Wayland** offers apps no shortcuts of their own. The app adds the entry "Translate selected text" to Cinnamon's custom shortcuts instead and removes it when you clear the field.
- **Other Wayland desktops** may offer no global shortcuts at all. The app says so; use an X11 session there.
- **Linux** reads the selection itself (PRIMARY); a missing selection produces a message. **Windows** has no such buffer: the app lets the program in front copy the selection, which replaces the clipboard contents.
- **Replace** puts the result in place of the selected text. It leaves the result on the clipboard, returns to the program the text came from and presses Ctrl+V there. X11 sessions need nothing else. Under Wayland, GNOME and KDE ask once for remote control: in GNOME turn on **Allow Remote Interaction** and choose **Share**, in KDE choose **Approve**. The app opens such a session only for that key press. Cinnamon does not let apps press keys under Wayland, so Replace stays disabled there; it works in Cinnamon's X11 session.
- On Windows, Ctrl+Alt is the same as AltGr. With a German keyboard, avoid combinations that type a character, such as Ctrl+Alt+E (€) or Ctrl+Alt+Q (@).

Wayland behavior depends on the compositor, portal and source application's selection support. On Windows and KDE Plasma, left-clicking the tray icon opens the main window; double-clicking also works. Right-click for the tray menu. Closing the main window hides it in the tray; use Quit in the tray or in the app menu to exit. GNOME shows no tray icons without an extension: there the main window opens at the start, and closing it minimizes it.

Resize Quick Assist using any edge or corner, including the grip at the bottom right. Its title bar shows the selected placement policy: pointer, centered, or remembered position. The language menu opens above or below according to available screen space, keeping its search field next to Quick Assist.

On KDE Wayland with XWayland available, the app uses the X11 window backend so Quick Assist can remember its position and open near the pointer. The desktop session, selection shortcut and screenshot integration still use Wayland. An explicitly set `GDK_BACKEND` is respected; native Wayland does not support these global window-placement features.

Pointer placement on KDE Wayland reads the compositor's current cursor through a temporary KWin script and converts the selected output's coordinates to the app's window coordinates. The query runs once per invocation and is removed afterward; no KWin settings are installed. If the query is unavailable, Quick Assist opens centered and reports the fallback.

## Document limitations

PDF translation preserves independently positioned cells and keeps numeric values in their original columns. It does not implement complete table reflow. Long translations are fitted within the original space or rejected if they cannot fit readably. Scanned-image PDFs and nested Form XObjects are not supported by the PDF translation path; signed PDFs are rejected. Image OCR is available separately. Office layout also depends on the fonts and application used to open the result. Translations of a PDF into Chinese, Japanese or Korean use the fonts of Windows. On Linux they need Noto Sans CJK (`sudo apt install fonts-noto-cjk` or `sudo pacman -S noto-fonts-cjk`); the app says so before the translation if it is missing. Arabic text in a PDF is written with joined letters and without vowel marks. In PDFs, Word and PowerPoint files it goes from right to left, while the columns of a table or page stay in their order.

## Development

See [build and verification](docs/BUILD.md), [architecture](docs/ARCHITECTURE.md), [contributing](CONTRIBUTING.md) and [security reporting](SECURITY.md). CI builds Windows and Linux artifacts without publishing a release. Native Windows GUI checks are separate from Wine-based runtime checks.

Local build caches, user data, private documents, screenshots, historical audit evidence and proprietary application analysis excerpts are excluded from the source distribution.

## License

Original project code is licensed under the [MIT License](LICENSE). Third-party code, fonts and runtime components retain their own licenses; see [third-party notices](docs/THIRD_PARTY.md). DeepL and Microsoft services remain subject to their own terms.
