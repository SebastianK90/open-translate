//! Texts shown outside the web UI (native dialogs, window titles, portal
//! descriptions), so the frontend catalog cannot translate them.

// Some variants are used on Windows only (file filter), others on Linux only (portals).
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeText {
    StartupFailed,
    SaveDocument,
    AllFiles,
    TranslateSelection,
    SelectArea,
}

/// Columns: German, English, Czech, French, Japanese, Italian, Turkish, Spanish; English is the fallback.
pub fn native_text(language: &str, text: NativeText) -> &'static str {
    let row = match text {
        NativeText::StartupFailed => [
            "Open Translate konnte nicht gestartet werden",
            "Open Translate could not be started",
            "Open Translate se nepodařilo spustit",
            "Open Translate n’a pas pu démarrer",
            "Open Translate を起動できませんでした",
            "Impossibile avviare Open Translate",
            "Open Translate başlatılamadı",
            "No se pudo iniciar Open Translate",
        ],
        NativeText::SaveDocument => [
            "Dokument speichern",
            "Save document",
            "Uložit dokument",
            "Enregistrer le document",
            "ドキュメントを保存",
            "Salva documento",
            "Belgeyi kaydet",
            "Guardar documento",
        ],
        NativeText::AllFiles => [
            "Alle Dateien",
            "All files",
            "Všechny soubory",
            "Tous les fichiers",
            "すべてのファイル",
            "Tutti i file",
            "Tüm dosyalar",
            "Todos los archivos",
        ],
        NativeText::TranslateSelection => [
            "Markierten Text übersetzen",
            "Translate selected text",
            "Přeložit vybraný text",
            "Traduire le texte sélectionné",
            "選択したテキストを翻訳",
            "Traduci il testo selezionato",
            "Seçili metni çevir",
            "Traducir el texto seleccionado",
        ],
        NativeText::SelectArea => [
            "Open Translate – Bereich auswählen",
            "Open Translate – Select area",
            "Open Translate – Vybrat oblast",
            "Open Translate – Sélectionner une zone",
            "Open Translate – 範囲を選択",
            "Open Translate – Seleziona area",
            "Open Translate – Alan seç",
            "Open Translate – Seleccionar área",
        ],
    };
    let column = match language {
        "de" => 0,
        "cs" => 2,
        "fr" => 3,
        "ja" => 4,
        "it" => 5,
        "tr" => 6,
        "es" => 7,
        _ => 1,
    };
    row[column]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_ui_language_has_its_own_text_and_unknown_languages_use_english() {
        let text = NativeText::SaveDocument;
        assert_eq!(native_text("de", text), "Dokument speichern");
        assert_eq!(native_text("xx", text), "Save document");
        let all: std::collections::HashSet<_> = ["de", "en", "cs", "fr", "ja", "it", "tr", "es"]
            .iter()
            .map(|language| native_text(language, NativeText::AllFiles))
            .collect();
        assert_eq!(all.len(), 8);
    }
}
