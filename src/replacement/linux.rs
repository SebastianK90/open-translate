//! Linux: gives the focus back to the window the text came from and presses Ctrl+V there.
//! X11 allows that directly; Wayland desktops only through their remote desktop portal,
//! which asks once. The selection is checked through PRIMARY, not with Ctrl+C as on Windows:
//! that would interrupt the program running in a terminal.
use super::Target;
use crate::hotkey::linux::keycodes;
use ashpd::desktop::{
    PersistMode,
    remote_desktop::{DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions},
};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use x11rb::{
    connection::Connection,
    protocol::{
        res::{self, ConnectionExt as _},
        xproto::{
            AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, KEY_PRESS_EVENT,
            KEY_RELEASE_EVENT, KeyButMask,
        },
        xtest::ConnectionExt as _,
    },
    rust_connection::RustConnection,
};

const CONTROL: u32 = 0xffe3;
const V: u32 = 0x76;
const NO_FOCUS: &str = "Focus could not be restored to the original window.";

const CHANGED: &str = "The original selection has changed. Select the text again.";

/// Whether this Wayland desktop lets apps send key presses.
static PORTAL: AtomicBool = AtomicBool::new(false);

/// Call after the app has registered with the portal.
pub async fn detect_portal() {
    let types = match RemoteDesktop::new().await {
        Ok(proxy) => proxy.available_device_types().await,
        Err(error) => Err(error),
    };
    let available = types.is_ok_and(|types| types.contains(DeviceType::KEYBOARD));
    PORTAL.store(available, Ordering::SeqCst);
}

pub fn capture() -> Option<Target> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        // Apps cannot see other windows here. The desktop itself returns the focus to the
        // last one when Quick Assist closes.
        return PORTAL
            .load(Ordering::SeqCst)
            .then_some(Target { window: None });
    }
    let x11 = X11::new().ok()?;
    let window = x11.active()?;
    let own = x11.property(window, "_NET_WM_PID", AtomEnum::CARDINAL) == Some(std::process::id());
    (!own).then_some(Target {
        window: Some(window),
    })
}

/// Whether the original text is still selected. Call it while Quick Assist is open, which
/// can then show the reason.
pub fn check(target: Target, original: &str) -> Result<(), String> {
    if let Some(window) = target.window
        && let Ok(x11) = X11::new()
    {
        x11.owns_selection(window)?;
    }
    if selected(original) == Some(false) {
        return Err(CHANGED.into());
    }
    Ok(())
}

pub fn replace(
    target: Target,
    _original: &str,
    text: String,
    current: impl Fn() -> bool,
) -> Result<(), String> {
    crate::clipboard::write_text(text).map_err(|e| e.to_string())?;
    match target.window {
        Some(window) => X11::new()
            .map_err(|e| e.to_string())?
            .paste(window, current),
        None => tauri::async_runtime::block_on(paste_through_portal(current)),
    }
}

/// Whether exactly this text is selected; none when the selection cannot be read.
pub fn selected(text: &str) -> Option<bool> {
    let selection = crate::clipboard::read_selection().ok()?;
    Some(selection.split_whitespace().eq(text.split_whitespace()))
}

/// Waits until no mouse button is held. A window opening while text is being selected takes
/// the mouse away, and the program goes on selecting or loses the selection. X11 only.
pub async fn mouse_released(current: impl Fn() -> bool) {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return;
    }
    let Ok(x11) = X11::new() else { return };
    while x11.held(KeyButMask::BUTTON1) && current() {
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

struct X11 {
    conn: RustConnection,
    root: u32,
}
impl X11 {
    fn new() -> anyhow::Result<Self> {
        let (conn, screen) = x11rb::connect(None)?;
        let root = conn.setup().roots[screen].root;
        Ok(Self { conn, root })
    }
    fn atom(&self, name: &str) -> Option<u32> {
        let cookie = self.conn.intern_atom(false, name.as_bytes()).ok()?;
        Some(cookie.reply().ok()?.atom)
    }
    fn property(&self, window: u32, name: &str, kind: AtomEnum) -> Option<u32> {
        let cookie = self
            .conn
            .get_property(false, window, self.atom(name)?, kind, 0, 1)
            .ok()?;
        cookie.reply().ok()?.value32()?.next()
    }
    fn active(&self) -> Option<u32> {
        self.property(self.root, "_NET_ACTIVE_WINDOW", AtomEnum::WINDOW)
            .filter(|window| *window != x11rb::NONE)
    }
    /// Clipboard tools and virtual machine agents can take over the selection with a copy of
    /// its text. Many programs then drop their own, and pasting would insert, not replace.
    fn owns_selection(&self, window: u32) -> Result<(), String> {
        let owner = || Some(self.conn.get_selection_owner(1).ok()?.reply().ok()?.owner);
        // XIDs of one program differ only in the bits of this mask. PRIMARY is atom 1.
        let program = !self.conn.setup().resource_id_mask;
        match owner() {
            Some(owner) if owner != x11rb::NONE && (owner ^ window) & program != 0 => {
                Err(match self.program_name(owner) {
                    Some(name) if name != env!("CARGO_PKG_NAME") => format!(
                        "The program {name} has taken over the selection, so nothing was replaced."
                    ),
                    _ => CHANGED.into(),
                })
            }
            Some(x11rb::NONE) => Err(CHANGED.into()),
            _ => Ok(()),
        }
    }
    fn program_name(&self, window: u32) -> Option<String> {
        let spec = res::ClientIdSpec {
            client: window,
            mask: res::ClientIdMask::LOCAL_CLIENT_PID,
        };
        let ids = self.conn.res_query_client_ids(&[spec]).ok()?.reply().ok()?;
        let pid = *ids.ids.first()?.value.first()?;
        let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
        Some(name.trim().to_owned())
    }
    fn held(&self, keys: KeyButMask) -> bool {
        self.conn
            .query_pointer(self.root)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some_and(|pointer| u16::from(pointer.mask) & u16::from(keys) != 0)
    }
    fn paste(&self, window: u32, current: impl Fn() -> bool) -> Result<(), String> {
        let modifiers =
            KeyButMask::SHIFT | KeyButMask::CONTROL | KeyButMask::MOD1 | KeyButMask::MOD4;
        if !wait(800, || !self.held(modifiers)) {
            return Err("Release all modifier keys and choose Replace again.".into());
        }
        let activate = || -> Option<()> {
            // Source 2: a request by the user, which window managers do not refuse.
            let kind = self.atom("_NET_ACTIVE_WINDOW")?;
            let event =
                ClientMessageEvent::new(32, window, kind, [2, x11rb::CURRENT_TIME, 0, 0, 0]);
            let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
            self.conn
                .send_event(false, self.root, mask, event)
                .ok()?
                .check()
                .ok()
        };
        activate().ok_or(NO_FOCUS)?;
        if !wait(1000, || self.active() == Some(window)) || !current() {
            return Err(NO_FOCUS.into());
        }
        // The window itself learns about its focus a little later.
        std::thread::sleep(Duration::from_millis(80));
        let press = || -> anyhow::Result<()> {
            let code = |symbol| {
                let codes = keycodes(&self.conn, &[symbol])?;
                codes.first().copied().ok_or(anyhow::anyhow!("No key"))
            };
            let (control, v) = (code(CONTROL)?, code(V)?);
            for (kind, key) in [
                (KEY_PRESS_EVENT, control),
                (KEY_PRESS_EVENT, v),
                (KEY_RELEASE_EVENT, v),
                (KEY_RELEASE_EVENT, control),
            ] {
                self.conn
                    .xtest_fake_input(kind, key, x11rb::CURRENT_TIME, self.root, 0, 0, 0)?
                    .check()?;
            }
            Ok(())
        };
        press().map_err(|e| e.to_string())
    }
}
fn wait(ms: u64, done: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() > Duration::from_millis(ms) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    true
}

/// The portal's proof that the user has allowed this before; it changes with every use.
fn permission_file() -> Option<PathBuf> {
    let storage = crate::core::config::Storage::discover().ok()?;
    Some(storage.config.with_file_name("replace-permission"))
}
async fn paste_through_portal(current: impl Fn() -> bool) -> Result<(), String> {
    let file = permission_file();
    let saved = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok());
    let press = async {
        let proxy = RemoteDesktop::new().await?;
        let session = proxy.create_session(Default::default()).await?;
        let options = SelectDevicesOptions::default()
            .set_devices(DeviceType::KEYBOARD)
            .set_persist_mode(PersistMode::ExplicitlyRevoked)
            .set_restore_token(saved.as_deref());
        proxy.select_devices(&session, options).await?;
        let started = proxy.start(&session, None, Default::default()).await?;
        let started = started.response()?;
        if let (Some(file), Some(token)) = (&file, started.restore_token()) {
            let _ = crate::core::config::atomic_write(file, token.as_bytes());
        }
        // The focus moves from Quick Assist or the desktop's question back to the window.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let allowed = started.devices().contains(DeviceType::KEYBOARD);
        if allowed && current() {
            for (key, state) in [
                (CONTROL, KeyState::Pressed),
                (V, KeyState::Pressed),
                (V, KeyState::Released),
                (CONTROL, KeyState::Released),
            ] {
                proxy
                    .notify_keyboard_keysym(&session, key as i32, state, Default::default())
                    .await?;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // Ends the desktop's sign that an app is in control.
        let _ = session.close().await;
        Ok::<_, ashpd::Error>(allowed)
    };
    match press.await {
        Ok(true) => Ok(()),
        Ok(false) | Err(ashpd::Error::Response(_)) => Err(
            "Replace needs your permission to press Ctrl+V. Please try again or use Copy.".into(),
        ),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use x11rb::protocol::xproto::{CreateWindowAux, WindowClass};

    fn window(x11: &X11) -> u32 {
        let id = x11.conn.generate_id().unwrap();
        let (kind, aux) = (WindowClass::INPUT_ONLY, CreateWindowAux::new());
        x11.conn
            .create_window(0, id, x11.root, 0, 0, 1, 1, 0, kind, 0, &aux)
            .unwrap()
            .check()
            .unwrap();
        id
    }
    fn select(x11: &X11, owner: u32) {
        x11.conn
            .set_selection_owner(owner, 1u32, x11rb::CURRENT_TIME)
            .unwrap()
            .check()
            .unwrap();
    }
    #[test]
    #[ignore = "Requires an X server and takes over its selection"]
    fn only_a_selection_of_the_same_program_is_replaced() {
        let (editor, tool) = (X11::new().unwrap(), X11::new().unwrap());
        let (target, other) = (window(&editor), window(&editor));
        select(&editor, x11rb::NONE);
        assert_eq!(editor.owns_selection(target).unwrap_err(), CHANGED);
        // Programs own the selection through another of their windows.
        select(&editor, other);
        assert!(editor.owns_selection(target).is_ok());
        select(&tool, window(&tool));
        let error = editor.owns_selection(target).unwrap_err();
        assert!(error.contains("has taken over the selection"), "{error}");
    }
}
