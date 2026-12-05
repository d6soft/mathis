//! Préférences d'affichage conservées d'un lancement à l'autre : taille de la
//! fenêtre et zoom (Ctrl + / Ctrl − / Ctrl + molette). Reprise de
//! `titan/src/ui/prefs.rs`, réduite à ces deux valeurs.
//!
//! Fichier : `~/.local/state/mathis/ui.json`, lisible et corrigible à la main.
//!
//! La **position** n'est restituée que sous X11 : sous Wayland, le protocole ne
//! permet ni de la lire ni de l'imposer (`outer_rect` reste `None`), c'est le
//! compositeur qui place la fenêtre — une règle de fenêtre KDE le fait.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Bornes du zoom accepté au chargement : un fichier abîmé ne doit pas ouvrir
/// une fenêtre illisible.
pub const ZOOM_MIN: f32 = 0.5;
pub const ZOOM_MAX: f32 = 3.0;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Fenetre {
    pub largeur: f32,
    pub hauteur: f32,
    #[serde(default)]
    pub x: Option<f32>,
    #[serde(default)]
    pub y: Option<f32>,
}

impl Fenetre {
    /// Écarte les géométries absurdes (écran débranché, fichier édité).
    pub fn plausible(&self) -> bool {
        (480.0..=16_384.0).contains(&self.largeur) && (320.0..=16_384.0).contains(&self.hauteur)
    }

    /// A-t-elle assez bougé pour mériter une écriture ? Le seuil évite de
    /// réécrire le fichier à chaque frame pendant qu'on tire un bord.
    pub fn differe(&self, autre: &Fenetre) -> bool {
        (self.largeur - autre.largeur).abs() > 8.0
            || (self.hauteur - autre.hauteur).abs() > 8.0
            || self.x != autre.x
            || self.y != autre.y
    }
}

/// Thème, dans la forme que l'utilisateur voit — et non `egui::ThemePreference`,
/// dont les variantes changent d'une mineure à l'autre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Systeme,
    Clair,
    Sombre,
}

impl Theme {
    pub fn egui(self) -> egui::ThemePreference {
        match self {
            Theme::Systeme => egui::ThemePreference::System,
            Theme::Clair => egui::ThemePreference::Light,
            Theme::Sombre => egui::ThemePreference::Dark,
        }
    }

    pub fn libelle(self) -> &'static str {
        match self {
            Theme::Systeme => "Système",
            Theme::Clair => "Clair",
            Theme::Sombre => "Sombre",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Prefs {
    #[serde(default)]
    pub theme: Theme,
    #[serde(default)]
    pub fenetre: Option<Fenetre>,
    /// `None` = jamais touché : le défaut d'egui s'applique.
    #[serde(default)]
    pub zoom: Option<f32>,
    /// Comptes masqués par l'AppBar (et non les affichés : un compte ajouté
    /// apparaît donc d'office).
    #[serde(default)]
    pub comptes_masques: Vec<String>,
    /// Dernier clic sur « New » (secondes Unix) ; 0 = jamais : « New » ne
    /// montre alors que les non-lus.
    #[serde(default)]
    pub derniere_visite: i64,
    /// Listes triées des plus anciens aux plus récents (défaut : l'inverse).
    #[serde(default)]
    pub tri_ascendant: bool,
    /// Dernier dossier où une pièce jointe a été enregistrée, reproposé ensuite.
    #[serde(default)]
    pub dossier_pieces: Option<std::path::PathBuf>,
    /// Affiche le n° de message (`#UID`) dans les listes et l'en-tête : celui
    /// que citent la CLI et les sessions Claude (« fausse alerte 1075 »).
    #[serde(default)]
    pub afficher_uid: bool,
    /// Lecture en texte brut plutôt qu'en HTML : le choix du sélecteur HTML |
    /// Texte du volet de lecture, gardé d'un message à l'autre.
    #[serde(default)]
    pub corps_texte: bool,
    /// Le cadre de chaque dialogue (x, y, largeur, hauteur, en points egui),
    /// par clé : il rouvre là où on l'a laissé, même après un redémarrage.
    #[serde(default)]
    pub dialogues: std::collections::BTreeMap<String, [f32; 4]>,
    /// Ancien cadre de Lora, repris une fois dans `dialogues`.
    #[serde(default, skip_serializing)]
    lora: Option<[f32; 4]>,
}

fn chemin() -> Option<PathBuf> {
    // Windows, macOS : avec l'état du poste, sans migration : une
    // disposition de fenêtre perdue se refait d'elle-même.
    let dir = if cfg!(any(windows, target_os = "macos")) {
        crate::config::etat()
    } else {
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| crate::config::home().join(".local/state"))
            .join("mathis")
    };
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("ui.json"))
}

impl Prefs {
    /// Toute erreur rend les valeurs par défaut : une préférence d'affichage
    /// ne doit jamais empêcher la fenêtre de s'ouvrir.
    pub fn charger() -> Self {
        chemin()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .map(|mut p| {
                if let Some(c) = p.lora.take() {
                    p.dialogues.entry("lora".into()).or_insert(c);
                }
                p
            })
            .unwrap_or_default()
    }

    pub fn cadre(&self, cle: &str) -> Option<egui::Rect> {
        self.dialogues.get(cle).map(|[x, y, l, h]| egui::Rect::from_min_size(egui::pos2(*x, *y), egui::vec2(*l, *h)))
    }

    /// Retient le cadre d'un dialogue à la fin d'un geste (bouton relâché),
    /// s'il a bougé : le fichier n'est écrit qu'à ce moment.
    pub fn retenir(&mut self, cle: &str, r: Option<egui::Rect>, ctx: &egui::Context) {
        let Some(r) = r else { return };
        if !ctx.input(|i| i.pointer.any_released()) {
            return;
        }
        let bouge = self.cadre(cle).is_none_or(|c| (c.min - r.min).length() > 4.0 || (c.size() - r.size()).length() > 4.0);
        if bouge {
            self.dialogues.insert(cle.to_string(), [r.min.x, r.min.y, r.width(), r.height()]);
            self.enregistrer();
        }
    }

    pub fn enregistrer(&self) {
        if let (Some(p), Ok(s)) = (chemin(), serde_json::to_string_pretty(self)) {
            let _ = std::fs::write(p, s);
        }
    }

    pub fn zoom_valide(&self) -> Option<f32> {
        self.zoom.filter(|z| (ZOOM_MIN..=ZOOM_MAX).contains(z))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn une_geometrie_absurde_est_ecartee() {
        assert!(Fenetre { largeur: 1400.0, hauteur: 860.0, x: None, y: None }.plausible());
        assert!(!Fenetre { largeur: 10.0, hauteur: 860.0, x: None, y: None }.plausible());
    }

    #[test]
    fn un_zoom_hors_bornes_est_ignore() {
        assert_eq!(Prefs { zoom: Some(9.0), ..Default::default() }.zoom_valide(), None);
        assert_eq!(Prefs { zoom: Some(1.25), ..Default::default() }.zoom_valide(), Some(1.25));
    }

    #[test]
    fn un_redimensionnement_de_quelques_points_ne_reecrit_pas() {
        let a = Fenetre { largeur: 1400.0, hauteur: 860.0, x: None, y: None };
        assert!(!a.differe(&Fenetre { largeur: 1404.0, ..a }));
        assert!(a.differe(&Fenetre { largeur: 1420.0, ..a }));
    }
}
