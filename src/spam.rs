//! Liste de spammeurs (lot 5), reprise de `titan/src/modules/spamlist.rs` sur
//! le transport IMAP natif.
//!
//! Trois passes, sur chaque compte :
//!
//! ```text
//!   1 collecte      INBOX.spam + dossiers indésirables  ->  expéditeurs vus
//!   2 signalement   expéditeurs non signalés ->  Signal Spam
//!   3 application   INBOX                    ->  vers INBOX.spam (sinon Junk) si bloqué
//! ```
//!
//! La liste vit sur le poste, dans `~/.mathis/spam.json` : Mathis la
//! détient seul, sans Joris ni Titan. Elle garde la forme des lignes que Joris
//! rendait (`value`, `kind`, `occurrences`, `decision`, `reported_code`…) et a
//! été amorcée par la dernière liste connue (`spam-cache.json`).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde_json::{json, Value};

use crate::comptes::Compte;
use crate::config::Spam;
use crate::imap::Session;

/// Le dossier du filtre serveur de l'hébergeur, préféré pour la quarantaine : c'est
/// là que l'utilisateur voit déjà le spam.
const QUARANTAINE_PREFEREE: &str = "INBOX.spam";
/// Adresses distinctes d'un même domaine à partir desquelles le domaine entier
/// est bloqué.
const SEUIL_DOMAINE: usize = 3;
const MAX_PAR_DOSSIER: u32 = 500;

/// Domaines mutualisés que le blocage par domaine ne doit JAMAIS emporter :
/// trois spams passés par Gmail bloqueraient sinon tous les clients sur Gmail.
const LISTE_BLANCHE: &[&str] = &[
    "gmail.com", "googlemail.com", "outlook.com", "outlook.fr", "hotmail.com", "hotmail.fr", "live.com",
    "live.fr", "yahoo.com", "yahoo.fr", "orange.fr", "wanadoo.fr", "free.fr", "sfr.fr", "laposte.net",
    "bbox.fr", "icloud.com", "me.com", "protonmail.com", "proton.me", "sendgrid.net", "mailgun.org",
    "amazonses.com", "sendinblue.com", "brevo.com", "mailchimp.com", "mandrillapp.com", "sparkpostmail.com",
];

/// Ce qu'une personne a décidé d'une valeur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Auto,
    Bloquee,
    Autorisee,
}

impl Decision {
    /// Miroir de la contrainte CHECK de la migration 142.
    pub fn code(self) -> &'static str {
        match self {
            Decision::Auto => "auto",
            Decision::Bloquee => "bloquee",
            Decision::Autorisee => "autorisee",
        }
    }

    pub fn libelle(self) -> &'static str {
        match self {
            Decision::Auto => "auto",
            Decision::Bloquee => "bloquée",
            Decision::Autorisee => "autorisée",
        }
    }
}

/// Une ligne de la liste, telle que la fenêtre l'affiche.
#[derive(Debug, Clone, PartialEq)]
pub struct Ligne {
    pub genre: String,
    pub valeur: String,
    pub premier_vu: String,
    pub dernier_vu: String,
    pub occurrences: u32,
    pub signale: Option<i64>,
    pub decision: Decision,
    pub bloque: bool,
}

#[derive(Debug, Clone)]
struct Entree {
    genre: String,
    occurrences: u32,
    signale: Option<i64>,
}

/// La liste en mémoire : ce que Joris rend, réparti en trois collections.
#[derive(Debug, Default)]
pub struct Liste {
    entrees: HashMap<String, Entree>,
    autorisees: HashSet<String>,
    bloquees: HashSet<String>,
}

impl Liste {
    pub fn depuis(lignes: &[Value]) -> Self {
        let mut l = Self { autorisees: LISTE_BLANCHE.iter().map(|d| d.to_string()).collect(), ..Default::default() };
        for x in lignes {
            let Some(v) = x.get("value").and_then(|v| v.as_str()).map(str::to_lowercase) else { continue };
            match x.get("decision").and_then(|v| v.as_str()) {
                Some("autorisee") => {
                    l.autorisees.insert(v.clone());
                }
                Some("bloquee") => {
                    l.bloquees.insert(v.clone());
                }
                _ => {}
            }
            l.entrees.insert(
                v.clone(),
                Entree {
                    genre: x
                        .get("kind")
                        .and_then(|v| v.as_str())
                        .unwrap_or(if v.contains('@') { "adresse" } else { "domaine" })
                        .to_string(),
                    occurrences: x.get("occurrences").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                    signale: x.get("reported_code").and_then(|v| v.as_i64()),
                },
            );
        }
        l
    }

    /// Enregistre une occurrence ; `true` si l'adresse était inconnue. Une
    /// adresse autorisée n'y entre jamais : c'est ce qui rend un déblocage
    /// durable face à une collecte qui relit tout le dossier de spam.
    fn enregistrer(&mut self, adresse: &str) -> bool {
        if self.autorisees.contains(adresse) {
            return false;
        }
        match self.entrees.get_mut(adresse) {
            Some(e) => {
                e.occurrences += 1;
                false
            }
            None => {
                self.entrees.insert(adresse.into(), Entree { genre: "adresse".into(), occurrences: 1, signale: None });
                true
            }
        }
    }

    /// Les domaines qui atteignent le seuil, hors domaines autorisés.
    fn domaines_a_bloquer(&self) -> Vec<String> {
        let mut par_domaine: HashMap<String, HashSet<&str>> = HashMap::new();
        for (v, e) in &self.entrees {
            if e.genre == "adresse" {
                if let Some(d) = domaine(v) {
                    par_domaine.entry(d).or_default().insert(v);
                }
            }
        }
        let mut sortie: Vec<String> = par_domaine
            .into_iter()
            .filter(|(d, a)| a.len() >= SEUIL_DOMAINE && !self.autorisees.contains(d) && !self.bloquees.contains(d))
            .map(|(d, _)| d)
            .collect();
        sortie.sort();
        sortie
    }

    /// `true` si l'adresse doit être mise en quarantaine. L'autorisation
    /// explicite passe avant tout, y compris avant un domaine bloqué.
    pub fn bloque(&self, adresse: &str) -> bool {
        if self.autorisees.contains(adresse) {
            return false;
        }
        if self.bloquees.contains(adresse) || self.entrees.get(adresse).is_some_and(|e| e.genre == "adresse") {
            return true;
        }
        domaine(adresse).is_some_and(|d| {
            !self.autorisees.contains(&d)
                && (self.bloquees.contains(&d) || self.entrees.get(&d).is_some_and(|e| e.genre == "domaine"))
        })
    }

    /// L'adresse, ou son domaine, a-t-elle été autorisée par l'utilisateur
    /// (« Pas un spam », 🛡) ? La liste blanche intégrée ne compte pas : elle
    /// couvre des fournisseurs entiers, dont le spam aussi passe.
    pub fn autorisee_explicitement(&self, adresse: &str) -> bool {
        let explicite = |v: &str| self.autorisees.contains(v) && !LISTE_BLANCHE.contains(&v);
        explicite(adresse) || domaine(adresse).is_some_and(|d| explicite(&d))
    }

    /// Les valeurs explicitement autorisées (adresses et domaines), hors liste
    /// blanche des fournisseurs : ce sont les expéditeurs de confiance.
    pub fn autorisees_explicites(&self) -> Vec<String> {
        self.autorisees.iter().filter(|v| !LISTE_BLANCHE.contains(&v.as_str())).cloned().collect()
    }

    fn non_signalees(&self) -> HashSet<String> {
        self.entrees
            .iter()
            .filter(|(_, e)| e.genre == "adresse" && e.signale.is_none())
            .map(|(v, _)| v.clone())
            .collect()
    }

    pub fn decision(&self, valeur: &str) -> Decision {
        if self.autorisees.contains(valeur) && !LISTE_BLANCHE.contains(&valeur) {
            Decision::Autorisee
        } else if self.bloquees.contains(valeur) {
            Decision::Bloquee
        } else {
            Decision::Auto
        }
    }
}

/// Un domaine mutualisé (Gmail, Outlook, routeurs d'envoi…) : le bloquer
/// emporterait des expéditeurs légitimes.
pub fn domaine_protege(domaine: &str) -> bool {
    LISTE_BLANCHE.contains(&domaine.trim().to_lowercase().as_str())
}

pub fn domaine(adresse: &str) -> Option<String> {
    adresse.rsplit_once('@').map(|(_, d)| d.trim().to_lowercase()).filter(|d| !d.is_empty())
}

/// Minuscules, et retrait du `+tag` : `spam+1@x.fr` et `spam+2@x.fr` sont le
/// même expéditeur pour le seuil de domaine.
pub fn normaliser(adresse: &str) -> String {
    let a = adresse.trim().to_lowercase();
    let Some((local, dom)) = a.rsplit_once('@') else { return a };
    let local = local.split_once('+').map(|(l, _)| l).unwrap_or(local);
    format!("{local}@{dom}")
}

// ── Stockage local ─────────────────────────────────────────────────────────

fn chemin() -> PathBuf {
    crate::config::etat().join("spam.json")
}

/// La liste brute, sur le poste. Au premier appel, elle est amorcée par la
/// dernière liste reçue de Joris (`spam-cache.json`).
pub fn lignes_brutes() -> Vec<Value> {
    let lire = |p: PathBuf| std::fs::read(p).ok().and_then(|t| serde_json::from_slice::<Vec<Value>>(&t).ok());
    match lire(chemin()) {
        Some(l) => l,
        None => {
            let l = lire(crate::config::etat().join("spam-cache.json")).unwrap_or_default();
            if !l.is_empty() {
                tracing::info!("[spam] liste locale amorcée par spam-cache.json ({} entrée(s))", l.len());
                let _ = ecrire(&l);
            }
            l
        }
    }
}

/// Écrit la liste, atomiquement : la fenêtre et la CLI la lisent à tout moment.
fn ecrire(lignes: &[Value]) -> Result<()> {
    let c = chemin();
    if let Some(d) = c.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = c.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(lignes)?)?;
    std::fs::rename(tmp, c)?;
    Ok(())
}

/// Remplace la liste locale par celle du coffre fusionnée.
pub fn ecrire_lignes(lignes: &[Value]) -> Result<()> {
    ecrire(lignes)
}

fn aujourd_hui() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// La ligne d'une valeur, créée si elle manque.
fn ligne<'a>(lignes: &'a mut Vec<Value>, valeur: &str) -> &'a mut Value {
    let i = match lignes.iter().position(|x| x.get("value").and_then(|v| v.as_str()).is_some_and(|v| v.eq_ignore_ascii_case(valeur))) {
        Some(i) => i,
        None => {
            let jour = aujourd_hui();
            lignes.push(json!({
                "value": valeur,
                "kind": if valeur.contains('@') { "adresse" } else { "domaine" },
                "occurrences": 0, "first_seen": jour, "last_seen": jour,
                "decision": "auto", "reported_code": null, "decided_at": null,
            }));
            lignes.len() - 1
        }
    };
    &mut lignes[i]
}

/// Enregistre une collecte : une occurrence de plus par expéditeur vu, et le
/// code rendu par Signal Spam quand il a été signalé.
fn collecter(vus: &[String], codes: &HashMap<String, i64>) -> Result<()> {
    let mut lignes = lignes_brutes();
    let jour = aujourd_hui();
    for v in vus {
        let x = ligne(&mut lignes, v);
        let n = x.get("occurrences").and_then(|n| n.as_u64()).unwrap_or(0);
        x["occurrences"] = json!(n + 1);
        x["last_seen"] = json!(jour);
        if let Some(c) = codes.get(v) {
            x["reported_code"] = json!(c);
            x["reported_at"] = json!(jour);
        }
    }
    ecrire(&lignes)
}

/// La dernière liste : de quoi savoir quels expéditeurs sont de confiance.
pub fn liste_cache() -> Liste {
    Liste::depuis(&lignes_brutes())
}

/// La liste pour la fenêtre, triée. Le booléen (liste de secours) ne vaut plus
/// jamais vrai : la liste est locale.
pub fn lignes() -> (Vec<Ligne>, bool) {
    let brutes = lignes_brutes();
    let liste = Liste::depuis(&brutes);
    let texte = |x: &Value, k: &str| x.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("-").to_string();
    let mut sortie: Vec<Ligne> = brutes
        .iter()
        .filter_map(|x| {
            let valeur = x.get("value").and_then(|v| v.as_str())?.to_lowercase();
            let e = liste.entrees.get(&valeur)?;
            Some(Ligne {
                genre: e.genre.clone(),
                premier_vu: texte(x, "first_seen"),
                dernier_vu: texte(x, "last_seen"),
                occurrences: e.occurrences,
                signale: e.signale,
                decision: liste.decision(&valeur),
                bloque: liste.bloque(&valeur),
                valeur,
            })
        })
        .collect();
    sortie.sort_by(|a, b| a.valeur.cmp(&b.valeur));
    (sortie, false)
}

/// Pose une décision sur une adresse ou un domaine.
pub fn decider(valeur: &str, decision: Decision) -> Result<()> {
    let valeur = valeur.trim().to_lowercase();
    if valeur.is_empty() {
        return Ok(());
    }
    // Lire puis réécrire la liste : un spam groupé lance plusieurs
    // signalements en parallèle, qui ne doivent pas s'écraser l'un l'autre.
    static VERROU: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _garde = VERROU.lock().unwrap_or_else(|e| e.into_inner());
    let mut lignes = lignes_brutes();
    appliquer_decision(&mut lignes, &valeur, decision);
    ecrire(&lignes)?;
    tracing::info!("[spam] {valeur} : {}", decision.libelle());
    Ok(())
}

/// Pose la décision dans les lignes. « Auto » sur une valeur jamais vue en
/// spam retire sa ligne au lieu d'en créer une : toute ligne d'adresse vaut
/// blocage (cf. [`Liste::bloque`]), et remettre en automatique une adresse
/// autorisée l'aurait bloquée (une adresse d'équipe, le 24/09).
fn appliquer_decision(lignes: &mut Vec<Value>, valeur: &str, decision: Decision) {
    if decision == Decision::Auto {
        let i = lignes.iter().position(|l| l.get("value").and_then(|v| v.as_str()) == Some(valeur));
        match i {
            None => return,
            Some(i) if lignes[i].get("occurrences").and_then(|v| v.as_i64()).unwrap_or(0) == 0 => {
                lignes.remove(i);
                return;
            }
            Some(_) => {}
        }
    }
    let x = ligne(lignes, valeur);
    x["decision"] = json!(decision.code());
    x["decided_at"] = json!(chrono::Local::now().to_rfc3339());
}

// ── Signal Spam ────────────────────────────────────────────────────────────

/// Contrat relevé par Titan dans l'extension officielle Thunderbird v2.1.0 :
/// corps `x-www-form-urlencoded`, `dossier=0&message=<base64>`, Basic auth.
pub async fn signaler(reglages: &Spam, brut: &[u8]) -> Result<Option<u16>> {
    poster(reglages, &format!("dossier=0&message={}", encoder_formulaire(&base64(brut)))).await
}

/// Teste le compte sans rien signaler : un message vide est refusé en 401
/// quand les identifiants sont faux, et rendu en 200 (pas 202 : rien n'est
/// enregistré) quand ils sont bons — relevé le 29/11.
pub async fn tester(reglages: &Spam) -> Result<String> {
    match poster(reglages, "dossier=0&message=").await? {
        None => anyhow::bail!("compte ou commande du mot de passe vide"),
        Some(401) | Some(403) => anyhow::bail!("identifiants refusés par Signal Spam (401)"),
        Some(c) if (200..300).contains(&c) => {
            let (n, dernier) = bilan_signalements();
            Ok(format!(
                "✓ compte Signal Spam reconnu ({c}) · {n} expéditeur(s) signalé(s) avec succès{}",
                dernier.map(|d| format!(", dernier le {d}")).unwrap_or_default()
            ))
        }
        Some(c) => anyhow::bail!("Signal Spam a rendu {c}"),
    }
}

/// Expéditeurs signalés avec succès (code 2xx), et le jour du dernier
/// signalement daté (la date n'est notée que depuis).
pub fn bilan_signalements() -> (usize, Option<String>) {
    let l = lignes_brutes();
    let ok = l.iter().filter(|x| x.get("reported_code").and_then(|c| c.as_i64()).is_some_and(|c| (200..300).contains(&c)));
    let n = ok.clone().count();
    (n, ok.filter_map(|x| x.get("reported_at").and_then(|d| d.as_str()).map(str::to_string)).max())
}

async fn poster(reglages: &Spam, corps: &str) -> Result<Option<u16>> {
    let (email, cmd) = (reglages.signalspam_email.trim(), reglages.signalspam_commande_mdp.trim());
    if email.is_empty() || cmd.is_empty() {
        return Ok(None);
    }
    let mdp = crate::systeme::secret(cmd).await.context("mot de passe Signal Spam illisible")?.trim().to_string();
    let corps = corps.to_string();
    let rep = reqwest::Client::new()
        .post("https://www.signal-spam.fr/api/signaler")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("X-Requested-With", "XMLHttpRequest")
        .header("X-User-Agent", concat!("Mathis ", env!("CARGO_PKG_VERSION")))
        .header("Authorization", format!("Basic {}", base64(format!("{email}:{mdp}").as_bytes())))
        .body(corps)
        .send()
        .await?;
    Ok(Some(rep.status().as_u16()))
}

fn base64(entree: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(entree.len().div_ceil(3) * 4);
    for c in entree.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

fn encoder_formulaire(v: &str) -> String {
    let mut out = String::with_capacity(v.len() + v.len() / 4);
    for b in v.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// ── Passage ────────────────────────────────────────────────────────────────

/// Les dossiers de spam d'un compte — `INBOX.spam` et tout dossier que le
/// serveur désigne comme indésirable — et la quarantaine parmi eux :
/// `INBOX.spam` de préférence.
pub fn dossiers_spam(ds: &[crate::imap::Dossier]) -> (Vec<String>, Option<String>) {
    let spam: Vec<String> = ds
        .iter()
        .filter(|d| d.selectionnable && (d.role == Some("junk") || d.nom.eq_ignore_ascii_case(QUARANTAINE_PREFEREE)))
        .map(|d| d.nom.clone())
        .collect();
    let quarantaine = spam.iter().find(|d| d.eq_ignore_ascii_case(QUARANTAINE_PREFEREE)).or_else(|| spam.first()).cloned();
    (spam, quarantaine)
}

/// `adresse` relève-t-elle de `valeur` : l'adresse elle-même, ou son domaine
/// (sous-domaines compris) quand `domaine`.
pub fn correspond(adresse: &str, valeur: &str, domaine: bool) -> bool {
    if !domaine {
        return adresse == valeur;
    }
    self::domaine(adresse).is_some_and(|d| d == valeur || d.ends_with(&format!(".{valeur}")))
}

/// Les trois passes. `essai` : rien n'est écrit (ni Joris, ni Signal Spam, ni
/// déplacement), le compte rendu dit ce qui serait fait.
pub async fn passage(reglages: &Spam, comptes: &[Compte], essai: bool) -> Result<String> {
    let brutes = lignes_brutes();
    let mut liste = Liste::depuis(&brutes);
    // Les dossiers de spam de chaque compte : `INBOX.spam` et tout dossier
    // que le serveur (ou son nom) désigne comme indésirable — `INBOX.Junk`
    // chez un hébergeur mutualisé, `Junk` chez d'autres. Titan n'en lisait que deux, en dur, et
    // ne voyait donc rien des boîtes OVH.
    let mut sessions: Vec<(Compte, Session, Vec<String>, Option<String>)> = Vec::new();
    for c in comptes {
        match Session::ouvrir(c).await {
            Ok(mut s) => {
                let (spam, quarantaine) = dossiers_spam(&s.dossiers().await.unwrap_or_default());
                sessions.push((c.clone(), s, spam, quarantaine));
            }
            Err(e) => tracing::warn!("[spam] {} : {e:#}", c.nom),
        }
    }

    // Passe 0 : rapatriement. Le filtre du serveur range dans le dossier de
    // spam des expéditeurs que l'utilisateur a déclarés légitimes : ils
    // reviennent dans l'INBOX.
    let mut rapatries = 0;
    let mut detail = Vec::new();
    for (c, s, dossiers_spam, _) in sessions.iter_mut() {
        for dossier in dossiers_spam.iter() {
            for (uid, de) in s.expediteurs(dossier, MAX_PAR_DOSSIER).await.unwrap_or_default() {
                let a = normaliser(&de);
                if a.is_empty() || !liste.autorisee_explicitement(&a) {
                    continue;
                }
                if essai || !reglages.appliquer {
                    detail.push(format!("{} : {uid} de {a} reviendrait de {dossier} en INBOX", c.nom));
                    continue;
                }
                match s.deplacer(dossier, uid, "INBOX").await {
                    Ok(()) => {
                        rapatries += 1;
                        tracing::info!("[spam] {} : {uid} de {a} (autorisé) {dossier} → INBOX", c.nom);
                    }
                    Err(e) => tracing::warn!("[spam] {} : {uid} non rapatrié ({e:#})", c.nom),
                }
            }
        }
    }

    // Passe 1 : collecte.
    let mut vus: Vec<String> = Vec::new();
    let mut nouveaux = 0;
    let mut a_signaler: Vec<(usize, String, u32, String)> = Vec::new();
    let non_signalees = liste.non_signalees();
    for (i, (_, s, dossiers_spam, _)) in sessions.iter_mut().enumerate() {
        for dossier in dossiers_spam.iter() {
            for (uid, de) in s.expediteurs(dossier, MAX_PAR_DOSSIER).await.unwrap_or_default() {
                let a = normaliser(&de);
                if a.is_empty() {
                    continue;
                }
                if liste.enregistrer(&a) {
                    nouveaux += 1;
                }
                if (non_signalees.contains(&a) || liste.entrees.get(&a).is_some_and(|e| e.signale.is_none()))
                    && !a_signaler.iter().any(|(_, x, _, _)| *x == a)
                {
                    a_signaler.push((i, a.clone(), uid, dossier.to_string()));
                }
                vus.push(a);
            }
        }
    }
    let domaines = liste.domaines_a_bloquer();

    // Passe 2 : Signal Spam, un message par expéditeur.
    let mut codes: HashMap<String, i64> = HashMap::new();
    if !essai && !reglages.signalspam_email.trim().is_empty() {
        for (i, a, uid, dossier) in &a_signaler {
            let s = &mut sessions[*i].1;
            let brut = match s.message(dossier, *uid).await {
                Ok(m) => m.brut,
                Err(e) => {
                    tracing::warn!("[spam] message {uid} de {dossier} illisible : {e:#}");
                    continue;
                }
            };
            match signaler(reglages, &brut).await {
                Ok(Some(code)) => {
                    codes.insert(a.clone(), code as i64);
                    if code != 202 {
                        tracing::warn!("[spam] Signal Spam a rendu {code} pour {a}");
                    }
                }
                Ok(None) => break,
                Err(e) => tracing::warn!("[spam] signalement de {a} impossible : {e:#}"),
            }
        }
    }

    // Écriture de la collecte, sur le poste.
    if !essai && !vus.is_empty() {
        if let Err(e) = collecter(&vus, &codes) {
            tracing::error!("[spam] collecte non enregistrée ({e:#})");
        }
        for d in &domaines {
            if let Err(e) = decider(d, Decision::Bloquee) {
                tracing::warn!("[spam] domaine {d} non enregistré ({e:#})");
            } else {
                liste.bloquees.insert(d.clone());
            }
        }
    }

    // Passe 3 : quarantaine.
    let (mut deplaces, mut concernes) = (0, 0);
    for (c, s, _, quarantaine) in sessions.iter_mut() {
        let Some(quarantaine) = quarantaine.clone() else {
            tracing::warn!("[spam] {} : aucun dossier de spam, pas de quarantaine possible", c.nom);
            continue;
        };
        for (uid, de) in s.expediteurs("INBOX", MAX_PAR_DOSSIER).await.unwrap_or_default() {
            let a = normaliser(&de);
            if !liste.bloque(&a) && !domaines.iter().any(|d| domaine(&a).as_deref() == Some(d.as_str())) {
                continue;
            }
            concernes += 1;
            if essai || !reglages.appliquer {
                detail.push(format!("{} : {uid} de {a} irait en {quarantaine}", c.nom));
                continue;
            }
            if let Err(e) = s.marquer_lu("INBOX", uid, true).await {
                tracing::warn!("[spam] {} : {uid} non marqué lu ({e:#})", c.nom);
            }
            match s.deplacer("INBOX", uid, &quarantaine).await {
                Ok(()) => {
                    deplaces += 1;
                    tracing::info!("[spam] {} : {uid} de {a} → {quarantaine}", c.nom);
                }
                Err(e) => tracing::warn!("[spam] {} : {uid} non déplacé ({e:#})", c.nom),
            }
        }
    }

    // Passe 4 : purge des messages trop anciens du spam, effacés pour de bon.
    let mut purges = 0;
    if reglages.purge_jours > 0 {
        for (c, s, dossiers_spam, _) in sessions.iter_mut() {
            for dossier in dossiers_spam.iter() {
                let mut r = s.anciens(dossier, reglages.purge_jours).await;
                // l'hébergeur coupe parfois toutes les connexions du poste d'un coup,
                // en cours de passe : la session est rouverte une fois.
                if r.is_err() {
                    r = match Session::ouvrir(c).await {
                        Ok(n) => {
                            *s = n;
                            s.anciens(dossier, reglages.purge_jours).await
                        }
                        Err(e) => Err(e),
                    };
                }
                let uids = match r {
                    Ok(u) if !u.is_empty() => u,
                    Ok(_) => continue,
                    Err(e) => {
                        tracing::warn!("[spam] {} : {dossier} illisible pour la purge ({e:#})", c.nom);
                        continue;
                    }
                };
                if essai || !reglages.appliquer {
                    detail.push(format!("{} : {} message(s) de {dossier} seraient purgés", c.nom, uids.len()));
                    continue;
                }
                let mut n = 0;
                for lot in uids.chunks(100) {
                    match s.effacer(dossier, lot).await {
                        Ok(()) => n += lot.len(),
                        Err(e) => {
                            tracing::warn!("[spam] {} : purge de {dossier} interrompue ({e:#})", c.nom);
                            break;
                        }
                    }
                }
                purges += n;
                tracing::info!("[spam] {} : {n} message(s) de plus de {} jours purgé(s) de {dossier}", c.nom, reglages.purge_jours);
            }
        }
    }
    let lus: Vec<String> = sessions.iter().flat_map(|(c, _, d, _)| d.iter().map(move |x| format!("{}:{x}", c.nom))).collect();
    for (_, s, _, _) in sessions {
        s.fermer().await;
    }
    let mut r = format!(
        "{} compte(s) : {} expéditeur(s) vus dont {nouveaux} nouveau(x), {} domaine(s) à bloquer, {} signalé(s), \
         {concernes} message(s) bloqué(s) en INBOX dont {deplaces} déplacé(s), {rapatries} rapatrié(s) du spam, {purges} purgé(s)",
        comptes.len(),
        vus.len(),
        domaines.len(),
        codes.values().filter(|c| **c == 202).count(),
    );
    r.push_str(&format!("\n  dossiers de spam lus : {}", lus.join(", ")));
    for d in detail {
        r.push_str(&format!("\n  {d}"));
    }
    Ok(r)
}

/// Attente avant la première passe de la boucle de fond.
const DELAI_DEMARRAGE: std::time::Duration = std::time::Duration::from_secs(120);

/// La boucle de fond.
pub async fn boucle(reglages: Spam, mut comptes: Vec<Compte>) {
    let intervalle = std::time::Duration::from_secs(reglages.intervalle_s.max(60));
    // Pas de passe au démarrage : ses sessions (une par compte) s'ajoutaient à
    // celles des synchros et de la lecture, et l'hébergeur coupait alors toutes les
    // connexions du poste d'un coup.
    tokio::time::sleep(DELAI_DEMARRAGE).await;
    loop {
        crate::comptes::relire(&mut comptes);
        let r = passage(&reglages, &comptes, false).await;
        match r {
            Ok(r) => tracing::info!("[spam] {r}"),
            Err(e) => tracing::warn!("[spam] passage impossible : {e:#}"),
        }
        tokio::time::sleep(intervalle).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_sur_une_valeur_jamais_vue_ne_bloque_pas() {
        let mut lignes: Vec<Value> = Vec::new();
        appliquer_decision(&mut lignes, "ami@exemple.fr", Decision::Autorisee);
        appliquer_decision(&mut lignes, "ami@exemple.fr", Decision::Auto);
        assert!(lignes.is_empty(), "{lignes:?}");
        appliquer_decision(&mut lignes, "inconnu@exemple.fr", Decision::Auto);
        assert!(lignes.is_empty());
        let mut vue = vec![json!({"value": "spam@x.fr", "kind": "adresse", "occurrences": 4, "decision": "bloquee"})];
        appliquer_decision(&mut vue, "spam@x.fr", Decision::Auto);
        assert_eq!(vue[0]["decision"], "auto");
    }

    #[test]
    fn seule_une_autorisation_explicite_rapatrie() {
        let mut l = Liste::default();
        l.autorisees.insert("ami@exemple.fr".into());
        l.autorisees.insert("banque.fr".into());
        assert!(l.autorisee_explicitement("ami@exemple.fr"));
        assert!(l.autorisee_explicitement("alertes@banque.fr"));
        assert!(!l.autorisee_explicitement("autre@exemple.fr"));
    }

    fn liste(lignes: Value) -> Liste {
        Liste::depuis(lignes.as_array().unwrap())
    }

    #[test]
    fn base64_suit_les_vecteurs_de_la_rfc_4648() {
        for (e, s) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(e.as_bytes()), s);
        }
    }

    #[test]
    fn le_tag_et_la_casse_ne_font_pas_deux_expediteurs() {
        assert_eq!(normaliser(" Spam+1@X.fr "), "spam@x.fr");
        assert_eq!(normaliser("sans-arobase"), "sans-arobase");
    }

    #[test]
    fn trois_adresses_font_basculer_un_domaine_sauf_s_il_est_mutualise() {
        let mut l = liste(json!([]));
        for a in ["a@spam.io", "b@spam.io", "c@spam.io", "x@gmail.com", "y@gmail.com", "z@gmail.com"] {
            l.enregistrer(a);
        }
        assert_eq!(l.domaines_a_bloquer(), vec!["spam.io".to_string()]);
    }

    #[test]
    fn l_autorisation_passe_avant_le_domaine_bloque() {
        let l = liste(json!([
            { "value": "spam.io", "kind": "domaine", "decision": "bloquee" },
            { "value": "ami@spam.io", "kind": "adresse", "decision": "autorisee" },
        ]));
        assert!(l.bloque("autre@spam.io"));
        assert!(!l.bloque("ami@spam.io"));
        assert_eq!(l.decision("ami@spam.io"), Decision::Autorisee);
        assert!(!l.bloque("client@gmail.com"));
    }

    #[test]
    fn correspondance_adresse_ou_domaine() {
        assert!(correspond("a@x.fr", "a@x.fr", false));
        assert!(!correspond("b@x.fr", "a@x.fr", false));
        assert!(correspond("b@x.fr", "x.fr", true));
        assert!(correspond("b@mail.x.fr", "x.fr", true));
        assert!(!correspond("b@px.fr", "x.fr", true));
    }

    #[test]
    fn une_adresse_autorisee_n_est_jamais_recollectee() {
        let mut l = liste(json!([{ "value": "ami@x.fr", "decision": "autorisee" }]));
        assert!(!l.enregistrer("ami@x.fr"));
        assert!(!l.bloque("ami@x.fr"));
    }
}
