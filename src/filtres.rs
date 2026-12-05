//! Règles de tri des mails : appliquées par Mathis à l'arrivée, et
//! gardées sur le poste (`~/.config/mathis/regles.json`), sans Joris.
//!
//! Elles remplacent les filtres Thunderbird, qui ne triaient que Thunderbird
//! ouvert et sur un seul poste. [`importer_thunderbird`] les reprend une fois
//! (lecture seule du profil) ; les règles importées arrivent **désactivées**,
//! à relire avant de les allumer.
//!
//! # Seuls les messages NOUVEAUX sont triés
//!
//! Chaque compte garde un repère (UIDVALIDITY, prochain UID à trier) dans
//! `~/.mathis/tri_reperes.json` : le courrier arrivé pendant que Mathis était
//! arrêté (poste éteint, redéploiement) est trié au redémarrage. Sans repère
//! (premier passage, ou UIDVALIDITY changée), on part de l'`UIDNEXT` : ce qui
//! est déjà dans l'INBOX n'est pas touché, comme un filtre Thunderbird qui ne
//! s'applique qu'au courrier entrant.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::comptes::Compte;
use crate::imap::Session;


#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Condition {
    /// `from`, `to`, `subject`, `any`, `attachment` (valeur : `any`, `pdf`,
    /// `doc`, `xls`, `csv` ; l'opérateur est alors sans objet)
    pub field: String,
    /// `contains`, `equals`, `starts`, `ends`
    pub op: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Regle {
    pub id: Option<i64>,
    pub name: String,
    pub enabled: bool,
    pub position: i64,
    /// Adresse du compte visé, ou `@domaine` pour tous les comptes du
    /// domaine ; `None` = tous.
    pub account: Option<String>,
    /// `all` ou `any`
    pub match_mode: String,
    pub conditions: Vec<Condition>,
    /// `move`, `copy`, `read`, `trash`, `forward`
    pub action: String,
    pub folder: Option<String>,
    pub stop: bool,
    /// Marque aussi le message lu (déplacer, copier, corbeille).
    pub mark_read: bool,
    /// `forward` : les adresses où transférer le message, séparées par des virgules.
    pub forward_to: Option<String>,
}

impl Default for Regle {
    fn default() -> Self {
        Self {
            id: None,
            name: String::new(),
            enabled: true,
            position: 0,
            account: None,
            match_mode: "any".into(),
            conditions: vec![Condition { field: "from".into(), op: "contains".into(), value: String::new() }],
            action: "move".into(),
            folder: None,
            stop: true,
            mark_read: false,
            forward_to: None,
        }
    }
}

/// Ce qu'on compare : les en-têtes d'un message, en minuscules.
#[derive(Debug, Default, Clone)]
pub struct Entetes {
    pub de: String,
    pub a: String,
    pub sujet: String,
    /// Pour ne pas copier deux fois le même message.
    pub message_id: Option<String>,
    /// Extensions des pièces jointes ; `None` tant qu'aucune règle ne les a
    /// demandées (il faut le corps du message pour les connaître).
    pub pieces: Option<Vec<String>>,
    /// Marqué prioritaire par l'expéditeur.
    pub important: bool,
}

/// La famille d'une extension de pièce jointe, pour la condition « Pièce jointe ».
pub fn famille_piece(ext: &str) -> Option<&'static str> {
    match ext {
        "pdf" => Some("pdf"),
        "doc" | "docx" | "docm" | "odt" | "rtf" => Some("doc"),
        "xls" | "xlsx" | "xlsm" | "ods" => Some("xls"),
        "csv" => Some("csv"),
        _ => None,
    }
}

impl Condition {
    fn vraie(&self, e: &Entetes) -> bool {
        let v = self.value.to_lowercase();
        let tester = |cible: &str| match self.op.as_str() {
            "equals" => cible.trim() == v || cible.split(',').any(|x| adresse(x) == v),
            "starts" => cible.trim_start().starts_with(&v),
            "ends" => cible.trim_end().ends_with(&v),
            _ => cible.contains(&v),
        };
        match self.field.as_str() {
            "attachment" => e.pieces.as_ref().is_some_and(|p| match v.as_str() {
                "any" | "" => !p.is_empty(),
                famille => p.iter().any(|x| famille_piece(x) == Some(famille)),
            }),
            "priority" => e.important,
            "from" => tester(&e.de),
            "to" => tester(&e.a),
            "subject" => tester(&e.sujet),
            _ => tester(&e.de) || tester(&e.a) || tester(&e.sujet),
        }
    }
}

/// `jean@exemple.fr` est dans `@exemple.fr` (casse ignorée).
pub fn dans_domaine(email: &str, domaine: &str) -> bool {
    email.to_lowercase().ends_with(&domaine.to_lowercase())
}

fn adresse(x: &str) -> String {
    let x = x.trim();
    match (x.rfind('<'), x.rfind('>')) {
        (Some(d), Some(f)) if d < f => x[d + 1..f].to_lowercase(),
        _ => x.to_lowercase(),
    }
}

impl Regle {
    pub fn concerne(&self, compte: &Compte) -> bool {
        match (self.domaine(), self.account.as_deref()) {
            (Some(d), _) => dans_domaine(&compte.email, d),
            (None, a) => a.is_none_or(|a| a.eq_ignore_ascii_case(&compte.email)),
        }
    }

    /// `@d6soft.fr` : la règle vise tous les comptes du domaine.
    pub fn domaine(&self) -> Option<&str> {
        self.account.as_deref().filter(|a| a.starts_with('@'))
    }

    /// L'adresse d'un compte précis ; `None` pour « tous » ou un domaine.
    pub fn compte_precis(&self) -> Option<&str> {
        self.account.as_deref().filter(|a| !a.starts_with('@'))
    }

    /// Rang de la portée dans l'ordre d'application : tous (0), domaine (1),
    /// compte (2).
    pub fn niveau(&self) -> u8 {
        match (&self.account, self.domaine()) {
            (None, _) => 0,
            (Some(_), Some(_)) => 1,
            _ => 2,
        }
    }

    /// La règle a besoin des pièces jointes du message.
    pub fn veut_pieces(&self) -> bool {
        self.conditions.iter().any(|c| c.field == "attachment")
    }

    /// Les actions qui rangent dans un dossier, et le demandent donc.
    pub fn a_un_dossier(&self) -> bool {
        matches!(self.action.as_str(), "move" | "copy")
    }

    /// Les actions qui laissent le message en place : les règles suivantes
    /// s'y appliquent encore, sauf « Arrêter ici ».
    pub fn laisse_en_place(&self) -> bool {
        matches!(self.action.as_str(), "read" | "copy" | "forward")
    }

    /// Les adresses d'une règle « transférer ».
    pub fn destinataires(&self) -> Vec<String> {
        self.forward_to.as_deref().unwrap_or_default().split([',', ';']).map(str::trim).filter(|a| !a.is_empty()).map(str::to_string).collect()
    }

    pub fn correspond(&self, e: &Entetes) -> bool {
        if self.conditions.is_empty() {
            return false;
        }
        // Les pièces jointes s'ajoutent toujours en ET (et en OU entre elles) :
        // « sujet contient facture OU invoice, ET pièce jointe PDF ».
        let pieces: Vec<&Condition> = self.conditions.iter().filter(|c| c.field == "attachment").collect();
        self.textes_correspondent(e) && (pieces.is_empty() || pieces.iter().any(|c| c.vraie(e)))
    }

    /// Les conditions hors pièces jointes (De, À, Sujet), selon le mode.
    /// Évaluées d'abord : chercher les pièces demande le corps du message.
    pub fn textes_correspondent(&self, e: &Entetes) -> bool {
        let textes: Vec<&Condition> = self.conditions.iter().filter(|c| c.field != "attachment").collect();
        textes.is_empty() || if self.match_mode == "all" { textes.iter().all(|c| c.vraie(e)) } else { textes.iter().any(|c| c.vraie(e)) }
    }

    /// La règle depuis une ligne JSON (fichier local, ou Lortask à la reprise).
    pub fn depuis(l: &Value) -> Option<Self> {
        let texte = |k: &str| l.get(k).and_then(|v| v.as_str()).map(str::to_string).filter(|s| !s.is_empty());
        let booleen = |k: &str| l.get(k).map(|v| v.as_bool().unwrap_or_else(|| v.as_i64().unwrap_or(0) != 0)).unwrap_or(false);
        let conditions = match l.get("conditions") {
            Some(Value::String(s)) => serde_json::from_str(s).ok()?,
            Some(v @ Value::Array(_)) => serde_json::from_value(v.clone()).ok()?,
            _ => return None,
        };
        Some(Self {
            id: l.get("id").and_then(|v| v.as_i64()),
            name: texte("name")?,
            enabled: booleen("enabled"),
            position: l.get("position").and_then(|v| v.as_i64()).unwrap_or(0),
            account: texte("account"),
            match_mode: texte("match_mode").unwrap_or_else(|| "all".into()),
            conditions,
            action: texte("action").unwrap_or_else(|| "move".into()),
            folder: texte("folder"),
            stop: booleen("stop"),
            mark_read: booleen("mark_read"),
            forward_to: texte("forward_to"),
        })
    }

    pub fn corps(&self) -> Value {
        json!({
            "name": self.name, "enabled": self.enabled, "position": self.position,
            "account": self.account, "match_mode": self.match_mode, "conditions": self.conditions,
            "action": self.action, "folder": self.folder, "stop": self.stop, "mark_read": self.mark_read,
            "forward_to": self.forward_to,
        })
    }
}

// ── Stockage local ─────────────────────────────────────────────────────────

/// Les règles vivent sur le poste : `~/.config/mathis/regles.json`,
/// sans Joris ni Titan. Mathis en est seul maître.
fn chemin() -> PathBuf {
    crate::config::dossier().join("regles.json")
}

/// Les règles, dans leur ordre d'application ; sans `regles.json`, la liste est vide.
pub fn lister() -> Result<Vec<Regle>> {
    let lignes: Vec<Value> = match std::fs::read_to_string(chemin()) {
        Ok(t) => serde_json::from_str(&t).context("regles.json illisible")?,
        Err(_) => Vec::new(),
    };
    let mut r: Vec<Regle> = lignes.iter().filter_map(Regle::depuis).collect();
    // Tous les comptes, puis le domaine, puis le compte : une règle de domaine
    // passe avant celles de chacun de ses comptes, sans ranger la liste à la main.
    r.sort_by_key(|x| (x.niveau(), x.position));
    Ok(r)
}

fn ligne(r: &Regle) -> Value {
    let mut v = r.corps();
    v["id"] = json!(r.id);
    v
}

/// Les règles brutes du fichier, telles quelles (coffre partagé) :
/// l'ordre et les `id` d'origine sont gardés, sans tri ni filtrage.
pub fn lignes_brutes() -> Vec<Value> {
    std::fs::read_to_string(chemin()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Remplace le fichier des règles par celui du coffre (dernier écrit gagne).
pub fn remplacer_brut(lignes: &[Value]) -> Result<()> {
    let c = chemin();
    if let Some(d) = c.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = c.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(lignes)?)?;
    std::fs::rename(tmp, c)?;
    Ok(())
}

/// Écrit les règles, atomiquement : le tri et la fenêtre les lisent à tout moment.
fn ecrire(regles: &[Regle]) -> Result<()> {
    let c = chemin();
    if let Some(d) = c.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = c.with_extension("json.tmp");
    let lignes: Vec<Value> = regles.iter().map(ligne).collect();
    std::fs::write(&tmp, serde_json::to_vec_pretty(&lignes)?)?;
    std::fs::rename(tmp, c)?;
    Ok(())
}

/// Crée (sans `id`) ou remplace (avec `id`) une règle.
pub fn enregistrer(r: &Regle) -> Result<()> {
    let mut regles = lister()?;
    match r.id.and_then(|id| regles.iter().position(|x| x.id == Some(id))) {
        Some(i) => regles[i] = r.clone(),
        None => {
            let id = regles.iter().filter_map(|x| x.id).max().unwrap_or(0) + 1;
            regles.push(Regle { id: Some(id), ..r.clone() });
        }
    }
    ecrire(&regles)
}

/// Deux règles qui font la même chose : même portée, mêmes conditions (dans
/// n'importe quel ordre, sans égard à la casse, comme le tri les compare), même
/// mode, même action et même cible. Le nom et les options n'entrent pas en compte.
fn meme(a: &Regle, b: &Regle) -> bool {
    let conditions = |r: &Regle| {
        let mut c: Vec<(String, String, String)> =
            r.conditions.iter().map(|c| (c.field.to_lowercase(), c.op.to_lowercase(), c.value.to_lowercase())).collect();
        c.sort();
        c
    };
    let adresses = |r: &Regle| {
        let mut d: Vec<String> = r.destinataires().iter().map(|x| x.to_lowercase()).collect();
        d.sort();
        d
    };
    a.account.as_deref().map(str::to_lowercase) == b.account.as_deref().map(str::to_lowercase)
        && (a.conditions.len() < 2 || a.match_mode == b.match_mode)
        && conditions(a) == conditions(b)
        && a.action == b.action
        && (!a.a_un_dossier() || a.folder == b.folder)
        && (a.action != "forward" || adresses(a) == adresses(b))
}

/// Ajoute une règle en dernière position (`mathis regles ajouter`), sauf si la
/// même existe déjà : rend son n° et `true` si elle vient d'être créée.
pub fn ajouter(r: Regle) -> Result<(i64, bool)> {
    let regles = lister()?;
    if let Some(id) = regles.iter().find(|x| meme(x, &r)).and_then(|x| x.id) {
        return Ok((id, false));
    }
    let position = regles.iter().map(|x| x.position).max().map_or(0, |p| p + 1);
    enregistrer(&Regle { id: None, position, ..r })?;
    let id = lister()?.iter().filter_map(|x| x.id).max().context("règle non enregistrée")?;
    Ok((id, true))
}

/// Échange la place de deux règles (flèches ↑↓ de la liste).
pub fn echanger(a: i64, b: i64) -> Result<()> {
    let mut regles = lister()?;
    let pa = regles.iter().position(|x| x.id == Some(a)).context("règle introuvable")?;
    let pb = regles.iter().position(|x| x.id == Some(b)).context("règle introuvable")?;
    let (x, y) = (regles[pa].position, regles[pb].position);
    regles[pa].position = y;
    regles[pb].position = x;
    ecrire(&regles)
}

pub fn supprimer(id: i64) -> Result<()> {
    let mut regles = lister()?;
    regles.retain(|x| x.id != Some(id));
    ecrire(&regles)
}

// ── Import Thunderbird ─────────────────────────────────────────────────────

/// Les `msgFilterRules.dat` des comptes IMAP du profil Thunderbird par défaut.
pub fn fichiers_thunderbird() -> Vec<PathBuf> {
    // %APPDATA%\Thunderbird\Profiles, ~/Library/Application Support/Thunderbird/Profiles.
    let racine = if cfg!(any(windows, target_os = "macos")) {
        dirs::config_dir().unwrap_or_default().join("Thunderbird").join("Profiles")
    } else {
        crate::config::home().join(".thunderbird")
    };
    let mut sortie = Vec::new();
    for profil in std::fs::read_dir(&racine).into_iter().flatten().flatten() {
        let imap = profil.path().join("ImapMail");
        for serveur in std::fs::read_dir(&imap).into_iter().flatten().flatten() {
            let f = serveur.path().join("msgFilterRules.dat");
            if f.is_file() {
                sortie.push(f);
            }
        }
    }
    sortie.sort();
    sortie
}

/// Traduit un fichier de filtres Thunderbird. Rend les règles reprises et ce
/// qui ne l'a pas été (action ou condition sans équivalent), pour le dire.
pub fn lire_thunderbird(texte: &str) -> (Vec<Regle>, Vec<String>) {
    let mut regles = Vec::new();
    let mut ecarts = Vec::new();
    // Un filtre = un bloc qui commence à `name=`.
    let mut bloc: Vec<(String, String)> = Vec::new();
    let mut blocs: Vec<Vec<(String, String)>> = Vec::new();
    for ligne in texte.lines() {
        let Some((k, v)) = ligne.split_once('=') else { continue };
        let v = v.trim().trim_matches('"').replace("\\\"", "\"");
        if k == "name" && !bloc.is_empty() {
            blocs.push(std::mem::take(&mut bloc));
        }
        if k != "version" && k != "logging" {
            bloc.push((k.to_string(), v));
        }
    }
    if !bloc.is_empty() {
        blocs.push(bloc);
    }
    for (rang, b) in blocs.iter().enumerate() {
        let val = |k: &str| b.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone());
        let nom = val("name").unwrap_or_else(|| format!("filtre {rang}"));
        let enabled = val("enabled").as_deref() == Some("yes");
        // Les actions se suivent en couples action / actionValue.
        let mut actions: Vec<(String, Option<String>)> = Vec::new();
        for (i, (k, v)) in b.iter().enumerate() {
            if k == "action" {
                let valeur = b.get(i + 1).filter(|(k2, _)| k2 == "actionValue").map(|(_, v2)| v2.clone());
                actions.push((v.clone(), valeur));
            }
        }
        let lu = actions.iter().any(|(a, _)| a == "Mark read");
        let (action, folder, compte) = if let Some((_, Some(url))) = actions.iter().find(|(a, _)| a == "Move to folder") {
            let (compte, dossier) = url_dossier(url);
            ("move", Some(dossier), compte)
        } else if actions.iter().any(|(a, _)| a == "Mark read") {
            ("read", None, None)
        } else {
            ecarts.push(format!("« {nom} » : action non reprise ({})", actions.iter().map(|(a, _)| a.as_str()).collect::<Vec<_>>().join(", ")));
            continue;
        };
        let condition = val("condition").unwrap_or_default();
        let (mode, conditions, refusees) = lire_conditions(&condition);
        for r in refusees {
            ecarts.push(format!("« {nom} » : condition non reprise ({r})"));
        }
        if conditions.is_empty() {
            ecarts.push(format!("« {nom} » : aucune condition reprise"));
            continue;
        }
        regles.push(Regle {
            id: None,
            name: nom.chars().take(80).collect(),
            // Importée ÉTEINTE, même si elle était active dans Thunderbird :
            // elle se relit avant de trier du vrai courrier.
            enabled: false,
            position: rang as i64,
            account: compte,
            match_mode: mode,
            conditions,
            action: action.into(),
            folder,
            stop: true,
            mark_read: lu && action != "read",
            forward_to: None,
        });
        let _ = enabled;
    }
    (regles, ecarts)
}

/// `imap://jean%40exemple.fr@mail.hebergeur.net/INBOX/Clients/dupont`
/// → (`jean@exemple.fr`, `INBOX.Clients.dupont`).
fn url_dossier(url: &str) -> (Option<String>, String) {
    let reste = url.strip_prefix("imap://").unwrap_or(url);
    let (autorite, chemin) = reste.split_once('/').unwrap_or((reste, ""));
    let compte = autorite.rsplit_once('@').map(|(u, _)| u.replace("%40", "@").to_lowercase());
    let chemin = chemin.replace("%20", " ");
    (compte, crate::surveillance::nom_imap(&chemin))
}

/// `OR (from,contains,x) OR (subject,begins with,y)` → mode et conditions.
fn lire_conditions(c: &str) -> (String, Vec<Condition>, Vec<String>) {
    let mode = if c.trim_start().starts_with("AND") { "all" } else { "any" };
    let mut conditions = Vec::new();
    let mut refusees = Vec::new();
    for morceau in c.split('(').skip(1) {
        let interieur = morceau.rsplit_once(')').map(|(a, _)| a).unwrap_or(morceau);
        let parts: Vec<&str> = interieur.splitn(3, ',').collect();
        if parts.len() != 3 {
            continue;
        }
        let field = match parts[0].trim() {
            "from" => "from",
            "to" | "cc" | "to or cc" => "to",
            "subject" => "subject",
            autre => {
                refusees.push(format!("champ {autre}"));
                continue;
            }
        };
        let op = match parts[1].trim() {
            "contains" => "contains",
            "is" => "equals",
            "begins with" => "starts",
            "ends with" => "ends",
            autre => {
                refusees.push(format!("opérateur {autre}"));
                continue;
            }
        };
        conditions.push(Condition { field: field.into(), op: op.into(), value: parts[2].trim().to_string() });
    }
    (mode.into(), conditions, refusees)
}

/// Toutes les règles Thunderbird du poste, avec leurs écarts.
pub fn importer_thunderbird() -> (Vec<Regle>, Vec<String>) {
    let mut regles = Vec::new();
    let mut ecarts = Vec::new();
    for f in fichiers_thunderbird() {
        if let Ok(t) = std::fs::read_to_string(&f) {
            let (r, e) = lire_thunderbird(&t);
            regles.extend(r);
            ecarts.extend(e.into_iter().map(|x| format!("{} — {x}", nom_court(&f))));
        }
    }
    // Deux serveurs Thunderbird pour un même compte peuvent porter la même
    // règle : on n'en garde qu'une par (nom, compte).
    let mut vues = std::collections::HashSet::new();
    regles.retain(|r| vues.insert((r.name.clone(), r.account.clone())));
    for (i, r) in regles.iter_mut().enumerate() {
        r.position = i as i64;
    }
    (regles, ecarts)
}

fn nom_court(f: &Path) -> String {
    f.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

// ── Application ────────────────────────────────────────────────────────────

/// Préfixe d'un dossier local dans le champ `folder` d'une règle :
/// `local:Projets` range dans le dossier local « Projets », hors serveur.
pub const PREFIXE_LOCAL: &str = "local:";

/// Où une règle « déplacer » range le message.
#[derive(Debug, PartialEq)]
pub enum Cible {
    Serveur(String),
    Local(String),
}

/// La destination d'une règle pour un compte. Une règle « Tous les comptes »
/// cherche son dossier sur le compte, puis parmi les dossiers locaux.
pub fn cible(r: &Regle, connus: &[crate::imap::Dossier], locaux: &[crate::imap::Dossier]) -> Option<Cible> {
    // Un dossier resté d'une ancienne action (déplacer, puis transférer) ne compte pas.
    if !r.a_un_dossier() {
        return None;
    }
    let d = r.folder.as_deref()?;
    if let Some(l) = d.strip_prefix(PREFIXE_LOCAL) {
        return Some(Cible::Local(l.to_string()));
    }
    if r.compte_precis().is_some() {
        return Some(Cible::Serveur(d.to_string()));
    }
    dossier_par_nom(d, connus)
        .map(|x| Cible::Serveur(x.nom.clone()))
        .or_else(|| dossier_par_nom(d, locaux).map(|x| Cible::Local(x.nom.clone())))
}

/// Le dossier d'un compte que désigne une règle « Tous les comptes » : par son
/// nom complet, sinon par son libellé (`local`, `Hebergeurs`), le plus proche de
/// la racine s'il y en a plusieurs. `None` : le compte ne l'a pas.
pub fn dossier_par_nom<'a>(nom: &str, dossiers: &'a [crate::imap::Dossier]) -> Option<&'a crate::imap::Dossier> {
    dossiers
        .iter()
        .filter(|d| d.selectionnable && (d.nom == nom || d.libelle().eq_ignore_ascii_case(nom)))
        .min_by_key(|d| (d.nom != nom, d.profondeur()))
}

/// Réveille le tri sans attendre sa minute : la synchro le sonne quand l'IDLE
/// voit bouger une INBOX.
pub static REVEIL: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Le tri d'un compte : les règles actives qui le concernent, appliquées aux
/// nouveaux messages de son INBOX. Rend le repère suivant, ce qui a été fait,
/// et les dossiers du serveur qui ont reçu un message. `spam` : les messages
/// d'expéditeurs bloqués partent d'abord en quarantaine, sans attendre la
/// boucle du spam (2 min au démarrage puis 15 min).
pub async fn trier(s: &mut Session, compte: &Compte, regles: &[Regle], depuis: u32, spam: Option<&crate::spam::Liste>) -> Result<(u32, Vec<String>, Vec<String>, usize)> {
    trier_dans(s, compte, "INBOX", regles, depuis, false, spam).await
}

/// Le tri d'un dossier quelconque (Lora › Trier joue les règles sur tout un
/// compte ou un domaine). `essai` : rien n'est touché, `fait` dit ce qui
/// serait fait.
pub async fn trier_dans(s: &mut Session, compte: &Compte, dossier: &str, regles: &[Regle], depuis: u32, essai: bool, spam: Option<&crate::spam::Liste>) -> Result<(u32, Vec<String>, Vec<String>, usize)> {
    let (nouveaux, suivant) = s.entetes_depuis(dossier, depuis).await?;
    let mut fait = Vec::new();
    let mut destinations: Vec<String> = Vec::new();
    // Copies sautées parce que le message est déjà dans la destination.
    let mut deja = 0;
    // Une règle « Tous les comptes » nomme son dossier : il se cherche dans
    // l'arborescence de chaque compte.
    let connus = crate::cache::dossiers_connus(&compte.nom).unwrap_or_default();
    let corbeille = crate::comptes::corbeille(compte, Some(&connus));
    let locaux = crate::cache::dossiers_locaux();
    let quarantaine = spam.and_then(|_| crate::spam::dossiers_spam(&connus).1);
    // Le premier message en échec : le repère s'y arrête pour qu'il soit
    // retenté au passage suivant. Sans ça, une coupure pendant le tri faisait
    // sauter les messages pour de bon (25 restés en INBOX d un compte le 07/10).
    let mut echec = None;
    'messages: for (uid, mut e) in nouveaux {
        // Expéditeur bloqué : quarantaine, marqué lu, et aucune règle ne joue.
        if let (Some(liste), Some(q)) = (spam, quarantaine.as_deref()) {
            // `de` porte le nom affiché (« Plex <hello@m.plex.tv> ») : l'adresse
            // seule est comparée à la liste.
            let brut = e.de.rsplit_once('<').and_then(|(_, x)| x.split_once('>')).map_or(e.de.as_str(), |(x, _)| x);
            let a = crate::spam::normaliser(brut);
            if !a.is_empty() && liste.bloque(&a) {
                let r = if essai { Ok(()) } else {
                    if let Err(err) = s.marquer_lu(dossier, uid, true).await {
                        tracing::warn!("[spam] {} : {uid} non marqué lu ({err:#})", compte.nom);
                    }
                    s.deplacer(dossier, uid, q).await
                };
                match r {
                    Ok(()) => {
                        if !destinations.iter().any(|d| d == q) {
                            destinations.push(q.to_string());
                        }
                        fait.push(format!("{} › {} : {uid} « {} » → {q} (expéditeur {a} bloqué)", compte.nom, crate::imap::decoder_mutf7(dossier), e.sujet));
                    }
                    Err(err) => {
                        tracing::warn!("[spam] {} : {uid} de {a} non mis en quarantaine ({err:#}) — repris au prochain passage", compte.nom);
                        echec = Some(uid);
                        break 'messages;
                    }
                }
                continue;
            }
        }
        for r in regles.iter().filter(|r| r.enabled && r.concerne(compte)) {
            // Les pièces ne se cherchent que si le reste correspond déjà : sans
            // ça, une règle « Pièce jointe » téléchargeait toute l'INBOX (50 s
            // pour Factures D6SOFT le 26/09, pour 0 message).
            if r.veut_pieces() && e.pieces.is_none() && r.textes_correspondent(&e) {
                e.pieces = Some(pieces(s, &compte.nom, dossier, uid).await);
            }
            if !r.correspond(&e) {
                continue;
            }
            // Déjà là où la règle le rangerait : il ne reste que le « lu » (la
            // règle dmarc range dans INBOX pour marquer lu, vu le 04/10).
            if matches!(cible(r, &connus, &locaux), Some(Cible::Serveur(ref d)) if d == dossier) {
                if !r.mark_read {
                    continue;
                }
                let fait_lu = if essai { Ok(()) } else { s.marquer_lu(dossier, uid, true).await };
                match fait_lu {
                    Ok(()) => fait.push(format!("{} › {} : {uid} « {} » marqué lu (règle {})", compte.nom, crate::imap::decoder_mutf7(dossier), e.sujet, r.name)),
                    Err(err) => {
                        tracing::warn!("[regles] {} : {uid}, règle {} : marquer lu : {err:#}", compte.nom, r.name);
                        echec = Some(uid);
                        break 'messages;
                    }
                }
                if r.stop || !r.laisse_en_place() {
                    break;
                }
                continue;
            }
            if essai {
                if r.action == "copy" {
                    if let Some(Cible::Serveur(d)) = cible(r, &connus, &locaux) {
                        if deja_copie_serveur(s, &d, &e).await {
                            deja += 1;
                            continue;
                        }
                    }
                }
                let quoi = match (r.action.as_str(), cible(r, &connus, &locaux)) {
                    ("copy", Some(Cible::Local(d))) if e.message_id.as_deref().is_some_and(|m| crate::cache::local_a_message_id(&d, m)) => {
                        deja += 1;
                        continue;
                    }
                    ("move", Some(Cible::Serveur(d))) => format!("→ {}", crate::imap::decoder_mutf7(&d)),
                    ("move", Some(Cible::Local(d))) => format!("→ Local › {}", crate::imap::decoder_mutf7(&d)),
                    ("copy", Some(Cible::Serveur(d))) => format!("copié dans {}", crate::imap::decoder_mutf7(&d)),
                    ("copy", Some(Cible::Local(d))) => format!("copié dans Local › {}", crate::imap::decoder_mutf7(&d)),
                    ("read", _) => "marqué lu".into(),
                    ("trash", _) if corbeille.is_some() => "→ corbeille".into(),
                    ("forward", _) if !r.destinataires().is_empty() => format!("transféré à {}", r.destinataires().join(", ")),
                    _ => continue,
                };
                let quoi = if r.mark_read && r.action != "read" { format!("{quoi}, marqué lu") } else { quoi };
                fait.push(format!("{} › {} : {uid} « {} » {quoi} (règle {})", compte.nom, crate::imap::decoder_mutf7(dossier), e.sujet, r.name));
                if r.stop || !r.laisse_en_place() {
                    break;
                }
                continue;
            }
            // Marqué lu avant d'être rangé : le drapeau part avec le message.
            let range = match r.action.as_str() {
                "move" | "copy" => cible(r, &connus, &locaux).is_some(),
                "trash" => corbeille.is_some(),
                "forward" => !r.destinataires().is_empty(),
                _ => false,
            };
            let lu = r.mark_read && range;
            if lu {
                if let Err(err) = s.marquer_lu(dossier, uid, true).await {
                    tracing::warn!("[regles] {} : {uid}, règle {} : marquer lu : {err:#}", compte.nom, r.name);
                }
            }
            let resultat = match r.action.as_str() {
                "move" => match cible(r, &connus, &locaux) {
                    Some(Cible::Serveur(d)) => s.deplacer(dossier, uid, &d).await.map(|_| {
                        if !destinations.contains(&d) {
                            destinations.push(d.clone());
                        }
                        format!("→ {d}")
                    }),
                    Some(Cible::Local(d)) => ranger_en_local(s, compte, dossier, uid, &d).await.map(|_| format!("→ Local › {}", crate::imap::decoder_mutf7(&d))),
                    None => {
                        tracing::info!("[regles] {} : règle {}, dossier « {} » absent de ce compte — ignorée", compte.nom, r.name, r.folder.as_deref().unwrap_or("?"));
                        continue;
                    }
                },
                // La copie laisse le message dans l'INBOX : les règles suivantes
                // s'y appliquent encore.
                "copy" => match cible(r, &connus, &locaux) {
                    Some(Cible::Serveur(d)) if deja_copie_serveur(s, &d, &e).await => {
                        deja += 1;
                        continue;
                    }
                    Some(Cible::Local(d)) if e.message_id.as_deref().is_some_and(|m| crate::cache::local_a_message_id(&d, m)) => {
                        deja += 1;
                        continue;
                    }
                    Some(Cible::Serveur(d)) => s.copier(dossier, uid, &d).await.map(|_| {
                        if !destinations.contains(&d) {
                            destinations.push(d.clone());
                        }
                        format!("copié dans {d}")
                    }),
                    Some(Cible::Local(d)) => copier_en_local(s, dossier, uid, &d).await.map(|_| format!("copié dans Local › {}", crate::imap::decoder_mutf7(&d))),
                    None => {
                        tracing::info!("[regles] {} : règle {}, dossier « {} » absent de ce compte — ignorée", compte.nom, r.name, r.folder.as_deref().unwrap_or("?"));
                        continue;
                    }
                },
                "read" => s.marquer_lu(dossier, uid, true).await.map(|_| "marqué lu".to_string()),
                "forward" => match transferer(s, compte, dossier, uid, &r.destinataires()).await {
                    Ok(false) => {
                        deja += 1;
                        continue;
                    }
                    res => res.map(|_| format!("transféré à {}", r.destinataires().join(", "))),
                },
                "trash" => match &corbeille {
                    Some(d) => s.deplacer(dossier, uid, d).await.map(|_| format!("→ {d}")),
                    None => continue,
                },
                _ => continue,
            };
            let resultat = resultat.map(|quoi| if lu { format!("{quoi}, marqué lu") } else { quoi });
            match resultat {
                Ok(quoi) => fait.push(format!("{} › {} : {uid} « {} » {quoi} (règle {})", compte.nom, crate::imap::decoder_mutf7(dossier), e.sujet, r.name)),
                Err(err) => {
                    tracing::warn!("[regles] {} : {uid}, règle {} : {err:#} — repris au prochain passage", compte.nom, r.name);
                    echec = Some(uid);
                    break 'messages;
                }
            }
            // Un déplacement sort le message de l'INBOX : aucune autre règle
            // ne peut plus s'y appliquer.
            if r.stop || !r.laisse_en_place() {
                break;
            }
        }
    }
    Ok((echec.unwrap_or(suivant), fait, destinations, deja))
}

/// Joue des règles choisies sur une portée (Lora › Trier) : les dossiers de
/// chaque compte visé — `dossier` s'il est donné, sinon tous hors corbeille,
/// spam et brouillons. La portée propre de chaque règle reste respectée, et
/// une règle éteinte joue quand même : on l'a choisie. `essai` : rien n'est
/// touché. Rend ce qui est (ou serait) fait, et un bilan.
pub async fn jouer(regles: &[Regle], comptes_vises: &[String], dossier: Option<&str>, essai: bool, dire: crate::synchro::Dire) -> (Vec<String>, String) {
    let regles: Vec<Regle> = regles.iter().map(|r| Regle { enabled: true, ..r.clone() }).collect();
    let comptes = match crate::comptes::charger() {
        Ok(c) => c,
        Err(e) => return (Vec::new(), format!("❌ {e:#}")),
    };
    let (mut lignes, mut deja_la, mut erreurs, mut dossiers_vus) = (Vec::new(), 0, Vec::new(), 0);
    for c in comptes.iter().filter(|c| comptes_vises.contains(&c.nom) && regles.iter().any(|r| r.concerne(c))) {
        let sources: Vec<String> = match dossier {
            Some(d) => vec![d.to_string()],
            None => crate::cache::dossiers_connus(&c.nom)
                .unwrap_or_default()
                .into_iter()
                .filter(|d| d.selectionnable && !matches!(d.role, Some("trash" | "junk" | "drafts")))
                .map(|d| d.nom)
                .collect(),
        };
        let res: Result<()> = async {
            let mut s = Session::ouvrir(c).await?;
            for source in &sources {
                dossiers_vus += 1;
                match trier_dans(&mut s, c, source, &regles, 1, essai, None).await {
                    Ok((_, fait, destinations, deja)) => {
                        deja_la += deja;
                        if !essai {
                            for d in destinations {
                                dire(crate::travail::Nouvelle::Range { compte: c.nom.clone(), dossier: d });
                            }
                            if !fait.is_empty() {
                                dire(crate::travail::Nouvelle::Range { compte: c.nom.clone(), dossier: source.clone() });
                            }
                            for f in &fait {
                                tracing::info!("[regles] jouer : {f}");
                            }
                        }
                        lignes.extend(fait);
                    }
                    Err(e) => erreurs.push(format!("{} › {} : {e:#}", c.nom, crate::imap::decoder_mutf7(source))),
                }
            }
            s.fermer().await;
            Ok(())
        }
        .await;
        if let Err(e) = res {
            erreurs.push(format!("{} : {e:#}", c.nom));
        }
    }
    let mut bilan = format!(
        "{} message(s) {} dans {dossiers_vus} dossier(s)",
        lignes.len(),
        if essai { "seraient traités" } else { "traités" }
    );
    if deja_la > 0 {
        bilan.push_str(&format!(", {deja_la} déjà copié(s) auparavant"));
    }
    if !erreurs.is_empty() {
        bilan.push_str(&format!(" — ❌ {}", erreurs.join(" ; ")));
    }
    (lignes, bilan)
}

/// Copie le message dans un dossier local, puis l'ôte du serveur : à la
/// corbeille du compte si elle est connue, sinon effacé (la copie locale reste).
async fn ranger_en_local(s: &mut Session, compte: &Compte, source: &str, uid: u32, dossier: &str) -> Result<()> {
    copier_en_local(s, source, uid, dossier).await?;
    match crate::comptes::corbeille(compte, crate::cache::dossiers_connus(&compte.nom).as_deref()) {
        Some(t) => s.deplacer(source, uid, &t).await,
        None => s.effacer(source, &[uid]).await,
    }
}

/// Les extensions des pièces jointes d'un message : le cache d'abord, le
/// serveur s'il ne l'a pas encore (message tout juste arrivé).
async fn pieces(s: &mut Session, compte: &str, source: &str, uid: u32) -> Vec<String> {
    let en_cache = crate::cache::dossier(compte, source).and_then(|d| d.index.messages.get(&uid).and_then(|e| e.pieces.clone()));
    if let Some(p) = en_cache {
        return p;
    }
    match s.telecharger_de(source, &[uid]).await {
        Ok(v) => v.into_iter().next().map(|(_, _, _, brut)| crate::cache::extensions_pieces(&brut)).unwrap_or_default(),
        Err(err) => {
            tracing::warn!("[regles] {compte} : pièces de {uid} illisibles ({err:#})");
            Vec::new()
        }
    }
}

/// Le drapeau IMAP des messages transférés (celui de Thunderbird).
const TRANSFERE: &str = "$Forwarded";

/// Transfère le message (`Fwd:` depuis le compte, pièces comprises) puis lui
/// pose `$Forwarded`. Rend `false` sans rien envoyer s'il le porte déjà : sans
/// ça, « Exécuter », qui rejoue toute l'INBOX, renverrait tout.
async fn transferer(s: &mut Session, compte: &Compte, dossier: &str, uid: u32, a: &[String]) -> Result<bool> {
    if a.is_empty() {
        return Ok(false);
    }
    let (_, drapeaux, _, brut) = s.telecharger_de(dossier, &[uid]).await?.into_iter().next().context("message introuvable")?;
    if drapeaux.iter().any(|d| d.contains(TRANSFERE)) {
        return Ok(false);
    }
    let m = crate::imap::analyser(uid, brut)?;
    let b = crate::smtp::Brouillon { a: a.join(", "), ..crate::smtp::Brouillon::transfert(&m) };
    crate::smtp::envoyer(compte, &b.construire(compte, false)?).await?;
    // Envoyé : un drapeau refusé ne doit pas faire retenter l'envoi.
    if let Err(err) = s.marquer_transfere(dossier, uid).await {
        tracing::warn!("[regles] {} : {uid} transféré, drapeau {TRANSFERE} refusé : {err:#}", compte.nom);
    }
    Ok(true)
}

/// Le message est déjà dans le dossier du serveur (même `Message-ID`).
async fn deja_copie_serveur(s: &mut Session, dossier: &str, e: &Entetes) -> bool {
    match e.message_id.as_deref() {
        Some(m) => s.a_message_id(dossier, m).await.unwrap_or(false),
        None => false,
    }
}

/// Rejoue une règle sur toute l'INBOX de chaque compte qu'elle vise (bouton
/// « Exécuter »), même éteinte. Rend le bilan à afficher.
pub async fn executer(r: &Regle, dire: crate::synchro::Dire) -> String {
    let regle = [Regle { enabled: true, stop: true, ..r.clone() }];
    let comptes = match crate::comptes::charger() {
        Ok(c) => c,
        Err(e) => return format!("❌ {e:#}"),
    };
    let mut total = 0;
    let mut deja_la = 0;
    let mut erreurs = Vec::new();
    for c in comptes.iter().filter(|c| r.concerne(c)) {
        let res = async {
            let mut s = Session::ouvrir(c).await?;
            let res = trier(&mut s, c, &regle, 1, None).await;
            s.fermer().await;
            res
        }
        .await;
        match res {
            Ok((_, fait, destinations, deja)) => {
                deja_la += deja;
                for d in destinations {
                    dire(crate::travail::Nouvelle::Range { compte: c.nom.clone(), dossier: d });
                }
                if !fait.is_empty() {
                    dire(crate::travail::Nouvelle::Range { compte: c.nom.clone(), dossier: "INBOX".into() });
                }
                for f in &fait {
                    tracing::info!("[regles] exécuter : {f}");
                }
                total += fait.len();
            }
            Err(e) => erreurs.push(format!("{} : {e:#}", c.nom)),
        }
    }
    let mut bilan = format!("Règle « {} » exécutée : {total} message(s) traité(s)", r.name);
    if deja_la > 0 {
        bilan.push_str(&format!(", {deja_la} déjà copié(s) auparavant"));
    }
    if !erreurs.is_empty() {
        bilan.push_str(&format!(" — ❌ {}", erreurs.join(" ; ")));
    }
    bilan
}

/// Dépose une copie du message dans un dossier local ; l'INBOX n'est pas touchée.
async fn copier_en_local(s: &mut Session, source: &str, uid: u32, dossier: &str) -> Result<()> {
    let (_, drapeaux, _, brut) = s.telecharger_de(source, &[uid]).await?.into_iter().next().context("message introuvable")?;
    crate::cache::deposer_local(dossier, &brut, drapeaux).map(|_| ())
}

/// La boucle de fond : toutes les minutes, les nouveaux messages de chaque
/// INBOX passent par les règles.
pub async fn boucle(mut comptes: Vec<Compte>, dire: crate::synchro::Dire) {
    let mut reperes = charger_reperes();
    let mut regles: Vec<Regle> = Vec::new();
    // La même erreur n'est dite qu'une fois, pas toutes les minutes.
    let mut derniere_erreur = String::new();
    loop {
        crate::comptes::relire(&mut comptes);
        match lister() {
            Ok(r) => {
                regles = r;
                derniere_erreur.clear();
            }
            Err(e) => {
                let e = format!("{e:#}");
                if e != derniere_erreur {
                    tracing::warn!("[regles] règles illisibles ({e}) — dernières connues gardées");
                    derniere_erreur = e;
                }
            }
        }
        // Relu à chaque passage : la case des Paramètres agit sans relance.
        let config = crate::config::Config::charger().ok();
        let actif = config.as_ref().map(|c| c.tri.actif).unwrap_or(true);
        let actives: &[Regle] = if actif { &regles } else { &[] };
        // Le spam actif met en quarantaine dès l'arrivée, sur cette même
        // session : pas de connexion de plus.
        let liste = config
            .as_ref()
            .is_some_and(|c| c.spam.actif && c.spam.appliquer)
            .then(|| crate::spam::Liste::depuis(&crate::spam::lignes_brutes()));
        if liste.is_some() || actives.iter().any(|r| r.enabled) {
            for c in &comptes {
                if liste.is_none() && !actives.iter().any(|r| r.enabled && r.concerne(c)) {
                    continue;
                }
                let res = async {
                    let mut s = Session::ouvrir(c).await?;
                    let (validite, uid_suivant, _, _) = s.etat_dossier("INBOX").await?;
                    let depuis = match reperes.get(&c.nom) {
                        Some(&(v, u)) if v == validite => u,
                        // Premier passage, ou INBOX renumérotée : on part de
                        // l'UIDNEXT, rien d'existant n'est trié.
                        _ => uid_suivant,
                    };
                    let r = trier(&mut s, c, actives, depuis, liste.as_ref()).await;
                    s.fermer().await;
                    r.map(|(suivant, fait, destinations, _)| (validite, suivant, fait, destinations))
                }
                .await;
                match res {
                    Ok((validite, suivant, fait, destinations)) => {
                        // Le dossier qui a reçu le message se resynchronise
                        // tout de suite : son badge n'attend pas le tour de 5 min.
                        for d in destinations {
                            dire(crate::travail::Nouvelle::Range { compte: c.nom.clone(), dossier: d });
                        }
                        // L'INBOX aussi : le message en est sorti (ou a été lu) sur
                        // la connexion du tri, que l'IDLE de la synchro peut ne pas
                        // voir ; sans ça, son non-lu restait jusqu'au tour suivant.
                        if !fait.is_empty() {
                            dire(crate::travail::Nouvelle::Range { compte: c.nom.clone(), dossier: "INBOX".into() });
                        }
                        if reperes.insert(c.nom.clone(), (validite, suivant)) != Some((validite, suivant)) {
                            if let Err(e) = enregistrer_reperes(&reperes) {
                                tracing::warn!("[regles] repères non enregistrés : {e}");
                            }
                        }
                        for f in fait {
                            tracing::info!("[regles] {f}");
                        }
                    }
                    Err(e) => tracing::warn!("[regles] {} : {e:#}", c.nom),
                }
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => {}
            _ = REVEIL.notified() => {}
        }
    }
}

/// Les repères du tri, par compte : (UIDVALIDITY de l'INBOX, prochain UID à trier).
fn chemin_reperes() -> PathBuf {
    crate::config::etat().join("tri_reperes.json")
}

fn charger_reperes() -> HashMap<String, (u32, u32)> {
    std::fs::read_to_string(chemin_reperes()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn enregistrer_reperes(reperes: &HashMap<String, (u32, u32)>) -> std::io::Result<()> {
    let chemin = chemin_reperes();
    if let Some(d) = chemin.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = chemin.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(reperes).unwrap_or_default())?;
    std::fs::rename(tmp, chemin)
}

/// L'import Thunderbird : ajoute les règles absentes (même nom, même compte),
/// éteintes.
pub fn importer() -> Result<(usize, Vec<String>)> {
    let (regles, ecarts) = importer_thunderbird();
    let existantes = lister().context("règles existantes")?;
    let mut ajoutees = 0;
    let depart = existantes.iter().map(|r| r.position).max().unwrap_or(-1) + 1;
    for (i, r) in regles.into_iter().enumerate() {
        if existantes.iter().any(|e| e.name == r.name && e.account == r.account) {
            continue;
        }
        enregistrer(&Regle { id: None, position: depart + i as i64, ..r })?;
        ajoutees += 1;
    }
    Ok((ajoutees, ecarts))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meme_regle_sans_egard_au_nom_ni_a_la_casse() {
        let sujet = |v: &str| Condition { field: "subject".into(), op: "contains".into(), value: v.into() };
        let a = Regle {
            name: "a".into(),
            account: Some("support@d6soft.fr".into()),
            conditions: vec![sujet("[PROJET][studio-exemple]")],
            folder: Some("INBOX.PROJET.studio-exemple".into()),
            ..Regle::default()
        };
        let b = Regle { name: "b".into(), account: Some("Support@D6soft.fr".into()), conditions: vec![sujet("[projet][STUDIO-EXEMPLE]")], mark_read: true, ..a.clone() };
        assert!(meme(&a, &b));
        assert!(!meme(&a, &Regle { folder: Some("INBOX.PROJET.autre".into()), ..a.clone() }));
        assert!(!meme(&a, &Regle { account: None, ..a.clone() }));
        assert!(!meme(&a, &Regle { conditions: vec![sujet("[PROJET][autre]")], ..a.clone() }));
    }

    #[test]
    fn le_transfert_garde_ses_adresses_et_laisse_le_message() {
        let r = Regle { name: "Copie compta".into(), action: "forward".into(), forward_to: Some(" a@x.fr, b@y.com ;; ".into()), folder: Some("INBOX".into()), ..Default::default() };
        assert_eq!(r.destinataires(), vec!["a@x.fr", "b@y.com"]);
        assert!(r.laisse_en_place());
        // Un dossier resté d'une ancienne action n'est pas une destination.
        assert_eq!(cible(&r, &[], &[]), None);
        let relue = Regle::depuis(&r.corps()).expect("relue");
        assert_eq!(relue.forward_to, r.forward_to);
    }

    #[test]
    fn la_piece_jointe_est_toujours_en_et() {
        let cond = |f: &str, v: &str| Condition { field: f.into(), op: "contains".into(), value: v.into() };
        let r = Regle {
            match_mode: "any".into(),
            conditions: vec![cond("subject", "facture"), cond("subject", "invoice"), cond("attachment", "pdf"), cond("attachment", "xls")],
            ..Default::default()
        };
        let e = |sujet: &str, p: &[&str]| Entetes {
            de: String::new(),
            a: String::new(),
            sujet: sujet.into(),
            message_id: None,
            pieces: Some(p.iter().map(|x| x.to_string()).collect()),
            important: false,
        };
        assert!(r.correspond(&e("invoice 12", &["pdf"])));
        assert!(r.correspond(&e("facture 3", &["xlsx"])));
        assert!(!r.correspond(&e("facture 3", &[])));
        assert!(!r.correspond(&e("bonjour", &["pdf"])));
    }

    #[test]
    fn la_condition_piece_jointe_lit_la_famille() {
        let c = |v: &str| Condition { field: "attachment".into(), op: "contains".into(), value: v.into() };
        let e = |p: Option<Vec<&str>>| Entetes {
            de: String::new(),
            a: String::new(),
            sujet: String::new(),
            message_id: None,
            pieces: p.map(|v| v.into_iter().map(str::to_string).collect()),
            important: false,
        };
        assert!(c("pdf").vraie(&e(Some(vec!["pdf"]))));
        assert!(c("doc").vraie(&e(Some(vec!["png", "docx"]))));
        assert!(c("xls").vraie(&e(Some(vec!["ods"]))));
        assert!(!c("xls").vraie(&e(Some(vec!["csv"]))));
        assert!(c("any").vraie(&e(Some(vec!["zip"]))));
        assert!(!c("any").vraie(&e(Some(vec![]))));
        assert!(!c("pdf").vraie(&e(None)));
    }

    #[test]
    fn le_niveau_suit_la_portee() {
        let r = |a: Option<&str>| Regle { account: a.map(str::to_string), ..Default::default() };
        assert_eq!(r(None).niveau(), 0);
        assert_eq!(r(Some("@d6soft.fr")).niveau(), 1);
        assert_eq!(r(Some("support@d6soft.fr")).niveau(), 2);
    }

    #[test]
    fn une_regle_de_domaine_vise_tous_ses_comptes() {
        let r = Regle { account: Some("@d6soft.fr".into()), ..Default::default() };
        assert!(dans_domaine("support@d6soft.fr", r.domaine().unwrap()));
        assert!(dans_domaine("Jean.Martin@EXEMPLE.fr", "@exemple.fr"));
        assert!(!dans_domaine("jean@gmail.com", "@exemple.fr"));
        assert!(r.compte_precis().is_none());
    }

    #[test]
    fn une_regle_range_en_local_si_le_compte_n_a_pas_le_dossier() {
        let d = |nom: &str, delim: &str| crate::imap::Dossier { nom: nom.into(), delimiteur: Some(delim.into()), selectionnable: true, role: None };
        let serveur = [d("INBOX", "."), d("INBOX.Hebergeurs", ".")];
        let locaux = [d("local", "/"), d("Projets/2026", "/")];
        let r = |compte: Option<&str>, dossier: &str| Regle { account: compte.map(String::from), folder: Some(dossier.into()), ..Regle::default() };
        assert_eq!(cible(&r(None, "Hebergeurs"), &serveur, &locaux), Some(Cible::Serveur("INBOX.Hebergeurs".into())));
        assert_eq!(cible(&r(None, "local"), &serveur, &locaux), Some(Cible::Local("local".into())), "repli sur le dossier local");
        assert_eq!(cible(&r(Some("a@b.fr"), "local:Projets/2026"), &serveur, &locaux), Some(Cible::Local("Projets/2026".into())));
        assert_eq!(cible(&r(None, "absent"), &serveur, &locaux), None);
    }

    #[test]
    fn une_regle_de_tous_les_comptes_trouve_son_dossier_par_son_nom() {
        let d = |nom: &str| crate::imap::Dossier { nom: nom.into(), delimiteur: Some(".".into()), selectionnable: true, role: None };
        let ds = [d("INBOX"), d("INBOX.Archive.Hebergeurs"), d("INBOX.Hebergeurs"), d("INBOX.Sant&AOk-")];
        assert_eq!(dossier_par_nom("hebergeurs", &ds).map(|x| x.nom.as_str()), Some("INBOX.Hebergeurs"), "le moins profond");
        assert_eq!(dossier_par_nom("Santé", &ds).map(|x| x.nom.as_str()), Some("INBOX.Sant&AOk-"), "libellé décodé");
        assert_eq!(dossier_par_nom("INBOX.Archive.Hebergeurs", &ds).map(|x| x.nom.as_str()), Some("INBOX.Archive.Hebergeurs"));
        assert!(dossier_par_nom("local", &ds).is_none());
    }

    const TB: &str = r#"version="9"
logging="no"
name="INPI"
enabled="yes"
type="17"
action="Move to folder"
actionValue="imap://jean.martin%40exemple.fr@mail.hebergeur.net/INBOX/Administratif/INPI"
action="Mark read"
condition="OR (from,contains,inpi.fr) OR (subject,contains,INPI)"
name="Lu d'office"
enabled="yes"
type="17"
action="Mark read"
condition="AND (from,is,noreply@x.fr) AND (subject,begins with,[Rapport)"
name="Priorité"
enabled="yes"
type="17"
action="Change priority"
actionValue="Highest"
condition="OR (from,contains,boss)"
"#;

    #[test]
    fn les_filtres_thunderbird_se_traduisent() {
        let (r, ecarts) = lire_thunderbird(TB);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].name, "INPI");
        assert_eq!(r[0].account.as_deref(), Some("jean.martin@exemple.fr"));
        assert_eq!(r[0].folder.as_deref(), Some("INBOX.Administratif.INPI"));
        assert_eq!(r[0].match_mode, "any");
        assert_eq!(r[0].conditions.len(), 2);
        assert!(!r[0].enabled, "importée éteinte");
        assert!(r[0].mark_read, "Move + Mark read : le lu est repris");
        assert_eq!(r[1].action, "read");
        assert!(!r[1].mark_read);
        assert_eq!(r[1].match_mode, "all");
        assert_eq!(r[1].conditions[1].op, "starts");
        assert_eq!(ecarts.len(), 1, "{ecarts:?}");
    }

    #[test]
    fn une_regle_se_verifie_sur_les_entetes() {
        let (r, _) = lire_thunderbird(TB);
        let e = Entetes { de: "service <contact@inpi.fr>".into(), a: String::new(), sujet: "dépôt".into(), message_id: None, pieces: None, important: false };
        assert!(r[0].correspond(&e));
        let e = Entetes { de: "noreply@x.fr".into(), a: String::new(), sujet: "[rapport] du jour".into(), message_id: None, pieces: None, important: false };
        assert!(r[1].correspond(&e));
        let e = Entetes { de: "noreply@x.fr".into(), a: String::new(), sujet: "autre".into(), message_id: None, pieces: None, important: false };
        assert!(!r[1].correspond(&e), "AND : les deux conditions");
    }

    #[test]
    fn la_priorite_se_lit_dans_les_entetes_et_les_regles() {
        let lire = |h: &str| {
            let brut = format!("From: a@x.fr\r\n{h}\r\nSubject: s\r\n\r\n");
            mail_parser::MessageParser::default().parse_headers(brut.as_bytes()).is_some_and(|m| crate::imap::prioritaire(&m))
        };
        assert!(lire("X-Priority: 1 (Highest)"));
        assert!(lire("X-Priority: 2"));
        assert!(lire("Importance: High"));
        assert!(lire("Priority: urgent"));
        assert!(!lire("X-Priority: 3 (Normal)"));
        assert!(!lire("Importance: normal"));
        let c = Condition { field: "priority".into(), op: "contains".into(), value: String::new() };
        let e = |important| Entetes { important, ..Default::default() };
        assert!(c.vraie(&e(true)));
        assert!(!c.vraie(&e(false)));
    }
}
