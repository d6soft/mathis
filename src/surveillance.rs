//! Surveillance des dossiers mail des projets (lot 4), reprise de
//! `titan/src/modules/mail_watch.rs` sur le transport IMAP natif.
//!
//! Quand un message **non lu** arrive dans un dossier surveillé, Mathis le
//! signale à Titan (`titan mail-arrive`) : c'est Titan qui le trace dans
//! Lortask et réveille la session Claude Code du projet. La liste des dossiers
//! vient elle aussi de Titan (`titan mail-folders`) : sans Titan sur le poste,
//! pas de surveillance, et Mathis ne parle jamais à Joris pour elle.
//!
//! # Rien n'est marqué comme lu
//!
//! Le dossier s'ouvre en `EXAMINE` et les messages se lisent en `BODY.PEEK` :
//! l'utilisateur doit retrouver dans son client exactement l'état qu'il y a
//! laissé. La déduplication vit donc dans un curseur local
//! (`~/.mathis/surveillance_vus.json`), jamais dans un drapeau serveur.
//!
//! # Reprise du curseur de Titan
//!
//! Au premier lancement, le curseur de Titan (`~/.titan/mail_watch_seen.json`)
//! est recopié tel quel — mêmes clés (`adresse|dossier`, `Message-ID` sans
//! chevrons). Sans lui, la bascule rejouerait d'un coup le réveil de tous les
//! messages encore non lus que Titan a déjà signalés.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::comptes::Compte;
use crate::config::Surveillance;
use crate::imap::Session;

const TTL_VUS: u64 = 90 * 24 * 3600;
const CORPS_MAX: usize = 16 * 1024;
const MESSAGES_MAX: usize = 50;

/// Un dossier tel que déclaré dans Lortask.
#[derive(Debug, Clone, PartialEq)]
pub struct DossierSurveille {
    pub id: i64,
    pub projet: String,
    pub chemin_projet: Option<String>,
    pub libelle: String,
    pub compte: String,
    pub dossier: String,
    pub reveil: bool,
    pub corriger: bool,
    pub preparer_reponse: bool,
}

impl DossierSurveille {
    fn cle(&self) -> String {
        format!("{}|{}", self.compte, self.dossier)
    }

    fn depuis(ligne: &Value) -> Option<Self> {
        let texte = |k: &str| ligne.get(k).and_then(|v| v.as_str()).map(str::to_string);
        // La couche db de Joris rend les booléens en 1/0.
        let drapeau = |k: &str, defaut: bool| {
            ligne.get(k).map(|v| v.as_bool().unwrap_or_else(|| v.as_i64().unwrap_or(0) != 0)).unwrap_or(defaut)
        };
        Some(Self {
            id: ligne.get("id").and_then(|v| v.as_i64())?,
            projet: texte("project_name").unwrap_or_default(),
            chemin_projet: texte("path_local"),
            libelle: texte("label").unwrap_or_default(),
            compte: texte("mail_account")?,
            dossier: texte("mail_folder")?,
            reveil: drapeau("wake", true),
            corriger: drapeau("auto_fix", false),
            preparer_reponse: drapeau("draft_reply", false),
        })
    }
}

/// Chemin logique (`INBOX/JORIS`) → nom IMAP (`INBOX.JORIS`, séparateur
/// Dovecot). Un nom déjà écrit avec `.` traverse sans changer.
pub fn nom_imap(logique: &str) -> String {
    logique.split(['/', '.']).filter(|p| !p.trim().is_empty()).collect::<Vec<_>>().join(".")
}

/// Un message non lu à signaler.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Arrivee {
    pub cle: String,
    pub sujet: String,
    pub de: String,
    pub corps: String,
    pub envoye_le: Option<String>,
    pub recu_le: Option<String>,
}

// ── Curseur ────────────────────────────────────────────────────────────────

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Vus {
    /// Même forme que le curseur de Titan : `"compte|dossier"` → { clé → epoch }.
    folders: HashMap<String, HashMap<String, u64>>,
}

impl Vus {
    fn chemin() -> PathBuf {
        crate::config::etat().join("surveillance_vus.json")
    }

    pub fn charger() -> Self {
        let chemin = Self::chemin();
        let texte = std::fs::read_to_string(&chemin).or_else(|_| {
            let titan = crate::config::home().join(".titan/mail_watch_seen.json");
            let t = std::fs::read_to_string(&titan)?;
            tracing::info!("[surveillance] curseur repris de {}", titan.display());
            Ok::<_, std::io::Error>(t)
        });
        match texte {
            Ok(t) => serde_json::from_str(&t).unwrap_or_else(|e| {
                tracing::warn!("[surveillance] curseur illisible ({e}) — curseur vide");
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    fn enregistrer(&self) -> std::io::Result<()> {
        let chemin = Self::chemin();
        if let Some(d) = chemin.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = chemin.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self).unwrap_or_default())?;
        std::fs::rename(tmp, chemin)
    }

    fn contient(&self, dossier: &str, cle: &str) -> bool {
        self.folders.get(dossier).is_some_and(|m| m.contains_key(cle))
    }

    fn marquer(&mut self, dossier: &str, cle: &str) {
        self.folders.entry(dossier.to_string()).or_default().insert(cle.to_string(), maintenant());
    }

    fn elaguer(&mut self) {
        let limite = maintenant().saturating_sub(TTL_VUS);
        for m in self.folders.values_mut() {
            m.retain(|_, t| *t >= limite);
        }
        self.folders.retain(|_, m| !m.is_empty());
    }
}

fn maintenant() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ── Passage ────────────────────────────────────────────────────────────────

pub struct Surveillant {
    comptes: Vec<Compte>,
    vus: Vus,
    /// Passage à blanc : rien n'est réveillé, tracé ni retenu.
    essai: bool,
}

/// Ce qu'a fait un passage, dossier par dossier : `INBOX/JORIS:2`.
pub type Releve = Vec<String>;

impl Surveillant {
    pub fn new(comptes: Vec<Compte>) -> Self {
        Self { comptes, vus: Vus::charger(), essai: false }
    }

    pub fn a_blanc(mut self) -> Self {
        self.essai = true;
        self
    }

    /// Le compte d'un dossier surveillé : Lortask le désigne par son adresse.
    fn compte(&self, designation: &str) -> Option<&Compte> {
        self.comptes
            .iter()
            .find(|c| c.email.eq_ignore_ascii_case(designation) || c.nom == designation)
    }

    /// Un passage sur tous les dossiers déclarés.
    pub async fn passage(&mut self) -> Result<Releve> {
        let dossiers = dossiers().await?;
        let mut sessions: HashMap<String, Session> = HashMap::new();
        let mut releve = Vec::new();
        let mut modifie = false;
        for d in &dossiers {
            match self.dossier(&mut sessions, d).await {
                Ok((n, m)) => {
                    modifie |= m;
                    releve.push(format!("{}:{n}", d.dossier));
                }
                Err(e) => {
                    releve.push(format!("{}:erreur", d.dossier));
                    tracing::warn!("[surveillance] {} / {} : {e:#}", d.compte, d.dossier);
                }
            }
        }
        for (_, s) in sessions {
            s.fermer().await;
        }
        if modifie {
            self.vus.elaguer();
            if let Err(e) = self.vus.enregistrer() {
                tracing::warn!("[surveillance] curseur non enregistré ({e}) — risque de nouveau réveil");
            }
        }
        Ok(releve)
    }

    async fn dossier(
        &mut self,
        sessions: &mut HashMap<String, Session>,
        d: &DossierSurveille,
    ) -> Result<(usize, bool)> {
        let compte = self.compte(&d.compte).cloned().with_context(|| format!("aucun compte Mathis pour {}", d.compte))?;
        if !sessions.contains_key(&compte.nom) {
            sessions.insert(compte.nom.clone(), Session::ouvrir(&compte).await?);
        }
        let s = sessions.get_mut(&compte.nom).expect("session");
        let nom = nom_imap(&d.dossier);
        let cle_dossier = d.cle();

        let a_voir: Vec<(u32, String)> = s
            .non_lus(&nom)
            .await?
            .into_iter()
            .map(|(uid, id)| (uid, id.unwrap_or_else(|| format!("imap-{nom}-{uid}"))))
            .filter(|(_, cle)| !self.vus.contient(&cle_dossier, cle))
            .take(MESSAGES_MAX)
            .collect();
        if a_voir.is_empty() {
            return Ok((0, false));
        }
        let mut arrivees = Vec::new();
        for (uid, cle) in &a_voir {
            let (m, recu) = s.message_recu(&nom, *uid).await?;
            let corps = match (&m.texte, &m.html) {
                (Some(t), _) if !t.trim().is_empty() => t.clone(),
                (_, Some(h)) => crate::html::en_texte(h),
                _ => String::new(),
            };
            arrivees.push(Arrivee {
                cle: cle.clone(),
                sujet: m.sujet.clone(),
                de: m.de.clone(),
                corps: tronquer(&corps, CORPS_MAX),
                envoye_le: m.date_iso.clone(),
                recu_le: recu,
            });
        }

        if self.essai {
            println!(
                "{} ({}, dossier {}) → {}",
                d.libelle,
                d.dossier,
                d.id,
                d.chemin_projet.as_deref().unwrap_or("<projet sans chemin>")
            );
            for a in &arrivees {
                println!("  serait signalé à Titan : « {} » ({})", a.sujet, a.de);
            }
            return Ok((arrivees.len(), false));
        }
        // Titan trace (sans doublon) et réveille : Mathis s'arrête là.
        let messages: Value = arrivees
            .iter()
            .map(|a| {
                json!({
                    "message_id": a.cle, "sujet": a.sujet, "de": a.de, "corps": a.corps,
                    "sent_at": a.envoye_le, "received_at": a.recu_le,
                })
            })
            .collect();
        let r = crate::titan::signaler(d.id, &messages).await?;
        tracing::info!(
            "[surveillance] {} : {} message(s) signalé(s) à Titan — {} nouveau(x), réveil : {}",
            d.libelle,
            arrivees.len(),
            r.get("nouveaux").and_then(serde_json::Value::as_u64).unwrap_or(0),
            r.get("reveil").and_then(serde_json::Value::as_str).unwrap_or("?")
        );
        for a in &arrivees {
            self.vus.marquer(&cle_dossier, &a.cle);
        }
        Ok((arrivees.len(), true))
    }
}

/// Les dossiers surveillés, tels que Lortask les déclare, obtenus de Titan.
pub async fn dossiers() -> Result<Vec<DossierSurveille>> {
    let lignes = crate::titan::dossiers().await.context("Titan")?;
    Ok(lignes.iter().filter_map(DossierSurveille::depuis).collect())
}

fn tronquer(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut fin = max;
    while !s.is_char_boundary(fin) {
        fin -= 1;
    }
    format!("{}…", &s[..fin])
}

/// La boucle de fond : un passage toutes les `intervalle_s` secondes, si la
/// surveillance est active et Titan présent. Les réglages sont relus à chaque
/// tour : l'onglet Titan des Paramètres agit sans relancer Mathis.
pub async fn boucle(comptes: Vec<Compte>) {
    let mut s = Surveillant::new(comptes);
    // Titan absent ne se dit qu'une fois, pas toutes les 3 minutes.
    let mut absence_dite = false;
    loop {
        let reglages: Surveillance = crate::config::Config::charger().map(|c| c.surveillance).unwrap_or_default();
        if reglages.actif {
            match crate::titan::etat().await {
                Some(e) if e.authentifie => {
                    absence_dite = false;
                    crate::comptes::relire(&mut s.comptes);
                    match s.passage().await {
                        Ok(r) => tracing::debug!("[surveillance] passage : {}", r.join(" ")),
                        Err(e) => tracing::warn!("[surveillance] passage impossible : {e:#}"),
                    }
                }
                autre if !absence_dite => {
                    absence_dite = true;
                    let pourquoi = if autre.is_some() { "Titan n'est pas connecté à Joris" } else { "Titan absent du poste" };
                    tracing::warn!("[surveillance] {pourquoi} — surveillance en pause");
                }
                _ => {}
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(reglages.intervalle_s.max(30))).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dossier(corriger: bool, reponse: bool) -> DossierSurveille {
        DossierSurveille {
            id: 7,
            projet: "Joris".into(),
            chemin_projet: None,
            libelle: "maintenance".into(),
            compte: "support@exemple.fr".into(),
            dossier: "INBOX/JORIS".into(),
            reveil: true,
            corriger,
            preparer_reponse: reponse,
        }
    }

    #[test]
    fn le_nom_logique_devient_le_nom_imap() {
        assert_eq!(nom_imap("INBOX/JORIS"), "INBOX.JORIS");
        assert_eq!(nom_imap("INBOX.JORIS"), "INBOX.JORIS");
        assert_eq!(nom_imap("INBOX/Clients/martin"), "INBOX.Clients.martin");
    }

    #[test]
    fn une_ligne_lortask_se_lit_avec_ses_booleens_en_entier() {
        let d = DossierSurveille::depuis(&json!({
            "id": 3, "project_name": "Curium", "path_local": "~/dev/curium", "label": "clients",
            "mail_account": "pierre@exemple.fr", "mail_folder": "INBOX/CURIUM",
            "wake": 1, "auto_fix": 0, "draft_reply": 1
        }))
        .unwrap();
        assert!(d.reveil && !d.corriger && d.preparer_reponse);
        assert_eq!(d.cle(), "pierre@exemple.fr|INBOX/CURIUM");
    }

    #[test]
    fn le_curseur_de_titan_se_relit_tel_quel() {
        let titan = r#"{"folders":{"pierre@exemple.fr|INBOX/CURIUM":{"abc@mail.gmail.com":1790000000}}}"#;
        let v: Vus = serde_json::from_str(titan).unwrap();
        assert!(v.contient("pierre@exemple.fr|INBOX/CURIUM", "abc@mail.gmail.com"));
    }
}
