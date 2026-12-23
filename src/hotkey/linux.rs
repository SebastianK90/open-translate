use super::{DoubleCopy, IN_USE, NO_SHORTCUT, Shortcut, failed};
use ashpd::desktop::{
    ResponseError, Session,
    global_shortcuts::{GlobalShortcuts, NewShortcut},
};
use futures_util::StreamExt;
use std::{sync::Arc, time::Duration};
use tauri::AppHandle;
use tokio::sync::watch;
use x11rb::{
    connection::Connection,
    errors::ReplyError,
    protocol::{
        Event,
        xinput::{self, ConnectionExt as _},
        xproto::{ConnectionExt as _, GrabMode, ModMask},
    },
    rust_connection::RustConnection,
};

const NO_KEY: &str = "Shortcut unavailable: The desktop assigned no key, usually because another program has it. Choose another key combination, or assign one in the desktop's shortcut settings.";

type Setting = watch::Receiver<Option<Shortcut>>;

pub fn start(app: AppHandle, ms: u64, shortcut: Setting) {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        tauri::async_runtime::spawn(async move {
            if let Err(e) = portal(&app, shortcut).await {
                failed(&app, &format!("Shortcut unavailable: {e}"));
            }
        });
    } else {
        std::thread::spawn(move || {
            if let Err(e) = x11(&app, ms, shortcut) {
                crate::ui::set_hotkey_status(&app, &format!("X11 shortcut unavailable: {e}"));
            }
        });
    }
}

/// Portals identify an app by its desktop entry. Register on ashpd's shared D-Bus
/// connection before its first portal call: directly launched AppImages have no app ID.
async fn register(app: &AppHandle) -> anyhow::Result<()> {
    let id = app.config().identifier.as_str();
    let created = super::desktop_entry::install(id).unwrap_or_else(|error| {
        eprintln!("Desktop entry could not be written: {error:#}");
        false
    });
    // The portal notices a new entry with some delay.
    for _ in 0..if created { 20 } else { 0 } {
        if ashpd::register_host_app(id.try_into()?).await.is_ok() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Ok(ashpd::register_host_app(id.try_into()?).await?)
}

async fn portal(app: &AppHandle, mut setting: Setting) -> anyhow::Result<()> {
    if let Err(error) = register(app).await {
        // Older portals may lack Registry, or a desktop launcher may already
        // have associated this connection. Still attempt the shortcut session.
        eprintln!("Portal app ID could not be registered: {error}");
    }
    crate::replacement::detect_portal().await;
    let proxy = GlobalShortcuts::new().await;
    if proxy.is_err() && super::cinnamon::running() {
        return super::cinnamon::run(app, &mut setting, description(app)).await;
    }
    let proxy = proxy.map_err(|error| {
        eprintln!("Portal: {error}");
        anyhow::anyhow!("This desktop offers no global shortcuts to apps under Wayland. Sign in to an X11 session, or paste the clipboard into the window.")
    })?;
    let mut activated = proxy.receive_activated().await?;
    // KDE still reserves Ctrl+Alt+D for DeepL Client, this app's former name.
    kde(
        "/component/dev_local_deepl_client",
        "org.kde.kglobalaccel.Component",
        "cleanUp",
        &(),
    )
    .await;
    loop {
        let shortcut = setting.borrow_and_update().clone();
        let mut session = None;
        // Desktops keep an approved key per ID, so another key needs another ID.
        let mut id = String::new();
        match shortcut {
            None => crate::ui::set_hotkey_status(app, NO_SHORTCUT),
            Some(shortcut) => {
                id = format!("quick-translate-{shortcut}").to_lowercase();
                let mut bound = bind(app, &proxy, &id, &shortcut).await;
                if bound.as_ref().is_ok_and(|(_, trigger)| trigger.is_empty())
                    // KDE remembers an empty key after a declined request. Forget it to be asked again.
                    && kde(
                        "/kglobalaccel",
                        "org.kde.KGlobalAccel",
                        "unregister",
                        &(app.config().identifier.as_str(), id.as_str()),
                    )
                    .await
                {
                    if let Ok((session, _)) = &bound {
                        let _ = session.close().await;
                    }
                    bound = bind(app, &proxy, &id, &shortcut).await;
                }
                match bound {
                    Ok((bound, trigger)) => {
                        // The session stays open without a key: one assigned in the
                        // desktop's settings later works at once.
                        session = Some(bound);
                        if trigger.is_empty() {
                            failed(app, NO_KEY);
                        } else {
                            crate::ui::set_hotkey_status(
                                app,
                                &format!("Shortcut active: {trigger}"),
                            );
                        }
                    }
                    Err(error) => failed(app, &format!("Shortcut unavailable: {error}")),
                }
            }
        }
        loop {
            tokio::select! {
                changed = setting.changed() => {
                    changed?;
                    break;
                }
                event = activated.next() => match event {
                    Some(event) if event.shortcut_id() == id => {
                        crate::ui::quick_from_selection(app.clone());
                    }
                    Some(_) => (),
                    None => anyhow::bail!("The connection to the desktop portal was lost."),
                },
            }
        }
        if let Some(session) = session {
            let _ = session.close().await;
        }
    }
}

fn description(app: &AppHandle) -> &'static str {
    use crate::core::native_text::{NativeText, native_text};
    native_text(&crate::ui::ui_language(app), NativeText::TranslateSelection)
}

/// One call to KDE's shortcut service; false on other desktops.
async fn kde(
    path: &str,
    interface: &str,
    method: &str,
    arguments: &(impl serde::Serialize + ashpd::zbus::zvariant::DynamicType),
) -> bool {
    if !std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| desktop.contains("KDE")) {
        return false;
    }
    let Ok(connection) = ashpd::zbus::Connection::session().await else {
        return false;
    };
    let service = Some("org.kde.kglobalaccel");
    connection
        .call_method(service, path, Some(interface), method, arguments)
        .await
        .is_ok()
}

async fn bind(
    app: &AppHandle,
    proxy: &GlobalShortcuts,
    id: &str,
    shortcut: &Shortcut,
) -> anyhow::Result<(Session<GlobalShortcuts>, String)> {
    let session = proxy.create_session(Default::default()).await?;
    let trigger = shortcut.portal_trigger();
    let request = NewShortcut::new(id, description(app)).preferred_trigger(trigger.as_str());
    let bound = proxy
        .bind_shortcuts(&session, &[request], None, Default::default())
        .await?
        .response();
    let bound = match bound {
        Ok(bound) => bound.shortcuts().to_vec(),
        // GNOME 48 answers with an error although the shortcut was added.
        Err(ashpd::Error::Response(ResponseError::Other)) => {
            let list = proxy.list_shortcuts(&session, Default::default()).await?;
            list.response()?.shortcuts().to_vec()
        }
        Err(error) => return Err(error.into()),
    };
    let trigger = bound
        .iter()
        .find(|bound| bound.id() == id)
        .map(|bound| readable(bound.trigger_description()))
        .unwrap_or_default();
    Ok((session, trigger))
}

/// KDE reports "Ctrl+Alt+D", GNOME a sentence with "<Control><Alt>d".
fn readable(trigger: &str) -> String {
    let Some(start) = trigger.find('<') else {
        return trigger.into();
    };
    trigger[start..]
        .replace("<Control>", "Ctrl+")
        .replace('<', "")
        .replace('>', "+")
}

/// All keys of the current layout that carry one of the symbols.
pub fn keycodes(conn: &RustConnection, symbols: &[u32]) -> Result<Vec<u8>, ReplyError> {
    let setup = conn.setup();
    let mapping = conn
        .get_keyboard_mapping(setup.min_keycode, setup.max_keycode - setup.min_keycode + 1)?
        .reply()?;
    Ok(mapping
        .keysyms
        .chunks(usize::from(mapping.keysyms_per_keycode).max(1))
        .zip(setup.min_keycode..=setup.max_keycode)
        .filter(|(keysyms, _)| symbols.iter().any(|symbol| keysyms.contains(symbol)))
        .map(|(_, code)| code)
        .collect())
}

/// Replaces this app's key grab; returns whether the combination was free. Desktops such
/// as Cinnamon grab through XInput 2, and only grabs of the same kind notice each other.
fn grab(conn: &RustConnection, root: u32, shortcut: Option<&Shortcut>) -> Result<bool, ReplyError> {
    const ANY_KEY: u32 = 0;
    let keyboard: u16 = xinput::Device::ALL_MASTER.into();
    let release = || -> Result<(), ReplyError> {
        let any = [xinput::ModifierMask::ANY.into()];
        conn.xinput_xi_passive_ungrab_device(
            root,
            ANY_KEY,
            keyboard,
            xinput::GrabType::KEYCODE,
            &any,
        )?
        .check()
    };
    release()?;
    let Some(shortcut) = shortcut else {
        return Ok(true);
    };
    let mut held = 0;
    for (down, mask) in [
        (shortcut.ctrl, ModMask::CONTROL),
        (shortcut.alt, ModMask::M1),
        (shortcut.shift, ModMask::SHIFT),
        (shortcut.logo, ModMask::M4),
    ] {
        if down {
            held |= u32::from(mask);
        }
    }
    // Num Lock and Caps Lock must not make a difference.
    let (caps, num) = (u32::from(ModMask::LOCK), u32::from(ModMask::M2));
    let modifiers = [held, held | caps, held | num, held | caps | num];
    let events = [u32::from(
        xinput::XIEventMask::KEY_PRESS | xinput::XIEventMask::KEY_RELEASE,
    )];
    for code in keycodes(conn, &[shortcut.keysym()])? {
        let taken = conn
            .xinput_xi_passive_grab_device(
                x11rb::CURRENT_TIME,
                root,
                x11rb::NONE,
                code.into(),
                keyboard,
                xinput::GrabType::KEYCODE,
                xinput::GrabMode22::ASYNC,
                GrabMode::ASYNC,
                xinput::GrabOwner::NO_OWNER,
                &events,
                &modifiers,
            )?
            .reply()?;
        if !taken.modifiers.is_empty() {
            release()?;
            return Ok(false);
        }
    }
    Ok(true)
}

fn x11(app: &AppHandle, ms: u64, mut setting: Setting) -> anyhow::Result<()> {
    let (conn, screen) = x11rb::connect(None)?;
    let conn = Arc::new(conn);
    // Before 2.1, key releases during another program's grab were lost and keys seemed stuck.
    conn.xinput_xi_query_version(2, 2)?.reply()?;
    let root = conn.setup().roots[screen].root;
    conn.xinput_xi_select_events(
        root,
        &[xinput::EventMask {
            deviceid: xinput::Device::ALL_MASTER.into(),
            mask: vec![xinput::XIEventMask::RAW_KEY_PRESS | xinput::XIEventMask::RAW_KEY_RELEASE],
        }],
    )?
    .check()?;
    conn.flush()?;
    let c_codes = keycodes(&conn, &[0x63])?;
    let ctrl_codes = keycodes(&conn, &[0xffe3, 0xffe4])?;
    tauri::async_runtime::spawn({
        let (app, conn) = (app.clone(), conn.clone());
        async move {
            if super::cinnamon::forget() {
                // Cinnamon needs a moment to release the key.
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            loop {
                let shortcut = setting.borrow_and_update().clone();
                let double_copy = format!("Ctrl+C+C · {ms} ms (X11)");
                let status = match &shortcut {
                    Some(shortcut) => format!("{double_copy} · {shortcut}"),
                    None => double_copy,
                };
                match grab(&conn, root, shortcut.as_ref()) {
                    Ok(true) => crate::ui::set_hotkey_status(&app, &status),
                    Ok(false) => failed(&app, IN_USE),
                    Err(error) => failed(&app, &format!("Shortcut unavailable: {error}")),
                }
                if setting.changed().await.is_err() {
                    return;
                }
            }
        }
    });
    let mut pressed = std::collections::HashSet::new();
    let mut detector = DoubleCopy::new(ms);
    loop {
        let (key, down) = match conn.wait_for_event()? {
            Event::XinputRawKeyPress(e) => (e.detail, true),
            Event::XinputRawKeyRelease(e) => (e.detail, false),
            // These come from the grab only; the raw events above cover all keys.
            Event::XinputKeyPress(e) => {
                if !e.flags.contains(xinput::KeyEventFlags::KEY_REPEAT) {
                    crate::ui::quick_from_selection(app.clone());
                }
                continue;
            }
            _ => continue,
        };
        let key = key as u8;
        if down {
            pressed.insert(key);
        } else {
            pressed.remove(&key);
        }
        if ctrl_codes.contains(&key) {
            if !down {
                detector.reset();
            }
            continue;
        }
        if detector.event(
            c_codes.contains(&key),
            down,
            ctrl_codes.iter().any(|k| pressed.contains(k)),
            std::time::Instant::now(),
        ) {
            crate::ui::quick_from_clipboard(app.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn desktop_descriptions_become_readable() {
        assert_eq!(super::readable("Ctrl+Alt+D"), "Ctrl+Alt+D");
        assert_eq!(super::readable("Press <Control><Alt>o"), "Ctrl+Alt+o");
        assert_eq!(
            super::readable("<Super><Shift>F5 drücken"),
            "Super+Shift+F5 drücken"
        );
        assert_eq!(super::readable(""), "");
    }
}
