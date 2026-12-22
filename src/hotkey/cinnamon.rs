//! Cinnamon offers apps no shortcut portal under Wayland. The app keeps one entry among
//! the desktop's own custom shortcuts, which emits a D-Bus signal back to it.
use super::{NO_SHORTCUT, Shortcut};
use anyhow::{Context, Result};
use ashpd::zbus::{Connection, MatchRule, MessageStream, message::Type};
use futures_util::StreamExt;
use tauri::AppHandle;
use tokio::sync::watch;

const SETTINGS: &str = "org.cinnamon.desktop.keybindings";
/// Cinnamon's settings only accept "custom" with a number.
const ENTRY: &str = "custom7364";
/// Cinnamon reads the entries again only when their list changes, so it is switched in and out.
const DUMMY: &str = "__dummy__";
const COMMAND: &str = "gdbus emit --session --object-path /dev/local/open_translate --signal dev.local.OpenTranslate.TranslateSelection";

pub fn running() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| desktop.contains("Cinnamon"))
}

pub async fn run(
    app: &AppHandle,
    setting: &mut watch::Receiver<Option<Shortcut>>,
    name: &str,
) -> Result<()> {
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .interface("dev.local.OpenTranslate")
        .member("TranslateSelection")
        .build()?;
    let connection = Connection::session().await?;
    let mut pressed = MessageStream::for_match_rule(rule, &connection, None).await?;
    loop {
        let shortcut = setting.borrow_and_update().clone();
        bind(shortcut.as_ref(), name)?;
        crate::ui::set_hotkey_status(
            app,
            &shortcut.map_or(NO_SHORTCUT.into(), |shortcut| {
                format!("Shortcut active: {shortcut}")
            }),
        );
        loop {
            tokio::select! {
                changed = setting.changed() => {
                    changed?;
                    break;
                }
                signal = pressed.next() => {
                    signal.context("The connection to the desktop portal was lost.")??;
                    crate::ui::quick_from_selection(app.clone());
                }
            }
        }
    }
}

/// Under X11 the app grabs the key itself, which the entry of a Wayland session would
/// prevent. Returns whether there was one.
pub fn forget() -> bool {
    running()
        && gsettings(&["get", SETTINGS, "custom-list"]).is_ok_and(|list| list.contains(ENTRY))
        && bind(None, "").is_ok()
}

fn gsettings(arguments: &[&str]) -> Result<String> {
    let output = crate::share::host_command("gsettings")
        .args(arguments)
        .output()
        .context("gsettings is not available")?;
    anyhow::ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?)
}

fn bind(shortcut: Option<&Shortcut>, name: &str) -> Result<()> {
    let list = gsettings(&["get", SETTINGS, "custom-list"])?;
    let entry = format!(
        "{SETTINGS}.custom-keybinding:/org/cinnamon/desktop/keybindings/custom-keybindings/{ENTRY}/"
    );
    if let Some(shortcut) = shortcut {
        let binding = format!("['{}']", shortcut.accelerator());
        if list.contains(ENTRY)
            && gsettings(&["get", &entry, "binding"])?.trim() == binding
            && gsettings(&["get", &entry, "command"])?.trim() == format!("'{COMMAND}'")
        {
            return Ok(());
        }
        gsettings(&["set", &entry, "name", name])?;
        gsettings(&["set", &entry, "command", COMMAND])?;
        gsettings(&["set", &entry, "binding", &binding])?;
    } else if !list.contains(ENTRY) {
        return Ok(());
    }
    gsettings(&[
        "set",
        SETTINGS,
        "custom-list",
        &changed_list(&list, shortcut.is_some()),
    ])?;
    Ok(())
}

/// The user's own entries stay in their order.
fn changed_list(list: &str, bound: bool) -> String {
    let mut names: Vec<&str> = list.split('\'').skip(1).step_by(2).collect();
    let dummy = names.contains(&DUMMY);
    names.retain(|name| *name != ENTRY && *name != DUMMY);
    if bound {
        names.push(ENTRY);
    }
    if !dummy {
        names.push(DUMMY);
    }
    let names: Vec<String> = names.iter().map(|name| format!("'{name}'")).collect();
    format!("[{}]", names.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_list_always_changes_and_keeps_other_entries() {
        assert_eq!(
            changed_list("@as []\n", true),
            "['custom7364', '__dummy__']"
        );
        assert_eq!(
            changed_list("['custom0', 'custom7364', '__dummy__']\n", true),
            "['custom0', 'custom7364']"
        );
        assert_eq!(
            changed_list("['custom0', 'custom7364']\n", false),
            "['custom0', '__dummy__']"
        );
        assert_eq!(changed_list("['custom7364', '__dummy__']", false), "[]");
    }
}
