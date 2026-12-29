# Desktop notes

How the shortcut, Replace, the tray and the windows behave on each system.

## Shortcut

Click the field **Shortcut for selected text** in Settings and press the combination: Super with any key, Ctrl or Alt with a function key, or two modifiers with a letter, digit or Space. It applies at once. The status line at the bottom of the main window shows the active shortcut, or why it is not available.

- **Windows:** Ctrl+C+C is the default, and another shortcut replaces it. The app lets the program in front copy the selection, which replaces the clipboard contents. Ctrl+Alt is the same as AltGr. With a German keyboard, avoid combinations that type a character, such as Ctrl+Alt+E (€) or Ctrl+Alt+Q (@).
- **Linux:** the app reads the selection itself (PRIMARY) and leaves the clipboard alone. If nothing is selected, it says so. Under Wayland this also depends on the program that holds the selection.
- **GNOME and KDE under Wayland** ask you once to allow the shortcut, and again when you change it. They only accept apps with a menu entry, so the app creates `~/.local/share/applications/dev.local.open-translate.desktop` with its icon and keeps it pointed at the AppImage. An entry you wrote yourself is left alone.
- **Cinnamon under Wayland** offers apps no shortcuts of their own. The app adds the entry "Translate selected text" to Cinnamon's custom shortcuts instead and removes it when you clear the field.
- **Other Wayland desktops** may offer no global shortcuts at all. The app says so; use an X11 session there.

## Replace

**Replace** puts the result in place of the selected text. It leaves the result on the clipboard, returns to the program the text came from and presses Ctrl+V there.

- **Windows and X11 sessions** need nothing else.
- **GNOME and KDE under Wayland** ask once for remote control. In GNOME turn on **Allow Remote Interaction** and choose **Share**, in KDE choose **Approve**. The app opens such a session only for that key press.
- **Cinnamon under Wayland** does not let apps press keys, so Replace stays disabled there. It works in Cinnamon's X11 session.

## Tray

- **Windows and KDE Plasma:** a left click on the tray icon opens the main window; a double click also works. A right click opens the menu.
- **GNOME** shows no tray icons without an extension. The main window opens at the start there, and closing it minimizes it.

## Quick Assist window

Drag any edge or corner to resize it. The title bar shows where it opens: at the pointer, centered or at the last position. The language menu opens above or below, wherever the screen has room.

On KDE under Wayland the app uses XWayland for its windows if it is available, because native Wayland does not let an app place its windows. The shortcut, the selection and screenshots still use Wayland. An explicitly set `GDK_BACKEND` is respected.

To open at the pointer there, the app asks KWin for its position with a temporary script. The script runs once for each call and is removed afterwards; no KWin settings change. If KWin does not answer, Quick Assist opens centered and says so.
