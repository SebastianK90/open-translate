//! Select a backend before GTK initialization; keep Wayland portals available.
use gtk::prelude::*;
use std::{
    cell::Cell,
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
};
use tauri::Manager;

/// GNOME shows no tray icons without an extension. The window must then stay reachable.
static NO_TRAY: AtomicBool = AtomicBool::new(false);
pub(super) fn no_tray() -> bool {
    NO_TRAY.load(Ordering::Relaxed)
}
/// Follows the desktop's tray service; without one, `start_in_tray` shows the window.
/// `ready` runs once that is settled: GNOME and KDE ask for permission to use the
/// shortcut, and a window that opens later would cover the question.
pub(super) fn watch_tray(
    app: &tauri::AppHandle,
    start_in_tray: bool,
    ready: impl FnOnce() + 'static,
) {
    let ready = Rc::new(Cell::new(Some(ready)));
    let settled = ready.clone();
    // Without a session bus there is no tray either. `bus_watch_name` would panic then.
    let bus = gtk::gio::bus_get_sync(gtk::gio::BusType::Session, None::<&gtk::gio::Cancellable>);
    match bus {
        Ok(bus) => {
            gtk::gio::bus_watch_name_on_connection(
                &bus,
                "org.kde.StatusNotifierWatcher",
                gtk::gio::BusNameWatcherFlags::NONE,
                move |_, _, _| {
                    NO_TRAY.store(false, Ordering::Relaxed);
                    if let Some(ready) = settled.take() {
                        ready();
                    }
                },
                |_, _| NO_TRAY.store(true, Ordering::Relaxed),
            );
        }
        Err(_) => NO_TRAY.store(true, Ordering::Relaxed),
    }
    // At login, the tray service can start after this app.
    let app = app.clone();
    let wait = if start_in_tray { 5 } else { 1 };
    gtk::glib::timeout_add_seconds_local_once(wait, move || {
        if start_in_tray && no_tray() {
            super::show_main(&app);
        }
        if let Some(ready) = ready.take() {
            ready();
        }
    });
}

pub(super) fn install_quick_placement(
    app: &tauri::AppHandle,
    window: &tauri::WebviewWindow,
) -> tauri::Result<()> {
    let app = app.clone();
    window.with_webview(move |platform| {
        let view = platform.inner();
        if native_language_popover(&view.display()) {
            return;
        }
        if let Some(toplevel) = view
            .toplevel()
            .and_then(|widget| widget.downcast::<gtk::Window>().ok())
        {
            toplevel.connect_map_event(move |_, _| {
                let app = app.clone();
                // GTK/XWayland can restore old geometry while remapping a hidden
                // toplevel. Apply the selected policy after that map completes.
                gtk::glib::idle_add_local_once(move || {
                    if let Some(quick) = app.get_webview_window("quick")
                        && quick.is_visible().unwrap_or(false)
                    {
                        super::position_quick(&app, &quick);
                    }
                });
                gtk::glib::Propagation::Proceed
            });
        }
    })
}

pub(super) fn native_language_popover(display: &gtk::gdk::Display) -> bool {
    display.type_().name().contains("Wayland")
}

pub(super) async fn uses_native_language_popover(
    window: &tauri::WebviewWindow,
) -> Result<bool, String> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    // GTK objects must be inspected on their UI thread. WAYLAND_DISPLAY refers
    // to the desktop session and remains set when this app runs on XWayland.
    window
        .with_webview(move |platform| {
            let _ = sender.send(native_language_popover(&platform.inner().display()));
        })
        .map_err(|error| error.to_string())?;
    receiver.await.map_err(|error| error.to_string())
}

fn prefer_x11(desktop: Option<&str>, wayland: bool, x11: bool, requested: Option<&str>) -> bool {
    wayland
        && x11
        && requested.is_none()
        && desktop.is_some_and(|value| value.split(':').any(|d| d.eq_ignore_ascii_case("KDE")))
}

/// X11 window managers refuse the focus to a window whose last input is older than that of
/// the active one, which `set_focus` runs into. The current time makes it a new request.
pub(super) fn focus(window: &tauri::WebviewWindow) {
    let owner = window.clone();
    let _ = window.run_on_main_thread(move || {
        let Ok(gtk) = owner.gtk_window() else { return };
        match gtk.window().and_downcast::<gdkx11::X11Window>() {
            Some(x11) => gtk.present_with_time(gdkx11::x11_get_server_time(&x11)),
            None => gtk.present(),
        }
    });
}

/// Whether to keep WebKit from handing its pictures to the X server as GPU buffers. In a
/// plain X11 session with DRI3 the window can keep showing an old picture: tabs and the menu
/// react, but nothing is seen of it (Linux Mint). A variable set by the user wins.
fn avoid_gpu_buffers(wayland: bool, requested: bool) -> bool {
    !wayland && !requested
}

pub(super) fn configure() {
    const GPU_BUFFERS_OFF: &str = "WEBKIT_DISABLE_DMABUF_RENDERER";
    if avoid_gpu_buffers(
        std::env::var_os("WAYLAND_DISPLAY").is_some(),
        std::env::var_os(GPU_BUFFERS_OFF).is_some(),
    ) {
        // SAFETY: runs first in `run`, before any other thread exists.
        unsafe { std::env::set_var(GPU_BUFFERS_OFF, "1") };
    }
    if prefer_x11(
        std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref(),
        std::env::var_os("WAYLAND_DISPLAY").is_some(),
        std::env::var_os("DISPLAY").is_some(),
        std::env::var("GDK_BACKEND").ok().as_deref(),
    ) && x11rb::connect(None).is_ok()
    {
        // GTK toplevel placement and global pointer coordinates require X11.
        // Do not clear WAYLAND_DISPLAY: selection, hotkey and capture portals
        // still belong to the user's Wayland desktop session.
        gtk::gdk::set_allowed_backends("x11");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_buffers_are_avoided_in_plain_x11_sessions_only() {
        assert!(avoid_gpu_buffers(false, false));
        assert!(!avoid_gpu_buffers(true, false));
        assert!(!avoid_gpu_buffers(false, true));
    }

    #[test]
    fn glib_string_variant_iterator_handles_both_directions_and_unicode() {
        // Guards against a return of RUSTSEC-2024-0429 (fixed upstream since GLib 0.20).
        let values = ["", "Grüße", "日本語", "middle", "last"];
        let variant = values.to_variant();
        assert_eq!(
            variant.array_iter_str().unwrap().collect::<Vec<_>>(),
            values
        );
        let mut iter = variant.array_iter_str().unwrap();
        assert_eq!(iter.next(), Some(""));
        assert_eq!(iter.next_back(), Some("last"));
        assert_eq!(iter.nth(1), Some("日本語"));
        assert_eq!(iter.next_back(), Some("middle"));
        assert_eq!(iter.next(), None);
        assert_eq!(
            variant.array_iter_str().unwrap().nth_back(1),
            Some("middle")
        );
        assert_eq!(variant.array_iter_str().unwrap().last(), Some("last"));
        let empty = Vec::<String>::new().to_variant();
        assert_eq!(empty.array_iter_str().unwrap().next(), None);
    }

    #[test]
    fn kde_wayland_uses_xwayland_for_global_window_placement() {
        assert!(prefer_x11(Some("KDE"), true, true, None));
        assert!(prefer_x11(Some("KDE:PLASMA"), true, true, None));
    }

    #[test]
    fn other_desktops_and_explicit_backends_are_preserved() {
        assert!(!prefer_x11(Some("GNOME"), true, true, None));
        assert!(!prefer_x11(Some("KDE"), true, false, None));
        assert!(!prefer_x11(Some("KDE"), false, true, None));
        assert!(!prefer_x11(Some("KDE"), true, true, Some("wayland")));
    }

    #[test]
    #[ignore = "Requires a KDE Wayland session with XWayland and no explicit GDK_BACKEND"]
    fn native_xwayland_window_can_restore_and_apply_pointer_position() {
        use gtk::prelude::*;
        configure();
        gtk::init().expect("GTK display");
        let display = gtk::gdk::Display::default().expect("Default display");
        assert!(
            display.type_().name().contains("X11"),
            "Expected XWayland backend"
        );
        assert!(
            !native_language_popover(&display),
            "XWayland must use the independently positioned language window, even in a Wayland desktop session"
        );
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_title("Open Translate placement regression fixture");
        window.set_decorated(false);
        window.set_default_size(492, 292);
        let settle = || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(400);
            while std::time::Instant::now() < deadline {
                while gtk::events_pending() {
                    gtk::main_iteration_do(false);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        window.show_all();
        settle();
        window.move_(160, 120);
        settle();
        let saved = window.position();
        assert_eq!(saved, (160, 120));
        window.hide();
        window.show_all();
        window.move_(saved.0, saved.1);
        settle();
        assert_eq!(window.position(), saved, "Restore must survive hide/show");
        let (_, x, y) = display
            .default_seat()
            .unwrap()
            .pointer()
            .unwrap()
            .position();
        // Match Quick Assist's pointer offset and work-area clamp.
        let area = display.monitor_at_point(x, y).unwrap().workarea();
        let expected = crate::core::placement::place_quick(
            crate::core::config::QuickPositionPolicy::MouseCursor,
            Some(crate::core::config::SavedPosition {
                x: x + 12,
                y: y + 12,
            }),
            crate::core::placement::WorkArea {
                x: area.x(),
                y: area.y(),
                width: area.width() as u32,
                height: area.height() as u32,
            },
            (492, 292),
        );
        window.move_(expected.x, expected.y);
        settle();
        assert_eq!(window.position(), (expected.x, expected.y));
        window.close();
    }
}
