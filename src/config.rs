//! Configuration de Mathis : `mathis.toml` dans [`dossier`] (`~/.config/mathis/`).

use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub surveillance: Surveillance,
    #[serde(default)]
    pub spam: Spam,
    #[serde(default)]
    pub lora: Lora,
    #[serde(default)]
    pub tri: Tri,
    #[serde(default)]
    pub coffre: Coffre,
}

/// Le compte d6soft : sans lui, Mathis reste local au poste. Connecté,
/// comptes (sans mot de passe), règles, spam, réglages de spam et mémoire de
/// Lora vivent dans le coffre Joris de ce membre (`/mathis/coffre`), et les
/// mises en spam alimentent le score communautaire. Le jeton de reconnexion
/// est au trousseau (clé `d6soft`), jamais ici.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Coffre {
    /// Adresse du compte d6soft connecté ; vide = mode local.
    #[serde(default)]
    pub email: String,
    /// Racine de l'API Joris (la recette se règle ici).
    #[serde(default = "coffre_api")]
    pub api: String,
    /// Identifiant du poste auprès de Joris, tiré à la première connexion.
    #[serde(default)]
    pub poste: String,
    /// Intervalle de synchronisation de fond, en secondes.
    #[serde(default = "coffre_intervalle")]
    pub intervalle_s: u64,
}

/// L'API du compte D6SOFT, injectée au build par `deploy.sh`
/// (`MATHIS_API_D6SOFT`) ; absente d'un build public, où le compte reste éteint.
pub const API_D6SOFT: &str = match option_env!("MATHIS_API_D6SOFT") {
    Some(a) => a,
    None => "",
};

fn coffre_api() -> String {
    API_D6SOFT.into()
}
fn coffre_intervalle() -> u64 {
    120
}

impl Default for Coffre {
    fn default() -> Self {
        Self { email: String::new(), api: coffre_api(), poste: String::new(), intervalle_s: coffre_intervalle() }
    }
}

/// Le tri par les règles. Vrai par défaut (il a toujours tourné), mais un seul
/// poste doit trier : deux postes rangent le même mail, et celui qui n'a pas
/// gagné ne sait pas où il est parti (vu le 24/09 entre deux postes).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tri {
    #[serde(default = "vrai")]
    pub actif: bool,
}

impl Default for Tri {
    fn default() -> Self {
        Self { actif: true }
    }
}

/// Lora, l'assistante IA de Mathis : tout sur le poste.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lora {
    /// `api` (clé au format OpenAI) ou `claude` (Claude Code local).
    #[serde(default = "moteur_defaut")]
    pub moteur: String,
    #[serde(default = "api_lora_defaut")]
    pub api_url: String,
    #[serde(default = "modele_defaut")]
    pub modele: String,
    /// Commande qui rend la clé API (trousseau) ; jamais la clé elle-même.
    #[serde(default)]
    pub commande_cle: String,
    #[serde(default = "claude_defaut")]
    pub claude_binaire: String,
    #[serde(default = "claude_modele_defaut")]
    pub claude_modele: String,
    /// Consignes de Lora modifiées dans son dialogue, par action (`nettoyer`,
    /// `regles`, `resumer`, `a_repondre`) ; absente = la consigne d'origine.
    #[serde(default)]
    pub consignes: std::collections::BTreeMap<String, String>,
}

fn moteur_defaut() -> String {
    "claude".into()
}
fn api_lora_defaut() -> String {
    "https://api.mammouth.ai/v1/chat/completions".into()
}
fn modele_defaut() -> String {
    "claude-haiku-4-5".into()
}
fn claude_defaut() -> String {
    "claude".into()
}
fn claude_modele_defaut() -> String {
    "haiku".into()
}

impl Default for Lora {
    fn default() -> Self {
        Self {
            moteur: moteur_defaut(),
            api_url: api_lora_defaut(),
            modele: modele_defaut(),
            commande_cle: String::new(),
            claude_binaire: claude_defaut(),
            claude_modele: claude_modele_defaut(),
            consignes: Default::default(),
        }
    }
}

/// Liste de spammeurs (lot 5), reprise de `[modules.spamlist]` de Titan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Spam {
    /// Faux par défaut, pour la même raison que la surveillance : deux modules
    /// qui collectent en même temps doubleraient les compteurs et les
    /// signalements.
    #[serde(default)]
    pub actif: bool,
    #[serde(default = "intervalle_spam")]
    pub intervalle_s: u64,
    /// Déplacer vraiment les messages bloqués (sinon : journal seulement).
    #[serde(default = "vrai")]
    pub appliquer: bool,
    /// Compte Signal Spam ; vide = pas de signalement.
    #[serde(default)]
    pub signalspam_email: String,
    #[serde(default)]
    pub signalspam_commande_mdp: String,
    /// Les messages des dossiers de spam reçus il y a plus de N jours sont
    /// effacés définitivement à chaque passage ; 0 = jamais.
    #[serde(default = "purge_jours")]
    pub purge_jours: u32,
}

fn intervalle_spam() -> u64 {
    900
}

fn purge_jours() -> u32 {
    3
}

impl Default for Spam {
    fn default() -> Self {
        Self {
            actif: false,
            intervalle_s: intervalle_spam(),
            appliquer: true,
            signalspam_email: String::new(),
            signalspam_commande_mdp: String::new(),
            purge_jours: purge_jours(),
        }
    }
}

/// Surveillance des dossiers mail des projets (lot 4).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Surveillance {
    /// Surveiller les dossiers déclarés dans Lortask. Passe par Titan
    /// : c'est lui qui fournit la liste et réveille la session ;
    /// sans Titan sur le poste, la surveillance attend.
    #[serde(default)]
    pub actif: bool,
    #[serde(default = "intervalle_defaut")]
    pub intervalle_s: u64,
}

fn intervalle_defaut() -> u64 {
    180
}
fn vrai() -> bool {
    true
}

impl Default for Surveillance {
    fn default() -> Self {
        Self {
            actif: false,
            intervalle_s: intervalle_defaut(),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self { surveillance: Surveillance::default(), spam: Spam::default(), lora: Lora::default(), tri: Tri::default(), coffre: Coffre::default() }
    }
}

/// `HOME` d'abord (Android le pose au démarrage), sinon le dossier de
/// l'utilisateur du système (Windows n'a pas de `HOME`).
pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."))
}

/// Racines de Mathis sur Windows et macOS, regroupées sous le nom de
/// l'éditeur (retour d'un utilisateur) : `(réglages, données locales)`.
/// Windows : `%APPDATA%\D6SOFT\Mathis` (Roaming) et `%LOCALAPPDATA%\D6SOFT\Mathis`.
/// macOS : `~/Library/Application Support/D6SOFT/Mathis` pour les deux, le
/// cache dans `cache/` : `~/Library/Caches` est purgeable, et le cache porte
/// les dossiers locaux. Ailleurs (Linux, Android, iOS) : `None`, chemins XDG.
fn plateforme() -> Option<(PathBuf, PathBuf)> {
    #[cfg(windows)]
    {
        let reglages = dirs::config_dir()?.join("D6SOFT").join("Mathis");
        let local = dirs::data_local_dir()?.join("D6SOFT").join("Mathis");
        Some((reglages, local))
    }
    #[cfg(target_os = "macos")]
    {
        let base = home().join("Library/Application Support/D6SOFT/Mathis");
        Some((base.clone(), base.join("cache")))
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    None
}

/// Les réglages : `~/.config/mathis/` (Windows, macOS : cf. [`plateforme`]).
pub fn dossier() -> PathBuf {
    plateforme().map(|p| p.0).unwrap_or_else(|| home().join(".config/mathis"))
}

/// L'état du poste (curseur, spam, envois différés, repères) : `~/.mathis/`
/// (Windows, macOS : `etat/` sous les réglages).
pub fn etat() -> PathBuf {
    plateforme().map(|p| p.0.join("etat")).unwrap_or_else(|| home().join(".mathis"))
}

/// Le cache Maildir : `$XDG_DATA_HOME/mathis`, `~/.local/share/mathis`
/// (Windows, macOS : cf. [`plateforme`]).
pub fn donnees() -> PathBuf {
    if let Some(x) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(x).join("mathis");
    }
    plateforme().map(|p| p.1).unwrap_or_else(|| home().join(".local/share/mathis"))
}

/// Windows, macOS : déplace une fois les dossiers d'avant (`~/.config/mathis`,
/// `~/.mathis`, `~/.local/share/mathis`) vers leur place. Un dossier déjà présent
/// à l'arrivée n'est jamais écrasé : l'ancien reste, et le journal le dit.
pub fn migrer() {
    if plateforme().is_none() || std::env::var_os("XDG_DATA_HOME").is_some() {
        return;
    }
    let h = home();
    for (ancien, neuf) in [
        (h.join(".config/mathis"), dossier()),
        (h.join(".mathis"), etat()),
        (h.join(".local/share/mathis"), donnees()),
    ] {
        if !ancien.is_dir() {
            continue;
        }
        if neuf.exists() {
            tracing::warn!("[config] {} reste en place : {} existe déjà", ancien.display(), neuf.display());
            continue;
        }
        let fait = neuf.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::rename(&ancien, &neuf));
        match fait {
            Ok(()) => tracing::info!("[config] {} déplacé vers {}", ancien.display(), neuf.display()),
            Err(e) => tracing::warn!("[config] {} → {} : {e}", ancien.display(), neuf.display()),
        }
    }
}

impl Config {
    /// Écrit la configuration, depuis l'écran Paramètres.
    pub fn enregistrer(&self) -> Result<()> {
        std::fs::create_dir_all(dossier())?;
        std::fs::write(dossier().join("mathis.toml"), toml::to_string_pretty(self)?)?;
        Ok(())
    }

    /// Lit la configuration, et l'écrit avec ses valeurs par défaut si elle
    /// n'existe pas encore : un fichier présent se découvre et se corrige.
    pub fn charger() -> Result<Self> {
        let chemin = dossier().join("mathis.toml");
        match std::fs::read_to_string(&chemin) {
            Ok(t) => toml::from_str(&t).with_context(|| format!("{} illisible", chemin.display())),
            Err(_) => {
                let c = Self::default();
                std::fs::create_dir_all(dossier())?;
                std::fs::write(&chemin, toml::to_string_pretty(&c)?)?;
                Ok(c)
            }
        }
    }
}
