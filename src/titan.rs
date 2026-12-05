//! Pont vers Titan : quand Titan tourne sur le poste, c'est lui qui
//! relie Mathis à Lortask. Mathis lui demande les dossiers à surveiller et lui
//! signale les mails qui y arrivent ; Titan tient l'historique et réveille la
//! session Claude du projet. Mathis ne parle pas à Joris pour cela.
//!
//! Tout passe par la CLI de Titan en JSON (`titan … --json`) : pas de
//! socket ni de service de plus. Titan absent (binaire introuvable, session
//! Joris fermée) = pas de surveillance, le reste de Mathis fonctionne.

use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::process::Stdio;
use tokio::io::AsyncWriteExt;

/// L'exécutable, cherché dans le PATH comme depuis un terminal.
const TITAN: &str = "titan";

/// Ce que `titan status --json` dit de Titan.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Etat {
    pub version: String,
    pub authentifie: bool,
    pub email: Option<String>,
}

impl Etat {
    fn depuis(v: &Value) -> Self {
        Self {
            version: v.get("version").and_then(Value::as_str).unwrap_or_default().to_string(),
            authentifie: v.get("authentifie").and_then(Value::as_bool).unwrap_or(false),
            email: v.get("email").and_then(Value::as_str).map(String::from),
        }
    }
}

/// Lance `titan <args> --json`, avec `entree` sur stdin s'il y en a une, et
/// rend le JSON produit. Code 3 = dossier inconnu de Titan.
async fn appeler(args: &[&str], entree: Option<&Value>) -> Result<Value> {
    let mut cmd = tokio::process::Command::new(TITAN);
    cmd.args(args).arg("--json").stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.stdin(if entree.is_some() { Stdio::piped() } else { Stdio::null() });
    let mut enfant = cmd.spawn().with_context(|| format!("`{TITAN}` introuvable (Titan n'est pas installé sur ce poste ?)"))?;
    if let (Some(e), Some(mut stdin)) = (entree, enfant.stdin.take()) {
        stdin.write_all(e.to_string().as_bytes()).await?;
        // Fermer stdin : Titan lit jusqu'à la fin du flux.
        drop(stdin);
    }
    let sortie = tokio::time::timeout(std::time::Duration::from_secs(60), enfant.wait_with_output())
        .await
        .with_context(|| format!("`{TITAN} {}` : pas de réponse en 60 s", args.join(" ")))??;
    if !sortie.status.success() {
        let erreur = String::from_utf8_lossy(&sortie.stderr);
        bail!("`{TITAN} {}` a échoué ({}) : {}", args.join(" "), sortie.status, erreur.trim());
    }
    serde_json::from_slice(&sortie.stdout).with_context(|| format!("`{TITAN} {}` : sortie JSON illisible", args.join(" ")))
}

/// Titan sur ce poste, ou `None` s'il n'y est pas (ou ne répond pas).
pub async fn etat() -> Option<Etat> {
    appeler(&["status"], None).await.ok().map(|v| Etat::depuis(&v))
}

/// Même chose, depuis un code non asynchrone (fenêtre des Paramètres).
pub fn etat_bloquant() -> Option<Etat> {
    let sortie = std::process::Command::new(TITAN).args(["status", "--json"]).stdin(Stdio::null()).output().ok()?;
    sortie.status.success().then(|| serde_json::from_slice(&sortie.stdout).ok()).flatten().map(|v: Value| Etat::depuis(&v))
}

/// Les dossiers surveillés déclarés dans Lortask, chemin du projet résolu sur
/// ce poste (`titan mail-folders`).
pub async fn dossiers() -> Result<Vec<Value>> {
    let v = appeler(&["mail-folders"], None).await?;
    Ok(v.as_array().cloned().unwrap_or_default())
}

/// Signale à Titan des mails arrivés dans le dossier surveillé `id` : Titan les
/// inscrit à l'historique (sans doublon) et réveille la session du projet.
/// Rend sa réponse : `{nouveaux, deja_connus, reveil, session_uuid}`.
pub async fn signaler(id: i64, messages: &Value) -> Result<Value> {
    appeler(&["mail-arrive", "--folder", &id.to_string()], Some(messages)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l_etat_de_titan_se_lit_depuis_son_status() {
        let e = Etat::depuis(&serde_json::json!({
            "api_url": "https://api.exemple.fr", "authentifie": true,
            "email": "pierre@exemple.fr", "version": "26.09.2301"
        }));
        assert_eq!(e, Etat { version: "26.09.2301".into(), authentifie: true, email: Some("pierre@exemple.fr".into()) });
        assert!(!Etat::depuis(&serde_json::json!({})).authentifie);
    }
}
