//! Mise à jour disponible : la fenêtre lit au lancement, puis toutes
//! les 24 h, la dernière version publiée sur d6soft.fr (`derniere.json`, posé
//! avec les paquets par le site) et ses nouveautés (`CHANGELOG.md`). Une
//! version plus récente que celle qui tourne s'affiche en bouton dans la barre
//! d'état ; le clic ouvre le paquet de l'OS dans le navigateur. Rien n'est
//! téléchargé ni installé par Mathis lui-même.

use std::sync::Mutex;
use std::time::Duration;

use serde::Deserialize;

const BASE: &str = "https://d6soft.fr/telechargements/mathis/";
const INTERVALLE: Duration = Duration::from_secs(24 * 3600);

/// Une version publiée plus récente que celle qui tourne.
#[derive(Debug, Clone)]
pub struct Maj {
    pub version: String,
    pub date: String,
    /// Le paquet de l'OS du poste, s'il est publié.
    pub lien: Option<String>,
    /// Les nouveautés des versions manquées, une ligne chacune.
    pub nouveautes: Vec<String>,
}

static DISPONIBLE: Mutex<Option<Maj>> = Mutex::new(None);

/// La mise à jour connue, s'il y en a une.
pub fn disponible() -> Option<Maj> {
    DISPONIBLE.lock().ok()?.clone()
}

#[derive(Deserialize)]
struct Derniere {
    version: String,
    #[serde(default)]
    date: String,
    linux: Option<Fichier>,
    windows: Option<Fichier>,
    macos: Option<Fichier>,
}

#[derive(Deserialize)]
struct Fichier {
    fichier: String,
}

/// `26.12.0507` → `[26, 12, 507]` : comparable champ par champ.
fn cle(v: &str) -> Vec<u32> {
    v.trim().split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// Les puces des sections du CHANGELOG plus récentes que `courante`. Les
/// sections « ## <version> — <date> » sont en tête, de la plus récente à la
/// plus ancienne : on s'arrête à la première qui n'est pas plus récente.
fn nouveautes(changelog: &str, courante: &str) -> Vec<String> {
    let mut puces = Vec::new();
    let mut dedans = false;
    for l in changelog.lines() {
        if let Some(titre) = l.strip_prefix("## ") {
            let v = titre.split_whitespace().next().unwrap_or("");
            dedans = v.chars().next().is_some_and(|c| c.is_ascii_digit()) && cle(v) > cle(courante);
            if !dedans && !puces.is_empty() {
                break;
            }
        } else if dedans {
            if let Some(p) = l.strip_prefix("- ") {
                puces.push(p.trim().to_string());
            }
        }
    }
    puces
}

async fn verifier(client: &reqwest::Client, courante: &str) -> Option<Maj> {
    let d: Derniere = client.get(format!("{BASE}derniere.json")).send().await.ok()?.error_for_status().ok()?.json().await.ok()?;
    if cle(&d.version) <= cle(courante) {
        return None;
    }
    let fichier = if cfg!(windows) {
        d.windows
    } else if cfg!(target_os = "macos") {
        d.macos
    } else {
        d.linux
    };
    let changelog = match client.get(format!("{BASE}CHANGELOG.md")).send().await.and_then(|r| r.error_for_status()) {
        Ok(r) => r.text().await.unwrap_or_default(),
        Err(_) => String::new(),
    };
    Some(Maj {
        nouveautes: nouveautes(&changelog, courante),
        lien: fichier.map(|f| format!("{BASE}{}", f.fichier)),
        version: d.version,
        date: d.date,
    })
}

/// Lance la vérification de fond, une fois par fenêtre ; `rafraichir` redessine
/// la fenêtre quand une mise à jour apparaît.
pub fn surveiller(rafraichir: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
        let Ok(client) = reqwest::Client::builder().timeout(Duration::from_secs(15)).user_agent(concat!("Mathis/", env!("CARGO_PKG_VERSION"))).build() else { return };
        loop {
            let maj = rt.block_on(verifier(&client, crate::VERSION));
            match &maj {
                Some(m) => tracing::info!("[maj] version {} disponible", m.version),
                None => tracing::debug!("[maj] à jour ou site injoignable"),
            }
            let change = DISPONIBLE.lock().map(|mut d| {
                let change = d.as_ref().map(|m| &m.version) != maj.as_ref().map(|m| &m.version);
                *d = maj;
                change
            });
            if change.unwrap_or(false) {
                rafraichir();
            }
            std::thread::sleep(INTERVALLE);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn les_versions_se_comparent_champ_par_champ() {
        assert!(cle("26.12.0507") > cle("26.12.0506"));
        assert!(cle("27.01.0101") > cle("26.12.3109"));
        assert!(cle("26.12.0506") == cle("26.12.0506"));
    }

    #[test]
    fn seules_les_nouveautes_manquees_sont_reprises() {
        let c = "# Nouveautés\n\n## 26.12.0508 — 06/12/2026\n\n- B\n\n## 26.12.0507 — 05/12/2026\n\n- A\n- A2\n\n## 26.12.0506 — 05/12/2026\n\n- vieux\n";
        assert_eq!(nouveautes(c, "26.12.0506"), ["B", "A", "A2"]);
        assert_eq!(nouveautes(c, "26.12.0507"), ["B"]);
        assert!(nouveautes(c, "26.12.0508").is_empty());
    }

    /// Contre le site publié : `cargo test -- --ignored maj::`.
    #[test]
    #[ignore]
    fn le_site_publie_une_version_plus_recente() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let client = reqwest::Client::new();
        let m = rt.block_on(verifier(&client, "26.11.0101")).expect("derniere.json lisible");
        println!("{m:#?}");
        assert!(m.lien.is_some_and(|l| l.starts_with(BASE)));
        assert!(!m.nouveautes.is_empty());
        assert!(rt.block_on(verifier(&client, "99.01.0101")).is_none());
    }
}
