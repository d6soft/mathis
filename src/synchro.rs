//! Synchronisation du cache Maildir avec le serveur.
//!
//! Une tâche par compte, sur sa propre connexion IMAP (la fenêtre garde la
//! sienne pour ses actions). Première passe : tous les dossiers, INBOX en tête,
//! les messages les plus récents d'abord, l'index enregistré après chaque lot
//! — une coupure reprend là où elle s'est arrêtée. Ensuite, seulement ce qui a
//! changé :
//!
//! - HIGHESTMODSEQ et UIDNEXT inchangés → rien à faire ;
//! - drapeaux modifiés ailleurs → `FETCH (FLAGS) (CHANGEDSINCE m)` (CONDSTORE) ;
//! - messages supprimés ou déplacés ailleurs → `UID SEARCH ALL` comparé au cache ;
//! - UIDVALIDITY changée → le dossier est vidé et refait.
//!
//! QRESYNC aurait rendu les suppressions directement, mais async-imap ne lit pas
//! ses réponses `VANISHED` : `UID SEARCH ALL` donne la même information pour
//! quelques kilo-octets, même sur 4 600 messages.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use tokio::sync::mpsc;

use crate::cache;
use crate::comptes::Compte;
use crate::imap::{Dossier, Session};
use crate::travail::Nouvelle;

/// Taille d'un lot de téléchargement : un message peut peser plusieurs Mo.
const LOT: usize = 25;
/// Tour complet de tous les dossiers.
const TOUR: Duration = Duration::from_secs(5 * 60);

pub type Dire = Arc<dyn Fn(Nouvelle) + Send + Sync>;

/// Synchronise un dossier. Rend `true` si le cache a changé.
pub async fn dossier(s: &mut Session, compte: &Compte, d: &Dossier, dire: &Dire) -> Result<bool> {
    let mut c = cache::Dossier::ouvrir(&compte.nom, &d.nom, d.delimiteur.as_deref())?;
    // Ce qui arrive dans une INBOX déjà synchronisée est annoncé ; pas ce que
    // la première passe rapatrie.
    let annoncer = d.role == Some("inbox") && c.index.complet;
    let ancien_uidnext = c.index.uidnext;
    let (uidvalidity, uidnext, modseq, exists) = s.etat_dossier(&d.nom).await?;
    let mut change = false;
    if c.index.uidvalidity != 0 && c.index.uidvalidity != uidvalidity {
        tracing::info!("[synchro] {} {} : UIDVALIDITY changée, dossier refait", compte.nom, d.nom);
        c.vider();
        change = true;
    }
    c.index.uidvalidity = uidvalidity;
    // EXISTS vérifie que le cache a bien tous les messages : un UIDNEXT et un
    // HIGHESTMODSEQ inchangés ne le garantissent pas. Un message déposé puis
    // sauté par un FETCH sans corps (resync juste après un APPEND, 14/10)
    // laissait uidnext/modseq avancés mais l'entrée absente ; la sortie rapide
    // sur ces seuls compteurs ne le rattrapait alors jamais. Un écart de compte
    // force la réconciliation, qui retélécharge le manquant.
    if c.index.complet
        && c.index.uidnext == uidnext
        && modseq.is_some()
        && c.index.highestmodseq == modseq
        && exists as usize == c.index.messages.len()
    {
        return Ok(change);
    }
    // L'état du serveur a bougé : la fenêtre relit ses compteurs même si le
    // cache était déjà à jour — une CLI (autre processus) l'a pu modifier sans
    // que la fenêtre le sache (BACKUP vidé par `mathis corbeille`, 25/09).
    // Sans modseq (serveur sans CONDSTORE : dmarc sur un hébergeur mutualisé, 27/09), on
    // arrive ici à chaque passage : seul un vrai écart compte, sinon la
    // relecture de la liste relance la synchronisation, en boucle.
    change |= c.index.complet && modseq.is_some();

    let serveur: Vec<u32> = if exists == 0 { Vec::new() } else { s.tous_les_uid().await? };
    let presents: HashSet<u32> = serveur.iter().copied().collect();

    // Supprimés ou déplacés ailleurs.
    let partis: Vec<u32> = c.index.messages.keys().copied().filter(|u| !presents.contains(u)).collect();
    for u in &partis {
        c.retirer(*u);
    }
    change |= !partis.is_empty();

    // Drapeaux changés ailleurs.
    if exists > 0 && !c.index.messages.is_empty() {
        let depuis = if c.index.complet { c.index.highestmodseq.filter(|_| modseq.is_some()) } else { None };
        for (uid, drapeaux) in s.drapeaux(depuis).await? {
            if c.index.messages.get(&uid).is_some_and(|e| e.drapeaux != drapeaux) {
                c.drapeaux(uid, drapeaux);
                change = true;
            }
        }
    }

    // Nouveaux, les plus récents d'abord.
    let mut manquants: Vec<u32> = serveur.iter().copied().filter(|u| !c.index.messages.contains_key(u)).collect();
    manquants.sort_unstable_by(|a, b| b.cmp(a));
    let total = manquants.len();
    for (i, lot) in manquants.chunks(LOT).enumerate() {
        for (uid, drapeaux, recu, brut) in s.telecharger(lot).await? {
            c.ajouter(uid, drapeaux, recu, &brut)?;
        }
        c.enregistrer()?;
        change = true;
        let fait = ((i + 1) * LOT).min(total);
        if total > LOT {
            dire(Nouvelle::Synchro {
                compte: compte.nom.clone(),
                etat: format!("{} {fait}/{total}", crate::imap::decoder_mutf7(&d.nom)),
            });
            // La fenêtre peut afficher ce qui est déjà là.
            dire(Nouvelle::CacheMaj { compte: compte.nom.clone(), dossier: d.nom.clone() });
        }
    }

    if annoncer {
        let messages: Vec<(String, String)> = manquants
            .iter()
            .filter(|u| **u >= ancien_uidnext)
            .filter_map(|u| c.index.messages.get(u))
            .filter(|e| !e.drapeaux.iter().any(|x| x == "Seen"))
            .map(|e| (e.de.clone(), e.sujet.clone()))
            .collect();
        if !messages.is_empty() {
            // Bureau : la notification part d'ici, hors de la boucle de rendu
            // egui. Fenêtre masquée, le compositeur Wayland suspend le rendu, et
            // une notif déclenchée dans un frame s'accumulait pour sortir en
            // salve au réveil de la surface (survol de l'icône). Les comptes
            // masqués par l'AppBar n'alertent pas (préférence relue sur disque,
            // écrite au moment du masquage).
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            {
                let _ = dire; // le canal ne porte plus l'arrivée sur le bureau
                if !crate::ui::prefs::Prefs::charger().comptes_masques.iter().any(|m| m == &compte.nom) {
                    crate::systeme::annoncer(&compte.nom, &messages);
                }
            }
            // Android : `android.rs` notifie en consommant ce signal.
            #[cfg(any(target_os = "android", target_os = "ios"))]
            dire(Nouvelle::Arrivees { compte: compte.nom.clone(), messages });
        }
    }
    // Un index réécrit à l'identique vaut signal pour la fenêtre :
    // il ne s'écrit que s'il a bougé.
    let a_ecrire = change || !c.index.complet || c.index.uidnext != uidnext || c.index.highestmodseq != modseq;
    c.index.uidnext = uidnext;
    c.index.highestmodseq = modseq;
    c.index.complet = true;
    if a_ecrire {
        c.enregistrer()?;
    }
    Ok(change)
}

/// Ce qui met fin à une attente entre deux tours.
enum Suite {
    Fin,
    Rien,
    Changement,
    Demande(Option<String>),
}

/// Rouvre la connexion si le serveur l'a coupée pendant l'attente : sans ça,
/// le premier EXAMINE du tour lit une réponse vide.
async fn ranimer(s: &mut Session, compte: &Compte) -> Result<()> {
    if !s.vivante().await {
        tracing::debug!("[synchro] {} : connexion coupée pendant l'attente — rouverte", compte.nom);
        *s = Session::ouvrir(compte).await?;
    }
    Ok(())
}

/// La boucle d'un compte : une passe sur tous les dossiers, puis un tour toutes
/// les 5 minutes, et à la demande pour le dossier que la fenêtre ouvre.
/// Crée les dossiers standard absents du compte (envoyés, brouillons,
/// corbeille, indésirables) : une boîte MX Plan d'OVH jamais ouverte par un
/// client n'a que l'INBOX. Le serveur y met son préfixe (`INBOX.`).
/// Rend `true` si au moins un dossier a été créé.
async fn creer_standard(s: &mut Session, compte: &str, tous: &[Dossier]) -> bool {
    let mut cree = false;
    for (role, nom) in [("sent", "Sent"), ("drafts", "Drafts"), ("trash", "Trash"), ("junk", "Junk")] {
        if tous.iter().any(|d| d.role == Some(role)) {
            continue;
        }
        match s.creer_dossier(nom).await {
            Ok(()) => {
                tracing::info!("[synchro] {compte} : dossier {nom} absent, créé");
                cree = true;
            }
            Err(e) => tracing::warn!("[synchro] {compte} : {nom} absent, création impossible ({e:#})"),
        }
    }
    cree
}

pub async fn boucle(mut compte: Compte, mut priorites: mpsc::UnboundedReceiver<String>, dire: Dire) {
    // Incidents de suite en cours de tour : le premier se rejoue tout de suite,
    // les suivants attendent (un dossier toujours en erreur ne doit pas
    // marteler le serveur).
    let mut incidents = 0u32;
    // Faux si le serveur a refusé IDLE : on ne le lui redemande plus.
    let mut idle = true;
    loop {
        // Réglages relus à chaque (re)connexion : un compte corrigé dans les
        // Paramètres (mot de passe, serveur) revient en ligne à l'essai suivant,
        // sans relancer Mathis. Un compte restait hors ligne sur un second poste le 24/09.
        if let Some(c) = crate::comptes::charger().ok().and_then(|cs| cs.into_iter().find(|c| c.nom == compte.nom)) {
            compte = c;
        }
        let mut connecte = false;
        let r: Result<()> = async {
            let mut s = Session::ouvrir(&compte).await?;
            connecte = true;
            let mut tous = s.dossiers().await?;
            if creer_standard(&mut s, &compte.nom, &tous).await {
                tous = s.dossiers().await?;
            }
            // Tous les comptes, même jamais dépliés, ont ainsi leur arborescence hors ligne.
            crate::cache::noter_dossiers(&compte.nom, &tous);
            // Les vues de Gmail recopient d'autres dossiers : pas de doublon en cache.
            let mut dossiers: Vec<Dossier> = tous.into_iter().filter(|d| d.selectionnable && d.role != Some("vue")).collect();
            // INBOX d'abord (déjà en tête), le reste dans l'ordre du serveur.
            dossiers.sort_by_key(|d| d.role != Some("inbox"));
            // Version light : le téléphone ne rapatrie que l'INBOX.
            #[cfg(any(target_os = "android", target_os = "ios"))]
            dossiers.retain(|d| d.role == Some("inbox"));
            if let Some(d) = dossiers.iter().find_map(|d| d.delimiteur.clone()) {
                cache::noter_delimiteur(&compte.nom, &d);
            }
            dire(Nouvelle::EnLigne(compte.nom.clone()));
            loop {
                ranimer(&mut s, &compte).await?;
                for d in &dossiers {
                    // Une demande de la fenêtre passe devant le tour en cours.
                    while let Ok(nom) = priorites.try_recv() {
                        if let Some(p) = dossiers.iter().find(|x| x.nom == nom) {
                            if dossier(&mut s, &compte, p, &dire).await? {
                                dire(Nouvelle::CacheMaj { compte: compte.nom.clone(), dossier: p.nom.clone() });
                            }
                        }
                    }
                    if dossier(&mut s, &compte, d, &dire).await? {
                        dire(Nouvelle::CacheMaj { compte: compte.nom.clone(), dossier: d.nom.clone() });
                    }
                }
                dire(Nouvelle::Synchro { compte: compte.nom.clone(), etat: String::new() });
                incidents = 0;
                // Attente du prochain tour, ou d'une demande. Pendant ce temps,
                // la connexion reste en IDLE sur l'INBOX : un mail qui arrive
                // est rapatrié (et annoncé) dans les secondes qui suivent.
                let fin = tokio::time::sleep(TOUR);
                tokio::pin!(fin);
                let inbox = dossiers.iter().find(|d| d.role == Some("inbox")).cloned();
                loop {
                    let suite = match (&inbox, idle) {
                        (Some(i), true) => {
                            let (arreter, arret) = tokio::sync::watch::channel(false);
                            let attente = s.attendre(&i.nom, arret);
                            tokio::pin!(attente);
                            let (r, suite) = tokio::select! {
                                r = &mut attente => {
                                    let change = matches!(r, Ok((_, true)));
                                    (r, if change { Suite::Changement } else { Suite::Rien })
                                }
                                _ = &mut fin => {
                                    let _ = arreter.send(true);
                                    (attente.await, Suite::Fin)
                                }
                                n = priorites.recv() => {
                                    let _ = arreter.send(true);
                                    (attente.await, Suite::Demande(n))
                                }
                            };
                            s = match r {
                                Ok((s, _)) => s,
                                // Serveur sans IDLE : l'attente redevient un simple tour de 5 min.
                                Err(e) if format!("{e:#}").contains("IDLE refusé") => {
                                    tracing::warn!("[synchro] {} : {e:#} — sans IDLE, tour de 5 min", compte.nom);
                                    idle = false;
                                    Session::ouvrir(&compte).await?
                                }
                                Err(e) => return Err(e),
                            };
                            suite
                        }
                        _ => tokio::select! {
                            _ = &mut fin => Suite::Fin,
                            n = priorites.recv() => Suite::Demande(n),
                        },
                    };
                    match suite {
                        Suite::Fin => break,
                        Suite::Rien => {}
                        Suite::Changement => {
                            // Un mail arrivé est trié tout de suite, pas à la minute.
                            crate::filtres::REVEIL.notify_one();
                            if let Some(i) = &inbox {
                                if dossier(&mut s, &compte, i, &dire).await? {
                                    dire(Nouvelle::CacheMaj { compte: compte.nom.clone(), dossier: i.nom.clone() });
                                }
                            }
                        }
                        Suite::Demande(None) => return Ok(()),
                        Suite::Demande(Some(nom)) => {
                            ranimer(&mut s, &compte).await?;
                            if let Some(p) = dossiers.iter().find(|x| x.nom == nom) {
                                if dossier(&mut s, &compte, p, &dire).await? {
                                    dire(Nouvelle::CacheMaj { compte: compte.nom.clone(), dossier: p.nom.clone() });
                                }
                            } else {
                                // Dossier nouveau (créé depuis) : la liste est relue.
                                let tous = s.dossiers().await?;
                                crate::cache::noter_dossiers(&compte.nom, &tous);
                                dossiers = tous.into_iter().filter(|d| d.selectionnable && d.role != Some("vue")).collect();
                            }
                        }
                    }
                }
            }
        }
        .await;
        // `Ok` : la fenêtre a lâché le canal des demandes, le compte n'est plus suivi.
        let Err(e) = r else { return };
        if connecte {
            crate::imap::noter_coupure(&compte);
        }
        // Hors ligne = serveur injoignable. Un incident en cours de tour (réponse
        // vide, dossier disparu) ne grise pas les actions de la fenêtre : sa
        // propre connexion, elle, fonctionne.
        if !connecte {
            incidents = 0;
            tracing::warn!("[synchro] {} : {e:#} — nouvel essai dans 60 s", compte.nom);
            dire(Nouvelle::HorsLigne { compte: compte.nom.clone(), motif: format!("{e:#}") });
        } else if incidents == 0 {
            incidents = 1;
            tracing::warn!("[synchro] {} : {e:#} — reconnexion immédiate", compte.nom);
            continue;
        } else {
            tracing::warn!("[synchro] {} : {e:#} — nouvel essai dans 60 s", compte.nom);
        }
        // Un compte corrigé dans les Paramètres réveille la pause : il se
        // reconnecte aussitôt avec ses nouveaux réglages.
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(60)) => {}
            n = priorites.recv() => {
                if n.is_none() {
                    return;
                }
            }
        }
    }
}
