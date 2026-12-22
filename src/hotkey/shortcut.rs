//! The key combination from the settings, such as "Ctrl+Alt+D".
use std::fmt;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shortcut {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub logo: bool,
    /// "A"–"Z", "0"–"9", "F1"–"F12" or "Space".
    key: String,
}

impl Shortcut {
    /// `None` for anything that is not a usable global shortcut: the combination is taken
    /// away from all other programs, so Shift alone or one modifier with a letter is refused.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts: Vec<&str> = text.split('+').collect();
        let mut shortcut = Self {
            key: parts.pop()?.into(),
            ..Self::default()
        };
        for part in parts {
            let modifier = match part {
                "Ctrl" => &mut shortcut.ctrl,
                "Alt" => &mut shortcut.alt,
                "Shift" => &mut shortcut.shift,
                "Super" => &mut shortcut.logo,
                _ => return None,
            };
            if std::mem::replace(modifier, true) {
                return None;
            }
        }
        let letter_or_digit = matches!(
            shortcut.key.as_bytes(),
            [byte] if byte.is_ascii_uppercase() || byte.is_ascii_digit()
        );
        if !letter_or_digit && shortcut.key != "Space" && shortcut.function_key().is_none() {
            return None;
        }
        let Self {
            ctrl,
            alt,
            shift,
            logo,
            ..
        } = shortcut;
        let several = [ctrl, alt, shift].into_iter().filter(|m| *m).count() > 1;
        (logo || (ctrl || alt) && (several || shortcut.function_key().is_some()))
            .then_some(shortcut)
    }
    fn function_key(&self) -> Option<u32> {
        (1..=12).find(|n| self.key == format!("F{n}"))
    }
    /// Notation of the XDG shortcuts specification: CTRL+ALT+d.
    #[cfg(target_os = "linux")]
    pub fn portal_trigger(&self) -> String {
        let key = match self.function_key() {
            Some(_) => self.key.clone(),
            None => self.key.to_lowercase(),
        };
        self.join(["CTRL", "ALT", "SHIFT", "LOGO"], &key)
    }
    /// GTK's notation: <Control><Alt>d.
    #[cfg(target_os = "linux")]
    pub fn accelerator(&self) -> String {
        self.portal_trigger()
            .replace("CTRL+", "<Control>")
            .replace("ALT+", "<Alt>")
            .replace("SHIFT+", "<Shift>")
            .replace("LOGO+", "<Super>")
    }
    #[cfg(target_os = "linux")]
    pub fn keysym(&self) -> u32 {
        match self.function_key() {
            Some(n) => 0xffbd + n,
            None if self.key == "Space" => 0x20,
            None => u32::from(self.key.as_bytes()[0].to_ascii_lowercase()),
        }
    }
    #[cfg(any(target_os = "windows", test))]
    pub fn virtual_key(&self) -> u32 {
        match self.function_key() {
            Some(n) => 0x6f + n,
            None if self.key == "Space" => 0x20,
            None => u32::from(self.key.as_bytes()[0]),
        }
    }
    fn join(&self, names: [&str; 4], key: &str) -> String {
        let mut text = String::new();
        for (held, name) in [self.ctrl, self.alt, self.shift, self.logo]
            .into_iter()
            .zip(names)
        {
            if held {
                text.push_str(name);
                text.push('+');
            }
        }
        text + key
    }
}
impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.join(["Ctrl", "Alt", "Shift", "Super"], &self.key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn usable_combinations_are_read_and_written_back() {
        for text in [
            "Ctrl+Alt+D",
            "Alt+Shift+5",
            "Super+T",
            "Ctrl+F12",
            "Ctrl+Shift+Space",
        ] {
            assert_eq!(Shortcut::parse(text).unwrap().to_string(), text);
        }
    }
    #[test]
    fn combinations_that_would_break_normal_typing_are_refused() {
        for text in [
            "",
            "D",
            "F5",
            "Ctrl+C",
            "Shift+D",
            "Shift+F5",
            "Ctrl+Alt",
            "Ctrl+Alt+",
            "Ctrl+Ctrl+D",
            "Ctrl+Alt+d",
            "Ctrl+Alt+F13",
            "Ctrl+Alt+Ä",
            "Ctrl+Alt+DD",
        ] {
            assert_eq!(Shortcut::parse(text), None, "{text}");
        }
    }
    #[test]
    fn system_key_codes() {
        let key = |text| Shortcut::parse(text).unwrap();
        assert_eq!(key("Ctrl+Alt+D").virtual_key(), 0x44);
        assert_eq!(key("Ctrl+F1").virtual_key(), 0x70);
        assert_eq!(key("Ctrl+F12").virtual_key(), 0x7b);
        #[cfg(target_os = "linux")]
        {
            assert_eq!(key("Ctrl+Alt+D").keysym(), 0x64);
            assert_eq!(key("Ctrl+F1").keysym(), 0xffbe);
            assert_eq!(key("Ctrl+Alt+Super+D").portal_trigger(), "CTRL+ALT+LOGO+d");
            assert_eq!(key("Ctrl+Alt+Space").portal_trigger(), "CTRL+ALT+space");
            assert_eq!(key("Ctrl+F5").portal_trigger(), "CTRL+F5");
            assert_eq!(
                key("Ctrl+Alt+Super+D").accelerator(),
                "<Control><Alt><Super>d"
            );
        }
    }
}
