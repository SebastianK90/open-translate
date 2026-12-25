//! The tray icon on Linux (StatusNotifierItem) with a tooltip, which libayatana lacks.
//! Tauri's own one still needs the unmaintained parts of zbus 5.
use ksni::{
    MenuItem, ToolTip,
    blocking::{Handle, TrayMethods},
    menu::StandardItem,
};
use tauri::{AppHandle, Manager};

/// What the icon shows; it changes with the service and the language.
pub(super) struct Look {
    pub color: [u8; 4],
    pub description: String,
    pub words: [&'static str; 4],
}

struct Tray {
    app: AppHandle,
    look: Look,
}

impl Tray {
    /// Windows may only be touched on the main thread.
    fn run(&self, action: fn(&AppHandle)) {
        let app = self.app.clone();
        let _ = self.app.run_on_main_thread(move || action(&app));
    }
    fn item(&self, word: usize, action: fn(&AppHandle)) -> MenuItem<Self> {
        StandardItem {
            label: self.look.words[word].into(),
            activate: Box::new(move |tray: &mut Self, _| tray.run(action)),
            ..Default::default()
        }
        .into()
    }
}

impl ksni::Tray for Tray {
    // Desktops remember under this name whether the user hid the icon.
    fn id(&self) -> String {
        "status".into()
    }
    fn title(&self) -> String {
        "Open Translate".into()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let mut data = super::tray_pixels(self.look.color);
        for pixel in data.as_chunks_mut::<4>().0 {
            pixel.rotate_right(1); // RGBA to ARGB
        }
        vec![ksni::Icon {
            width: 32,
            height: 32,
            data,
        }]
    }
    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            icon_pixmap: self.icon_pixmap(),
            title: self.title(),
            description: self.look.description.clone(),
            ..Default::default()
        }
    }
    fn activate(&mut self, _: i32, _: i32, _: Option<String>) {
        self.run(super::show_main);
    }
    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            self.item(0, super::show_main),
            self.item(1, |app| super::quick_from_clipboard(app.clone())),
            self.item(2, |app| app.exit(0)),
        ]
    }
}

/// Shows the icon, or changes the one that is there.
pub(super) fn show(app: &AppHandle, look: Look) {
    if let Some(tray) = app.try_state::<Handle<Tray>>() {
        tray.update(|tray| tray.look = look);
        return;
    }
    let tray = Tray {
        app: app.clone(),
        look,
    };
    // At login, the tray service can start after this app.
    match tray.assume_sni_available(true).spawn() {
        Ok(tray) => {
            app.manage(tray);
        }
        Err(error) => eprintln!("No tray icon: {error}"),
    }
}
