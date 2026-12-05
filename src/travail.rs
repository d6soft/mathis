//! Le fil de travail de la fenêtre : il porte le runtime tokio et les
//! connexions IMAP. Mathis ne parle plus à Joris.
//!
//! La fenêtre envoie des [`Ordre`] et reçoit des [`Nouvelle`]. Chaque ordre part
//! dans sa propre tâche : lire un message d'un compte n'attend pas la fin de la
//! liste d'un autre. Les ordres d'un MÊME compte, eux, se suivent — une
//! connexion IMAP ne traite qu'une commande à la fois.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{watch, Mutex};

use crate::comptes::Compte;
use crate::imap::{Dossier, Message, Page, Session};
use crate::smtp::Brouillon;

pub enum Ordre {
    /// Compte d6soft : connexion, double authentification,
    /// inscription ou synchronisation du coffre, sur l'API `api`.
    Compte { api: String, demande: crate::compte::Demande },
    /// Scores communautaires des expéditeurs (adresses et domaines).
    Scores(Vec<String>),
    /// Comptes de messagerie des membres de l'entité (owner seulement).
    EntiteComptes,
    Dossiers { compte: String },
    /// `ascendant` : les plus anciens d'abord.
    Enveloppes { compte: String, dossier: String, page: u32, ascendant: bool },
    Lire { compte: String, dossier: String, uid: u32, marquer_lu: bool },
    MarquerLu { compte: String, dossier: String, uid: u32, lu: bool },
    Suivi { compte: String, dossier: String, uid: u32, suivi: bool },
    Deplacer { compte: String, dossier: String, uid: u32, vers: String },
    /// Lora : propositions de nettoyage du dossier.
    /// Une action de Lora ; `jeton` : le lancement du dialogue auquel répondre.
    Lora { jeton: u64, demande: Box<crate::lora::Demande> },
    /// Applique les propositions cochées ; toutes (cochées ou non) vont à la
    /// mémoire de Lora.
    /// Nettoyage validé : chaque proposition porte son compte et son dossier ;
    /// `corbeilles` : celle de chaque compte.
    AppliquerNettoyage { choix: Vec<(crate::lora::Proposition, bool)>, corbeilles: HashMap<String, Option<String>> },
    /// Demande la synchronisation d'un dossier, avant le tour en cours.
    Synchroniser { compte: String, dossier: String },
    /// Recherche plein texte dans tous les dossiers des comptes donnés.
    ChercherPartout { comptes: Vec<String>, texte: String, champs: crate::cache::Champs },
    /// Cherche dans le cache : un dossier, ou tous ceux du compte.
    Chercher { compte: String, dossier: Option<String>, texte: String },
    /// Les comptes viennent d'être enregistrés dans les Paramètres : les
    /// nouveaux ont leur connexion et leur synchronisation sans relancer.
    RechargerComptes(Vec<Compte>),
    /// Glisser-déposer : `uids` de `compte › dossier` vers `vers_compte ›
    /// vers_dossier`, par lots. Vers un autre compte : copie brute, puis
    /// l'original part dans `corbeille` (celle du compte d'origine).
    Glisser { compte: String, dossier: String, uids: Vec<u32>, vers_compte: String, vers_dossier: String, corbeille: Option<String> },
    /// Un lot déplacé dans le même compte.
    DeplacerLot { compte: String, dossier: String, uids: Vec<u32>, vers: String },
    /// Un lot marqué lu puis mis dans le dossier de spam.
    Quarantaine { compte: String, dossier: String, uids: Vec<u32>, vers: String },
    /// Un lot lu brut, pour le copier dans un autre compte.
    LireBruts { compte: String, dossier: String, uids: Vec<u32> },
    /// Des messages bruts déposés dans un dossier : `(brut, lu)`.
    DeposerBruts { compte: String, dossier: String, messages: Vec<(Vec<u8>, bool)> },
    /// Un lot du vidage d'un dossier : effacé sur le serveur puis dans le cache.
    EffacerLot { compte: String, dossier: String, uids: Vec<u32> },
    /// Le filtre de la liste, sur tout le dossier (cache). `jeton` écarte les
    /// réponses d'une frappe précédente.
    Filtrer { compte: String, dossier: String, texte: String, non_lus: bool, suivis: bool, importants: bool, ascendant: bool, jeton: u64 },
    /// Images d'un message : jointes (`cid:`, octets fournis) et distantes
    /// (téléchargées ici). Jamais de traceur dans la liste.
    ChargerImages { uid: u32, jointes: Vec<(String, Vec<u8>)>, distantes: Vec<String> },
    /// Enregistre des pièces jointes `(nom, contenu)` : une seule passe par
    /// « Enregistrer sous », plusieurs par le choix d'un dossier, sans rien
    /// écraser. Fenêtre native ouverte dans `dossier`.
    EnregistrerPieces { pieces: Vec<(String, Vec<u8>)>, dossier: std::path::PathBuf },
    /// Aperçu d'une pièce jointe : les pages d'un PDF, ou l'image. `jeton`
    /// écarte les pages d'un aperçu fermé entre-temps.
    Apercu { jeton: u64, contenu: Vec<u8>, pdf: bool },
    /// Pose `\Answered` sur le message auquel on vient de répondre.
    MarquerRepondu { compte: String, dossier: String, uid: u32 },
    /// Retrouve la réponse envoyée à un message (dossiers Envoyés, cache).
    TrouverReponse { compte: String, dossier: String, uid: u32 },
    /// Le carnet des correspondants (dossiers Envoyés en cache de ces comptes).
    Carnet { comptes: Vec<String> },
    /// Stockage utilisé et limite du compte, demandés au serveur.
    Quota { compte: String },
    /// Non lus et total de chaque dossier, demandés au serveur (STATUS) :
    /// le menu des dossiers du téléphone, sans rien télécharger.
    #[cfg_attr(not(any(target_os = "ios", target_os = "android")), allow(dead_code))]
    Statuts { compte: String },
    /// Non lus et total des dossiers en cache : un seul, ou tous ceux du compte.
    Compteurs { compte: String, dossier: Option<String> },
    /// Choisir le logo d'un domaine (fenêtre native), puis en faire la vignette.
    ChoisirLogo { domaine: String },
    /// Choisir des fichiers à joindre (fenêtre native) ; rendus par `PiecesChoisies`.
    ChoisirPieces,
    /// Une liste unifiée (carte de domaine pliée) : ces dossiers `(compte,
    /// dossier)` fusionnés, du plus récent au plus ancien, lus dans le cache.
    Unifier { titre: String, dossiers: Vec<(String, String)> },
    /// Le bouton « New » : non lus, et reçus après `depuis`, dans le cache.
    Nouveaux { comptes: Vec<String>, depuis: i64 },
    /// Crée `nom` (complet, séparateur compris) puis rend les dossiers à jour.
    CreerDossier { compte: String, nom: String },
    /// Supprime un dossier vide puis rend les dossiers à jour.
    SupprimerDossier { compte: String, dossier: String, delimiteur: Option<String> },
    /// Efface définitivement tous les messages d'un dossier.
    ViderDossier { compte: String, dossier: String },
    /// Suivre ce dossier en temps réel (IDLE). Remplace le suivi précédent.
    Surveiller { compte: String, dossier: String },
    /// Envoie, puis dépose une copie dans `envoyes` s'il est connu.
    Envoyer { compte: String, brouillon: Box<Brouillon>, envoyes: Option<String> },
    /// Dépose le brouillon dans le dossier des brouillons.
    /// Recharge la liste de spammeurs.
    ChargerSpam,
    /// Teste la connexion IMAP d'un compte (en cours d'édition, donc passé entier).
    TesterCompte(Box<Compte>),
    /// Le bouton « Se désabonner » : désabonnement, puis l'expéditeur
    /// bloqué et le message lu, en quarantaine si elle est connue.
    Desabonner { compte: String, dossier: String, uid: u32, expediteur: String, quarantaine: Option<String>, desabonnement: crate::lora::Desabonnement },
    /// Abus : les fournisseurs à prévenir pour ce message.
    ChercherAbus { compte: String, message: Box<Message> },
    /// Abus : le signalement part aux cibles retenues, depuis `compte`.
    EnvoyerAbus { compte: String, message: Box<Message>, cibles: Vec<crate::abus::Cible> },
    /// Teste le compte Signal Spam, sans rien signaler.
    TesterSignalSpam(Box<crate::config::Spam>),
    /// Serveurs d'un domaine sans compte voisin (`comptes::detecter_serveurs`).
    DetecterServeurs { domaine: String },
    ChargerFiltres,
    /// Vérifie DKIM, SPF et DMARC du message affiché (DNS).
    Verifier { uid: u32, brut: Vec<u8>, provenance: Box<crate::provenance::Provenance> },
    EnregistrerFiltre(Box<crate::filtres::Regle>),
    /// Rejoue une règle sur toute l'INBOX des comptes qu'elle vise.
    ExecuterFiltre(Box<crate::filtres::Regle>),
    SupprimerFiltre(i64),
    /// Échange la place de deux règles.
    EchangerFiltres(i64, i64),
    ImporterFiltres,
    /// Pose une décision sur une adresse ou un domaine.
    DeciderSpam { valeur: String, decision: crate::spam::Decision },
    /// Signale le message, bloque son expéditeur, et le met en quarantaine.
    /// `domaine` : bloquer tout le domaine de l'expéditeur, et non sa seule adresse.
    /// `cibles` : les autres messages de l'adresse ou du domaine, `(compte,
    /// dossier, uids)`, mis eux aussi en quarantaine.
    SignalerSpam { compte: String, dossier: String, uid: u32, expediteur: String, quarantaine: String, domaine: bool, cibles: Vec<(String, String, Vec<u32>)> },
    /// `brouillon` : drapeau `\Draft` (Brouillons) plutôt que simple copie lue (Envoyés).
    Deposer { compte: String, brouillon: Box<Brouillon>, dossier: String, est_brouillon: bool },
    /// Enregistrement automatique de la rédaction `jeton` dans les Brouillons
    /// : remplace son dépôt précédent. `None` : efface ses dépôts
    /// (message envoyé, enregistré à la main ou abandonné).
    Autosauver { compte: String, dossier: String, jeton: String, brouillon: Option<Box<Brouillon>> },
}

pub enum Nouvelle {
    /// Issue d'un `Ordre::Compte` : jeton MFA attendu, compte rendu.
    Compte { mfa: Option<String>, resultat: Result<String, String> },
    /// Cibles au score communautaire atteint : `(cible, bloquée, autorisée)`.
    Scores(Vec<(String, i64, i64)>),
    /// Réponse à `Ordre::EntiteComptes`.
    Entite(Result<Vec<crate::compte::MembreEntite>, String>),
    /// Titan sur ce poste (pastille de la barre du haut), relu chaque minute.
    Titan(Option<crate::titan::Etat>),
    Dossiers { compte: String, dossiers: Vec<Dossier> },
    Page { compte: String, dossier: String, page: u32, contenu: Page },
    Message { compte: String, dossier: String, message: Box<Message> },
    /// Un message a quitté le dossier (déplacé, supprimé).
    /// `vers` : le dossier d'arrivée d'un déplacement, à recompter.
    Retire { compte: String, dossier: String, uid: u32, vers: Option<String> },
    /// Un lot du vidage d'un dossier est effacé : `fait` sur `total`.
    /// `vers` : le `(compte, dossier)` d'arrivée d'un déplacement ; `None` pour un effacement.
    RetireLot { compte: String, dossier: String, uids: Vec<u32>, fait: usize, total: usize, vers: Option<(String, String)> },
    Bruts { messages: Vec<(u32, Vec<u8>, bool)> },
    /// Les correspondants, du plus fréquent au plus rare.
    Carnet(Vec<String>),
    /// La réponse envoyée à `uid`, si on l'a retrouvée.
    Reponse { uid: u32, message: Option<Box<crate::imap::Message>> },
    /// Pièces jointes enregistrées (`Ok(chemins)`, vide si la fenêtre a été
    /// fermée sans choix), ou refusées (`Err`).
    PiecesEnregistrees(Result<Vec<std::path::PathBuf>, String>),
    /// Les fichiers choisis dans la fenêtre native, à joindre à la rédaction.
    PiecesChoisies(Vec<std::path::PathBuf>),
    /// Une image décodée, prête à devenir une texture : `taille` en pixels.
    Image { uid: u32, src: String, taille: [usize; 2], rgba: Vec<u8> },
    /// Une page de l'aperçu `jeton`, dans l'ordre du document.
    ApercuPage { jeton: u64, taille: [usize; 2], rgba: Vec<u8> },
    /// L'aperçu `jeton` est complet ; `motif` s'il n'a pas pu se faire.
    ApercuFin { jeton: u64, motif: Option<String> },
    /// Réponse à `Filtrer` : les messages retenus et leur nombre total.
    Filtrees { jeton: u64, enveloppes: Vec<crate::imap::Enveloppe>, trouves: usize },
    /// Le serveur signale un changement dans le dossier suivi.
    Changement { compte: String, dossier: String },
    Erreur { compte: String, motif: String },
    Envoye { compte: String, copie: Option<String> },
    Depose { compte: String, dossier: String },
    /// Le brouillon automatique de la rédaction `jeton` est déposé.
    AutoSauve { compte: String, dossier: String, jeton: String, brouillon: Box<Brouillon> },
    /// L'envoi ou le dépôt a échoué : la rédaction reste ouverte.
    RedactionEchouee(String),
    /// La file des envois différés, relue à chaque tour de la boucle d'une minute.
    Differes(Vec<crate::smtp::Differe>),
    Spam { lignes: Vec<crate::spam::Ligne>, cache: bool },
    /// Résultat d'un test de connexion (compte, ou Signal Spam), à afficher tel quel.
    TestCompte { nom: String, resultat: Result<String, String> },
    ServeursDetectes { domaine: String, serveurs: Option<crate::comptes::Serveurs> },
    Provenance { uid: u32, provenance: Box<crate::provenance::Provenance> },
    /// Avancement de la synchronisation d'un compte ; vide = à jour.
    Synchro { compte: String, etat: String },
    /// Le cache de ce dossier a changé : la fenêtre peut relire.
    CacheMaj { compte: String, dossier: String },
    /// Une règle a rangé un message dans ce dossier : à resynchroniser.
    Range { compte: String, dossier: String },
    /// Nouveaux non-lus arrivés dans l'INBOX : `(expéditeur, sujet)`. Signal
    /// Android uniquement : `android.rs` le consomme pour notifier. Sur le
    /// bureau, la notification part directement de `synchro::dossier`.
    #[cfg(any(target_os = "android", target_os = "ios"))]
    Arrivees { compte: String, messages: Vec<(String, String)> },
    /// `(dossier, (non lus, total, octets))` pour l'arborescence.
    Compteurs { compte: String, valeurs: Vec<(String, (u32, u32, u64, u32))> },
    /// `(utilisé, limite)` en Kio ; `None` : le serveur n'a pas de quota.
    Quota { compte: String, quota: Option<(u64, u64)> },
    EnLigne(String),
    HorsLigne { compte: String, motif: String },
    /// La vignette du logo d'un domaine est prête (nom de fichier), ou l'erreur.
    Logo { domaine: String, fichier: Result<String, String> },
    /// La liste unifiée demandée par `Ordre::Unifier`.
    Unifiee { titre: String, enveloppes: Vec<crate::imap::Enveloppe> },
    /// `texte` vide : ce sont les messages du bouton « New », pas une recherche.
    Resultats { compte: String, texte: String, enveloppes: Vec<crate::imap::Enveloppe> },
    Lora { jeton: u64, resultat: Result<crate::lora::Resultat, String> },
    NettoyageFait(String),
    Filtres(Result<Vec<crate::filtres::Regle>, String>),
    /// Compte rendu d'une action des Paramètres.
    ParamInfo(String),
    /// Fin d'une exécution manuelle de règle (bouton ▶) : son bilan.
    RegleExecutee { id: Option<i64>, bilan: String },
    SpamInfo(String),
    /// Abus : les fournisseurs trouvés pour le message `uid`.
    Abus { uid: u32, cibles: Vec<crate::abus::Cible> },
}

pub const PAR_PAGE: u32 = 50;

/// Une connexion par compte, ouverte au premier besoin et rouverte après une
/// erreur.
type Sessions = Arc<Mutex<HashMap<String, Arc<Mutex<Option<Session>>>>>>;

pub fn lancer(
    comptes: Vec<Compte>,
    surveillance: crate::config::Surveillance,
    spam: crate::config::Spam,
    lora: crate::config::Lora,
    ctx: egui::Context,
) -> (Sender<Ordre>, Receiver<Nouvelle>) {
    let (tx_ordre, rx_ordre) = channel::<Ordre>();
    let (tx, rx) = channel::<Nouvelle>();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().expect("runtime tokio");
        let sessions: Sessions = Arc::default();
        // La surveillance passe par Titan ; elle relit ses réglages à
        // chaque tour, et attend tant qu'elle est éteinte ou Titan absent.
        tracing::info!(
            "[surveillance] {} via Titan, toutes les {} s",
            if surveillance.actif { "active" } else { "inactive" },
            surveillance.intervalle_s
        );
        rt.spawn(crate::surveillance::boucle(comptes.clone()));
        // Le coffre partagé entre postes : synchro au démarrage puis en fond,
        // tant qu'il est actif (relecture de la config à chaque tour).
        rt.spawn(crate::coffre::boucle());
        if spam.actif {
            tracing::info!("[spam] actif, toutes les {} s", spam.intervalle_s);
            rt.spawn(crate::spam::boucle(spam.clone(), comptes.clone()));
        }
        // Remplacée d'un bloc par `RechargerComptes` : les tâches déjà lancées
        // gardent la liste qu'elles ont reçue, les suivantes prennent la nouvelle.
        let mut comptes: Arc<HashMap<String, Compte>> = Arc::new(comptes.into_iter().map(|c| (c.nom.clone(), c)).collect());
        let dire: Arc<dyn Fn(Nouvelle) + Send + Sync> = {
            let ctx = ctx.clone();
            let tx = std::sync::Mutex::new(tx);
            Arc::new(move |n: Nouvelle| {
                // Pastille des non-lus : ici et pas dans le rendu, que
                // le compositeur suspend quand la fenêtre est masquée.
                if matches!(&n, Nouvelle::CacheMaj { dossier, .. } if dossier.eq_ignore_ascii_case("INBOX")) {
                    std::thread::spawn(|| crate::systeme::pastille(crate::cache::non_lus_reception()));
                }
                let _ = tx.lock().expect("canal").send(n);
                ctx.request_repaint();
            })
        };
        // Au lancement, d'après le cache.
        std::thread::spawn(|| crate::systeme::pastille(crate::cache::non_lus_reception()));
        // Le tri tourne toujours ; il relit à chaque passage `[tri] actif` et
        // ses règles, et ne fait rien si l'un ou l'autre manque.
        rt.spawn(crate::filtres::boucle(comptes.values().cloned().collect(), Arc::clone(&dire)));
        // Une CLI (autre processus : Claude, un script) écrit au serveur puis
        // au cache sans prévenir la fenêtre, et seule l'INBOX est suivie en
        // IDLE : un index du cache réécrit vaut signal.
        {
            let dire = Arc::clone(&dire);
            rt.spawn(async move {
                let mut connues = tokio::task::spawn_blocking(crate::cache::dates_index).await.unwrap_or_default();
                loop {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    let dates = tokio::task::spawn_blocking(crate::cache::dates_index).await.unwrap_or_default();
                    for ((compte, dossier), date) in &dates {
                        if connues.get(&(compte.clone(), dossier.clone())) != Some(date) {
                            dire(Nouvelle::CacheMaj { compte: compte.clone(), dossier: dossier.clone() });
                        }
                    }
                    connues = dates;
                }
            });
        }
        // L'état de Titan, pour la pastille de la barre du haut, et les envois
        // différés échus : la file est relue à chaque tour.
        {
            let dire = Arc::clone(&dire);
            rt.spawn(async move {
                loop {
                    dire(Nouvelle::Titan(crate::titan::etat().await));
                    for (compte, dossier) in crate::smtp::envoyer_echus().await {
                        dire(Nouvelle::Range { compte, dossier });
                    }
                    dire(Nouvelle::Differes(crate::smtp::differes()));
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
            });
        }
        let reglages_spam = spam.clone();
        // Une synchronisation par compte, chacune sur sa propre connexion, lancées
        // à 0,5 s d'écart : pas de rafale de connexions vers un même serveur.
        let mut priorites: HashMap<String, tokio::sync::mpsc::UnboundedSender<String>> = HashMap::new();
        for (i, c) in comptes.values().enumerate() {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            priorites.insert(c.nom.clone(), tx);
            let (c, dire) = (c.clone(), Arc::clone(&dire));
            rt.spawn(async move {
                tokio::time::sleep(Duration::from_millis(500 * i as u64)).await;
                crate::synchro::boucle(c, rx, dire).await
            });
        }
        // Un seul résolveur DNS pour toutes les vérifications : il garde ses
        // réponses en cache d'un message à l'autre.
        let verificateur = Arc::new(rt.block_on(async { crate::provenance::verificateur() }));
        // Le suivi IDLE en cours : lever ce drapeau l'arrête.
        let mut suivi: Option<watch::Sender<bool>> = None;

        for ordre in rx_ordre {
            let dire = Arc::clone(&dire);
            match ordre {
                Ordre::RechargerComptes(liste) => {
                    let nouveaux: HashMap<String, Compte> = liste.into_iter().map(|c| (c.nom.clone(), c)).collect();
                    for (nom, c) in &nouveaux {
                        match comptes.get(nom) {
                            // Réglages changés : la connexion se rouvrira avec les nouveaux.
                            Some(ancien) if ancien != c => {
                                rt.block_on(sessions.lock()).remove(nom);
                                // La synchro en pause après un échec se reconnecte
                                // tout de suite (un nom vide ne désigne aucun dossier).
                                if let Some(tx) = priorites.get(nom) {
                                    let _ = tx.send(String::new());
                                }
                            }
                            Some(_) => {}
                            None => {
                                tracing::info!("[comptes] {nom} ajouté : connexion et synchronisation");
                                let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                                priorites.insert(nom.clone(), tx);
                                rt.spawn(crate::synchro::boucle(c.clone(), rx, Arc::clone(&dire)));
                            }
                        }
                    }
                    comptes = Arc::new(nouveaux);
                }
                Ordre::Surveiller { compte, dossier } => {
                    if let Some(s) = suivi.take() {
                        let _ = s.send(true);
                    }
                    let Some(c) = comptes.get(&compte).cloned() else { continue };
                    let (tx_arret, rx_arret) = watch::channel(false);
                    suivi = Some(tx_arret);
                    rt.spawn(surveiller(c, dossier, rx_arret, dire));
                }
                Ordre::Lora { jeton, demande } => {
                    let reglages = lora.clone();
                    let dire = dire.clone();
                    rt.spawn(async move {
                        let r = if demande.tache == crate::lora::Tache::Trier {
                            // Des règles, pas de modèle : il leur faut les sessions IMAP.
                            let (lignes, bilan) =
                                crate::filtres::jouer(&demande.regles, &demande.portee.comptes, demande.portee.dossier.as_deref(), demande.essai, dire.clone()).await;
                            Ok(crate::lora::Resultat::Tri { lignes, bilan, essai: demande.essai })
                        } else {
                            crate::lora::lancer(&reglages, &demande).await.map_err(|e| format!("{e:#}"))
                        };
                        dire(Nouvelle::Lora { jeton, resultat: r });
                    });
                }
                Ordre::AppliquerNettoyage { choix, corbeilles } => {
                    let (sessions, comptes) = (Arc::clone(&sessions), Arc::clone(&comptes));
                    rt.spawn(async move {
                        let (mut faits, mut echecs) = (0, Vec::new());
                        // Les décisions, retenues par compte ; les dossiers touchés, relus.
                        let mut decisions: HashMap<String, Vec<(String, crate::lora::Action, Option<String>)>> = HashMap::new();
                        let mut touches = std::collections::BTreeSet::new();
                        for (p, accepte) in &choix {
                            let (compte, dossier) = (p.candidat.compte.clone(), p.candidat.dossier.clone());
                            let d = decisions.entry(compte.clone()).or_default();
                            if !accepte {
                                d.push((p.candidat.adresse.clone(), crate::lora::Action::Garder, None));
                                continue;
                            }
                            d.push((p.candidat.adresse.clone(), p.action.clone(), p.dossier.clone()));
                            touches.insert((compte.clone(), dossier.clone()));
                            let corbeille = corbeilles.get(&compte).cloned().flatten();
                            let uid = p.candidat.uid;
                            let r: Result<(), String> = match p.action {
                                crate::lora::Action::Corbeille | crate::lora::Action::Deplacer => {
                                    let vers = if p.action == crate::lora::Action::Corbeille { corbeille.clone() } else { p.dossier.clone() };
                                    match vers {
                                        Some(v) => match imap_ordre(&sessions, &comptes, Ordre::Deplacer { compte: compte.clone(), dossier: dossier.clone(), uid, vers: v }).await {
                                            Some(Nouvelle::Erreur { motif, .. }) => Err(motif),
                                            _ => Ok(()),
                                        },
                                        None => Err("aucune corbeille connue".into()),
                                    }
                                }
                                crate::lora::Action::Desabonner => match p.candidat.desabonnement.as_ref() {
                                    Some(d) => desabonner(&comptes, &compte, d).await.map(|_| ()),
                                    None => Err("pas de lien de désabonnement".into()),
                                },
                                crate::lora::Action::Garder => Ok(()),
                            };
                            match r {
                                Ok(()) => faits += 1,
                                Err(e) => echecs.push(format!("{} : {e}", p.candidat.sujet.chars().take(40).collect::<String>())),
                            }
                        }
                        let mut memoire = crate::lora::Memoire::charger();
                        let erreur_memoire = decisions.iter().find_map(|(c, d)| memoire.retenir(c, d).err());
                        for (compte, dossier) in touches {
                            dire(Nouvelle::CacheMaj { compte, dossier });
                        }
                        dire(Nouvelle::NettoyageFait(format!(
                            "Lora : {faits} action(s) faite(s), {} décision(s) retenue(s){}{}",
                            decisions.values().map(Vec::len).sum::<usize>(),
                            if echecs.is_empty() { String::new() } else { format!(" — échecs : {}", echecs.join(" ; ")) },
                            erreur_memoire.map(|e| format!(" — mémoire non écrite : {e:#}")).unwrap_or_default()
                        )));
                    });
                }
                Ordre::Synchroniser { compte, dossier } => {
                    if let Some(tx) = priorites.get(&compte) {
                        let _ = tx.send(dossier);
                    }
                }
                Ordre::ChercherPartout { comptes, texte, champs } => {
                    rt.spawn(async move {
                        let libelle = if comptes.len() == 1 { comptes[0].clone() } else { format!("{} comptes", comptes.len()) };
                        let t = texte.clone();
                        let r = tokio::task::spawn_blocking(move || {
                            let mut r: Vec<crate::imap::Enveloppe> =
                                comptes.iter().flat_map(|c| crate::cache::chercher_partout(c, &t, champs, 500)).collect();
                            r.sort_by(|a, b| b.horodatage.cmp(&a.horodatage));
                            r.truncate(500);
                            r
                        })
                        .await
                        .unwrap_or_default();
                        dire(Nouvelle::Resultats { compte: libelle, texte, enveloppes: r });
                    });
                }
                Ordre::Compteurs { compte, dossier } => {
                    rt.spawn(async move {
                        let c = compte.clone();
                        let valeurs = tokio::task::spawn_blocking(move || match dossier {
                            Some(d) => crate::cache::dossier(&c, &d).map(|x| vec![(d, x.compteurs())]).unwrap_or_default(),
                            None => crate::cache::compteurs(&c),
                        })
                        .await
                        .unwrap_or_default();
                        dire(Nouvelle::Compteurs { compte, valeurs });
                    });
                }
                Ordre::Filtrer { compte, dossier, texte, non_lus, suivis, importants, ascendant, jeton } => {
                    rt.spawn(async move {
                        let r = tokio::task::spawn_blocking(move || crate::cache::filtrer(&compte, &dossier, &texte, non_lus, suivis, importants, ascendant, 500)).await;
                        if let Ok((enveloppes, trouves)) = r {
                            dire(Nouvelle::Filtrees { jeton, enveloppes, trouves });
                        }
                    });
                }
                Ordre::ChargerImages { uid, jointes, distantes } => {
                    rt.spawn(async move {
                        let client = reqwest::Client::builder()
                            .timeout(std::time::Duration::from_secs(10))
                            .redirect(reqwest::redirect::Policy::limited(5))
                            .user_agent("Mathis")
                            .build();
                        let mut sources: Vec<(String, Option<Vec<u8>>)> = jointes.into_iter().map(|(s, o)| (s, Some(o))).collect();
                        sources.extend(distantes.into_iter().map(|s| (s, None)));
                        for (src, octets) in sources {
                            let octets = match octets {
                                Some(o) => o,
                                None => match &client {
                                    Ok(c) => match telecharger_image(c, &src).await {
                                        Ok(o) => o,
                                        Err(e) => {
                                            tracing::debug!("[images] {src} : {e:#}");
                                            continue;
                                        }
                                    },
                                    Err(_) => continue,
                                },
                            };
                            let decode = tokio::task::spawn_blocking(move || decoder_image(&octets)).await.ok().flatten();
                            if let Some((taille, rgba)) = decode {
                                dire(Nouvelle::Image { uid, src, taille, rgba });
                            }
                        }
                    });
                }
                Ordre::Apercu { jeton, contenu, pdf } => {
                    rt.spawn(async move {
                        // Le rendu lit un fichier venu d'ailleurs : une panique
                        // du moteur reste dans sa tâche et devient un motif.
                        let d = Arc::clone(&dire);
                        let r = tokio::task::spawn_blocking(move || {
                            if pdf {
                                rendre_pdf(contenu, |taille, rgba| d(Nouvelle::ApercuPage { jeton, taille, rgba }))
                            } else {
                                let (taille, rgba) = decoder_image(&contenu).ok_or("Image illisible")?;
                                d(Nouvelle::ApercuPage { jeton, taille, rgba });
                                Ok(())
                            }
                        })
                        .await;
                        let motif = match r {
                            Ok(Ok(())) => None,
                            Ok(Err(e)) => Some(e.to_string()),
                            Err(_) => Some("Aperçu impossible : le document n'a pas pu être rendu".to_string()),
                        };
                        dire(Nouvelle::ApercuFin { jeton, motif });
                    });
                }
                // Fenêtres natives du bureau : pas d'équivalent rfd sur Android.
                #[cfg(not(any(target_os = "android", target_os = "ios")))]
                Ordre::ChoisirLogo { domaine } => {
                    rt.spawn(async move {
                        let choix = rfd::AsyncFileDialog::new()
                            .set_title(format!("Logo de @{domaine}"))
                            .add_filter("Images", &["png", "jpg", "jpeg", "gif", "webp"])
                            .pick_file()
                            .await;
                        let Some(f) = choix else { return };
                        let chemin = f.path().to_path_buf();
                        let d = domaine.clone();
                        let fichier = tokio::task::spawn_blocking(move || crate::comptes::importer_logo(&d, &chemin).map_err(|e| format!("{e:#}")))
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()));
                        dire(Nouvelle::Logo { domaine, fichier });
                    });
                }
                #[cfg(not(any(target_os = "android", target_os = "ios")))]
                Ordre::ChoisirPieces => {
                    rt.spawn(async move {
                        let Some(fichiers) = rfd::AsyncFileDialog::new().set_title("Joindre des fichiers").pick_files().await else { return };
                        let chemins: Vec<std::path::PathBuf> = fichiers.iter().map(|f| f.path().to_path_buf()).collect();
                        if !chemins.is_empty() {
                            dire(Nouvelle::PiecesChoisies(chemins));
                        }
                    });
                }
                #[cfg(not(any(target_os = "android", target_os = "ios")))]
                Ordre::EnregistrerPieces { pieces, dossier } => {
                    rt.spawn(async move {
                        // Une seule pièce : « Enregistrer sous », le nom reste modifiable.
                        let cibles: Vec<(std::path::PathBuf, Vec<u8>)> = if let [(nom, contenu)] = pieces.as_slice() {
                            let choix = rfd::AsyncFileDialog::new().set_title("Enregistrer la pièce jointe").set_directory(&dossier).set_file_name(nom).save_file().await;
                            choix.map(|f| vec![(f.path().to_path_buf(), contenu.clone())]).unwrap_or_default()
                        } else {
                            let choix = rfd::AsyncFileDialog::new().set_title(format!("Enregistrer {} pièces jointes dans…", pieces.len())).set_directory(&dossier).pick_folder().await;
                            match choix {
                                None => Vec::new(),
                                Some(d) => {
                                    let d = d.path().to_path_buf();
                                    let mut pris = Vec::new();
                                    pieces.into_iter().map(|(nom, contenu)| {
                                        let chemin = chemin_libre(&d, &nom, &pris);
                                        pris.push(chemin.clone());
                                        (chemin, contenu)
                                    }).collect()
                                }
                            }
                        };
                        let r = cibles
                            .into_iter()
                            .map(|(chemin, contenu)| match std::fs::write(&chemin, contenu) {
                                Ok(()) => Ok(chemin),
                                Err(e) => Err(format!("{} : {e}", chemin.display())),
                            })
                            .collect();
                        dire(Nouvelle::PiecesEnregistrees(r));
                    });
                }
                Ordre::TrouverReponse { compte, dossier, uid } => {
                    rt.spawn(async move {
                        let message = tokio::task::spawn_blocking(move || {
                            let (d, u) = crate::cache::trouver_reponse(&compte, &dossier, uid)?;
                            crate::cache::dossier(&compte, &d)?.message(u).map(Box::new)
                        })
                        .await
                        .ok()
                        .flatten();
                        dire(Nouvelle::Reponse { uid, message });
                    });
                }
                Ordre::Carnet { comptes } => {
                    rt.spawn(async move {
                        if let Ok(v) = tokio::task::spawn_blocking(move || crate::cache::correspondants(&comptes)).await {
                            dire(Nouvelle::Carnet(v));
                        }
                    });
                }
                Ordre::Unifier { titre, dossiers } => {
                    rt.spawn(async move {
                        let r = tokio::task::spawn_blocking(move || {
                            let mut r: Vec<crate::imap::Enveloppe> = dossiers
                                .iter()
                                .flat_map(|(c, d)| {
                                    crate::cache::filtrer(c, d, "", false, false, false, false, 500).0.into_iter().map(|mut e| {
                                        e.compte = Some(c.clone());
                                        e.dossier = Some(d.clone());
                                        e
                                    })
                                })
                                .collect();
                            r.sort_by(|a, b| b.horodatage.cmp(&a.horodatage));
                            r.truncate(500);
                            r
                        })
                        .await
                        .unwrap_or_default();
                        dire(Nouvelle::Unifiee { titre, enveloppes: r });
                    });
                }
                Ordre::Nouveaux { comptes, depuis } => {
                    rt.spawn(async move {
                        let libelle = if comptes.len() == 1 { comptes[0].clone() } else { format!("{} comptes", comptes.len()) };
                        let r = tokio::task::spawn_blocking(move || {
                            let mut r: Vec<crate::imap::Enveloppe> = comptes.iter().flat_map(|c| crate::cache::nouveaux(c, depuis, 500)).collect();
                            r.sort_by(|a, b| b.horodatage.cmp(&a.horodatage));
                            r.truncate(500);
                            r
                        })
                        .await
                        .unwrap_or_default();
                        dire(Nouvelle::Resultats { compte: libelle, texte: String::new(), enveloppes: r });
                    });
                }
                Ordre::Chercher { compte, dossier, texte } => {
                    rt.spawn(async move {
                        let enveloppes = tokio::task::spawn_blocking(move || chercher(&compte_(&compte), dossier.as_deref(), &texte).map(|e| (compte, texte, e)))
                            .await
                            .ok()
                            .flatten();
                        if let Some((compte, texte, enveloppes)) = enveloppes {
                            dire(Nouvelle::Resultats { compte, texte, enveloppes });
                        }
                    });
                }
                // Liste et lecture servies par le cache quand il a le dossier ;
                // sinon (première synchronisation pas encore passée) par le serveur.
                Ordre::Enveloppes { compte, dossier, page, ascendant } if crate::cache::dossier(&compte, &dossier).is_some_and(|d| d.index.complet || !d.index.messages.is_empty()) => {
                    let mut d = crate::cache::dossier(&compte, &dossier).expect("dossier en cache");
                    let mut contenu = d.page(page, PAR_PAGE, ascendant);
                    // Index d'avant les pièces jointes : celles de la page sont lues en
                    // mémoire, sans réécrire l'index — la synchronisation l'écrit aussi,
                    // et deux écritures croisées perdraient des messages.
                    let uids: Vec<u32> = contenu.enveloppes.iter().map(|e| e.uid).collect();
                    if d.completer_pieces(&uids) {
                        contenu = d.page(page, PAR_PAGE, ascendant);
                    }
                    dire(Nouvelle::Page { compte: compte.clone(), dossier: dossier.clone(), page, contenu });
                    if let Some(tx) = priorites.get(&compte) {
                        let _ = tx.send(dossier);
                    }
                }
                Ordre::Lire { compte, dossier, uid, marquer_lu } if crate::cache::dossier(&compte, &dossier).and_then(|d| d.message(uid)).is_some() => {
                    let m = crate::cache::dossier(&compte, &dossier).and_then(|d| d.message(uid)).expect("message en cache");
                    dire(Nouvelle::Message { compte: compte.clone(), dossier: dossier.clone(), message: Box::new(m) });
                    if marquer_lu {
                        let (sessions, comptes) = (Arc::clone(&sessions), Arc::clone(&comptes));
                        rt.spawn(async move {
                            let o = Ordre::MarquerLu { compte, dossier, uid, lu: true };
                            // `Changement` compris : la fenêtre y recompte les non-lus.
                            if let Some(n) = imap_ordre(&sessions, &comptes, o).await {
                                dire(n);
                            }
                        });
                    }
                }
                Ordre::Verifier { uid, brut, mut provenance } => {
                    let v = Arc::clone(&verificateur);
                    rt.spawn(async move {
                        if let Some(auth) = v.as_ref() {
                            crate::provenance::verifier(auth, &brut, &mut provenance).await;
                            dire(Nouvelle::Provenance { uid, provenance });
                        }
                    });
                }
                Ordre::ExecuterFiltre(r) => {
                    rt.spawn(async move {
                        let bilan = crate::filtres::executer(&r, dire.clone()).await;
                        dire(Nouvelle::RegleExecutee { id: r.id, bilan });
                    });
                }
                Ordre::DetecterServeurs { domaine } => {
                    rt.spawn(async move {
                        let serveurs = crate::comptes::detecter_serveurs(&domaine).await;
                        dire(Nouvelle::ServeursDetectes { domaine, serveurs });
                    });
                }
                Ordre::TesterCompte(c) => {
                    rt.spawn(async move {
                        let r = crate::imap::verifier(&c).await.map(|n| format!("✓ connexion IMAP réussie, {n} dossiers")).map_err(|e| format!("{e:#}"));
                        dire(Nouvelle::TestCompte { nom: c.nom.clone(), resultat: r });
                    });
                }
                Ordre::ChercherAbus { compte, message } => {
                    let hote = comptes.get(&compte).map(|c| c.imap_hote.clone()).unwrap_or_default();
                    rt.spawn(async move {
                        let cibles = crate::abus::trouver(&message, &hote).await;
                        dire(Nouvelle::Abus { uid: message.uid, cibles });
                    });
                }
                Ordre::EnvoyerAbus { compte, message, cibles } => {
                    let Some(c) = comptes.get(&compte).cloned() else { continue };
                    rt.spawn(async move {
                        let r = crate::abus::envoyer(&message, &cibles, &c).await;
                        let ok: Vec<&str> = r.iter().filter(|x| x.1.is_ok()).map(|x| x.0.as_str()).collect();
                        let ko: Vec<String> = r.iter().filter_map(|(a, e)| e.as_ref().err().map(|e| format!("{a} : {e}"))).collect();
                        let mut t = if ok.is_empty() { "Aucun signalement envoyé".to_string() } else { format!("Signalement envoyé à {}", ok.join(", ")) };
                        if !ko.is_empty() {
                            t.push_str(&format!(" · ❌ {}", ko.join(" · ")));
                        }
                        dire(Nouvelle::SpamInfo(t));
                    });
                }
                Ordre::Compte { api, demande } => {
                    rt.spawn(async move {
                        let (mfa, r) = crate::compte::traiter(&api, demande).await;
                        dire(Nouvelle::Compte { mfa, resultat: r.map_err(|e| format!("{e:#}")) });
                    });
                }
                Ordre::EntiteComptes => {
                    rt.spawn(async move {
                        let config = crate::config::Config::charger().unwrap_or_default();
                        dire(Nouvelle::Entite(crate::compte::entite(&config).await.map_err(|e| format!("{e:#}"))));
                    });
                }
                Ordre::Scores(cibles) => {
                    rt.spawn(async move {
                        let config = crate::config::Config::charger().unwrap_or_default();
                        if !crate::compte::connecte(&config) {
                            return;
                        }
                        match crate::compte::scores(&config, &cibles).await {
                            Ok(s) => dire(Nouvelle::Scores(s)),
                            Err(e) => tracing::warn!("[compte] scores : {e:#}"),
                        }
                    });
                }
                Ordre::TesterSignalSpam(s) => {
                    rt.spawn(async move {
                        let r = crate::spam::tester(&s).await.map_err(|e| format!("{e:#}"));
                        dire(Nouvelle::TestCompte { nom: crate::ui::parametres::TEST_SIGNAL_SPAM.into(), resultat: r });
                    });
                }
                Ordre::ChargerFiltres | Ordre::EnregistrerFiltre(_) | Ordre::SupprimerFiltre(_) | Ordre::EchangerFiltres(..) | Ordre::ImporterFiltres => {
                    // Règles locales : un fichier, lu et écrit sur place.
                    let info = match ordre {
                        Ordre::EnregistrerFiltre(r) => Some(
                            crate::filtres::enregistrer(&r).map(|_| format!("Règle « {} » enregistrée", r.name)).unwrap_or_else(|e| format!("❌ {e:#}")),
                        ),
                        Ordre::EchangerFiltres(a, b) => crate::filtres::echanger(a, b).err().map(|e| format!("❌ {e:#}")),
                        Ordre::SupprimerFiltre(id) => {
                            Some(crate::filtres::supprimer(id).map(|_| "Règle supprimée".to_string()).unwrap_or_else(|e| format!("❌ {e:#}")))
                        }
                        Ordre::ImporterFiltres => Some(match crate::filtres::importer() {
                            Ok((n, e)) => format!(
                                "{n} règle(s) Thunderbird importée(s), éteintes{}",
                                if e.is_empty() { String::new() } else { format!(" — {} écart(s)", e.len()) }
                            ),
                            Err(e) => format!("❌ {e:#}"),
                        }),
                        _ => None,
                    };
                    if let Some(i) = info {
                        dire(Nouvelle::ParamInfo(i));
                    }
                    dire(Nouvelle::Filtres(crate::filtres::lister().map_err(|e| format!("{e:#}"))));
                }
                Ordre::ChargerSpam => {
                    let (lignes, cache) = crate::spam::lignes();
                    dire(Nouvelle::Spam { lignes, cache });
                }
                Ordre::DeciderSpam { valeur, decision } => match crate::spam::decider(&valeur, decision) {
                    Ok(()) => {
                        dire(Nouvelle::SpamInfo(format!("{valeur} : {}", decision.libelle())));
                        let (lignes, cache) = crate::spam::lignes();
                        dire(Nouvelle::Spam { lignes, cache });
                    }
                    Err(e) => dire(Nouvelle::SpamInfo(format!("❌ {valeur} : {e:#}"))),
                },
                Ordre::Desabonner { compte, dossier, uid, expediteur, quarantaine, desabonnement } => {
                    let (sessions, comptes) = (Arc::clone(&sessions), Arc::clone(&comptes));
                    rt.spawn(async move {
                        let mut compte_rendu = Vec::new();
                        match desabonner(&comptes, &compte, &desabonnement).await {
                            Ok(f) => compte_rendu.push(f),
                            Err(e) => compte_rendu.push(format!("désabonnement : ❌ {e}")),
                        }
                        let adresse = crate::spam::normaliser(adresse_de(&expediteur));
                        match crate::spam::decider(&adresse, crate::spam::Decision::Bloquee) {
                            Ok(()) => compte_rendu.push(format!("{adresse} bloqué(e)")),
                            Err(e) => compte_rendu.push(format!("blocage : ❌ {e:#}")),
                        }
                        let lu = Ordre::MarquerLu { compte: compte.clone(), dossier: dossier.clone(), uid, lu: true };
                        match imap_ordre(&sessions, &comptes, lu).await {
                            Some(Nouvelle::Erreur { motif, .. }) => compte_rendu.push(format!("marquage lu : ❌ {motif}")),
                            Some(n) => dire(n),
                            None => {}
                        }
                        if let Some(q) = quarantaine.filter(|q| *q != dossier) {
                            match imap_ordre(&sessions, &comptes, Ordre::Deplacer { compte: compte.clone(), dossier, uid, vers: q.clone() }).await {
                                Some(n @ Nouvelle::Retire { .. }) => {
                                    compte_rendu.push(format!("déplacé vers {q}"));
                                    dire(n);
                                }
                                Some(Nouvelle::Erreur { motif, .. }) => compte_rendu.push(format!("déplacement : ❌ {motif}")),
                                _ => {}
                            }
                        }
                        dire(Nouvelle::SpamInfo(compte_rendu.join(" · ")));
                    });
                }
                Ordre::SignalerSpam { compte, dossier, uid, expediteur, quarantaine, domaine, cibles } => {
                    let (sessions, comptes, reglages) = (Arc::clone(&sessions), Arc::clone(&comptes), reglages_spam.clone());
                    rt.spawn(async move {
                        let mut compte_rendu = Vec::new();
                        // 1. Le message brut, pour Signal Spam.
                        let lire = Ordre::Lire { compte: compte.clone(), dossier: dossier.clone(), uid, marquer_lu: false };
                        if let Some(Nouvelle::Message { message, .. }) = imap_ordre(&sessions, &comptes, lire).await {
                            match crate::spam::signaler(&reglages, &message.brut).await {
                                Ok(Some(c)) => compte_rendu.push(format!("Signal Spam : {c}")),
                                Ok(None) => compte_rendu.push("Signal Spam non configuré".into()),
                                Err(e) => compte_rendu.push(format!("Signal Spam : ❌ {e:#}")),
                            }
                        }
                        // 2. L'expéditeur — ou tout son domaine — bloqué partout.
                        let adresse = crate::spam::normaliser(adresse_de(&expediteur));
                        let valeur = if domaine { crate::spam::domaine(&adresse).filter(|d| !crate::spam::domaine_protege(d)).unwrap_or(adresse) } else { adresse };
                        match crate::spam::decider(&valeur, crate::spam::Decision::Bloquee) {
                            Ok(()) => compte_rendu.push(format!("{valeur} bloqué(e)")),
                            Err(e) => compte_rendu.push(format!("blocage : ❌ {e:#}")),
                        }
                        // 3. Le message lu et en quarantaine, s'il n'y est pas déjà.
                        let lu = Ordre::MarquerLu { compte: compte.clone(), dossier: dossier.clone(), uid, lu: true };
                        match imap_ordre(&sessions, &comptes, lu).await {
                            Some(Nouvelle::Erreur { motif, .. }) => compte_rendu.push(format!("marquage lu : ❌ {motif}")),
                            Some(n) => dire(n),
                            None => {}
                        }
                        if dossier == quarantaine {
                            compte_rendu.push("déjà en quarantaine".to_string());
                        } else {
                            let deplacer = Ordre::Deplacer { compte: compte.clone(), dossier, uid, vers: quarantaine.clone() };
                            match imap_ordre(&sessions, &comptes, deplacer).await {
                                Some(n @ Nouvelle::Retire { .. }) => {
                                    compte_rendu.push(format!("déplacé vers {quarantaine}"));
                                    dire(n);
                                }
                                Some(Nouvelle::Erreur { motif, .. }) => compte_rendu.push(format!("déplacement : ❌ {motif}")),
                                _ => {}
                            }
                        }
                        // 4. Les autres messages de l'adresse ou du domaine, par lots,
                        // dans la quarantaine de leur compte.
                        let (mut deplaces, mut echecs) = (0, Vec::new());
                        for (c, d, uids) in cibles {
                            let vers = if c == compte {
                                Some(quarantaine.clone())
                            } else {
                                crate::spam::dossiers_spam(&crate::cache::dossiers_connus(&c).unwrap_or_default()).1
                            };
                            let Some(vers) = vers.filter(|v| *v != d) else {
                                echecs.push(format!("{c} : pas de dossier de spam"));
                                continue;
                            };
                            let (total, mut fait) = (uids.len(), 0);
                            for lot in uids.chunks(25) {
                                let o = Ordre::Quarantaine { compte: c.clone(), dossier: d.clone(), uids: lot.to_vec(), vers: vers.clone() };
                                match imap_ordre(&sessions, &comptes, o).await {
                                    Some(Nouvelle::RetireLot { compte, dossier, uids, .. }) => {
                                        fait += uids.len();
                                        deplaces += uids.len();
                                        dire(Nouvelle::RetireLot { compte, dossier, uids, fait, total, vers: Some((c.clone(), vers.clone())) });
                                    }
                                    Some(Nouvelle::Erreur { motif, .. }) => {
                                        echecs.push(format!("{c} {d} : {motif}"));
                                        break;
                                    }
                                    _ => break,
                                }
                            }
                        }
                        if deplaces > 0 {
                            compte_rendu.push(format!("{deplaces} autre(s) message(s) en quarantaine"));
                        }
                        for e in echecs {
                            compte_rendu.push(format!("❌ {e}"));
                        }
                        dire(Nouvelle::SpamInfo(compte_rendu.join(" · ")));
                    });
                }
                // Vidage lot par lot, du plus récent au plus ancien : la liste se
                // vide sous les yeux. Un dernier passage complet emporte ce que
                // le cache ne connaissait pas encore.
                Ordre::ViderDossier { compte, dossier } => {
                    let (sessions, comptes) = (Arc::clone(&sessions), Arc::clone(&comptes));
                    rt.spawn(async move {
                        let mut uids: Vec<u32> = crate::cache::dossier(&compte, &dossier).map(|d| d.index.messages.keys().copied().collect()).unwrap_or_default();
                        uids.sort_unstable_by(|a, b| b.cmp(a));
                        let total = uids.len();
                        let mut fait = 0;
                        for lot in uids.chunks(25) {
                            let o = Ordre::EffacerLot { compte: compte.clone(), dossier: dossier.clone(), uids: lot.to_vec() };
                            match imap_ordre(&sessions, &comptes, o).await {
                                Some(Nouvelle::RetireLot { compte, dossier, uids, vers, .. }) => {
                                    fait += uids.len();
                                    dire(Nouvelle::RetireLot { compte, dossier, uids, fait, total, vers });
                                }
                                Some(n) => {
                                    dire(n);
                                    return;
                                }
                                None => return,
                            }
                        }
                        if let Some(n) = imap_ordre(&sessions, &comptes, Ordre::ViderDossier { compte, dossier }).await {
                            dire(n);
                        }
                    });
                }
                Ordre::Glisser { compte, dossier, uids, vers_compte, vers_dossier, corbeille } => {
                    let (sessions, comptes) = (Arc::clone(&sessions), Arc::clone(&comptes));
                    rt.spawn(async move {
                        let total = uids.len();
                        let mut fait = 0;
                        for lot in uids.chunks(25) {
                            let lot = lot.to_vec();
                            let r = if vers_compte == compte {
                                imap_ordre(&sessions, &comptes, Ordre::DeplacerLot { compte: compte.clone(), dossier: dossier.clone(), uids: lot, vers: vers_dossier.clone() }).await
                            } else {
                                glisser_ailleurs(&sessions, &comptes, &compte, &dossier, lot, &vers_compte, &vers_dossier, corbeille.as_deref()).await
                            };
                            match r {
                                Some(Nouvelle::RetireLot { compte, dossier, uids, .. }) => {
                                    fait += uids.len();
                                    let vers = Some((vers_compte.clone(), vers_dossier.clone()));
                                    dire(Nouvelle::RetireLot { compte, dossier, uids, fait, total, vers });
                                }
                                Some(n) => {
                                    dire(n);
                                    return;
                                }
                                None => return,
                            }
                        }
                    });
                }
                imap => {
                    let sessions = Arc::clone(&sessions);
                    let comptes = Arc::clone(&comptes);
                    rt.spawn(async move {
                        if let Some(n) = imap_ordre(&sessions, &comptes, imap).await {
                            dire(n);
                        }
                    });
                }
            }
        }
    });
    (tx_ordre, rx)
}

/// Une image distante, 8 Mo au plus, en http(s) seulement.
async fn telecharger_image(client: &reqwest::Client, src: &str) -> anyhow::Result<Vec<u8>> {
    anyhow::ensure!(src.starts_with("https://") || src.starts_with("http://"), "adresse non web");
    let r = client.get(src).send().await?.error_for_status()?;
    anyhow::ensure!(r.content_length().unwrap_or(0) <= 8 * 1024 * 1024, "image trop lourde");
    let octets = r.bytes().await?;
    anyhow::ensure!(octets.len() <= 8 * 1024 * 1024, "image trop lourde");
    Ok(octets.to_vec())
}

/// Décode une image et la ramène à 1 200 px de large au plus : une newsletter
/// n'a pas besoin de ses bannières en 4K dans la mémoire de la fenêtre.
fn decoder_image(octets: &[u8]) -> Option<([usize; 2], Vec<u8>)> {
    let img = match image::load_from_memory(octets) {
        Ok(i) => i,
        // HEIC et autres formats que la crate ignore : le décodeur du système.
        Err(_) => {
            let (l, h, rgba) = crate::systeme::decoder_image(octets, 2400)?;
            image::DynamicImage::ImageRgba8(image::RgbaImage::from_raw(l, h, rgba)?)
        }
    };
    let img = if img.width() > 1200 { img.resize(1200, u32::MAX, image::imageops::FilterType::Triangle) } else { img };
    let rgba = img.to_rgba8();
    Some(([rgba.width() as usize, rgba.height() as usize], rgba.into_raw()))
}

/// Un dossier vidé au serveur : le cache l'oublie aussi.
fn oublier_dossier(compte: &str, dossier: &str) {
    if let Some(mut d) = crate::cache::dossier(compte, dossier) {
        for uid in d.index.messages.keys().copied().collect::<Vec<_>>() {
            d.retirer(uid);
        }
        let _ = d.enregistrer();
    }
}

/// À la fermeture de la fenêtre : vide la corbeille de chaque
/// `(compte, corbeille)`, en parallèle, sans dépasser `delai` ; ce qui n'a
/// pas fini à temps reste pour la prochaine fois.
pub fn vider_corbeilles(corbeilles: Vec<(Compte, String)>, delai: Duration) {
    if corbeilles.is_empty() {
        return;
    }
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
    rt.block_on(async {
        let taches = corbeilles.into_iter().map(|(c, dossier)| async move {
            let r = async { crate::imap::Session::ouvrir(&c).await?.vider(&dossier).await }.await;
            match r {
                Ok(n) => {
                    tracing::info!("[fermeture] {} {dossier} : {n} message(s) effacé(s)", c.nom);
                    oublier_dossier(&c.nom, &dossier);
                }
                Err(e) => tracing::warn!("[fermeture] {} {dossier} : corbeille non vidée : {e:#}", c.nom),
            }
        });
        if tokio::time::timeout(delai, futures::future::join_all(taches)).await.is_err() {
            tracing::warn!("[fermeture] vidage des corbeilles interrompu après {delai:?}");
        }
    });
}

/// Largeur, en pixels, d'une page d'aperçu PDF.
const LARGEUR_APERCU: f32 = 1200.0;

/// Les pages d'un PDF, rendues une à une à `LARGEUR_APERCU` et remises à
/// `page` au fil de l'eau : la première s'affiche sans attendre la dernière.
fn rendre_pdf(octets: Vec<u8>, mut page: impl FnMut([usize; 2], Vec<u8>)) -> Result<(), &'static str> {
    use hayro::hayro_syntax::{LoadPdfError, Pdf};
    let pdf = Pdf::new(octets).map_err(|e| match e {
        LoadPdfError::Decryption(_) => "PDF protégé par mot de passe : pas d'aperçu",
        LoadPdfError::Invalid => "PDF illisible",
    })?;
    let cache = hayro::RenderCache::new();
    let reglages = hayro::hayro_interpret::InterpreterSettings::default();
    for p in pdf.pages().iter() {
        let echelle = (LARGEUR_APERCU / p.render_dimensions().0.max(1.0)).min(4.0);
        let rs = hayro::RenderSettings { x_scale: echelle, y_scale: echelle, bg_color: hayro::vello_cpu::color::palette::css::WHITE, ..Default::default() };
        let px = hayro::render(p, &cache, &reglages, &rs);
        // Fond blanc opaque : prémultiplié et direct se confondent.
        page([px.width() as usize, px.height() as usize], px.data_as_u8_slice().to_vec());
    }
    Ok(())
}

/// Un lot vers un AUTRE compte : lu brut à l'origine, déposé à l'arrivée, puis
/// l'original part dans la corbeille d'origine — seulement si la copie a réussi.
#[allow(clippy::too_many_arguments)]
async fn glisser_ailleurs(
    sessions: &Sessions,
    comptes: &HashMap<String, Compte>,
    compte: &str,
    dossier: &str,
    uids: Vec<u32>,
    vers_compte: &str,
    vers_dossier: &str,
    corbeille: Option<&str>,
) -> Option<Nouvelle> {
    let lire = Ordre::LireBruts { compte: compte.into(), dossier: dossier.into(), uids };
    let messages = match imap_ordre(sessions, comptes, lire).await? {
        Nouvelle::Bruts { messages } => messages,
        autre => return Some(autre),
    };
    let copies: Vec<u32> = messages.iter().map(|m| m.0).collect();
    let deposer = Ordre::DeposerBruts { compte: vers_compte.into(), dossier: vers_dossier.into(), messages: messages.into_iter().map(|(_, b, lu)| (b, lu)).collect() };
    match imap_ordre(sessions, comptes, deposer).await? {
        Nouvelle::Depose { .. } => {}
        autre => return Some(autre),
    }
    let corbeille = corbeille.unwrap_or("Trash").to_string();
    imap_ordre(sessions, comptes, Ordre::DeplacerLot { compte: compte.into(), dossier: dossier.into(), uids: copies, vers: corbeille }).await
}

/// Un ordre sur les dossiers locaux : le cache est le seul stockage.
pub(crate) fn local_ordre(ordre: Ordre) -> Nouvelle {
    use crate::cache::{self, LOCAL};
    let erreur = |motif: String| Nouvelle::Erreur { compte: LOCAL.into(), motif };
    let lister = || Nouvelle::Dossiers { compte: LOCAL.into(), dossiers: cache::dossiers_locaux() };
    // Déplace des messages d'un dossier local vers un autre.
    let deplacer = |dossier: &str, uids: &[u32], vers: &str| -> anyhow::Result<Vec<u32>> {
        let mut d = cache::dossier(LOCAL, dossier).ok_or_else(|| anyhow::anyhow!("dossier local inconnu"))?;
        let mut faits = Vec::new();
        for uid in uids {
            let Some(brut) = d.brut(*uid) else { continue };
            let drapeaux = d.index.messages.get(uid).map(|e| e.drapeaux.clone()).unwrap_or_default();
            cache::deposer_local(vers, &brut, drapeaux)?;
            d.retirer(*uid);
            faits.push(*uid);
        }
        d.enregistrer()?;
        Ok(faits)
    };
    match ordre {
        Ordre::Dossiers { .. } => lister(),
        Ordre::Quota { .. } => Nouvelle::Quota { compte: LOCAL.into(), quota: None },
        Ordre::CreerDossier { nom, .. } => match cache::creer_local(&nom) {
            Ok(()) => lister(),
            Err(e) => erreur(format!("{e:#}")),
        },
        Ordre::SupprimerDossier { dossier, .. } => match cache::supprimer_local(&dossier) {
            Ok(()) => lister(),
            Err(e) => erreur(format!("{e:#}")),
        },
        Ordre::DeposerBruts { dossier, messages, .. } => {
            for (brut, lu) in messages {
                if let Err(e) = cache::deposer_local(&dossier, &brut, if lu { vec!["Seen".into()] } else { Vec::new() }) {
                    return erreur(format!("{e:#}"));
                }
            }
            Nouvelle::Depose { compte: LOCAL.into(), dossier }
        }
        Ordre::LireBruts { dossier, uids, .. } => {
            let d = cache::dossier(LOCAL, &dossier);
            let messages = uids
                .iter()
                .filter_map(|u| {
                    let d = d.as_ref()?;
                    let lu = d.index.messages.get(u).is_some_and(|e| e.drapeaux.iter().any(|f| f == "Seen"));
                    Some((*u, d.brut(*u)?, lu))
                })
                .collect();
            Nouvelle::Bruts { messages }
        }
        Ordre::Lire { dossier, uid, marquer_lu, .. } => match cache::dossier(LOCAL, &dossier).and_then(|d| d.message(uid)) {
            Some(message) => {
                if marquer_lu {
                    cache::poser_drapeau(LOCAL, &dossier, uid, "Seen", true);
                }
                Nouvelle::Message { compte: LOCAL.into(), dossier, message: Box::new(message) }
            }
            None => Nouvelle::Retire { compte: LOCAL.into(), dossier, uid, vers: None },
        },
        Ordre::MarquerLu { dossier, uid, lu, .. } => {
            cache::poser_drapeau(LOCAL, &dossier, uid, "Seen", lu);
            Nouvelle::Changement { compte: LOCAL.into(), dossier }
        }
        Ordre::Suivi { dossier, uid, suivi, .. } => {
            cache::poser_drapeau(LOCAL, &dossier, uid, "Flagged", suivi);
            Nouvelle::Changement { compte: LOCAL.into(), dossier }
        }
        Ordre::MarquerRepondu { dossier, uid, .. } => {
            cache::poser_drapeau(LOCAL, &dossier, uid, "Answered", true);
            Nouvelle::Changement { compte: LOCAL.into(), dossier }
        }
        Ordre::Deplacer { dossier, uid, vers, .. } => match deplacer(&dossier, &[uid], &vers) {
            Ok(_) => Nouvelle::Retire { compte: LOCAL.into(), dossier, uid, vers: Some(vers) },
            Err(e) => erreur(format!("{e:#}")),
        },
        Ordre::DeplacerLot { dossier, uids, vers, .. } | Ordre::Quarantaine { dossier, uids, vers, .. } => match deplacer(&dossier, &uids, &vers) {
            Ok(faits) => Nouvelle::RetireLot { compte: LOCAL.into(), dossier, uids: faits, fait: 0, total: 0, vers: Some((LOCAL.into(), vers)) },
            Err(e) => erreur(format!("{e:#}")),
        },
        Ordre::EffacerLot { dossier, uids, .. } => {
            if let Some(mut d) = cache::dossier(LOCAL, &dossier) {
                for u in &uids {
                    d.retirer(*u);
                }
                let _ = d.enregistrer();
            }
            Nouvelle::RetireLot { compte: LOCAL.into(), dossier, uids, fait: 0, total: 0, vers: None }
        }
        Ordre::ViderDossier { dossier, .. } => {
            if let Some(mut d) = cache::dossier(LOCAL, &dossier) {
                d.vider();
                let _ = d.enregistrer();
            }
            Nouvelle::Changement { compte: LOCAL.into(), dossier }
        }
        _ => erreur("impossible sur un dossier local".into()),
    }
}

/// Recherche dans le cache (fil bloquant : lit des fichiers).
fn chercher(compte: &str, dossier: Option<&str>, texte: &str) -> Option<Vec<crate::imap::Enveloppe>> {
    let dossiers: Vec<(String, crate::cache::Dossier)> = match dossier {
        Some(d) => vec![(d.to_string(), crate::cache::dossier(compte, d)?)],
        None => crate::cache::tous(compte),
    };
    let mut sortie = Vec::new();
    for (nom, d) in &dossiers {
        let page = d.page(0, u32::MAX, false);
        let trouves: std::collections::HashSet<u32> = d.chercher(texte, true).into_iter().collect();
        sortie.extend(page.enveloppes.into_iter().filter(|e| trouves.contains(&e.uid)).map(|mut e| {
            e.dossier = Some(nom.clone());
            e.compte = Some(compte.to_string());
            e
        }));
    }
    sortie.sort_by(|a, b| b.horodatage.cmp(&a.horodatage));
    sortie.truncate(500);
    Some(sortie)
}

fn compte_(c: &str) -> String {
    c.to_string()
}

/// Désabonnement d'un expéditeur, du plus automatique au moins : POST en un
/// clic, sinon le message `mailto:` envoyé depuis le compte, sinon le lien
/// ouvert au navigateur. Rend ce qui a été fait.
async fn desabonner(comptes: &HashMap<String, Compte>, compte: &str, d: &crate::lora::Desabonnement) -> Result<String, String> {
    if d.url.is_some() && (d.un_clic || d.mailto.is_none()) {
        return crate::lora::desabonner(d).await.map_err(|e| format!("{e:#}"));
    }
    let m = d.mailto.as_deref().ok_or("pas de lien de désabonnement")?;
    let (a, requete) = m.split_once('?').unwrap_or((m, ""));
    let sujet = requete
        .split('&')
        .find_map(|x| x.strip_prefix("subject="))
        .map(|s| s.replace("%20", " "))
        .unwrap_or_else(|| "unsubscribe".into());
    let c = comptes.get(compte).ok_or("compte inconnu")?;
    let b = crate::smtp::Brouillon { a: a.to_string(), sujet, corps: "unsubscribe".into(), ..Default::default() };
    let msg = b.construire(c, false).map_err(|e| format!("{e:#}"))?;
    crate::smtp::envoyer(c, &msg).await.map_err(|e| format!("{e:#}"))?;
    Ok(format!("demande de désabonnement envoyée à {a}"))
}

/// `Nom <adresse>` → `adresse`.
fn adresse_de(de: &str) -> &str {
    match (de.rfind('<'), de.rfind('>')) {
        (Some(d), Some(f)) if d < f => &de[d + 1..f],
        _ => de.trim(),
    }
}

/// Au-delà de ce silence, la connexion de la fenêtre est sondée avant usage.
const SILENCE_MAX: Duration = Duration::from_secs(30);

/// Exécute un ordre IMAP sur la connexion du compte, en la rouvrant une fois si
/// elle est tombée (délai d'inactivité du serveur, réseau).
async fn imap_ordre(sessions: &Sessions, comptes: &HashMap<String, Compte>, ordre: Ordre) -> Option<Nouvelle> {
    let nom = match &ordre {
        Ordre::Dossiers { compte }
        | Ordre::Quota { compte }
        | Ordre::Statuts { compte }
        | Ordre::EffacerLot { compte, .. }
        | Ordre::MarquerRepondu { compte, .. }
        | Ordre::DeplacerLot { compte, .. }
        | Ordre::Quarantaine { compte, .. }
        | Ordre::LireBruts { compte, .. }
        | Ordre::DeposerBruts { compte, .. }
        | Ordre::Enveloppes { compte, .. }
        | Ordre::Lire { compte, .. }
        | Ordre::MarquerLu { compte, .. }
        | Ordre::Suivi { compte, .. }
        | Ordre::Deplacer { compte, .. }
        | Ordre::Envoyer { compte, .. }
        | Ordre::CreerDossier { compte, .. }
        | Ordre::SupprimerDossier { compte, .. }
        | Ordre::ViderDossier { compte, .. }
        | Ordre::Deposer { compte, .. }
        | Ordre::Autosauver { compte, .. } => compte.clone(),
        _ => return None,
    };
    // Les dossiers locaux n'ont pas de serveur : tout se passe dans le cache.
    if nom == crate::cache::LOCAL {
        return Some(local_ordre(ordre));
    }
    // Jamais de silence : sans réponse, la fenêtre attendrait indéfiniment.
    let Some(compte) = comptes.get(&nom).cloned() else {
        return Some(Nouvelle::Erreur { compte: nom, motif: "compte inconnu du fil de travail — relancez Mathis".into() });
    };
    // L'envoi SMTP part d'abord, hors de la connexion IMAP : sans lui, il n'y a
    // rien à déposer, et le refaire au deuxième essai IMAP enverrait deux fois.
    let mut ordre = ordre;
    if let Ordre::Envoyer { brouillon, envoyes, .. } = &ordre {
        let message = match brouillon.construire(&compte, false) {
            Ok(m) => m,
            Err(e) => return Some(Nouvelle::RedactionEchouee(format!("{e:#}"))),
        };
        if let Err(e) = crate::smtp::envoyer(&compte, &message).await {
            return Some(Nouvelle::RedactionEchouee(format!("{e:#}")));
        }
        match envoyes.clone() {
            None => return Some(Nouvelle::Envoye { compte: nom, copie: None }),
            // Reste à déposer la copie : c'est un dépôt comme un autre.
            Some(d) => {
                ordre = Ordre::Deposer { compte: nom.clone(), brouillon: brouillon.clone(), dossier: d, est_brouillon: false }
            }
        }
    }
    // Hors ligne, l'arborescence vient de la dernière liste notée : sans elle,
    // on ne pourrait lire que le dossier déjà ouvert.
    let liste = matches!(ordre, Ordre::Dossiers { .. });
    let echec = |compte: String, motif: String| match crate::cache::dossiers_connus(&compte).filter(|_| liste) {
        Some(dossiers) => Nouvelle::Dossiers { compte, dossiers },
        None => Nouvelle::Erreur { compte, motif },
    };
    let place = {
        let mut s = sessions.lock().await;
        Arc::clone(s.entry(nom.clone()).or_default())
    };
    let mut place = place.lock().await;
    let mut derniere = String::new();
    // Restée muette, elle a pu être fermée par le serveur : on la sonde plutôt
    // que de lire une réponse vide comme un résultat.
    if let Some(s) = place.as_mut() {
        if s.utilisee.elapsed() > SILENCE_MAX && !s.vivante().await {
            tracing::debug!("[imap] {nom} : connexion fermée par le serveur — rouverte");
            *place = None;
        }
    }
    for _ in 0..2 {
        if place.is_none() {
            match Session::ouvrir(&compte).await {
                Ok(s) => *place = Some(s),
                Err(e) => return Some(echec(nom, format!("{e:#}"))),
            }
        }
        let session = place.as_mut().expect("session ouverte");
        match executer(session, &compte, &ordre).await {
            Ok(n) => {
                session.utilisee = std::time::Instant::now();
                return Some(n);
            }
            Err(e) => {
                derniere = format!("{e:#}");
                tracing::warn!("[imap] {nom} : {derniere} — reconnexion");
                *place = None;
            }
        }
    }
    Some(echec(nom, derniere))
}

/// L'arborescence du compte, notée pour le hors ligne ; le cache perd au
/// passage les dossiers que le serveur ne liste plus.
async fn lister(s: &mut Session, compte: &str) -> anyhow::Result<Nouvelle> {
    let dossiers = s.dossiers().await?;
    crate::cache::noter_dossiers(compte, &dossiers);
    Ok(Nouvelle::Dossiers { compte: compte.to_string(), dossiers })
}

pub(crate) async fn executer(s: &mut Session, c: &Compte, ordre: &Ordre) -> anyhow::Result<Nouvelle> {
    Ok(match ordre {
        Ordre::Dossiers { compte } => lister(s, compte).await?,
        // Un serveur sans QUOTA répond par une erreur : ce n'en est pas une ici.
        Ordre::Quota { compte } => Nouvelle::Quota { compte: compte.clone(), quota: s.quota().await.ok().flatten() },
        Ordre::Statuts { compte } => {
            let mut valeurs = Vec::new();
            for d in s.dossiers().await?.into_iter().filter(|d| d.selectionnable) {
                // Un dossier qui refuse STATUS n'empêche pas les autres.
                if let Ok((non_lus, total)) = s.statut(&d.nom).await {
                    valeurs.push((d.nom, (non_lus, total, 0, 0)));
                }
            }
            Nouvelle::Compteurs { compte: compte.clone(), valeurs }
        }
        Ordre::EffacerLot { compte, dossier, uids } => {
            s.effacer(dossier, uids).await?;
            if let Some(mut d) = crate::cache::dossier(compte, dossier) {
                for uid in uids {
                    d.retirer(*uid);
                }
                let _ = d.enregistrer();
            }
            Nouvelle::RetireLot { compte: compte.clone(), dossier: dossier.clone(), uids: uids.clone(), fait: 0, total: 0, vers: None }
        }
        Ordre::DeplacerLot { compte, dossier, uids, vers } | Ordre::Quarantaine { compte, dossier, uids, vers } => {
            if matches!(ordre, Ordre::Quarantaine { .. }) {
                s.marquer_lus(dossier, uids).await?;
            }
            s.deplacer_lot(dossier, uids, vers).await?;
            if let Some(mut d) = crate::cache::dossier(compte, dossier) {
                for uid in uids {
                    d.retirer(*uid);
                }
                let _ = d.enregistrer();
            }
            Nouvelle::RetireLot { compte: compte.clone(), dossier: dossier.clone(), uids: uids.clone(), fait: 0, total: 0, vers: Some((compte.clone(), vers.clone())) }
        }
        Ordre::LireBruts { dossier, uids, .. } => Nouvelle::Bruts { messages: s.bruts(dossier, uids).await? },
        Ordre::MarquerRepondu { compte, dossier, uid } => {
            s.marquer_repondu(dossier, *uid).await?;
            crate::cache::poser_drapeau(compte, dossier, *uid, "Answered", true);
            Nouvelle::Changement { compte: compte.clone(), dossier: dossier.clone() }
        }
        Ordre::DeposerBruts { compte, dossier, messages } => {
            for (brut, lu) in messages {
                s.deposer(dossier, lu.then_some("(\\Seen)"), brut).await?;
            }
            Nouvelle::Depose { compte: compte.clone(), dossier: dossier.clone() }
        }
        Ordre::Enveloppes { compte, dossier, page, ascendant } => Nouvelle::Page {
            compte: compte.clone(),
            dossier: dossier.clone(),
            page: *page,
            contenu: s.enveloppes(dossier, *page, PAR_PAGE, *ascendant).await?,
        },
        Ordre::Lire { compte, dossier, uid, marquer_lu } => {
            let message = match s.message(dossier, *uid).await {
                Ok(m) => m,
                // Parti entre-temps (supprimé d'ici ou d'ailleurs) : il sort des
                // vues qui le montrent encore, sans rouvrir la connexion.
                Err(e) if e.downcast_ref::<crate::imap::Introuvable>().is_some() => {
                    tracing::info!("[imap] {compte} : {e:#}");
                    crate::cache::retirer(compte, dossier, *uid);
                    return Ok(Nouvelle::Retire { compte: compte.clone(), dossier: dossier.clone(), uid: *uid, vers: None });
                }
                Err(e) => return Err(e),
            };
            if *marquer_lu {
                s.marquer_lu(dossier, *uid, true).await?;
            }
            Nouvelle::Message { compte: compte.clone(), dossier: dossier.clone(), message: Box::new(message) }
        }
        Ordre::MarquerLu { compte, dossier, uid, lu } => {
            s.marquer_lu(dossier, *uid, *lu).await?;
            crate::cache::poser_drapeau(compte, dossier, *uid, "Seen", *lu);
            Nouvelle::Changement { compte: compte.clone(), dossier: dossier.clone() }
        }
        Ordre::Suivi { compte, dossier, uid, suivi } => {
            s.marquer_suivi(dossier, *uid, *suivi).await?;
            crate::cache::poser_drapeau(compte, dossier, *uid, "Flagged", *suivi);
            Nouvelle::Changement { compte: compte.clone(), dossier: dossier.clone() }
        }
        Ordre::Deposer { compte, brouillon, dossier, est_brouillon } => {
            let brut = brouillon.construire(c, *est_brouillon)?.formatted();
            let drapeaux = if *est_brouillon { "(\\Seen \\Draft)" } else { "(\\Seen)" };
            s.deposer(dossier, Some(drapeaux), &brut).await?;
            if *est_brouillon {
                Nouvelle::Depose { compte: compte.clone(), dossier: dossier.clone() }
            } else {
                Nouvelle::Envoye { compte: compte.clone(), copie: Some(dossier.clone()) }
            }
        }
        Ordre::Autosauver { compte, dossier, jeton, brouillon } => {
            // L'en-tête en tête du message : c'est par lui que le dépôt suivant
            // retrouve celui-ci pour l'effacer.
            let brut = match brouillon {
                Some(b) => {
                    let mut v = format!("{}: {jeton}\r\n", crate::imap::ENTETE_REDACTION).into_bytes();
                    v.extend(b.construire(c, true)?.formatted());
                    Some(v)
                }
                None => None,
            };
            s.remplacer_auto(dossier, jeton, brut.as_deref()).await?;
            match brouillon {
                Some(b) => Nouvelle::AutoSauve { compte: compte.clone(), dossier: dossier.clone(), jeton: jeton.clone(), brouillon: b.clone() },
                None => Nouvelle::Changement { compte: compte.clone(), dossier: dossier.clone() },
            }
        }
        Ordre::CreerDossier { compte, nom } => {
            s.creer_dossier(nom).await?;
            lister(s, compte).await?
        }
        Ordre::SupprimerDossier { compte, dossier, delimiteur } => {
            // Un refus (dossier plein) n'est pas une panne de connexion : il est
            // rendu tel quel. Une erreur de connexion, elle, remonte : la session
            // est rouverte et l'ordre rejoué.
            let lisible = crate::imap::decoder_mutf7(dossier);
            if let Some(refus) = s.supprimer_dossier(dossier, delimiteur.as_deref()).await? {
                tracing::info!("[imap] {compte} : suppression de {lisible} refusée — {refus}");
                return Ok(Nouvelle::Erreur { compte: compte.clone(), motif: refus });
            }
            tracing::info!("[imap] {compte} : {lisible} supprimé");
            lister(s, compte).await?
        }
        Ordre::ViderDossier { compte, dossier } => {
            let n = s.vider(dossier).await?;
            tracing::info!("[imap] {compte} {dossier} : {n} message(s) effacé(s)");
            oublier_dossier(compte, dossier);
            Nouvelle::Changement { compte: compte.clone(), dossier: dossier.clone() }
        }
        Ordre::Deplacer { compte, dossier, uid, vers } => {
            s.deplacer(dossier, *uid, vers).await?;
            crate::cache::retirer(compte, dossier, *uid);
            Nouvelle::Retire { compte: compte.clone(), dossier: dossier.clone(), uid: *uid, vers: Some(vers.clone()) }
        }
        _ => unreachable!("ordre non IMAP"),
    })
}

/// Suit un dossier par IDLE, sur une connexion à part : l'attente la
/// monopolise, et la lecture doit rester possible pendant ce temps.
async fn surveiller(
    compte: Compte,
    dossier: String,
    arret: watch::Receiver<bool>,
    dire: Arc<dyn Fn(Nouvelle) + Send + Sync>,
) {
    let mut session: Option<Session> = None;
    loop {
        if *arret.borrow() {
            break;
        }
        let s = match session.take() {
            Some(s) => s,
            None => match Session::ouvrir(&compte).await {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!("[idle] {} : {e:#} — nouvel essai dans 60 s", compte.nom);
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    continue;
                }
            },
        };
        match s.attendre(&dossier, arret.clone()).await {
            Ok((s, changement)) => {
                if changement {
                    dire(Nouvelle::Changement { compte: compte.nom.clone(), dossier: dossier.clone() });
                }
                session = Some(s);
            }
            Err(e) => {
                tracing::warn!("[idle] {} {dossier} : {e:#}", compte.nom);
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        }
    }
    if let Some(s) = session {
        s.fermer().await;
    }
}

/// `dossier/nom`, ou `nom (2).ext`, `nom (3).ext`… s'il existe déjà sur le
/// disque ou dans `pris` (deux pièces du même nom dans un message).
fn chemin_libre(dossier: &std::path::Path, nom: &str, pris: &[std::path::PathBuf]) -> std::path::PathBuf {
    let libre = |c: &std::path::PathBuf| !c.exists() && !pris.contains(c);
    let chemin = dossier.join(nom);
    if libre(&chemin) {
        return chemin;
    }
    let (base, ext) = match nom.rsplit_once('.') {
        Some((b, e)) if !b.is_empty() => (b, format!(".{e}")),
        _ => (nom, String::new()),
    };
    (2..).map(|n| dossier.join(format!("{base} ({n}){ext}"))).find(libre).expect("un nom libre")
}

#[cfg(test)]
mod tests_chemin_libre {
    #[test]
    fn un_nom_pris_recoit_un_suffixe() {
        let d = std::env::temp_dir().join(format!("mathis-chemin-libre-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("facture.pdf"), b"x").unwrap();
        assert_eq!(super::chemin_libre(&d, "devis.pdf", &[]), d.join("devis.pdf"));
        assert_eq!(super::chemin_libre(&d, "facture.pdf", &[]), d.join("facture (2).pdf"));
        assert_eq!(super::chemin_libre(&d, "facture.pdf", &[d.join("facture (2).pdf")]), d.join("facture (3).pdf"));
        assert_eq!(super::chemin_libre(&d, ".bashrc", &[]), d.join(".bashrc"));
        std::fs::remove_dir_all(&d).unwrap();
    }
}

#[cfg(test)]
mod tests_images {
    #[test]
    fn une_image_se_decode_et_se_borne_en_largeur() {
        let (taille, rgba) = super::decoder_image(include_bytes!("../assets/mathis.png")).expect("png décodé");
        assert_eq!(taille, [256, 256]);
        assert_eq!(rgba.len(), 256 * 256 * 4);
        assert!(super::decoder_image(b"pas une image").is_none());
    }
}
