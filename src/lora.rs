//! Lora dans Mathis : six actions lancées depuis un dialogue, sur une
//! portée choisie — un domaine (tous ses comptes), un compte, ou un dossier —
//! et un nombre de messages au plus : rechercher, trier (jouer des règles
//! existantes), nettoyer, proposer des règles de tri, résumer, repérer ce qui
//! attend une réponse.
//!
//! Tout se passe sur le poste, sans Joris (décision de Pierre, 2026-09-21) :
//!
//! - **moteur** : une clé API au format OpenAI (Mammouth, Anthropic, OpenAI…,
//!   clé au trousseau), ou Claude Code local (`claude -p`, l'abonnement) ;
//! - **ce qui part au modèle** : les EN-TÊTES — expéditeur, sujet, date,
//!   taille, lu ou non, dossier, présence d'un lien de désabonnement — pour
//!   nettoyer et proposer des règles. Résumer et repérer ce qui attend
//!   une réponse demandent le texte : il part coupé à [`CORPS_MAX`] caractères,
//!   citations retirées (choix de Pierre, 2026-09-27). Rechercher et Trier
//!   n'appellent aucun modèle : la recherche du cache, les règles de tri ;
//! - **mémoire** : chaque proposition de nettoyage acceptée ou refusée est
//!   retenue par expéditeur (`~/.local/share/mathis/lora-memoire.json`). Un
//!   expéditeur toujours traité de la même façon (2 fois au moins, sans
//!   contradiction) est proposé directement, sans appel au modèle ; les autres
//!   partent au modèle avec le résumé de ce qui a été décidé avant.
//!
//! Les messages de plusieurs dossiers se mêlent : le modèle les désigne par
//! leur rang dans la liste envoyée (`id`), jamais par l'UID, qui n'est unique
//! que dans son dossier.
//!
//! Rien ne s'applique sans validation : Lora propose, l'utilisateur coche.

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::Lora as Reglages;

/// Messages examinés par défaut : les plus récents de la portée.
pub const EXAMINES: usize = 200;
/// Messages par défaut quand leur texte part au modèle (résumé, réponses).
pub const CORPS_MESSAGES: usize = 50;
/// Caractères du texte d'un message envoyés au modèle.
const CORPS_MAX: usize = 1500;
/// Au-delà, l'historique d'un expéditeur ne dit plus rien de neuf.
const HISTORIQUE: usize = 5;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Action {
    Garder,
    Corbeille,
    Deplacer,
    Desabonner,
}

impl Action {
    pub fn libelle(&self) -> &'static str {
        match self {
            Action::Garder => "garder",
            Action::Corbeille => "corbeille",
            Action::Deplacer => "déplacer",
            Action::Desabonner => "se désabonner",
        }
    }

    fn lire(s: &str) -> Option<Self> {
        Some(match s.trim().to_lowercase().as_str() {
            "garder" | "keep" => Action::Garder,
            "corbeille" | "trash" | "supprimer" => Action::Corbeille,
            "deplacer" | "déplacer" | "move" => Action::Deplacer,
            "desabonner" | "désabonner" | "unsubscribe" => Action::Desabonner,
            _ => return None,
        })
    }
}

/// Comment se désabonner, d'après `List-Unsubscribe` (RFC 2369) et
/// `List-Unsubscribe-Post` (RFC 8058).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Desabonnement {
    pub url: Option<String>,
    pub mailto: Option<String>,
    /// Le désabonnement en un clic (POST) est annoncé.
    pub un_clic: bool,
}

/// Un message examiné, et sa place : l'UID n'est unique que dans son dossier.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidat {
    pub compte: String,
    pub dossier: String,
    pub uid: u32,
    pub adresse: String,
    pub de: String,
    pub sujet: String,
    pub date: String,
    pub horodatage: i64,
    pub taille: u32,
    pub lu: bool,
    pub desabonnement: Option<Desabonnement>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Proposition {
    pub candidat: Candidat,
    pub action: Action,
    pub dossier: Option<String>,
    pub raison: String,
    /// Venue de la mémoire, sans appel au modèle.
    pub apprise: bool,
}

/// Ce que Lora doit faire, choisi dans son dialogue.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tache {
    Rechercher,
    Trier,
    Nettoyer,
    Regles,
    Resumer,
    ARepondre,
}

impl Tache {
    pub const TOUTES: [Tache; 6] = [Tache::Rechercher, Tache::Trier, Tache::Nettoyer, Tache::Regles, Tache::Resumer, Tache::ARepondre];

    pub fn libelle(&self) -> &'static str {
        match self {
            Tache::Rechercher => "🔍 Rechercher",
            Tache::Trier => "📁 Trier avec des règles",
            Tache::Nettoyer => "🗑 Nettoyer",
            Tache::Regles => "✏ Proposer des règles de tri",
            Tache::Resumer => "📝 Résumer",
            Tache::ARepondre => "↩ Mails qui attendent une réponse",
        }
    }

    /// La clé de la consigne modifiée dans `[lora.consignes]`.
    pub fn cle(&self) -> &'static str {
        match self {
            Tache::Rechercher => "rechercher",
            Tache::Trier => "trier",
            Tache::Nettoyer => "nettoyer",
            Tache::Regles => "regles",
            Tache::Resumer => "resumer",
            Tache::ARepondre => "a_repondre",
        }
    }

    /// L'action passe par le modèle (Rechercher et Trier, non : le cache et
    /// les règles).
    pub fn modele(&self) -> bool {
        !matches!(self, Tache::Rechercher | Tache::Trier)
    }

    /// Le texte des messages part au modèle.
    pub fn lit_le_texte(&self) -> bool {
        matches!(self, Tache::Resumer | Tache::ARepondre)
    }

    /// Pour un domaine ou un compte : tous les dossiers (Rechercher, Règles,
    /// qui apprennent de ce qui est déjà rangé), sinon la Réception.
    fn tous_les_dossiers(&self) -> bool {
        matches!(self, Tache::Rechercher | Tache::Regles)
    }

    /// Messages au plus, proposés d'office.
    pub fn max_defaut(&self) -> usize {
        if self.lit_le_texte() {
            CORPS_MESSAGES
        } else {
            EXAMINES
        }
    }

    /// La consigne d'origine : le rôle et les critères, modifiables dans le
    /// dialogue. Le format de la réponse ([`Tache::format`]) s'y ajoute
    /// toujours : sans lui, la réponse ne se lit plus.
    pub fn consigne(&self) -> &'static str {
        match self {
            Tache::Rechercher => "",
            Tache::Trier => "",
            Tache::Nettoyer => CONSIGNE,
            Tache::Regles => CONSIGNE_REGLES,
            Tache::Resumer => CONSIGNE_RESUME,
            Tache::ARepondre => CONSIGNE_REPONDRE,
        }
    }

    fn format(&self) -> &'static str {
        match self {
            Tache::Rechercher => "",
            Tache::Trier => "",
            Tache::Nettoyer => FORMAT,
            Tache::Regles => FORMAT_REGLES,
            Tache::Resumer => FORMAT_RESUME,
            Tache::ARepondre => FORMAT_REPONDRE,
        }
    }

    /// La consigne retenue pour cette action, sinon celle d'origine.
    pub fn consigne_retenue<'a>(&self, r: &'a Reglages) -> &'a str {
        r.consignes.get(self.cle()).map(String::as_str).filter(|c| !c.trim().is_empty()).unwrap_or(self.consigne())
    }

    /// Ce qui part au modèle, dit à l'utilisateur avant qu'il lance.
    pub fn envoi(&self) -> String {
        match self {
            Tache::Rechercher => "Rien : la recherche se fait dans le cache du poste.".into(),
            Tache::Trier => "Rien : les règles s'appliquent sur le poste. Un aperçu à blanc d'abord, puis « Appliquer ».".into(),
            Tache::Nettoyer | Tache::Regles => "En-têtes seulement (expéditeur, sujet, date, dossier).".into(),
            Tache::Resumer | Tache::ARepondre => format!("Texte des messages, coupé à {CORPS_MAX} caractères et sans les citations."),
        }
    }
}

/// Les messages que vise l'action, dans la portée.
#[derive(Debug, Clone, PartialEq)]
pub enum Perimetre {
    /// Les plus récents.
    Derniers,
    /// Les non-lus, les plus récents d'abord.
    NonLus,
    /// Les messages choisis dans la liste (Ctrl+clic, Maj+clic) : portée dossier.
    Selection(Vec<u32>),
}

impl Perimetre {
    pub fn libelle(&self) -> String {
        match self {
            Perimetre::Derniers => "les plus récents".into(),
            Perimetre::NonLus => "les non-lus".into(),
            Perimetre::Selection(u) => format!("la sélection ({})", u.len()),
        }
    }
}

/// Où Lora travaille : les comptes d'un domaine, un compte, ou un dossier.
#[derive(Debug, Clone, PartialEq)]
pub struct Portee {
    pub comptes: Vec<String>,
    /// Un dossier du premier compte ; `None` = la Réception, ou tous les
    /// dossiers, de chaque compte selon l'action.
    pub dossier: Option<String>,
    /// Portée des règles proposées : `@domaine` ou l'adresse du compte.
    pub regle: String,
}

/// Tout ce que le dialogue envoie pour lancer une action.
#[derive(Debug, Clone)]
pub struct Demande {
    pub tache: Tache,
    /// Celle du dialogue ; vide = celle d'origine.
    pub consigne: String,
    pub portee: Portee,
    pub perimetre: Perimetre,
    pub max: usize,
    /// Rechercher : les mots.
    pub recherche: String,
    /// Trier : les règles à jouer, et à blanc ou pour de bon.
    pub regles: Vec<crate::filtres::Regle>,
    pub essai: bool,
}

/// Une règle de tri proposée, à créer éteinte si l'utilisateur la coche.
#[derive(Debug, Clone)]
pub struct RegleProposee {
    pub regle: crate::filtres::Regle,
    pub raison: String,
    /// Messages examinés qu'elle concerne.
    pub exemples: usize,
}

/// Une puce du résumé, et les messages dont elle parle.
#[derive(Debug, Clone)]
pub struct Puce {
    pub texte: String,
    pub messages: Vec<Candidat>,
}

/// Ce que rend une action de Lora.
#[derive(Debug, Clone)]
pub enum Resultat {
    Recherche(Vec<Candidat>),
    /// Ce que les règles ont fait (ou feraient, à blanc), et le bilan.
    Tri { lignes: Vec<String>, bilan: String, essai: bool },
    Nettoyage(Vec<Proposition>),
    Regles(Vec<RegleProposee>),
    Resume(Vec<Puce>),
    /// Les messages qui attendent une réponse, et pourquoi.
    ARepondre(Vec<(Candidat, String)>),
}

// ── Candidats ──────────────────────────────────────────────────────────────

/// Les dossiers que l'action examine : le dossier choisi, sinon pour chaque
/// compte sa Réception ou tous ses dossiers (hors corbeille, spam, envoyés et
/// brouillons).
fn sources(p: &Portee, tous: bool) -> Vec<(String, String)> {
    if let Some(d) = &p.dossier {
        return p.comptes.iter().take(1).map(|c| (c.clone(), d.clone())).collect();
    }
    let mut sortie = Vec::new();
    for c in &p.comptes {
        if tous {
            for (nom, _) in crate::cache::tous(c) {
                if !matches!(crate::imap::role(&nom, &[]), Some("trash" | "junk" | "sent" | "drafts")) {
                    sortie.push((c.clone(), nom));
                }
            }
        } else {
            sortie.push((c.clone(), "INBOX".to_string()));
        }
    }
    sortie
}

/// Les en-têtes des messages du périmètre, les plus récents d'abord, `max` au
/// plus, tous dossiers de la portée mêlés ; lus dans le cache.
pub fn candidats(sources: &[(String, String)], perimetre: &Perimetre, max: usize) -> Result<Vec<Candidat>> {
    let mut vus: Vec<(usize, crate::imap::Enveloppe)> = Vec::new();
    let mut ouverts = Vec::new();
    for (compte, dossier) in sources {
        let Some(d) = crate::cache::dossier(compte, dossier) else {
            if sources.len() == 1 {
                bail!("{dossier} n'est pas encore dans le cache : attendre la synchronisation");
            }
            continue;
        };
        for e in d.page(0, d.index.messages.len() as u32, false).enveloppes {
            let garde = match perimetre {
                Perimetre::Derniers => true,
                Perimetre::NonLus => !e.lu,
                Perimetre::Selection(u) => u.contains(&e.uid),
            };
            if garde {
                vus.push((ouverts.len(), e));
            }
        }
        ouverts.push((compte.clone(), dossier.clone(), d));
    }
    vus.sort_by(|a, b| b.1.horodatage.cmp(&a.1.horodatage));
    vus.truncate(max);
    Ok(vus
        .into_iter()
        .map(|(i, e)| {
            let (compte, dossier, d) = &ouverts[i];
            let fichier = d.index.messages.get(&e.uid).map(|x| d.chemin.join("cur").join(&x.fichier));
            let desabonnement = fichier.and_then(|f| std::fs::read(f).ok()).and_then(|b| lire_desabonnement(&b));
            Candidat {
                compte: compte.clone(),
                dossier: dossier.clone(),
                uid: e.uid,
                adresse: adresse(&e.de),
                de: e.de,
                sujet: e.sujet,
                date: e.date,
                horodatage: e.horodatage,
                taille: e.taille,
                lu: e.lu,
                desabonnement,
            }
        })
        .collect())
}

/// Les en-têtes envoyés au modèle, chaque message désigné par son rang.
fn liste_entetes(tous: &[Candidat]) -> Vec<Value> {
    tous.iter()
        .enumerate()
        .map(|(id, c)| json!({ "id": id, "compte": c.compte, "dossier": c.dossier, "de": c.de, "sujet": c.sujet, "date": c.date, "lu": c.lu }))
        .collect()
}

/// Le message que le modèle désigne par `id`.
fn par_id<'a>(tous: &'a [Candidat], v: &Value) -> Option<&'a Candidat> {
    tous.get(v.get("id")?.as_u64()? as usize)
}

/// Le texte d'un message pour le modèle : sans les lignes citées (`>`) ni ce
/// qui suit « … a écrit : », espaces resserrés, coupé à [`CORPS_MAX`].
fn corps(compte: &str, dossier: &str, uid: u32) -> String {
    let Some(m) = crate::cache::dossier(compte, dossier).and_then(|d| d.message(uid)) else { return String::new() };
    let texte = match (&m.texte, &m.html) {
        (Some(t), _) if !t.trim().is_empty() => t.clone(),
        (_, Some(h)) => crate::html::en_texte(h),
        _ => String::new(),
    };
    sans_citations(&texte).chars().take(CORPS_MAX).collect()
}

fn sans_citations(texte: &str) -> String {
    let mut lignes = Vec::new();
    for l in texte.lines() {
        let t = l.trim();
        if t.starts_with('>') {
            continue;
        }
        // Le fil cité commence ici : la suite n'est pas de l'expéditeur.
        if (t.starts_with("Le ") && t.ends_with("a écrit :")) || (t.starts_with("On ") && t.ends_with("wrote:")) || t.starts_with("-----Original Message") {
            break;
        }
        if !t.is_empty() || lignes.last().is_some_and(|x: &&str| !x.is_empty()) {
            lignes.push(t);
        }
    }
    lignes.join("\n").trim().to_string()
}

fn adresse(de: &str) -> String {
    let a = match (de.rfind('<'), de.rfind('>')) {
        (Some(d), Some(f)) if d < f => &de[d + 1..f],
        _ => de,
    };
    a.trim().to_lowercase()
}

pub fn lire_desabonnement(brut: &[u8]) -> Option<Desabonnement> {
    let texte = String::from_utf8_lossy(brut);
    let fin = texte.find("\r\n\r\n").or_else(|| texte.find("\n\n")).unwrap_or(texte.len());
    let mut valeur = String::new();
    let mut un_clic = false;
    let mut courant: Option<&str> = None;
    for l in texte[..fin].lines() {
        if l.starts_with([' ', '\t']) {
            if courant == Some("list-unsubscribe") {
                valeur.push_str(l.trim());
            }
            continue;
        }
        let (k, v) = l.split_once(':').unwrap_or(("", ""));
        let k = k.trim().to_lowercase();
        courant = None;
        if k == "list-unsubscribe" {
            valeur = v.trim().to_string();
            courant = Some("list-unsubscribe");
        } else if k == "list-unsubscribe-post" && v.to_lowercase().contains("one-click") {
            un_clic = true;
        }
    }
    if valeur.is_empty() {
        return None;
    }
    let mut d = Desabonnement { un_clic, ..Default::default() };
    for morceau in valeur.split(',') {
        let m = morceau.trim().trim_start_matches('<').trim_end_matches('>').trim();
        if m.starts_with("https://") && d.url.is_none() {
            d.url = Some(m.to_string());
        } else if let Some(x) = m.strip_prefix("mailto:") {
            d.mailto.get_or_insert(x.to_string());
        }
    }
    (d.url.is_some() || d.mailto.is_some()).then_some(d)
}

// ── Mémoire ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Decision {
    pub action: Action,
    #[serde(default)]
    pub dossier: Option<String>,
    pub date: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Memoire {
    /// Par compte, puis par adresse d'expéditeur.
    pub comptes: HashMap<String, HashMap<String, Vec<Decision>>>,
}

fn chemin_memoire() -> PathBuf {
    crate::cache::racine().join("lora-memoire.json")
}

impl Memoire {
    pub fn charger() -> Self {
        std::fs::read_to_string(chemin_memoire()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub(crate) fn enregistrer(&self) -> Result<()> {
        let c = chemin_memoire();
        if let Some(d) = c.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = c.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, c)?;
        Ok(())
    }

    /// La décision apprise pour un expéditeur : au moins 2 décisions, toutes
    /// identiques (action et dossier).
    pub fn apprise(&self, compte: &str, adresse: &str) -> Option<&Decision> {
        let h = self.comptes.get(compte)?.get(adresse)?;
        let premiere = h.first()?;
        (h.len() >= 2 && h.iter().all(|d| d.action == premiere.action && d.dossier == premiere.dossier)).then_some(premiere)
    }

    /// Retient ce que l'utilisateur a décidé — refuser une proposition vaut
    /// « garder ».
    pub fn retenir(&mut self, compte: &str, decisions: &[(String, Action, Option<String>)]) -> Result<()> {
        let date = chrono::Local::now().format("%Y-%m-%d").to_string();
        let c = self.comptes.entry(compte.to_string()).or_default();
        for (adresse, action, dossier) in decisions {
            let h = c.entry(adresse.clone()).or_default();
            h.push(Decision { action: action.clone(), dossier: dossier.clone(), date: date.clone() });
            if h.len() > HISTORIQUE {
                h.drain(..h.len() - HISTORIQUE);
            }
        }
        self.enregistrer()
    }

    /// Ce que le modèle doit savoir des décisions passées, en quelques lignes.
    fn resume(&self, compte: &str) -> String {
        let Some(c) = self.comptes.get(compte) else { return String::new() };
        let mut lignes: Vec<String> = c
            .iter()
            .filter_map(|(a, h)| {
                let d = h.last()?;
                Some(format!(
                    "- {a} : {}{} ({} décision(s))",
                    d.action.libelle(),
                    d.dossier.as_deref().map(|x| format!(" vers {x}")).unwrap_or_default(),
                    h.len()
                ))
            })
            .collect();
        lignes.sort();
        lignes.truncate(150);
        lignes.join("\n")
    }
}

// ── Appel au modèle ────────────────────────────────────────────────────────

/// La consigne choisie, suivie du format de réponse de l'action.
fn avec_format(consigne: &str, tache: Tache) -> String {
    format!("{}\n\n{}", consigne.trim(), tache.format())
}

/// Une consigne et une demande au moteur configuré ; la réponse en JSON.
async fn demander(reglages: &Reglages, consigne: &str, demande: &str) -> Result<Value> {
    let texte = match reglages.moteur.as_str() {
        "claude" => claude_local(reglages, &format!("{consigne}\n\n{demande}")).await?,
        _ => api(reglages, consigne, demande).await?,
    };
    extraire_json(&texte).ok_or_else(|| anyhow!("réponse de Lora sans JSON lisible : {}", texte.chars().take(200).collect::<String>()))
}


async fn api(r: &Reglages, systeme: &str, demande: &str) -> Result<String> {
    if r.commande_cle.trim().is_empty() {
        bail!("aucune clé API pour Lora (Paramètres › Lora)");
    }
    let cle = crate::systeme::secret(&r.commande_cle).await.context("clé API de Lora illisible")?.trim().to_string();
    let rep = reqwest::Client::new()
        .post(&r.api_url)
        .bearer_auth(cle)
        .timeout(std::time::Duration::from_secs(180))
        .json(&json!({
            "model": r.modele,
            "max_tokens": 8192,
            "messages": [{ "role": "system", "content": systeme }, { "role": "user", "content": demande }],
        }))
        .send()
        .await
        .context("fournisseur IA injoignable")?;
    let statut = rep.status();
    let corps: Value = rep.json().await.unwrap_or(Value::Null);
    if !statut.is_success() {
        bail!("fournisseur IA HTTP {statut} : {}", corps.pointer("/error/message").and_then(|v| v.as_str()).unwrap_or(""));
    }
    corps
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .map(String::from)
        .ok_or_else(|| anyhow!("réponse du fournisseur IA sans texte"))
}

/// `claude -p`, lancé dans un dossier vide : aucun projet, aucun outil utile.
async fn claude_local(r: &Reglages, prompt: &str) -> Result<String> {
    use tokio::io::AsyncWriteExt;
    let dir = std::env::temp_dir().join("mathis-lora");
    std::fs::create_dir_all(&dir)?;
    let mut cmd = tokio::process::Command::new(&r.claude_binaire);
    cmd.args(["-p", "--no-session-persistence", "--model", &r.claude_modele])
        .current_dir(&dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut enfant = cmd.spawn().with_context(|| format!("{} introuvable", r.claude_binaire))?;
    enfant.stdin.take().expect("stdin").write_all(prompt.as_bytes()).await?;
    let sortie = tokio::time::timeout(std::time::Duration::from_secs(300), enfant.wait_with_output())
        .await
        .map_err(|_| anyhow!("claude n'a rien rendu en 5 min"))??;
    if !sortie.status.success() {
        bail!("claude a échoué ({}) : {}", sortie.status, String::from_utf8_lossy(&sortie.stderr).chars().take(300).collect::<String>());
    }
    Ok(String::from_utf8_lossy(&sortie.stdout).into_owned())
}

/// Le JSON d'une réponse : entre `<json>` et `</json>`, dans un bloc de code,
/// ou le premier objet `{…}` — les modèles ne suivent pas toujours la forme
/// demandée (`claude -p` rend un bloc de code).
pub fn extraire_json(t: &str) -> Option<Value> {
    if let Some(d) = t.find("<json>") {
        let reste = &t[d + 6..];
        if let Some(f) = reste.find("</json>") {
            if let Ok(v) = serde_json::from_str(reste[..f].trim()) {
                return Some(v);
            }
        }
    }
    let (d, f) = (t.find('{')?, t.rfind('}')?);
    serde_json::from_str(&t[d..=f]).ok()
}

// ── Lancer une action ──────────────────────────────────────────────────────

pub async fn lancer(reglages: &Reglages, d: &Demande) -> Result<Resultat> {
    if d.tache == Tache::Rechercher {
        return Ok(Resultat::Recherche(rechercher(d)));
    }
    let tous = candidats(&sources(&d.portee, d.tache.tous_les_dossiers()), &d.perimetre, d.max)?;
    if tous.is_empty() {
        bail!("aucun message dans la portée choisie");
    }
    let dossiers: HashMap<String, Vec<String>> =
        d.portee.comptes.iter().map(|c| (c.clone(), crate::cache::tous(c).into_iter().map(|(n, _)| n).collect())).collect();
    let consigne = avec_format(if d.consigne.trim().is_empty() { d.tache.consigne() } else { &d.consigne }, d.tache);
    Ok(match d.tache {
        Tache::Rechercher => unreachable!("traité plus haut"),
        Tache::Trier => bail!("Trier joue les règles : passe par le fil de travail"),
        Tache::Nettoyer => Resultat::Nettoyage(nettoyer(reglages, &consigne, tous, &dossiers).await?),
        Tache::Regles => Resultat::Regles(regles(reglages, &consigne, &tous, &d.portee.regle, &dossiers).await?),
        Tache::Resumer => Resultat::Resume(resumer(reglages, &consigne, &tous).await?),
        Tache::ARepondre => Resultat::ARepondre(a_repondre(reglages, &consigne, &tous).await?),
    })
}

/// Les dossiers de chaque compte, pour le modèle.
fn texte_dossiers(dossiers: &HashMap<String, Vec<String>>) -> String {
    let mut lignes: Vec<String> = dossiers.iter().map(|(c, ds)| format!("- {c} : {}", ds.join(", "))).collect();
    lignes.sort();
    lignes.join("\n")
}

// ── Rechercher : le cache, sans modèle ─────────────────────────────────────

fn rechercher(d: &Demande) -> Vec<Candidat> {
    let mut r: Vec<Candidat> = d
        .portee
        .comptes
        .iter()
        .flat_map(|c| crate::cache::chercher_partout(c, &d.recherche, crate::cache::Champs::default(), d.max))
        .filter(|e| d.portee.dossier.as_ref().is_none_or(|x| e.dossier.as_ref() == Some(x)))
        .filter(|e| d.perimetre != Perimetre::NonLus || !e.lu)
        .map(|e| Candidat {
            compte: e.compte.clone().unwrap_or_default(),
            dossier: e.dossier.clone().unwrap_or_default(),
            uid: e.uid,
            adresse: adresse(&e.de),
            de: e.de,
            sujet: e.sujet,
            date: e.date,
            horodatage: e.horodatage,
            taille: e.taille,
            lu: e.lu,
            desabonnement: None,
        })
        .collect();
    r.sort_by(|a, b| b.horodatage.cmp(&a.horodatage));
    r.truncate(d.max);
    r
}

// ── Nettoyer ───────────────────────────────────────────────────────────────

const CONSIGNE: &str = "Tu es Lora, l'assistante mail de Mathis. Tu aides à NETTOYER le courrier. \
Pour chaque message listé, propose une action parmi : \"garder\", \"corbeille\" (notification périmée, \
publicité, message sans intérêt), \"deplacer\" (vers un des dossiers existants de son compte, s'il correspond \
clairement au sujet), \"desabonner\" (newsletter ou liste commerciale, seulement si le message annonce un \
lien de désabonnement). Dans le doute, \"garder\" : une erreur de ta part coûte un message perdu. \
Tiens compte des décisions passées de l'utilisateur, fournies ci-dessous : elles priment.";

const FORMAT: &str = "Réponds UNIQUEMENT par un objet JSON entre <json> et </json> : \
{\"propositions\":[{\"id\":0,\"action\":\"corbeille\",\"dossier\":null,\"raison\":\"courte explication\"}]}. \
N'inclus pas les messages à garder.";

/// Les propositions : d'abord ce que la mémoire sait, puis le modèle pour le reste.
pub async fn nettoyer(reglages: &Reglages, consigne: &str, tous: Vec<Candidat>, dossiers: &HashMap<String, Vec<String>>) -> Result<Vec<Proposition>> {
    let memoire = Memoire::charger();
    let mut propositions = Vec::new();
    let mut inconnus = Vec::new();
    for c in tous {
        match memoire.apprise(&c.compte, &c.adresse) {
            Some(d) if d.action != Action::Garder => propositions.push(Proposition {
                action: d.action.clone(),
                dossier: d.dossier.clone(),
                raison: "appris : même décision les fois précédentes".into(),
                apprise: true,
                candidat: c,
            }),
            Some(_) => {}
            None => inconnus.push(c),
        }
    }
    if inconnus.is_empty() {
        return Ok(propositions);
    }
    let mut comptes: Vec<&String> = inconnus.iter().map(|c| &c.compte).collect();
    comptes.sort();
    comptes.dedup();
    let resume: String = comptes.iter().map(|c| memoire.resume(c)).filter(|r| !r.is_empty()).collect::<Vec<_>>().join("\n");
    let liste: Vec<Value> = inconnus
        .iter()
        .enumerate()
        .map(|(id, c)| {
            json!({
                "id": id, "compte": c.compte, "de": c.de, "sujet": c.sujet, "date": c.date,
                "taille_ko": c.taille / 1024, "lu": c.lu, "desabonnement_possible": c.desabonnement.is_some(),
            })
        })
        .collect();
    let demande = format!(
        "Dossiers existants, par compte :\n{}\n\nDécisions passées de l'utilisateur :\n{}\n\nMessages à examiner :\n{}",
        texte_dossiers(dossiers),
        if resume.is_empty() { "(aucune)".to_string() } else { resume },
        serde_json::to_string(&liste)?
    );
    let v = demander(reglages, consigne, &demande).await?;
    for p in v.get("propositions").and_then(|x| x.as_array()).into_iter().flatten() {
        let Some(c) = par_id(&inconnus, p) else { continue };
        let Some(action) = p.get("action").and_then(|x| x.as_str()).and_then(Action::lire) else { continue };
        let dossier = p
            .get("dossier")
            .and_then(|x| x.as_str())
            .filter(|d| dossiers.get(&c.compte).is_some_and(|ds| ds.iter().any(|x| x == d)))
            .map(String::from);
        // Garde-fous : un déplacement sans dossier connu, ou un
        // désabonnement sans lien, n'est pas une proposition applicable.
        if action == Action::Garder || (action == Action::Deplacer && dossier.is_none()) || (action == Action::Desabonner && c.desabonnement.is_none()) {
            continue;
        }
        propositions.push(Proposition {
            candidat: c.clone(),
            action,
            dossier,
            raison: p.get("raison").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            apprise: false,
        });
    }
    Ok(propositions)
}

// ── Règles de tri ──────────────────────────────────────────────────────────

const CONSIGNE_REGLES: &str = "Tu es Lora, l'assistante mail de Mathis. À partir des en-têtes listés et du \
dossier où chaque message se trouve déjà, propose des RÈGLES DE TRI qui rangeraient automatiquement les \
messages récurrents (même expéditeur, même domaine, même motif de sujet) dans un des dossiers existants. \
Une règle ne vaut que si elle concerne au moins 2 messages de la liste. Champ : \"from\" (adresse ou domaine \
de l'expéditeur) ou \"subject\" (mot du sujet). Jamais la boîte de réception comme dossier.";

const FORMAT_REGLES: &str = "Réponds UNIQUEMENT par un objet JSON entre <json> et </json> : {\"regles\":[{\"nom\":\"Factures Stripe\",\"champ\":\"from\",\"valeur\":\"stripe.com\",\
\"dossier\":\"INBOX.Factures\",\"raison\":\"courte explication\"}]}.";

async fn regles(reglages: &Reglages, consigne: &str, tous: &[Candidat], portee: &str, dossiers: &HashMap<String, Vec<String>>) -> Result<Vec<RegleProposee>> {
    let mut cibles: Vec<&String> = dossiers.values().flatten().filter(|d| !d.eq_ignore_ascii_case("INBOX")).collect();
    cibles.sort();
    cibles.dedup();
    let demande = format!(
        "Dossiers existants, par compte :\n{}\n\nMessages :\n{}",
        texte_dossiers(dossiers),
        serde_json::to_string(&liste_entetes(tous))?
    );
    let v = demander(reglages, consigne, &demande).await?;
    let mut sortie = Vec::new();
    for r in v.get("regles").and_then(|x| x.as_array()).into_iter().flatten() {
        let texte = |k: &str| r.get(k).and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
        let (champ, valeur, cible) = (texte("champ"), texte("valeur").to_lowercase(), texte("dossier"));
        // Garde-fous : un champ connu, une valeur, un dossier qui existe.
        if !matches!(champ.as_str(), "from" | "subject") || valeur.len() < 3 || !cibles.iter().any(|d| **d == cible) {
            continue;
        }
        let exemples = tous
            .iter()
            .filter(|c| if champ == "from" { c.de.to_lowercase().contains(&valeur) } else { c.sujet.to_lowercase().contains(&valeur) })
            .count();
        if exemples < 2 {
            continue;
        }
        let nom = Some(texte("nom")).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Lora : {valeur}"));
        sortie.push(RegleProposee {
            regle: crate::filtres::Regle {
                name: nom,
                enabled: false,
                account: Some(portee.to_string()),
                conditions: vec![crate::filtres::Condition { field: champ, op: "contains".into(), value: valeur }],
                folder: Some(cible),
                ..Default::default()
            },
            raison: texte("raison"),
            exemples,
        });
    }
    Ok(sortie)
}

// ── Résumé et réponses attendues : le texte des messages ──────────────────

/// Les messages avec leur texte, désignés par leur rang.
fn avec_corps(tous: &[Candidat]) -> Vec<Value> {
    tous.iter()
        .enumerate()
        .map(|(id, c)| json!({ "id": id, "de": c.de, "sujet": c.sujet, "date": c.date, "texte": corps(&c.compte, &c.dossier, c.uid) }))
        .collect()
}

const CONSIGNE_RESUME: &str = "Tu es Lora, l'assistante mail de Mathis. RÉSUME les messages listés pour \
l'utilisateur, en français : 3 à 8 puces courtes, regroupées par sujet, les plus importantes d'abord \
(demandes, échéances, problèmes), sans formule de politesse. Chaque puce cite les id des messages dont elle \
parle.";

const FORMAT_RESUME: &str = "Réponds UNIQUEMENT par un objet JSON entre <json> et </json> : \
{\"puces\":[{\"texte\":\"…\",\"ids\":[0,1]}]}.";

async fn resumer(reglages: &Reglages, consigne: &str, tous: &[Candidat]) -> Result<Vec<Puce>> {
    let v = demander(reglages, consigne, &format!("Messages :\n{}", serde_json::to_string(&avec_corps(tous))?)).await?;
    Ok(v.get("puces")
        .and_then(|x| x.as_array())
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let texte = p.get("texte")?.as_str()?.trim().to_string();
            let messages = p
                .get("ids")
                .and_then(|x| x.as_array())
                .into_iter()
                .flatten()
                .filter_map(|u| tous.get(u.as_u64()? as usize).cloned())
                .collect();
            (!texte.is_empty()).then_some(Puce { texte, messages })
        })
        .collect())
}

const CONSIGNE_REPONDRE: &str = "Tu es Lora, l'assistante mail de Mathis. Parmi les messages listés, repère \
ceux qui ATTENDENT UNE RÉPONSE de l'utilisateur : une question posée, une demande, un devis ou une date à \
confirmer, un client ou un collègue qui attend. Pas les notifications automatiques, newsletters, factures ni \
accusés de réception.";

const FORMAT_REPONDRE: &str = "Réponds UNIQUEMENT par un objet JSON entre <json> et </json> : \
{\"messages\":[{\"id\":0,\"raison\":\"courte explication\"}]}. N'inclus que ceux qui attendent une réponse.";

async fn a_repondre(reglages: &Reglages, consigne: &str, tous: &[Candidat]) -> Result<Vec<(Candidat, String)>> {
    let v = demander(reglages, consigne, &format!("Messages :\n{}", serde_json::to_string(&avec_corps(tous))?)).await?;
    Ok(v.get("messages")
        .and_then(|x| x.as_array())
        .into_iter()
        .flatten()
        .filter_map(|m| Some((par_id(tous, m)?.clone(), m.get("raison").and_then(|x| x.as_str()).unwrap_or("").to_string())))
        .collect())
}

/// Le désabonnement d'un message lu : l'en-tête `List-Unsubscribe`,
/// sinon un lien « se désabonner » du corps, qui ne s'ouvrira qu'au navigateur.
pub fn desabonnement_message(m: &crate::imap::Message) -> Option<Desabonnement> {
    lire_desabonnement(&m.brut).or_else(|| {
        let url = m.html.as_deref().and_then(lien_du_corps)?;
        Some(Desabonnement { url: Some(url), ..Default::default() })
    })
}

/// Le premier lien `http(s)` du HTML dont le texte ou l'adresse parle de
/// désabonnement.
pub fn lien_du_corps(html: &str) -> Option<String> {
    const MOTS: [&str; 9] = ["unsubscribe", "désabonn", "desabonn", "d&eacute;sabonn", "désinscri", "desinscri", "d&eacute;sinscri", "opt-out", "optout"];
    // Minuscules ASCII : les positions restent celles de l'original, dont
    // l'adresse est reprise telle quelle (la casse d'une URL compte).
    let bas = html.to_ascii_lowercase();
    let mut depart = 0;
    while let Some(i) = bas[depart..].find("<a").map(|i| i + depart) {
        let fin_tag = bas[i..].find('>').map(|x| x + i)?;
        let fin = bas[fin_tag..].find("</a").map(|x| x + fin_tag).unwrap_or(bas.len());
        depart = fin_tag + 1;
        let tag = &bas[i..fin_tag];
        let Some(h) = tag.find("href=") else { continue };
        let reste = &html[i + h + 5..fin_tag];
        let url = match reste.chars().next() {
            Some(q @ ('"' | '\'')) => reste[1..].split(q).next().unwrap_or(""),
            _ => reste.split(|c: char| c.is_whitespace()).next().unwrap_or(""),
        };
        let url = url.trim().replace("&amp;", "&");
        if !url.to_ascii_lowercase().starts_with("http") {
            continue;
        }
        let texte = html[fin_tag + 1..fin].to_lowercase();
        if MOTS.iter().any(|m| texte.contains(m) || url.to_lowercase().contains(m)) {
            return Some(url);
        }
    }
    None
}

/// Désabonnement : POST en un clic s'il est annoncé, sinon ouverture du lien
/// dans le navigateur. Rend ce qui a été fait. Un `mailto:` seul est rendu à
/// l'appelant, qui envoie le message.
pub async fn desabonner(d: &Desabonnement) -> Result<String> {
    match (&d.url, d.un_clic) {
        (Some(u), true) => {
            let rep = reqwest::Client::new()
                .post(u)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body("List-Unsubscribe=One-Click")
                .timeout(std::time::Duration::from_secs(30))
                .send()
                .await?;
            Ok(format!("désabonnement en un clic : HTTP {}", rep.status().as_u16()))
        }
        (Some(u), false) => {
            crate::systeme::ouvrir(u)?;
            Ok("lien de désabonnement ouvert dans le navigateur".into())
        }
        (None, _) => bail!("pas de lien web"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_lien_de_desabonnement_se_trouve_dans_le_corps() {
        let h = r#"<p><a href="https://x.fr/Promo">Voir</a> <a class=f href='https://x.fr/U?a=1&amp;B=2'>Se <b>d&eacute;sabonner</b></a></p>"#;
        assert_eq!(lien_du_corps(h).as_deref(), Some("https://x.fr/U?a=1&B=2"));
        assert_eq!(lien_du_corps(r#"<A HREF="https://n.io/unsubscribe/9">ici</A>"#).as_deref(), Some("https://n.io/unsubscribe/9"));
        assert!(lien_du_corps(r#"<a href="mailto:x@y.fr">Unsubscribe</a><a href="https://a.fr">Accueil</a>"#).is_none());
    }

    #[test]
    fn les_citations_ne_partent_pas_au_modele() {
        let t = "Bonjour,\n\n\nPeux-tu confirmer ?\n> ancienne ligne\nMerci\nLe 26/09/2026 à 10:00, Pierre a écrit :\nvieux fil";
        assert_eq!(sans_citations(t), "Bonjour,\n\nPeux-tu confirmer ?\nMerci");
    }

    #[test]
    fn le_json_se_lit_sous_toutes_ses_formes() {
        assert_eq!(extraire_json("<json>{\"a\":1}</json>").unwrap()["a"], 1);
        assert_eq!(extraire_json("```json\n{\"a\":2}\n```").unwrap()["a"], 2);
        assert_eq!(extraire_json("voici : {\"a\":3} voilà").unwrap()["a"], 3);
        assert!(extraire_json("rien").is_none());
    }

    #[test]
    fn le_desabonnement_se_lit_dans_les_en_tetes() {
        let brut = b"From: news@x.fr\r\nList-Unsubscribe: <mailto:unsub@x.fr?subject=stop>,\r\n <https://x.fr/u?id=1>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\r\ncorps";
        let d = lire_desabonnement(brut).unwrap();
        assert_eq!(d.url.as_deref(), Some("https://x.fr/u?id=1"));
        assert_eq!(d.mailto.as_deref(), Some("unsub@x.fr?subject=stop"));
        assert!(d.un_clic);
        assert!(lire_desabonnement(b"From: a@b.c\r\n\r\nx").is_none());
    }

    #[test]
    fn une_decision_s_apprend_apres_deux_fois_sans_contradiction() {
        let mut m = Memoire::default();
        let d = |a: Action| Decision { action: a, dossier: None, date: "2026-09-21".into() };
        let c = m.comptes.entry("moi".into()).or_default();
        c.insert("news@x.fr".into(), vec![d(Action::Corbeille)]);
        c.insert("promo@y.fr".into(), vec![d(Action::Corbeille), d(Action::Corbeille)]);
        c.insert("ami@z.fr".into(), vec![d(Action::Corbeille), d(Action::Garder)]);
        assert!(m.apprise("moi", "news@x.fr").is_none(), "une seule fois");
        assert_eq!(m.apprise("moi", "promo@y.fr").map(|d| &d.action), Some(&Action::Corbeille));
        assert!(m.apprise("moi", "ami@z.fr").is_none(), "contradiction");
    }
}
