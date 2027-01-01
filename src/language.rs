//! Menu language follows rustyfiles' look. English is the fallback.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    English,
    French,
    Korean,
    PortugueseBrazil,
}

pub struct MenuText {
    pub start: &'static str,
    pub quit: &'static str,
    pub automatic: &'static str,
    pub sources: &'static str,
}

impl Language {
    pub fn from_code(code: Option<&str>) -> Self {
        match code.unwrap_or_default().trim().split(['-', '_']).next().unwrap_or_default().to_ascii_lowercase().as_str() {
            "fr" => Self::French,
            "ko" => Self::Korean,
            "pt" => Self::PortugueseBrazil,
            _ => Self::English,
        }
    }

    pub fn menu(self) -> MenuText {
        match self {
            Self::English => MenuText { start: "Start with Windows", quit: "Quit", automatic: "Player: automatic", sources: "Shown sources" },
            Self::French => MenuText { start: "Démarrer avec Windows", quit: "Quitter", automatic: "Lecteur : automatique", sources: "Sources affichées" },
            Self::Korean => MenuText { start: "Windows 시작 시 실행", quit: "종료", automatic: "플레이어: 자동", sources: "표시할 소스" },
            Self::PortugueseBrazil => MenuText { start: "Iniciar com o Windows", quit: "Sair", automatic: "Reprodutor: automático", sources: "Fontes exibidas" },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn korean_tags_select_every_menu_label_and_other_languages_still_work() {
        for tag in ["ko", "ko-KR", "KO_kr"] {
            let lang = Language::from_code(Some(tag));
            assert_eq!(lang, Language::Korean);
            let menu = lang.menu();
            assert_eq!([menu.start, menu.quit, menu.automatic, menu.sources], ["Windows 시작 시 실행", "종료", "플레이어: 자동", "표시할 소스"]);
        }
        for tag in ["pt", "pt-BR", "PT_br"] {
            let lang = Language::from_code(Some(tag));
            assert_eq!(lang, Language::PortugueseBrazil);
            let menu = lang.menu();
            assert_eq!([menu.start, menu.quit, menu.automatic, menu.sources], ["Iniciar com o Windows", "Sair", "Reprodutor: automático", "Fontes exibidas"]);
        }
        assert_eq!(Language::from_code(Some("fr-FR")).menu().quit, "Quitter");
        for tag in [None, Some("system"), Some("de-DE"), Some("korean-invalid")] {
            assert_eq!(Language::from_code(tag).menu().quit, "Quit");
        }
    }
}
