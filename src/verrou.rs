//! Verrou de la fenêtre : le « login » de Mathis, local au poste et
//! sans Joris. Un mot de passe est demandé à l'ouverture de la FENÊTRE ; la
//! CLI reste libre (Titan et Claude Code l'appellent sans personne à l'écran),
//! et le tri, le spam et la surveillance tournent en fond, verrou ou non.
//!
//! Seule une empreinte Argon2 est gardée, et au trousseau (service `mathis`,
//! compte `verrou`, cf. `systeme`) comme les mots de passe des comptes :
//! aucun secret dans les fichiers de Mathis.

use anyhow::{bail, Result};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;

const CLE: &str = "verrou";

/// L'empreinte rangée, si un verrou est posé.
fn empreinte() -> Option<String> {
    crate::systeme::lire(CLE).map(|e| e.trim().to_string())
}

/// Un verrou est-il posé ?
pub fn pose() -> bool {
    empreinte().is_some()
}

/// Pose (ou change) le verrou.
pub fn poser(mdp: &str) -> Result<()> {
    if mdp.chars().count() < 4 {
        bail!("mot de passe trop court (4 caractères au moins)");
    }
    let sel = sel()?;
    let e = Argon2::default().hash_password(mdp.as_bytes(), &sel).map_err(|e| anyhow::anyhow!("empreinte impossible : {e}"))?.to_string();
    crate::systeme::ranger(CLE, "Mathis — verrou de la fenêtre", &e)
}

/// Un sel aléatoire (16 octets, ceux d'un UUID v4).
fn sel() -> Result<SaltString> {
    SaltString::encode_b64(uuid::Uuid::new_v4().as_bytes()).map_err(|e| anyhow::anyhow!("sel impossible : {e}"))
}

/// Retire le verrou.
pub fn retirer() -> Result<()> {
    crate::systeme::effacer(CLE)
}

/// Le mot de passe ouvre-t-il le verrou ? Sans verrou posé : oui.
pub fn ouvre(mdp: &str) -> bool {
    match empreinte() {
        None => true,
        Some(e) => ouvre_avec(&e, mdp),
    }
}

fn ouvre_avec(empreinte: &str, mdp: &str) -> bool {
    PasswordHash::new(empreinte).is_ok_and(|h| Argon2::default().verify_password(mdp.as_bytes(), &h).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seul_le_bon_mot_de_passe_ouvre() {
        let e = Argon2::default().hash_password(b"secret du poste", &sel().unwrap()).unwrap().to_string();
        assert!(ouvre_avec(&e, "secret du poste"));
        assert!(!ouvre_avec(&e, "Secret du poste"));
        assert!(!ouvre_avec("pas une empreinte", "x"));
    }
}
