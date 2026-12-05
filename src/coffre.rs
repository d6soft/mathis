//! Coffre de configuration du compte d6soft.
//!
//! Connecté à un compte d6soft, Mathis range dans le coffre Joris de ce membre
//! (`/mathis/coffre/{type}`, un document `{maj, contenu}` par type) ce qui doit
//! le suivre d'un poste à l'autre : comptes (sans `commande_mdp`), règles, liste
//! de spam, réglages de spam et mémoire de Lora. Le coffre est cloisonné par
//! membre côté Joris. Sans compte, rien ne sort du poste (mode local).
//!
//! Il remplace le coffre IMAP (dossier `INBOX.Mathis` du compte porteur) : la
//! première synchronisation d'un poste déjà à jour y pousse tout son contenu.
//!
//! Fusion : `spam` par **union** (aucun ajout perdu ; on retire une adresse
//! en la repassant en `auto`) ; `comptes`, `regles`, `params-spam` et `lora` en
//! **dernier écrit gagne**, pour qu'une suppression se propage. Seule
//! la première synchro d'un poste fait l'union des comptes, pour qu'un nouveau
//! poste n'efface pas le coffre. Le dernier écrit se départage par
//! l'horodatage `maj` du document et un état local (`~/.mathis/coffre-etat.json`) qui retient ce que le poste a déjà
//! synchronisé.
//!
//! Les décisions de spam (bloquée / autorisée) partent aussi en votes
//! (`/mathis/spam/votes`) : c'est la matière du score communautaire.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{json, Value};

use crate::comptes::{self, Compte};
use crate::config::Config;
use crate::{filtres, spam};

#[cfg(not(any(target_os = "ios", target_os = "android")))]
const TYPES: &[&str] = &["spam", "regles", "params-spam", "comptes", "lora"];
/// Le téléphone ne partage que la liste de spam. Il n'a ni règles ni
/// réglages de spam à lui : au premier passage, son contenu vide daterait de
/// « maintenant » et gagnerait le dernier-écrit-gagne, effaçant le coffre.
#[cfg(any(target_os = "ios", target_os = "android"))]
const TYPES: &[&str] = &["spam"];

fn chemin_etat() -> PathBuf {
    crate::config::etat().join("coffre-etat.json")
}

/// L'empreinte d'un contenu, pour repérer un changement sans le stocker en
/// entier. `serde_json::Map` est trié (pas de `preserve_order`) : deux contenus
/// égaux donnent la même chaîne, donc la même empreinte.
fn empreinte(v: &Value) -> u64 {
    let mut h = DefaultHasher::new();
    serde_json::to_string(v).unwrap_or_default().hash(&mut h);
    h.finish()
}

#[derive(Default)]
struct Etat {
    /// Par type « dernier écrit gagne » : (maj appliqué, empreinte du contenu).
    lww: HashMap<String, (i64, u64)>,
    /// Les votes déjà remis à Joris : cible → décision.
    votes: HashMap<String, String>,
}

impl Etat {
    fn charger() -> Self {
        let Ok(t) = std::fs::read_to_string(chemin_etat()) else { return Self::default() };
        let Ok(v) = serde_json::from_str::<Value>(&t) else { return Self::default() };
        let mut e = Self::default();
        if let Some(o) = v.as_object() {
            for (k, x) in o {
                if k == "votes" {
                    if let Some(v) = x.as_object() {
                        e.votes = v.iter().filter_map(|(c, d)| Some((c.clone(), d.as_str()?.to_string()))).collect();
                    }
                    continue;
                }
                if let (Some(maj), Some(h)) = (x.get("maj").and_then(Value::as_i64), x.get("h").and_then(Value::as_u64)) {
                    e.lww.insert(k.clone(), (maj, h));
                }
            }
        }
        e
    }

    fn enregistrer(&self) -> Result<()> {
        let mut o: serde_json::Map<String, Value> =
            self.lww.iter().map(|(k, (maj, h))| (k.clone(), json!({ "maj": maj, "h": h }))).collect();
        o.insert("votes".into(), json!(self.votes));
        let c = chemin_etat();
        if let Some(d) = c.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(c, serde_json::to_vec_pretty(&Value::Object(o))?)?;
        Ok(())
    }
}

// ── Lecture / écriture des contenus locaux ──────────────────────────────────

fn lire_local(type_: &str, config: &Config) -> Result<Value> {
    Ok(match type_ {
        "spam" => Value::Array(spam::lignes_brutes()),
        "regles" => Value::Array(filtres::lignes_brutes()),
        "params-spam" => serde_json::to_value(&config.spam)?,
        "comptes" => serde_json::to_value(comptes::charger()?)?,
        "lora" => serde_json::to_value(crate::lora::Memoire::charger())?,
        _ => Value::Null,
    })
}

/// Écrit un contenu reçu du coffre, et rend `true` s'il a changé quelque chose.
/// `params-spam` est appliqué sur `config`, que l'appelant réenregistre.
fn ecrire_local(type_: &str, contenu: &Value, config: &mut Config) -> Result<bool> {
    let avant = lire_local(type_, config)?;
    if avant == *contenu {
        return Ok(false);
    }
    match type_ {
        "spam" => spam::ecrire_lignes(contenu.as_array().map(Vec::as_slice).unwrap_or(&[]))?,
        "regles" => filtres::remplacer_brut(contenu.as_array().map(Vec::as_slice).unwrap_or(&[]))?,
        "params-spam" => {
            // Le réglage voyage, mais la commande de trousseau Signal Spam peut
            // différer d'un poste à l'autre : on garde la locale si elle existe.
            let locale = config.spam.signalspam_commande_mdp.clone();
            config.spam = serde_json::from_value(contenu.clone()).context("params-spam du coffre illisible")?;
            if !locale.is_empty() {
                config.spam.signalspam_commande_mdp = locale;
            }
            config.enregistrer()?;
        }
        "comptes" => {
            // `contenu` est déjà la liste voulue (union ou dernier écrit) : on
            // l'écrit telle quelle, sans réunir, sinon un compte supprimé revient.
            let voulus: Vec<Compte> = serde_json::from_value(contenu.clone()).context("comptes du coffre illisibles")?;
            comptes::enregistrer(&voulus)?;
        }
        "lora" => {
            let m: crate::lora::Memoire = serde_json::from_value(contenu.clone()).context("mémoire Lora du coffre illisible")?;
            m.enregistrer()?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

// ── Fusions ─────────────────────────────────────────────────────────────────

/// Union des listes de spam par `value` (insensible à la casse). En cas de
/// doublon, l'entrée au `last_seen`/`decided_at` le plus récent l'emporte, et
/// les occurrences prennent le maximum. Rend la liste fusionnée.
fn fusion_spam(local: Vec<Value>, recu: &[Value]) -> Vec<Value> {
    let cle = |x: &Value| x.get("value").and_then(Value::as_str).unwrap_or("").to_lowercase();
    let recence = |x: &Value| {
        let d = x.get("decided_at").and_then(Value::as_str).unwrap_or("");
        let v = x.get("last_seen").and_then(Value::as_str).unwrap_or("");
        format!("{}\u{0}{}", d.max(v), v)
    };
    let occ = |x: &Value| x.get("occurrences").and_then(Value::as_u64).unwrap_or(0);
    let mut par_cle: HashMap<String, Value> = HashMap::new();
    for x in local.into_iter().chain(recu.iter().cloned()) {
        let k = cle(&x);
        if k.is_empty() {
            continue;
        }
        match par_cle.get(&k) {
            Some(existant) => {
                let gagnant = if recence(&x) >= recence(existant) { x.clone() } else { existant.clone() };
                let mut g = gagnant;
                g["occurrences"] = json!(occ(&g).max(occ(existant).max(occ(&x))));
                par_cle.insert(k, g);
            }
            None => {
                par_cle.insert(k, x);
            }
        }
    }
    let mut v: Vec<Value> = par_cle.into_values().collect();
    v.sort_by(|a, b| cle(a).cmp(&cle(b)));
    v
}

/// Union des comptes par `nom`. Un compte absent en local est ajouté ; un compte
/// déjà là garde ses réglages locaux, mais hérite de la `commande_mdp` du coffre
/// si la sienne est vide (le trousseau peut différer d'un poste à l'autre).
fn fusion_comptes(mut local: Vec<Compte>, recus: Vec<Compte>) -> Vec<Compte> {
    for r in recus {
        match local.iter_mut().find(|c| c.nom == r.nom) {
            Some(c) if c.commande_mdp.trim().is_empty() => c.commande_mdp = r.commande_mdp,
            Some(_) => {}
            None => local.push(r),
        }
    }
    local
}

/// Le contenu voulu d'un type « union » : local ∪ reçu.
fn union(type_: &str, local: Value, recu: &Value) -> Value {
    match type_ {
        "spam" => Value::Array(fusion_spam(local.as_array().cloned().unwrap_or_default(), recu.as_array().map(Vec::as_slice).unwrap_or(&[]))),
        "comptes" => {
            let l: Vec<Compte> = serde_json::from_value(local).unwrap_or_default();
            let r: Vec<Compte> = serde_json::from_value(recu.clone()).unwrap_or_default();
            serde_json::to_value(fusion_comptes(l, r)).unwrap_or(Value::Null)
        }
        _ => local,
    }
}

/// Le type fusionne-t-il par union ? Les comptes seulement à la première
/// synchro du poste (aucun état retenu pour eux).
fn est_union(type_: &str, etat: &Etat) -> bool {
    type_ == "spam" || (type_ == "comptes" && !etat.lww.contains_key("comptes"))
}

/// Les comptes reçus du coffre (sans `commande_mdp`) reprennent la commande de
/// trousseau du compte local de même nom.
fn avec_mdp_locaux(recus: &Value, local: &Value) -> Value {
    let l: Vec<Compte> = serde_json::from_value(local.clone()).unwrap_or_default();
    let mut r: Vec<Compte> = serde_json::from_value(recus.clone()).unwrap_or_default();
    for c in &mut r {
        if let Some(x) = l.iter().find(|x| x.nom == c.nom) {
            if c.commande_mdp.trim().is_empty() {
                c.commande_mdp = x.commande_mdp.clone();
            }
        }
    }
    serde_json::to_value(r).unwrap_or(Value::Null)
}

// ── Synchronisation ─────────────────────────────────────────────────────────

/// Ce qui part au coffre : les comptes sans leur `commande_mdp` (elle dépend
/// du trousseau de chaque poste, et ne doit pas quitter le poste).
fn a_pousser(type_: &str, voulu: &Value) -> Value {
    let mut v = voulu.clone();
    if type_ == "comptes" {
        if let Some(l) = v.as_array_mut() {
            for c in l {
                c["commande_mdp"] = json!("");
            }
        }
    }
    v
}

/// La boucle de fond : une synchronisation au démarrage, puis toutes les
/// `intervalle_s` secondes, tant qu'un compte d6soft est connecté. La config
/// est relue à chaque tour : une connexion agit sans relancer Mathis.
pub async fn boucle() {
    loop {
        let config = crate::config::Config::charger().unwrap_or_default();
        if crate::compte::connecte(&config) {
            match synchro(&config).await {
                Ok(r) => tracing::info!("[coffre] {}", r.join(", ")),
                Err(e) => tracing::warn!("[coffre] synchro impossible : {e:#}"),
            }
        }
        tokio::time::sleep(Duration::from_secs(config.coffre.intervalle_s.max(30))).await;
    }
}

/// Résumé local du coffre (sans réseau) : compte et dernière synchro par type.
pub fn etat(config: &Config) -> Value {
    let etat = Etat::charger();
    let types: serde_json::Map<String, Value> = etat
        .lww
        .iter()
        .map(|(k, (maj, _))| {
            let lisible = chrono::DateTime::from_timestamp_millis(*maj)
                .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_default();
            (k.clone(), json!({ "maj": maj, "maj_lisible": lisible }))
        })
        .collect();
    json!({
        "email": config.coffre.email,
        "api": config.coffre.api,
        "connecte": crate::compte::connecte(config),
        "votes": etat.votes.len(),
        "types": types,
    })
}

/// Le document d'un type dans le coffre Joris : `(maj, contenu)`, ou rien.
async fn lire_distant(config: &Config, type_: &str) -> Result<Option<(i64, Value)>> {
    let d = crate::compte::appel(config, reqwest::Method::GET, &format!("/mathis/coffre/{type_}"), None).await?;
    let doc = d.get("doc").cloned().unwrap_or(Value::Null);
    if doc.is_null() {
        return Ok(None);
    }
    Ok(Some((doc.get("maj").and_then(Value::as_i64).unwrap_or(0), doc.get("contenu").cloned().unwrap_or(Value::Null))))
}

async fn ecrire_distant(config: &Config, type_: &str, maj: i64, contenu: &Value) -> Result<()> {
    let doc = json!({ "maj": maj, "contenu": contenu });
    crate::compte::appel(config, reqwest::Method::PUT, &format!("/mathis/coffre/{type_}"), Some(&doc)).await?;
    Ok(())
}

/// Les votes à remettre : décisions de la liste de spam qui diffèrent de ce
/// que Joris a déjà reçu (`None` = vote retiré, la valeur repassée en auto).
fn votes_a_remettre(lignes: &[Value], deja: &HashMap<String, String>) -> Vec<(String, Option<String>)> {
    let mut voulus: HashMap<String, String> = HashMap::new();
    for x in lignes {
        let Some(v) = x.get("value").and_then(Value::as_str).map(|v| v.trim().to_lowercase()) else { continue };
        if let Some(d @ ("bloquee" | "autorisee")) = x.get("decision").and_then(Value::as_str) {
            if !v.is_empty() && !v.chars().any(char::is_whitespace) && (v.contains('@') || v.contains('.')) {
                voulus.insert(v, d.to_string());
            }
        }
    }
    let mut a: Vec<(String, Option<String>)> =
        voulus.iter().filter(|(c, d)| deja.get(*c) != Some(d)).map(|(c, d)| (c.clone(), Some(d.clone()))).collect();
    a.extend(deja.keys().filter(|c| !voulus.contains_key(*c)).map(|c| (c.clone(), None)));
    a.sort();
    a
}

/// Remet à Joris les décisions de spam nouvelles ou changées, par lots de 500.
async fn remettre_votes(config: &Config, etat: &mut Etat) -> Result<usize> {
    let a = votes_a_remettre(&spam::lignes_brutes(), &etat.votes);
    for lot in a.chunks(500) {
        let votes: Vec<Value> = lot
            .iter()
            .map(|(c, d)| json!({ "cible": c, "nature": if c.contains('@') { "adresse" } else { "domaine" }, "decision": d }))
            .collect();
        crate::compte::appel(config, reqwest::Method::POST, "/mathis/spam/votes", Some(&json!({ "votes": votes }))).await?;
        for (c, d) in lot {
            match d {
                Some(d) => etat.votes.insert(c.clone(), d.clone()),
                None => etat.votes.remove(c),
            };
        }
    }
    Ok(a.len())
}

/// Un passage complet : tire le coffre vers le poste, puis pousse ce que le
/// poste a de plus que le coffre. Rend une ligne de compte rendu par type touché.
pub async fn synchro(config: &Config) -> Result<Vec<String>> {
    if !crate::compte::connecte(config) {
        anyhow::bail!("aucun compte d6soft connecté (Paramètres › Compte) : Mathis est en mode local");
    }
    let mut config = config.clone();
    let mut etat = Etat::charger();
    let mut rapport = Vec::new();

    for &type_ in TYPES {
        let local = lire_local(type_, &config)?;
        let distant = lire_distant(&config, type_).await?;

        let union_ = est_union(type_, &etat);
        let voulu: Value = if union_ {
            distant.as_ref().map(|(_, c)| union(type_, local.clone(), c)).unwrap_or_else(|| local.clone())
        } else {
            // Dernier écrit gagne : le maj local vaut « maintenant » dès que le
            // contenu a changé depuis la dernière synchro.
            let (maj_su, h_su) = etat.lww.get(type_).copied().unwrap_or((0, 0));
            let maj_local = if empreinte(&local) == h_su { maj_su } else { chrono::Utc::now().timestamp_millis() };
            match &distant {
                Some((maj, c)) if *maj > maj_local && type_ == "comptes" => avec_mdp_locaux(c, &local),
                Some((maj, c)) if *maj > maj_local => c.clone(),
                _ => local.clone(),
            }
        };

        let change_local = voulu != local && {
            let mut c = config.clone();
            let fait = ecrire_local(type_, &voulu, &mut c)?;
            config = c;
            fait
        };

        let envoi = a_pousser(type_, &voulu);
        let pousser = distant.as_ref().map(|(_, c)| *c != envoi).unwrap_or(true);
        if pousser {
            let maj = chrono::Utc::now().timestamp_millis();
            ecrire_distant(&config, type_, maj, &envoi).await?;
            if type_ != "spam" {
                etat.lww.insert(type_.into(), (maj, empreinte(&voulu)));
            }
        } else if type_ != "spam" {
            if let Some((maj, _)) = &distant {
                etat.lww.insert(type_.into(), (*maj, empreinte(&voulu)));
            }
        }

        match (change_local, pousser) {
            (true, true) => rapport.push(format!("{type_} : coffre ⇄ local (fusion)")),
            (true, false) => rapport.push(format!("{type_} : coffre → local")),
            (false, true) => rapport.push(format!("{type_} : local → coffre")),
            (false, false) => {}
        }
    }

    let n = remettre_votes(&config, &mut etat).await?;
    etat.enregistrer()?;
    if n > 0 {
        rapport.push(format!("{n} vote(s) de spam remis"));
    }
    if rapport.is_empty() {
        rapport.push("déjà à jour".into());
    }
    Ok(rapport)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn votes_nouveaux_changes_et_retires() {
        let lignes = vec![
            json!({"value": "Spam@Ex.com", "decision": "bloquee"}),
            json!({"value": "ex.org", "decision": "autorisee"}),
            json!({"value": "auto.fr", "decision": "auto"}),
        ];
        let deja: HashMap<String, String> =
            [("ex.org".to_string(), "bloquee".to_string()), ("ancien.fr".to_string(), "bloquee".to_string())].into();
        let a = votes_a_remettre(&lignes, &deja);
        assert_eq!(
            a,
            vec![
                ("ancien.fr".into(), None),
                ("ex.org".into(), Some("autorisee".into())),
                ("spam@ex.com".into(), Some("bloquee".into())),
            ]
        );
    }

    #[test]
    fn comptes_union_seulement_a_la_premiere_synchro() {
        let mut etat = Etat::default();
        assert!(est_union("comptes", &etat) && est_union("spam", &etat));
        etat.lww.insert("comptes".into(), (1, 2));
        assert!(!est_union("comptes", &etat), "une suppression doit se propager");
        assert!(est_union("spam", &etat) && !est_union("regles", &etat));
    }

    #[test]
    fn comptes_recus_reprennent_la_commande_locale() {
        let modele = serde_json::to_value(&comptes::importer_himalaya(comptes::tests::HIMALAYA).unwrap()[0]).unwrap();
        let c = |nom: &str, mdp: &str| {
            let mut v = modele.clone();
            v["nom"] = json!(nom);
            v["commande_mdp"] = json!(mdp);
            v
        };
        let local = json!([c("a", "secret-tool lookup a"), c("supprime", "x")]);
        let recus = a_pousser("comptes", &json!([c("a", ""), c("b", "")]));
        let v = avec_mdp_locaux(&recus, &local);
        let noms: Vec<&str> = v.as_array().unwrap().iter().map(|c| c["nom"].as_str().unwrap()).collect();
        assert_eq!(noms, ["a", "b"], "le compte supprimé ailleurs ne revient pas");
        assert_eq!(v[0]["commande_mdp"], "secret-tool lookup a");
    }

    #[test]
    fn comptes_sans_commande_mdp() {
        let v = a_pousser("comptes", &json!([{"nom": "a", "commande_mdp": "secret-tool lookup x"}]));
        assert_eq!(v[0]["commande_mdp"], "");
    }
}
