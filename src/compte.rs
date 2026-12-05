//! Compte d6soft de Mathis : connexion, inscription, appels à Joris.
//!
//! La connexion passe par `POST /auth/login` (`app: "mathis"`, identifiant du
//! poste), comme Titan : un dialogue de Mathis, pas de navigateur. Joris rend
//! un jeton d'accès (15 min, gardé en mémoire) et un jeton de reconnexion
//! (renouvelé à chaque usage par `/auth/token/refresh`), rangé au trousseau
//! sous la clé `d6soft`. Sans ce jeton, Mathis est en mode local.
//!
//! Le coffre Joris est cloisonné par membre (clé `user_id` côté serveur) : un
//! employé ne lit jamais les comptes d'un autre.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::config::Config;

/// Clé du jeton de reconnexion au trousseau.
const CLE: &str = "d6soft";
/// Durée de vie prudente d'un jeton d'accès (Joris : 15 min).
const VIE_JETON: Duration = Duration::from_secs(12 * 60);

static JETON: Mutex<Option<(String, Instant)>> = Mutex::new(None);

/// Issue d'une tentative de connexion.
pub enum Connexion {
    Faite,
    /// Le compte a la double authentification : le code TOTP est attendu.
    Mfa(String),
}

/// Un compte d6soft est-il connecté sur ce poste ?
pub fn connecte(config: &Config) -> bool {
    !config.coffre.email.is_empty() && crate::systeme::lire(CLE).is_some()
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(format!("Mathis/{}", crate::VERSION))
        .timeout(Duration::from_secs(30))
        .build()?)
}

/// La racine de l'API. Vide dans un build sans `MATHIS_API_D6SOFT` (build
/// public) tant que `[coffre] api` n'est pas réglé : pas de compte D6SOFT.
fn racine(config: &Config) -> Result<String> {
    let r = config.coffre.api.trim().trim_end_matches('/');
    if r.is_empty() {
        bail!("compte D6SOFT indisponible : aucune API réglée ([coffre] api dans mathis.toml)");
    }
    Ok(r.to_string())
}

/// Le poste auprès de Joris : tiré une fois, gardé dans `mathis.toml`.
fn poste(config: &mut Config) -> String {
    if config.coffre.poste.is_empty() {
        config.coffre.poste = uuid::Uuid::new_v4().to_string();
    }
    config.coffre.poste.clone()
}

/// Le message d'erreur d'une réponse Joris (`{error:{message}}`, `{message}`).
fn motif(v: &Value) -> String {
    v.pointer("/error/message")
        .or_else(|| v.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("refus sans motif")
        .to_string()
}

async fn poster(url: &str, corps: &Value) -> Result<(reqwest::StatusCode, Value)> {
    let r = client()?.post(url).json(corps).send().await.with_context(|| format!("Joris injoignable ({url})"))?;
    let code = r.status();
    let v: Value = r.json().await.unwrap_or(Value::Null);
    Ok((code, v))
}

/// Range les jetons d'une connexion réussie, et l'adresse dans la config.
fn retenir(config: &mut Config, email: &str, v: &Value) -> Result<()> {
    let d = v.get("data").context("réponse de connexion sans données")?;
    let jeton = d.get("token").and_then(Value::as_str).context("réponse sans jeton")?;
    let rafraichi = d.get("refresh_token").and_then(Value::as_str).context("réponse sans jeton de reconnexion")?;
    crate::systeme::ranger(CLE, "Mathis — compte d6soft", rafraichi)?;
    *JETON.lock().unwrap() = Some((jeton.to_string(), Instant::now()));
    config.coffre.email = email.trim().to_lowercase();
    config.enregistrer()
}

fn mfa_demande(v: &Value) -> Option<String> {
    let d = v.get("data").unwrap_or(v);
    let requis = d.get("mfa_required").or_else(|| v.get("mfa_required")).and_then(Value::as_bool) == Some(true);
    requis.then(|| d.get("mfa_token").or_else(|| v.get("mfa_token")).and_then(Value::as_str).unwrap_or("").to_string())
}

/// Connexion par adresse et mot de passe. Le mot de passe ne fait que passer.
pub async fn connecter(config: &mut Config, email: &str, mdp: &str) -> Result<Connexion> {
    let corps = json!({ "email": email.trim(), "password": mdp, "app": "mathis", "device_id": poste(config) });
    let (code, v) = poster(&format!("{}/auth/login", racine(config)?), &corps).await?;
    if !code.is_success() {
        bail!("connexion refusée ({}) : {}", code.as_u16(), motif(&v));
    }
    if let Some(t) = mfa_demande(&v) {
        return Ok(Connexion::Mfa(t));
    }
    retenir(config, email, &v)?;
    Ok(Connexion::Faite)
}

/// Second temps d'une connexion à double authentification.
pub async fn valider_mfa(config: &mut Config, email: &str, mfa: &str, code_totp: &str) -> Result<()> {
    let corps = json!({ "mfa_token": mfa, "code": code_totp.trim(), "app": "mathis" });
    let (code, v) = poster(&format!("{}/auth/login/mfa", racine(config)?), &corps).await?;
    if !code.is_success() {
        bail!("code refusé ({}) : {}", code.as_u16(), motif(&v));
    }
    retenir(config, email, &v)
}

/// Ce que demande l'inscription d6soft. Le mot de passe se choisit ensuite,
/// par le lien du mail d'activation.
#[derive(Default, Clone)]
pub struct Inscription {
    pub email: String,
    pub prenom: String,
    pub nom: String,
    pub entite: String,
    pub code_postal: String,
    pub siret: String,
}

pub async fn inscrire(config: &Config, i: &Inscription) -> Result<String> {
    let siret = i.siret.trim();
    let corps = json!({
        "email": i.email.trim(), "first_name": i.prenom.trim(), "last_name": i.nom.trim(),
        "entity_name": i.entite.trim(), "postal_code": i.code_postal.trim(), "app": "mathis",
        "siret": (!siret.is_empty()).then_some(siret), "sans_siret": siret.is_empty(),
    });
    let (code, v) = poster(&format!("{}/auth/register", racine(config)?), &corps).await?;
    if !code.is_success() {
        bail!("inscription refusée ({}) : {}", code.as_u16(), motif(&v));
    }
    Ok(format!("Inscription reçue : ouvrez le mail envoyé à {} pour activer le compte et choisir son mot de passe, puis connectez-vous.", i.email.trim()))
}

/// Oublie le compte : jeton de reconnexion retiré, Mathis repasse en local.
pub fn deconnecter(config: &mut Config) -> Result<()> {
    crate::systeme::effacer(CLE)?;
    *JETON.lock().unwrap() = None;
    config.coffre.email.clear();
    config.enregistrer()
}

/// Un jeton d'accès valable, renouvelé au besoin par le jeton de reconnexion.
async fn jeton(config: &Config, forcer: bool) -> Result<String> {
    if !forcer {
        if let Some((j, t)) = JETON.lock().unwrap().as_ref() {
            if t.elapsed() < VIE_JETON {
                return Ok(j.clone());
            }
        }
    }
    let rafraichi = crate::systeme::lire(CLE).context("aucun compte d6soft connecté")?;
    let corps = json!({ "refresh_token": rafraichi, "device_id": config.coffre.poste });
    let (code, v) = poster(&format!("{}/auth/token/refresh", racine(config)?), &corps).await?;
    if !code.is_success() {
        bail!("reconnexion refusée ({}) : {} — reconnectez-vous dans Paramètres › Compte", code.as_u16(), motif(&v));
    }
    let d = v.get("data").context("reconnexion sans données")?;
    let j = d.get("token").and_then(Value::as_str).context("reconnexion sans jeton")?.to_string();
    if let Some(r) = d.get("refresh_token").and_then(Value::as_str) {
        crate::systeme::ranger(CLE, "Mathis — compte d6soft", r)?;
    }
    *JETON.lock().unwrap() = Some((j.clone(), Instant::now()));
    Ok(j)
}

/// Un appel authentifié à Joris : rend `data`. Un 401 renouvelle le jeton une fois.
pub async fn appel(config: &Config, methode: reqwest::Method, chemin: &str, corps: Option<&Value>) -> Result<Value> {
    let url = format!("{}{chemin}", racine(config)?);
    for essai in 0..2 {
        let j = jeton(config, essai > 0).await?;
        let mut req = client()?.request(methode.clone(), &url).bearer_auth(j);
        if let Some(c) = corps {
            req = req.json(c);
        }
        let r = req.send().await.with_context(|| format!("Joris injoignable ({url})"))?;
        let code = r.status();
        if code == reqwest::StatusCode::UNAUTHORIZED && essai == 0 {
            continue;
        }
        let v: Value = r.json().await.unwrap_or(Value::Null);
        if !code.is_success() {
            bail!("{chemin} : {} {}", code.as_u16(), motif(&v));
        }
        return Ok(v.get("data").cloned().unwrap_or(Value::Null));
    }
    bail!("{chemin} : jeton refusé après renouvellement")
}

/// Les scores communautaires des cibles demandées (adresses et domaines) :
/// seules celles au score ≥ seuil reviennent, en `(bloquée, autorisée)`.
pub async fn scores(config: &Config, cibles: &[String]) -> Result<Vec<(String, i64, i64)>> {
    let mut v = Vec::new();
    for lot in cibles.chunks(500) {
        let d = appel(config, reqwest::Method::POST, "/mathis/spam/scores", Some(&json!({ "cibles": lot }))).await?;
        if let Some(o) = d.get("scores").and_then(Value::as_object) {
            for (c, s) in o {
                let n = |k: &str| s.get(k).and_then(Value::as_i64).unwrap_or(0);
                v.push((c.clone(), n("bloquee"), n("autorisee")));
            }
        }
    }
    Ok(v)
}

/// Ce que la fenêtre (bureau ou téléphone) demande au travail de fond.
pub enum Demande {
    Connexion { email: String, mdp: String },
    Mfa { email: String, jeton: String, code: String },
    Inscription(Inscription),
    Synchro,
}

/// Réponse à une [`Demande`] : `(jeton MFA attendu, compte rendu)`. Une
/// connexion réussie lance aussitôt la première synchronisation, celle qui
/// remplit le coffre depuis le poste.
pub async fn traiter(api: &str, demande: Demande) -> (Option<String>, Result<String>) {
    let mut config = Config::charger().unwrap_or_default();
    if !api.trim().is_empty() {
        config.coffre.api = api.trim().trim_end_matches('/').to_string();
    }
    let connecte = match demande {
        Demande::Inscription(i) => return (None, inscrire(&config, &i).await),
        Demande::Connexion { email, mdp } => match connecter(&mut config, &email, &mdp).await {
            Ok(Connexion::Mfa(t)) => return (Some(t), Ok("Code de double authentification attendu".into())),
            Ok(Connexion::Faite) => Ok(()),
            Err(e) => Err(e),
        },
        Demande::Mfa { email, jeton, code } => valider_mfa(&mut config, &email, &jeton, &code).await,
        Demande::Synchro => Ok(()),
    };
    if let Err(e) = connecte {
        return (None, Err(e));
    }
    let r = crate::coffre::synchro(&config).await.map(|l| format!("✓ {} · {}", config.coffre.email, l.join(", ")));
    (None, r)
}

/// Un membre de l'entité et ses comptes de messagerie, vus par l'owner.
#[derive(Debug, Clone)]
pub struct MembreEntite {
    pub nom: String,
    pub email: String,
    /// `adresse (serveur IMAP)` de chaque compte de son coffre.
    pub comptes: Vec<String>,
}

/// Les comptes de messagerie de chaque membre de l'entité : réservé à son
/// owner (Joris répond 403 aux autres). Jamais de mot de passe : le coffre
/// n'en contient pas.
pub async fn entite(config: &Config) -> Result<Vec<MembreEntite>> {
    let d = appel(config, reqwest::Method::GET, "/mathis/entite/comptes", None).await?;
    Ok(membres(&d))
}

/// Lit la réponse de `/mathis/entite/comptes` (`doc` du coffre : `{maj, contenu}`).
fn membres(d: &Value) -> Vec<MembreEntite> {
    let txt = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    d.get("membres")
        .and_then(Value::as_array)
        .map(|l| {
            l.iter()
                .map(|m| {
                    let qui = m.get("membre").cloned().unwrap_or(Value::Null);
                    let comptes = m
                        .pointer("/comptes/contenu")
                        .and_then(Value::as_array)
                        .map(|cs| cs.iter().map(|c| format!("{} ({})", txt(c, "email"), txt(c, "imap_hote"))).collect())
                        .unwrap_or_default();
                    MembreEntite { nom: txt(&qui, "nom"), email: txt(&qui, "email"), comptes }
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vue_owner_par_membre() {
        let d = json!({"membres": [
            {"membre": {"nom": "Ana B", "email": "ana@x.fr"}, "comptes": {"maj": 1, "contenu": [{"email": "ana@x.fr", "imap_hote": "mail.x.fr", "commande_mdp": ""}]}},
            {"membre": {"nom": "Léo C", "email": "leo@x.fr"}, "comptes": null}
        ]});
        let m = membres(&d);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].comptes, vec!["ana@x.fr (mail.x.fr)".to_string()]);
        assert!(m[1].comptes.is_empty());
    }
}
