//! Fenêtre de Mathis : comptes et dossiers à gauche, liste des messages au
//! centre, lecture à droite.
//!
//! egui dessine sur le fil principal ; tout ce qui attend le réseau passe par
//! [`crate::travail`], qui rend ses résultats par canal.

pub mod apparence;
pub mod message;
pub mod parametres;
pub mod prefs;

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender};

use apparence::{couleur, message, Gras, Role};

use crate::comptes::{domaine, locale, ordre_par_domaine, Compte, Domaine};
use crate::imap::{Dossier, Enveloppe, Message, Page};
use crate::smtp::{Brouillon, Piece};
use crate::travail::{self, Nouvelle, Ordre, PAR_PAGE};

/// Le dossier affiché dans la liste.
#[derive(Clone, PartialEq)]
struct Ouvert {
    compte: String,
    dossier: String,
}

/// Un message en cours de rédaction.
struct Redaction {
    compte: String,
    b: Brouillon,
    /// Le message auquel on répond `(dossier, uid)` : marqué répondu à l'envoi.
    origine: Option<(String, u32)>,
    /// Le champ de destinataires (0 À, 1 Cc, 2 Cci) dont on propose les adresses.
    suggestion: Option<usize>,
    /// Le brouillon rouvert par « Modifier » `(dossier, uid)` : effacé une fois
    /// le nouveau enregistré ou le message envoyé.
    remplace: Option<(String, u32)>,
    /// L'adresse en cours de frappe de chaque champ (À, Cc, Cci), pas encore
    /// devenue pastille.
    saisie: [String; 3],
    en_cours: bool,
    erreur: Option<String>,
    chemin: String,
    /// Réponse et transfert s'ouvrent curseur au début du corps : redemandé à
    /// chaque image jusqu'à ce que le champ le garde (la première image d'une
    /// fenêtre egui n'est pas interactive, et le clic d'ouverture le retire).
    focus_corps: bool,
    /// « Plus tard » : l'heure d'envoi en cours de saisie, `AAAA-MM-JJ HH:MM`.
    plus_tard: Option<String>,
    /// L'envoi différé repris de la file, tel qu'il y était : abandonner la
    /// rédaction l'y remet, sans quoi « Reprendre » puis « Annuler » le perdait.
    differe: Option<crate::smtp::Differe>,
    /// Réduite dans la barre d'état : la fenêtre est masquée, la boîte
    /// reprend la main, et la pastille « ✉ sujet » la rouvre intacte.
    reduite: bool,
    /// Enregistrement automatique : signe ses dépôts dans les
    /// Brouillons (`X-Mathis-Redaction`), pour que chacun remplace le précédent.
    jeton: String,
    /// La version déjà en sécurité (ouverture, puis dernier dépôt confirmé) :
    /// la rédaction est modifiée tant que `b` en diffère.
    auto: Brouillon,
    /// Dernier dépôt automatique lancé : le suivant attend une minute.
    auto_le: Option<std::time::Instant>,
    /// Le dossier des dépôts automatiques, à vider quand la rédaction se termine.
    auto_dossier: Option<String>,
    /// « Enregistré à HH:MM », sous les boutons.
    auto_heure: Option<String>,
    /// Envoi suspendu par les contrôles d'envoi : l'action,
    /// « envoyer » ou « differer », qui repart une fois confirmée ou corrigée.
    suspendu: Option<&'static str>,
    /// Réponse à un message dont le Reply-To mène à un autre domaine que
    /// l'expéditeur : `(adresse de réponse, adresse de l'expéditeur)`.
    detourne: Option<(String, String)>,
}

/// Le nettoyage d'un dossier par Lora : propositions à cocher.
/// Où Lora travaille, choisi en tête de son dialogue.
#[derive(Clone, Copy, PartialEq)]
enum PorteeLora {
    Domaine,
    Compte,
    Dossier,
}

/// Le dialogue de Lora : la portée, l'action et ses réglages, l'attente, puis
/// le résultat, dans la même fenêtre.
struct EcranLora {
    portee: PorteeLora,
    domaine: String,
    compte: String,
    /// Le dossier ouvert à l'ouverture du dialogue (compte, dossier).
    dossier: Option<(String, String)>,
    tache: crate::lora::Tache,
    perimetre: crate::lora::Perimetre,
    max: usize,
    /// La consigne de l'action (rôle et critères), modifiable ; retenue au
    /// lancement dans `[lora.consignes]` si elle diffère de celle d'origine.
    consigne: String,
    /// Rechercher : les mots.
    recherche: String,
    /// Trier : les règles existantes, cochées pour être jouées.
    regles: Vec<(crate::filtres::Regle, bool)>,
    /// La dernière demande : « Appliquer » la rejoue pour de bon après l'aperçu.
    derniere: Option<crate::lora::Demande>,
    /// La sélection de la liste à l'ouverture : un périmètre possible.
    selection: Vec<u32>,
    /// Le lancement en cours : une réponse d'un lancement précédent est ignorée.
    jeton: u64,
    /// Les messages viennent de plusieurs dossiers : la colonne « Où » s'affiche.
    plusieurs: bool,
    etat: EtatLora,
}

enum EtatLora {
    Choix,
    EnCours,
    Erreur(String),
    Recherche(Vec<crate::lora::Candidat>),
    /// Ce que les règles font (ou feraient, à blanc), et le bilan.
    Tri { lignes: Vec<String>, bilan: String, essai: bool },
    /// Propositions cochées d'office : décocher vaut « garder » dans la mémoire.
    Nettoyage(Vec<(crate::lora::Proposition, bool)>),
    /// Règles à cocher, créées éteintes.
    Regles(Vec<(crate::lora::RegleProposee, bool)>),
    Resume(Vec<crate::lora::Puce>),
    /// Messages, raison, et « à marquer Suivi ».
    ARepondre(Vec<(crate::lora::Candidat, String, bool)>),
}

/// Un message désigné sans ambiguïté : (compte, dossier, uid). La sélection
/// multiple en retient plusieurs, venus d'un dossier ou d'une recherche.
type Cle = (String, String, u32);

/// Un dialogue sur un dossier, ouvert par le clic droit.
/// Ce qu'on glisse d'une liste vers un dossier : des messages d'un même dossier.
#[derive(Clone)]
struct Glisse {
    compte: String,
    dossier: String,
    uids: Vec<u32>,
    /// Depuis Nouveaux ou Recherche, la sélection des autres dossiers
    /// `(compte, dossier, uids)` : déplacée telle quelle, sans règle.
    autres: Vec<(String, String, Vec<u32>)>,
}

impl Glisse {
    fn total(&self) -> usize {
        self.uids.len() + self.autres.iter().map(|g| g.2.len()).sum::<usize>()
    }
}

/// Portée d'un glisser-déposer, choisie dans sa fenêtre.
#[derive(Clone, Copy, PartialEq)]
enum Portee {
    Selection,
    Expediteur,
    Sujet,
}

/// Un élément repliable du volet gauche, déplié après 1 s de survol pendant
/// le glisser d'un message (`survol_glisse`).
#[derive(Clone, PartialEq)]
enum Depliable {
    Domaine(String),
    Compte(String),
    Dossier(String, String),
}

/// Les gestes sur un message : barre du message lu, raccourcis clavier et
/// clic droit dans la liste passent tous par `appliquer_action`.
#[derive(Clone, Copy)]
enum ActionMessage {
    /// Rouvrir un brouillon pour le modifier (dossier Brouillons seulement).
    Modifier,
    Repondre,
    RepondreTous,
    Transferer,
    MarquerLu(bool),
    Suivre(bool),
    Confiance,
    Corbeille,
    PasUnSpam,
    Spam,
    /// Le bouton orange : se désabonner et bloquer l'expéditeur.
    Desabonner,
}

/// Les gestes du clic droit sur une sélection multiple.
enum GesteGroupe {
    /// `corbeille`, `lu`, `non_lu`, `suivi`, `non_suivi` : par `actions_groupees`.
    Simple(&'static str),
    Deplacer(String),
    Spam,
    Regle,
    Transferer,
}

enum DialogueDossier {
    /// Un lien cliqué dans un message : contrôlé avant d'ouvrir le navigateur.
    Lien { analyse: crate::securite::AnalyseLien, sans_suivi: bool },
    /// Le 🚫 d'un message : bloquer l'adresse ou tout le domaine ?
    /// `cibles` : les autres messages de l'adresse ou du domaine (`domaine` au
    /// moment du calcul, groupes, expéditeurs distincts), lus dans le cache ;
    /// `confirmer` : second écran, pour un domaine entier ;
    /// `abus` : les fournisseurs réels de l'arnaque, à cocher, `None`
    /// tant que la recherche RDAP tourne.
    Spam {
        message: Box<crate::imap::Message>,
        abus: Option<Vec<crate::abus::Cible>>,
        compte: String,
        dossier: String,
        uid: u32,
        expediteur: String,
        quarantaine: String,
        domaine: bool,
        cibles: Option<(bool, Vec<(String, String, Vec<u32>)>, usize)>,
        confirmer: bool,
    },
    /// Mettre à la corbeille tout le résultat d'une recherche ou d'un filtre :
    /// `(compte, dossier, uids)` par dossier d'origine.
    Corbeille { groupes: Vec<(String, String, Vec<u32>)> },
    /// Se désabonner de l'expéditeur du message lu, qui est aussi bloqué.
    Desabonner { compte: String, dossier: String, uid: u32, expediteur: String, desabonnement: crate::lora::Desabonnement, quarantaine: Option<String> },
    /// Le glisser-déposer : que déplacer, et faut-il une règle ?
    Deplacer {
        source: Glisse,
        vers_compte: String,
        vers_dossier: String,
        /// Adresse et sujet du premier message glissé, les messages du dossier
        /// d'origine de même adresse, et les sujets de tout le dossier.
        identiques: Option<(String, String, Vec<u32>, Vec<(u32, String)>)>,
        portee: Portee,
        regle: bool,
        /// « Tous ceux au sujet : » les termes saisis, séparés par des
        /// virgules, et s'il les faut tous (ET) ou un seul (OU).
        termes: String,
        tous: bool,
    },
    /// Spam groupé : chaque message de la sélection signalé, son expéditeur
    /// bloqué, le message en quarantaine. `(clé, expéditeur, quarantaine)`.
    SpamGroupe { messages: Vec<(Cle, String, String)> },
    /// Règle tirée de la sélection : les messages de ces expéditeurs vont dans
    /// `vers` ; `deplacer` y envoie aussi la sélection, groupée par dossier.
    RegleSelection { compte: String, adresses: Vec<String>, vers: Option<String>, deplacer: bool, groupes: Vec<(String, Vec<u32>)> },
    Creer { compte: String, parent: String, delimiteur: String, nom: String },
    Supprimer { compte: String, dossier: String, delimiteur: Option<String> },
    Vider { compte: String, dossier: String },
}

/// Connexions ratées de suite avant le triangle rouge sur le compte : un
/// incident isolé (réseau qui flanche) ne l'allume pas.
const ECHECS_DANGER: u32 = 2;

/// Les raccourcis, tels que la fenêtre d'aide les liste.
const RACCOURCIS: &[(&str, &str)] = &[
    ("↑ / ↓", "Message précédent / suivant"),
    ("Ctrl + clic / Maj + clic", "Sélectionner plusieurs messages (un à un / une plage)"),
    ("Suppr ou ⌘⌫", "Mettre le message affiché à la corbeille"),
    ("R", "Répondre"),
    ("Maj + R", "Répondre à tous"),
    ("F", "Transférer"),
    ("U", "Marquer non lu"),
    ("S", "Suivre / ne plus suivre"),
    ("Ctrl + N", "Nouveau message"),
    ("F5", "Chercher les nouveaux messages sur le serveur"),
    ("Échap", "Fermer la rédaction, la recherche, les Paramètres, le Spam ou un dialogue"),
    ("Entrée (recherche)", "Chercher dans les comptes affichés (AppBar)"),
    ("Ctrl + / Ctrl −", "Taille du texte"),
    ("Clic droit sur un dossier", "Nouveau sous-dossier, supprimer"),
    ("Glisser un compte (Paramètres › Comptes)", "Changer l'ordre des comptes ; devant le premier compte d'un autre domaine, tout le domaine passe devant"),
];

/// L'écran de la liste de spammeurs.
#[derive(Default)]
struct EcranSpam {
    ouvert: bool,
    lignes: Vec<crate::spam::Ligne>,
    cache: bool,
    charge: bool,
    info: Option<String>,
    filtre: usize,
    saisie: String,
}

/// La fenêtre « Votre réponse » : `message` à `None` tant qu'on la cherche.
struct VueReponse {
    uid: u32,
    message: Option<Result<Box<Message>, String>>,
}

/// Le message affiché, et ce qui s'en dessine.
struct Lecture {
    compte: String,
    dossier: String,
    message: Message,
    blocs: Vec<crate::html::Bloc>,
    provenance: crate::provenance::Provenance,
    /// Domaines des images espions écartées du corps.
    traceurs: Vec<String>,
    /// Images du corps (hors traceurs) et celles déjà chargées.
    sources: Vec<String>,
    images: HashMap<String, egui::TextureHandle>,
    /// Rangs des pièces jointes cochées, à enregistrer d'un coup.
    cochees: std::collections::BTreeSet<usize>,
    /// Le lien de désabonnement du message, s'il en a un.
    desabonnement: Option<crate::lora::Desabonnement>,
}

/// L'aperçu d'une pièce jointe, ouvert par un clic sur elle.
struct Apercu {
    jeton: u64,
    /// Les pièces du message, parcourues en boucle par < et >.
    pieces: Vec<crate::imap::PieceJointe>,
    rang: usize,
    /// Pages du PDF, ou l'image seule, dans l'ordre.
    pages: Vec<egui::TextureHandle>,
    /// Le rendu n'est pas terminé.
    en_cours: bool,
    /// Pourquoi il n'y a pas d'aperçu (format, pièce à risque, PDF protégé…).
    motif: Option<String>,
    /// Une archive .zip : ses fichiers, contrôlés, rien n'est décompressé.
    archive: Option<Vec<crate::securite::ElementArchive>>,
    /// Un fichier texte (XML, CSV, journal…), affiché tel quel.
    texte: Option<String>,
    /// Un fichier ouvert depuis une archive : les pièces et le rang où revenir.
    retour: Option<(Vec<crate::imap::PieceJointe>, usize)>,
}

/// Le filtre de la liste : il porte sur tout le dossier (cf. `cache::filtrer`).
#[derive(Default)]
struct FiltreListe {
    texte: String,
    non_lus: bool,
    suivis: bool,
    /// Marqués prioritaires par l'expéditeur.
    importants: bool,
}

impl FiltreListe {
    fn actif(&self) -> bool {
        self.non_lus || self.suivis || self.importants || !self.texte.trim().is_empty()
    }
}

pub struct Fenetre {
    comptes: Vec<Compte>,
    erreur_comptes: Option<String>,
    dossiers: HashMap<String, Vec<Dossier>>,
    ouvert: Option<Ouvert>,
    page: u32,
    liste: Option<Page>,
    chargement_liste: bool,
    selection: Option<u32>,
    /// Messages jetés (compte, dossier, uid) dont le serveur n'a pas encore
    /// confirmé le départ : déjà retirés de la liste, une relecture ne doit
    /// pas les y remettre.
    en_partance: std::collections::HashSet<(String, String, u32)>,
    /// Geste choisi au clic droit d'un message pas encore chargé : appliqué
    /// dès que le message `uid` arrive.
    action_differee: Option<(u32, ActionMessage)>,
    /// L'élément survolé pendant un glisser, et depuis quand (secondes egui).
    survol_depliage: Option<(Depliable, f64)>,
    lecture: Option<Lecture>,
    chargement_lecture: bool,
    erreurs: HashMap<String, String>,
    /// Titan sur ce poste : `None` = pas encore lu, `Some(None)` = absent.
    titan: Option<Option<crate::titan::Etat>>,
    /// Verrou de la fenêtre : tant qu'il est fermé, rien d'autre ne s'affiche.
    verrouille: bool,
    mdp_verrou: String,
    erreur_verrou: Option<String>,
    info: Option<String>,
    /// Comptes rendus du spam et des signalements d'abus : une
    /// notification en bas à droite, effacée après `DUREE_NOTIFICATION`.
    notifications: Vec<(String, std::time::Instant)>,
    /// Score communautaire : cible (adresse ou domaine) → (bloquée,
    /// autorisée), pour celles au seuil ; et les cibles déjà demandées.
    scores: HashMap<String, (i64, i64)>,
    scores_demandes: std::collections::HashSet<String>,
    redaction: Option<Redaction>,
    /// La file des envois différés, et sa fenêtre.
    differes: Vec<crate::smtp::Differe>,
    voir_differes: bool,
    spam: EcranSpam,
    prefs: prefs::Prefs,
    parametres: parametres::EcranParametres,
    filtre: FiltreListe,
    dialogue: Option<DialogueDossier>,
    aide: bool,
    /// Avancement de la synchronisation, par compte (vide = à jour).
    synchro: HashMap<String, String>,
    /// Comptes injoignables : dernier motif et connexions ratées de suite.
    hors_ligne: HashMap<String, (String, u32)>,
    /// Résultats d'une recherche dans le cache : ils remplacent la liste.
    resultats: Option<(String, String, Vec<Enveloppe>)>,
    /// Les résultats affichés sont une liste unifiée de domaine, sous ce titre.
    vue_unifiee: Option<String>,
    lora: Option<EcranLora>,
    recherche: String,
    /// Messages sélectionnés ensemble (Ctrl+clic, Maj+clic) dans la liste.
    multi: std::collections::BTreeSet<Cle>,
    /// Point de départ d'une sélection par plage (Maj+clic).
    ancre: Option<Cle>,
    /// Le message ouvert au clavier (flèches, Suppr) : la liste défile
    /// jusqu'à lui au rendu suivant, s'il est hors de vue.
    defiler_vers_selection: bool,
    champs: crate::cache::Champs,
    recherche_en_cours: bool,
    /// Le menu « Champs » reste ouvert jusqu'au clic suivant sur son bouton.
    champs_ouvert: bool,
    /// Le domaine dont la liste de comptes est dépliée dans l'AppBar (⏷).
    appbar_popup: Option<String>,
    /// Adresses auxquelles on a déjà écrit, de la plus fréquente à la plus rare.
    correspondants: Vec<String>,
    /// La réponse envoyée à un message, ouverte depuis l'icône ↩ de la liste.
    reponse: Option<VueReponse>,
    apercu: Option<Apercu>,
    /// Numéro du dernier aperçu ouvert : les pages d'un aperçu fermé sont écartées.
    jeton_apercu: u64,
    /// Expéditeurs (adresses ou domaines) de confiance : leurs images
    /// s'affichent d'office. Tirés de la liste de spam (« autorisée »).
    confiance: std::collections::HashSet<String>,
    /// Le filtre de la liste appliqué à tout le dossier : la dernière demande
    /// (pour ne la renvoyer qu'au changement), son jeton, et la réponse.
    filtre_demande: Option<(String, String, String, bool, bool, bool, bool)>,
    jeton_filtre: u64,
    filtrees: Option<(Vec<Enveloppe>, usize)>,
    /// `(compte, dossier)` → `(non lus, total)`, lus dans le cache.
    /// `(non lus, total, octets, importants non lus)` par `(compte, dossier)`.
    compteurs: HashMap<(String, String), (u32, u32, u64, u32)>,
    /// Quota par compte : `Some(None)` = le serveur n'en a pas.
    quotas: HashMap<String, Option<(u64, u64)>>,
    /// Cartes de compte ouvertes ou fermées (défaut : `defaut` du compte).
    comptes_ouverts: HashMap<String, bool>,
    /// Réglages des domaines (nom court, couleur), de `comptes.toml`.
    domaines: Vec<Domaine>,
    /// L'arborescence de chaque compte telle que le cache la connaît, lue au
    /// lancement : les badges comptent aussi les comptes jamais dépliés.
    dossiers_connus: HashMap<String, Vec<Dossier>>,
    /// Génération des vignettes de logo : leurs textures sont gardées en
    /// cache sous ce numéro, avancé quand les domaines sont réenregistrés.
    pub(super) generation_logos: u64,
    /// Cartes de domaine pliées ou dépliées (dépliées par défaut).
    domaines_ouverts: HashMap<String, bool>,
    /// Où s'ouvre le dialogue en cours (à côté du clic), et un compteur
    /// d'ouvertures qui donne à chacune son id de fenêtre.
    ancre_dialogue: Option<egui::Pos2>,
    /// Dossiers dépliés dans l'arbre : `(compte, dossier)`.
    dossiers_ouverts: std::collections::HashSet<(String, String)>,
    /// Comptes dont les dossiers ont déjà été demandés.
    dossiers_demandes: std::collections::HashSet<String>,
    ordres: Sender<Ordre>,
    nouvelles: Receiver<Nouvelle>,
}

impl Fenetre {
    /// Demande à Joris le score des expéditeurs pas encore vus (compte d6soft
    /// connecté seulement : le travail de fond l'ignore sinon).
    fn demander_scores(&mut self, des: &[String]) {
        let neuves: Vec<String> = des
            .iter()
            .flat_map(|d| cibles_score(d))
            .filter(|c| self.scores_demandes.insert(c.clone()))
            .collect();
        if !neuves.is_empty() {
            self.envoyer(Ordre::Scores(neuves));
        }
    }

    fn new(cc: &eframe::CreationContext<'_>, config: crate::config::Config) -> Self {
        apparence::installer_polices(&cc.egui_ctx);
        apparence::appliquer_palette(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        crate::maj::surveiller(move || ctx.request_repaint());
        let prefs = prefs::Prefs::charger();
        cc.egui_ctx.set_theme(prefs.theme.egui());
        if let Some(z) = prefs.zoom_valide() {
            cc.egui_ctx.set_zoom_factor(z);
        }
        let (comptes, erreur_comptes) = match crate::comptes::charger() {
            Ok(c) => (c, None),
            Err(e) => (Vec::new(), Some(format!("{e:#}"))),
        };
        let (ordres, nouvelles) =
            travail::lancer(comptes.clone(), config.surveillance, config.spam, config.lora, cc.egui_ctx.clone());
        let mut f = Self {
            comptes,
            erreur_comptes,
            dossiers: HashMap::new(),
            ouvert: None,
            page: 0,
            liste: None,
            chargement_liste: false,
            selection: None,
            en_partance: Default::default(),
            action_differee: None,
            survol_depliage: None,
            lecture: None,
            chargement_lecture: false,
            erreurs: HashMap::new(),
            titan: None,
            verrouille: crate::verrou::pose(),
            mdp_verrou: String::new(),
            erreur_verrou: None,
            info: None,
            notifications: Vec::new(),
            scores: HashMap::new(),
            scores_demandes: Default::default(),
            redaction: None,
            differes: crate::smtp::differes(),
            voir_differes: false,
            spam: EcranSpam::default(),
            prefs,
            parametres: parametres::EcranParametres::default(),
            filtre: FiltreListe::default(),
            dialogue: None,
            aide: false,
            synchro: HashMap::new(),
            hors_ligne: HashMap::new(),
            resultats: None,
            vue_unifiee: None,
            lora: None,
            recherche: String::new(),
            multi: Default::default(),
            ancre: None,
            defiler_vers_selection: false,
            champs: crate::cache::Champs::default(),
            recherche_en_cours: false,
            champs_ouvert: false,
            appbar_popup: None,
            correspondants: Vec::new(),
            reponse: None,
            apercu: None,
            jeton_apercu: 0,
            confiance: crate::spam::liste_cache().autorisees_explicites().into_iter().collect(),
            filtre_demande: None,
            jeton_filtre: 0,
            filtrees: None,
            compteurs: HashMap::new(),
            quotas: HashMap::new(),
            dossiers_demandes: Default::default(),
            comptes_ouverts: HashMap::new(),
            domaines: crate::comptes::domaines(),
            generation_logos: 0,
            dossiers_connus: HashMap::new(),
            domaines_ouverts: HashMap::new(),
            ancre_dialogue: None,
            dossiers_ouverts: Default::default(),
            ordres,
            nouvelles,
        };
        // Le carnet des suggestions de destinataires, lu une fois au lancement.
        let tous: Vec<String> = f.comptes.iter().map(|c| c.nom.clone()).collect();
        f.envoyer(Ordre::Carnet { comptes: tous });
        // Les badges de non-lus de tous les comptes dès le lancement : leur
        // arborescence et leurs compteurs viennent du cache, sans serveur.
        for c in f.comptes.clone() {
            if let Some(ds) = crate::cache::dossiers_connus(&c.nom) {
                f.dossiers_connus.insert(c.nom.clone(), ds);
                f.envoyer(Ordre::Compteurs { compte: c.nom, dossier: None });
            }
        }
        // Le compte par défaut s'ouvre sur sa boîte de réception.
        if let Some(c) = f.comptes.first().map(|c| c.nom.clone()) {
            f.envoyer(Ordre::Dossiers { compte: c.clone() });
            f.ouvrir(c, "INBOX".into());
        }
        f
    }

    /// Enregistre taille, position (X11) et zoom quand ils ont bougé — et
    /// seulement alors, sinon le fichier serait réécrit à chaque frame.
    fn enregistrer_prefs_si_besoin(&mut self, ctx: &egui::Context) {
        // `viewport_rect` est en points egui, qui DÉPENDENT du zoom ; la taille
        // d'ouverture (`with_inner_size`) est en points logiques, sans zoom. À
        // zoom 1,4, une fenêtre de 1533 points logiques en mesure 1095 : sans
        // cette conversion elle rouvrait 30 % plus petite (constaté le 21/09,
        // même défaut dans Titan).
        let zoom = ctx.zoom_factor();
        let taille = ctx.input(|i| i.viewport_rect().size()) * zoom;
        let position = ctx.input(|i| i.viewport().outer_rect.map(|r| r.min));
        let courante = prefs::Fenetre { largeur: taille.x, hauteur: taille.y, x: position.map(|p| p.x), y: position.map(|p| p.y) };
        let fenetre_a_bouge = courante.plausible() && self.prefs.fenetre.is_none_or(|f| f.differe(&courante));
        let zoom_a_bouge = match self.prefs.zoom {
            Some(z) => (z - zoom).abs() > 0.01,
            None => (zoom - 1.0).abs() > 0.01,
        };
        if fenetre_a_bouge || zoom_a_bouge {
            if fenetre_a_bouge {
                self.prefs.fenetre = Some(courante);
            }
            if zoom_a_bouge {
                self.prefs.zoom = Some(zoom);
            }
            self.prefs.enregistrer();
        }
    }

    /// La couleur d'un compte : la sienne, sinon une couleur de la palette
    /// selon son rang.
    fn couleur_compte(&self, nom: &str) -> egui::Color32 {
        const PALETTE: [egui::Color32; 7] =
            [apparence::BLEU, apparence::VERT, apparence::VIOLET, apparence::ORANGE, apparence::CYAN, apparence::JAUNE, apparence::ROUGE];
        let i = self.comptes.iter().position(|c| c.nom == nom).unwrap_or(0);
        self.comptes.get(i).and_then(|c| c.teinte()).unwrap_or(PALETTE[i % PALETTE.len()])
    }

    /// L'expéditeur, ou son domaine, est-il de confiance ?
    fn est_de_confiance(&self, de: &str) -> bool {
        let a = crate::spam::normaliser(&crate::cache::adresse(de));
        self.confiance.contains(&a) || crate::spam::domaine(&a).is_some_and(|d| self.confiance.contains(&d))
    }

    /// Ouvre l'aperçu d'une pièce jointe : pages d'un PDF, image, ou le motif
    /// de l'absence d'aperçu. Une pièce à risque n'est jamais rendue.
    fn ouvrir_apercu(&mut self, pieces: Vec<crate::imap::PieceJointe>, rang: usize) {
        self.jeton_apercu += 1;
        let jeton = self.jeton_apercu;
        let p = &pieces[rang];
        let type_mime = p.type_mime.to_ascii_lowercase();
        let ext = p.nom.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
        let pdf = type_mime == "application/pdf" || ext == "pdf";
        let image = type_mime.starts_with("image/") || matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "heif");
        let texte = type_mime.starts_with("text/") || matches!(ext.as_str(), "xml" | "txt" | "csv" | "json" | "log" | "md");
        let (mut archive, mut contenu_texte, mut rendu) = (None, None, false);
        let motif = if let Some(d) = crate::securite::piece_dangereuse(&p.nom) {
            Some(format!("⚠ {d}\nPas d'aperçu pour une pièce à risque."))
        } else if crate::securite::est_zip(&p.nom, &p.contenu) {
            match crate::securite::inventaire_zip(&p.contenu) {
                Ok(v) => {
                    archive = Some(v);
                    None
                }
                Err(e) => Some(format!("⚠ {e}")),
            }
        } else if texte {
            // Au-delà d'un Mo, le début suffit à juger.
            let n = p.contenu.len().min(1 << 20);
            contenu_texte = Some(String::from_utf8_lossy(&p.contenu[..n]).into_owned());
            None
        } else if pdf || image {
            self.envoyer(Ordre::Apercu { jeton, contenu: p.contenu.clone(), pdf });
            rendu = true;
            None
        } else {
            Some("Pas d'aperçu pour ce format.".to_string())
        };
        self.apercu = Some(Apercu { jeton, pieces, rang, pages: Vec::new(), en_cours: rendu, motif, archive, texte: contenu_texte, retour: None });
    }

    /// Ouvre dans l'aperçu le fichier `rang` de l'archive affichée ; « Archive »
    /// y ramène.
    fn ouvrir_dans_archive(&mut self, rang: usize, nom: &str) {
        let Some(a) = &self.apercu else { return };
        let zip = &a.pieces[a.rang];
        let nom = nom.rsplit('/').next().unwrap_or(nom).to_string();
        match crate::securite::extraire_zip(&zip.contenu, rang) {
            Ok(contenu) => {
                let retour = (a.pieces.clone(), a.rang);
                let piece = crate::imap::PieceJointe { type_mime: type_mime(&nom).into(), nom, contenu, cid: None };
                self.ouvrir_apercu(vec![piece], 0);
                if let Some(a) = &mut self.apercu {
                    a.retour = Some(retour);
                }
            }
            Err(e) => {
                if let Some(a) = &mut self.apercu {
                    a.motif = Some(format!("⚠ {e}"));
                }
            }
        }
    }

    /// Enregistre des pièces `(nom, contenu)` : la fenêtre s'ouvre dans le
    /// dernier dossier choisi (sinon Téléchargements), chaque nom débarrassé
    /// de tout chemin.
    fn enregistrer_pieces(&self, pieces: Vec<(String, Vec<u8>)>) {
        let dossier = self
            .prefs
            .dossier_pieces
            .clone()
            .filter(|d| d.is_dir())
            .unwrap_or_else(|| dirs::download_dir().unwrap_or_else(|| crate::config::home().join("Téléchargements")));
        let pieces = pieces
            .into_iter()
            .map(|(nom, contenu)| {
                let nom: String = nom.chars().map(|c| if matches!(c, '/' | '\\' | '\0') { '_' } else { c }).collect();
                (if nom.trim_matches('.').is_empty() { "piece-jointe".to_string() } else { nom }, contenu)
            })
            .collect();
        self.envoyer(Ordre::EnregistrerPieces { pieces, dossier });
    }

    /// Demande les images du message affiché : les jointes toujours, les
    /// distantes si `distantes`. Les traceurs n'en font jamais partie.
    fn charger_images_de_la_lecture(&mut self, distantes: bool) {
        let Some(l) = &self.lecture else { return };
        let jointes: Vec<(String, Vec<u8>)> = l
            .sources
            .iter()
            .filter_map(|s| {
                let cid = s.strip_prefix("cid:")?;
                let p = l.message.pieces.iter().find(|p| p.cid.as_deref() == Some(cid))?;
                Some((s.clone(), p.contenu.clone()))
            })
            .collect();
        let distantes: Vec<String> = if distantes { l.sources.iter().filter(|s| s.starts_with("http")).cloned().collect() } else { Vec::new() };
        if !jointes.is_empty() || !distantes.is_empty() {
            self.envoyer(Ordre::ChargerImages { uid: l.message.uid, jointes, distantes });
        }
    }

    /// « Afficher les images » ; `toujours` : l'expéditeur devient de confiance.
    fn charger_images(&mut self, toujours: bool) {
        if toujours {
            self.faire_confiance();
        }
        self.charger_images_de_la_lecture(true);
    }

    /// Marque l'expéditeur du message affiché comme de confiance : ses images
    /// s'afficheront d'office, et la liste de spam ne le bloquera jamais.
    fn faire_confiance(&mut self) {
        let Some(l) = &self.lecture else { return };
        let a = crate::spam::normaliser(&crate::cache::adresse(&l.message.de));
        if a.is_empty() {
            return;
        }
        self.confiance.insert(a.clone());
        self.info = Some(format!("{a} : expéditeur de confiance"));
        self.envoyer(Ordre::DeciderSpam { valeur: a, decision: crate::spam::Decision::Autorisee });
    }

    /// Le 🗑 rouge d'un résultat de recherche ou de filtre ; `true` au clic.
    fn bouton_corbeille(&self, ui: &mut egui::Ui, n: usize) -> bool {
        ui.button(egui::RichText::new("🗑").color(couleur(Role::Alerte, ui.visuals().dark_mode)))
            .on_hover_text(format!("Mettre les {n} message(s) trouvé(s) à la corbeille"))
            .clicked()
    }

    /// Ce que la carte d'un compte affiche : `(non lus, total, part du quota,
    /// taille lisible, info-bulle)`. `None` tant qu'aucun compteur n'est arrivé.
    fn infos_compte(&self, nom: &str) -> Option<(u32, u32, Option<f32>, String, String)> {
        let dossiers: Vec<&(u32, u32, u64, u32)> = self.compteurs.iter().filter(|((c, _), _)| c == nom).map(|(_, v)| v).collect();
        if dossiers.is_empty() {
            return None;
        }
        let non_lus: u32 = dossiers.iter().map(|v| v.0).sum();
        let total: u32 = dossiers.iter().map(|v| v.1).sum();
        let messages = format!("{non_lus} non lu(s) sur {total} message(s)");
        Some(match self.quotas.get(nom).copied().flatten() {
            Some((utilise, limite)) if limite > 0 => {
                let part = utilise as f32 / limite as f32;
                let bulle = format!("{messages} · {} utilisés sur {} ({:.1} %)", mo(utilise * 1024), mo(limite * 1024), part * 100.0);
                (non_lus, total, Some(part), mo(utilise * 1024), bulle)
            }
            // Pas de quota connu : la taille des messages en cache, sans couleur.
            _ => {
                let octets: u64 = dossiers.iter().map(|v| v.2).sum();
                (non_lus, total, None, mo(octets), format!("{messages} · environ {} en cache · quota inconnu", mo(octets)))
            }
        })
    }

    /// Non-lus d'un dossier et de ses sous-dossiers, hors Envoyés, Brouillons,
    /// Corbeille et indésirables : ce qui attend d'être lu.
    fn non_lus_sous(&self, compte: &str, racine: Option<&Dossier>) -> u32 {
        self.somme_sous(compte, racine, |v| v.0)
    }

    /// Les importants non lus, comptés comme [`Self::non_lus_sous`].
    fn importants_sous(&self, compte: &str, racine: Option<&Dossier>) -> u32 {
        self.somme_sous(compte, racine, |v| v.3)
    }

    fn somme_sous(&self, compte: &str, racine: Option<&Dossier>, champ: fn(&(u32, u32, u64, u32)) -> u32) -> u32 {
        let Some(ds) = self.arbre(compte) else { return 0 };
        ds.iter()
            .filter(|d| !matches!(d.role, Some("sent" | "drafts" | "trash" | "junk")))
            .filter(|d| match racine {
                None => true,
                Some(r) => d.nom == r.nom || d.nom.starts_with(&format!("{}{}", r.nom, r.delimiteur.as_deref().unwrap_or("."))),
            })
            .filter_map(|d| self.compteurs.get(&(compte.to_string(), d.nom.clone())))
            .map(champ)
            .sum()
    }

    /// Le titre d'une carte de domaine : son nom court, sinon `@domaine`.
    fn titre_domaine(&self, dom: &str) -> String {
        let l = self.libelle_domaine(dom);
        if l == dom { format!("@{dom}") } else { l }
    }

    /// Le libellé d'un domaine : son nom court s'il en a un, sinon le domaine.
    fn libelle_domaine(&self, dom: &str) -> String {
        self.domaines.iter().find(|d| d.nom.eq_ignore_ascii_case(dom) && !d.nom_court.trim().is_empty()).map_or_else(|| dom.to_string(), |d| d.nom_court.trim().to_string())
    }

    /// La couleur d'un domaine : la sienne, sinon le marine de la charte.
    fn couleur_domaine(&self, dom: &str, sombre: bool) -> egui::Color32 {
        self.domaines.iter().find(|d| d.nom.eq_ignore_ascii_case(dom)).and_then(Domaine::teinte).unwrap_or_else(|| couleur(Role::Info, sombre))
    }

    /// L'arborescence d'un compte : celle du serveur si elle est chargée,
    /// sinon celle du cache.
    fn arbre(&self, compte: &str) -> Option<&Vec<Dossier>> {
        self.dossiers.get(compte).or_else(|| self.dossiers_connus.get(compte))
    }

    fn compte_visible(&self, nom: &str) -> bool {
        !self.prefs.comptes_masques.iter().any(|m| m == nom)
    }

    /// La barre du haut : un bouton par compte (clic = afficher / masquer ses
    /// dossiers), puis spam, paramètres et pastille Titan à droite.
    fn app_bar(&mut self, ui: &mut egui::Ui) {
        let sombre = ui.visuals().dark_mode;
        // Les visibilités à appliquer après la barre : (compte, visible voulu).
        // L'ordre des comptes se change dans Paramètres › Comptes.
        let mut maj_visibilite: Vec<(String, bool)> = Vec::new();
        let mut nouveaux = false;
        let mut ecrire = false;
        let mut lora = false;
        let total_non_lus: u32 = self.comptes.iter().filter(|c| self.compte_visible(&c.nom)).map(|c| self.non_lus_sous(&c.nom, None)).sum();
        ui.horizontal(|ui| {
            let r = ui
                .add(
                    egui::Button::new(egui::RichText::new("⚡").size(18.0).color(apparence::SUR_AZUR.de(sombre)))
                        .fill(couleur(Role::Accent, sombre))
                        .stroke(egui::Stroke::new(1.5, couleur(Role::Accent, sombre))),
                )
                .on_hover_text(format!("Nouveaux : les non-lus ({total_non_lus}), et les messages reçus depuis le dernier clic, dans les comptes affichés"));
            apparence::badge_sur(ui, r.rect, total_non_lus, sombre);
            nouveaux = r.clicked();
            ui.add_space(4.0);
            lora = bouton_lora(ui);
            // Les envois différés en attente : le bouton n'existe que s'il y en a.
            if !self.differes.is_empty() {
                ui.add_space(4.0);
                let en_erreur = self.differes.iter().any(|d| d.erreur.is_some());
                let texte = egui::RichText::new(format!("🕓 {}", self.differes.len()));
                let texte = if en_erreur { texte.color(couleur(Role::Erreur, sombre)) } else { texte };
                let bulle = if en_erreur { "Envois différés — au moins un a échoué" } else { "Envois différés en attente" };
                if ui.button(texte).on_hover_text(bulle).clicked() {
                    self.voir_differes = !self.voir_differes;
                }
            }
            ui.add_space(8.0);
            // Les comptes repliés par domaine : une pastille au nom du
            // domaine, dans sa couleur. Clic = afficher / masquer TOUS ses
            // comptes ; le ⏷ déplie la liste pour n'en (dé)cocher qu'un. Un
            // domaine d'un seul compte n'a pas de ⏷ (le clic bascule ce compte).
            let ordre = ordre_par_domaine(&self.comptes);
            let mut groupes: Vec<(String, Vec<usize>)> = Vec::new();
            for &i in &ordre {
                let dom = domaine(&self.comptes[i].email).to_string();
                match groupes.last_mut() {
                    Some((d, membres)) if *d == dom => membres.push(i),
                    _ => groupes.push((dom, vec![i])),
                }
            }
            for (gi, (dom, membres)) in groupes.iter().enumerate() {
                if gi > 0 {
                    ui.add_space(6.0);
                }
                let teinte = self.couleur_domaine(dom, sombre);
                let total = membres.len();
                let visibles = membres.iter().filter(|&&i| self.compte_visible(&self.comptes[i].nom)).count();
                let non_lus: u32 = membres.iter().map(|&i| self.non_lus_sous(&self.comptes[i].nom, None)).sum();
                let multi = total >= 2;
                // Texte lisible sur le fond plein : noir sur une teinte claire.
                let [rr, gg, bb, _] = teinte.to_array();
                let clair = (0.299 * rr as f32 + 0.587 * gg as f32 + 0.114 * bb as f32) > 150.0;
                // Plein = tous visibles ; creux = aucun ; demi-teinte = partiel.
                let (fond, coul_texte) = if visibles == total {
                    (teinte, if clair { egui::Color32::BLACK } else { egui::Color32::WHITE })
                } else if visibles == 0 {
                    (egui::Color32::TRANSPARENT, teinte)
                } else {
                    (teinte.gamma_multiply(0.4), teinte)
                };
                // Même trait des deux côtés, pour que plein et creux aient la
                // même taille. Coins arrondis seulement à l'extérieur du groupe.
                let pastille = egui::Button::new(egui::RichText::new(self.libelle_domaine(dom)).gras().color(coul_texte))
                    .fill(fond)
                    .stroke(egui::Stroke::new(1.5, teinte))
                    .corner_radius(egui::CornerRadius { nw: 6, sw: 6, ne: if multi { 0 } else { 6 }, se: if multi { 0 } else { 6 } });
                let bulle = if visibles == total {
                    format!("@{dom} — cliquer pour tout masquer")
                } else {
                    format!("@{dom} — cliquer pour tout afficher ({visibles}/{total})")
                };
                let rp = ui.add(pastille).on_hover_text(bulle);
                apparence::badge_sur(ui, rp.rect, non_lus, sombre);
                if rp.clicked() {
                    // Tous visibles -> tout masquer ; sinon -> tout afficher.
                    let rendre_visible = visibles != total;
                    for &i in membres {
                        maj_visibilite.push((self.comptes[i].nom.clone(), rendre_visible));
                    }
                }
                if multi {
                    ui.add_space(-ui.spacing().item_spacing.x);
                    let fleche = egui::Button::new(egui::RichText::new("⏷").color(coul_texte))
                        .fill(fond)
                        .stroke(egui::Stroke::new(1.5, teinte))
                        .corner_radius(egui::CornerRadius { nw: 0, sw: 0, ne: 6, se: 6 });
                    let rf = ui.add(fleche).on_hover_text("Choisir les comptes à afficher");
                    let mut ouvert = self.appbar_popup.as_deref() == Some(dom.as_str());
                    if rf.clicked() {
                        ouvert = !ouvert;
                    }
                    egui::Popup::from_response(&rf)
                        .open_bool(&mut ouvert)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| {
                            for &i in membres {
                                let nom = self.comptes[i].nom.clone();
                                let mut vis = self.compte_visible(&nom);
                                let r = ui.checkbox(&mut vis, locale(&self.comptes[i].email));
                                apparence::badge_sur(ui, r.rect, self.non_lus_sous(&nom, None), sombre);
                                if r.changed() {
                                    maj_visibilite.push((nom, vis));
                                }
                            }
                        });
                    if ouvert {
                        self.appbar_popup = Some(dom.clone());
                    } else if self.appbar_popup.as_deref() == Some(dom.as_str()) {
                        self.appbar_popup = None;
                    }
                }
            }
            ui.add_space(16.0);
            // Loupe et croix DANS le champ : un cadre qui porte les trois, le
            // champ lui-même sans bordure. Entrée lance la recherche.
            let mut entree = false;
            let mut effacer = false;
            // Une recherche saisie filtre la liste : cadre et « Champs » en orange,
            // trait épaissi aux dépens de la marge pour que la barre ne bouge pas.
            let filtre = !self.recherche.is_empty();
            let (trait_cadre, marge) = if filtre { (egui::Stroke::new(2.0, apparence::ORANGE), egui::Margin::symmetric(5, 1)) } else { (egui::Stroke::new(1.0, apparence::TRAIT.de(sombre)), egui::Margin::symmetric(6, 2)) };
            egui::Frame::new()
                .fill(ui.visuals().extreme_bg_color)
                .stroke(trait_cadre)
                .corner_radius(6.0)
                .inner_margin(marge)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("🔍").color(couleur(Role::Discret, sombre)));
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut self.recherche)
                                .frame(egui::Frame::NONE)
                                .hint_text("Rechercher")
                                // Une quinzaine de caractères visibles : la saisie défile au-delà.
                                .desired_width(120.0),
                        )
                        .on_hover_text("Tous les mots sont exigés · \"votre reçu\" = expression exacte · -banque = exclure");
                        entree = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let croix = ui.add_visible(
                            !self.recherche.is_empty() || self.resultats.is_some(),
                            egui::Button::new(egui::RichText::new("×").color(couleur(Role::Discret, sombre))).frame(false),
                        );
                        effacer = croix.on_hover_text("Effacer et revenir à la liste").clicked();
                    });
                });
            if effacer {
                self.recherche.clear();
                self.resultats = None;
            }
            // « Champs » reste ouvert tant qu'on coche : il se ferme au clic
            // suivant sur son propre bouton (ou Échap).
            let libelle = egui::RichText::new("Champs ⏷");
            let bouton_champs = ui.selectable_label(self.champs_ouvert, if filtre { libelle.color(apparence::ORANGE) } else { libelle });
            if bouton_champs.clicked() {
                self.champs_ouvert = !self.champs_ouvert;
            }
            let mut ouvert = self.champs_ouvert;
            egui::Popup::from_response(&bouton_champs)
                .open_bool(&mut ouvert)
                .close_behavior(egui::PopupCloseBehavior::IgnoreClicks)
                .show(|ui| {
                    ui.checkbox(&mut self.champs.de, "Expéditeur");
                    ui.checkbox(&mut self.champs.a, "Destinataires");
                    ui.checkbox(&mut self.champs.sujet, "Sujet");
                    ui.checkbox(&mut self.champs.corps, "Texte du message");
                });
            self.champs_ouvert = ouvert;
            let champs_ok = self.champs.de || self.champs.a || self.champs.sujet || self.champs.corps;
            if entree && champs_ok && !self.recherche.trim().is_empty() {
                let comptes: Vec<String> = self.comptes.iter().filter(|c| self.compte_visible(&c.nom)).map(|c| c.nom.clone()).collect();
                self.quitter_pages();
                self.recherche_en_cours = true;
                self.envoyer(Ordre::ChercherPartout { comptes, texte: self.recherche.trim().to_string(), champs: self.champs });
            }
            if self.recherche_en_cours {
                ui.spinner();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // La pastille Titan : la surveillance des projets passe par lui.
                let (teinte, bulle) = match &self.titan {
                    None => (couleur(Role::Discret, sombre), "Titan : état en cours de lecture".to_string()),
                    Some(None) => (couleur(Role::Discret, sombre), "Titan absent : pas de surveillance des dossiers des projets".to_string()),
                    Some(Some(e)) if e.authentifie => {
                        (couleur(Role::Succes, sombre), format!("Titan {} — connecté à Lortask ({})", e.version, e.email.as_deref().unwrap_or("?")))
                    }
                    Some(Some(e)) => (couleur(Role::Attention, sombre), format!("Titan {} — pas connecté à Joris (`titan login`)", e.version)),
                };
                // Le rond à gauche du libellé.
                let r = ui.add(egui::Button::new(egui::RichText::new("Titan").color(teinte)).frame(false)).on_hover_text(bulle);
                apparence::rond(ui, teinte);
                if r.clicked() {
                    self.parametres.ouvert = true;
                    self.parametres.onglet = parametres::Onglet::Surveillance;
                }
                if ui.selectable_label(self.aide, " ? ").on_hover_text("Raccourcis clavier").clicked() {
                    self.aide = !self.aide;
                }
                if ui.selectable_label(self.parametres.ouvert, " ⚙ ").on_hover_text("Paramètres").clicked() {
                    self.parametres.ouvert = !self.parametres.ouvert;
                    self.spam.ouvert = false;
                }
                // L'icône Spam en rouge : la charte réserve le rouge au courrier suspect.
                let spam = egui::RichText::new(" 🚫 ").color(couleur(Role::Alerte, sombre));
                if ui.selectable_label(self.spam.ouvert, spam).on_hover_text("Spam").clicked() {
                    self.spam.ouvert = !self.spam.ouvert;
                    self.parametres.ouvert = false;
                }
                // Bascule clair ↔ sombre, enregistrée comme le thème des Paramètres.
                let (icone, bulle) = if sombre { (" ☀ ", "Passer en clair") } else { (" 🌙 ", "Passer en sombre") };
                if ui.button(icone).on_hover_text(bulle).clicked() {
                    self.prefs.theme = if sombre { prefs::Theme::Clair } else { prefs::Theme::Sombre };
                    ui.ctx().set_theme(self.prefs.theme.egui());
                    self.prefs.enregistrer();
                }
                // À gauche de la bascule clair / sombre (mise en page de droite à gauche).
                ecrire = bouton_ecrire(ui, sombre);
            });
        });
        // Écrire depuis le compte du dossier ouvert, sinon le premier compte affiché.
        if ecrire {
            let compte = self.ouvert.as_ref().map(|o| o.compte.clone()).or_else(|| self.comptes.iter().find(|c| self.compte_visible(&c.nom)).map(|c| c.nom.clone()));
            if let Some(c) = compte {
                self.rediger(c, Brouillon { html: true, ..Default::default() });
            }
        }
        if lora {
            self.ouvrir_lora();
        }
        if nouveaux {
            let comptes: Vec<String> = self.comptes.iter().filter(|c| self.compte_visible(&c.nom)).map(|c| c.nom.clone()).collect();
            let depuis = if self.prefs.derniere_visite == 0 { i64::MAX } else { self.prefs.derniere_visite };
            self.prefs.derniere_visite = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
            self.prefs.enregistrer();
            self.quitter_pages();
            self.recherche_en_cours = true;
            self.envoyer(Ordre::Nouveaux { comptes, depuis });
        }
        if !maj_visibilite.is_empty() {
            for (nom, visible) in maj_visibilite {
                let pos = self.prefs.comptes_masques.iter().position(|m| *m == nom);
                if visible {
                    if let Some(i) = pos {
                        self.prefs.comptes_masques.remove(i);
                    }
                    // Charger l'arborescence d'un compte rendu visible.
                    if !self.dossiers.contains_key(&nom) {
                        self.envoyer(Ordre::Dossiers { compte: nom });
                    }
                } else if pos.is_none() {
                    self.prefs.comptes_masques.push(nom);
                }
            }
            self.prefs.enregistrer();
        }
    }

    fn envoyer(&self, o: Ordre) {
        let _ = self.ordres.send(o);
    }

    /// Un clic dans la colonne des comptes (carte, dossier) ramène aux
    /// messages : les pages Paramètres et Spam se ferment.
    fn quitter_pages(&mut self) {
        self.parametres.ouvert = false;
        self.spam.ouvert = false;
    }

    fn ouvrir(&mut self, compte: String, dossier: String) {
        self.quitter_pages();
        // Un dossier choisi dans l'arborescence remplace la vue Nouveaux / Recherche.
        self.resultats = None;
        let o = Ouvert { compte: compte.clone(), dossier: dossier.clone() };
        if self.ouvert.as_ref() != Some(&o) {
            self.page = 0;
            self.liste = None;
            self.selection = None;
            self.multi.clear();
            self.envoyer(Ordre::Surveiller { compte: compte.clone(), dossier: dossier.clone() });
        }
        self.ouvert = Some(o);
        self.chargement_liste = true;
        self.envoyer(Ordre::Enveloppes { compte, dossier, page: self.page, ascendant: self.prefs.tri_ascendant });
    }

    /// F5 : synchronisation IMAP prioritaire du dossier ouvert et de la boîte de
    /// réception de chaque compte affiché. Les nouveaux messages arrivent par le
    /// cache (`CacheMaj`), qui relit la liste et les compteurs. Sur l'écran Spam
    /// ou l'onglet Règles, F5 recharge aussi leur liste.
    fn actualiser(&mut self) {
        if self.spam.ouvert {
            self.envoyer(Ordre::ChargerSpam);
        }
        if self.parametres.ouvert && self.parametres.onglet == parametres::Onglet::Filtres {
            self.envoyer(Ordre::ChargerFiltres);
        }
        // L'arborescence aussi : un dossier créé ailleurs (CLI, webmail) apparaît
        // sans relancer Mathis.
        let noms: Vec<String> = self
            .comptes
            .iter()
            .filter(|c| self.compte_visible(&c.nom))
            .map(|c| c.nom.clone())
            .chain(std::iter::once(crate::cache::LOCAL.to_string()))
            .collect();
        for compte in noms {
            self.envoyer(Ordre::Dossiers { compte });
        }
        let mut cibles: Vec<(String, String)> = self.comptes.iter().filter(|c| self.compte_visible(&c.nom)).map(|c| (c.nom.clone(), "INBOX".to_string())).collect();
        if let Some(o) = &self.ouvert {
            if !cibles.contains(&(o.compte.clone(), o.dossier.clone())) {
                cibles.insert(0, (o.compte.clone(), o.dossier.clone()));
            }
        }
        let n = cibles.len();
        for (compte, dossier) in cibles {
            self.envoyer(Ordre::Synchroniser { compte, dossier });
        }
        self.info = Some(format!("⟳ Recherche de nouveaux messages ({n} dossier(s))…"));
    }

    fn recharger(&mut self) {
        // Le filtre se recalcule avec la liste (message arrivé, lu, déplacé).
        self.filtre_demande = None;
        if let Some(o) = self.ouvert.clone() {
            self.chargement_liste = true;
            self.envoyer(Ordre::Enveloppes { compte: o.compte, dossier: o.dossier, page: self.page, ascendant: self.prefs.tri_ascendant });
        }
    }

    fn est_ouvert(&self, compte: &str, dossier: &str) -> bool {
        self.ouvert.as_ref().is_some_and(|o| o.compte == compte && o.dossier == dossier)
    }

    fn recevoir(&mut self, ctx: &egui::Context) {
        while let Ok(n) = self.nouvelles.try_recv() {
            match n {
                Nouvelle::Titan(e) => self.titan = Some(e),
                Nouvelle::Dossiers { compte, dossiers } => {
                    self.erreurs.remove(&compte);
                    self.envoyer(Ordre::Compteurs { compte: compte.clone(), dossier: None });
                    self.envoyer(Ordre::Quota { compte: compte.clone() });
                    self.dossiers.insert(compte, dossiers);
                }
                Nouvelle::Compteurs { compte, valeurs } => {
                    for (dossier, v) in valeurs {
                        self.compteurs.insert((compte.clone(), dossier), v);
                    }
                }
                Nouvelle::Quota { compte, quota } => {
                    self.quotas.insert(compte, quota);
                }
                Nouvelle::Page { compte, dossier, page, contenu } => {
                    if self.est_ouvert(&compte, &dossier) && page == self.page {
                        self.erreurs.remove(&compte);
                        let mut contenu = contenu;
                        contenu.enveloppes.retain(|e| !self.en_partance.contains(&(compte.clone(), dossier.clone(), e.uid)));
                        let des: Vec<String> = contenu.enveloppes.iter().map(|e| e.de.clone()).collect();
                        self.liste = Some(contenu);
                        self.chargement_liste = false;
                        self.demander_scores(&des);
                    }
                }
                Nouvelle::Message { compte, dossier, message } => {
                    self.chargement_lecture = false;
                    if self.selection == Some(message.uid) {
                        let (blocs, traceurs) = match &message.html {
                            Some(h) if !h.trim().is_empty() => crate::html::analyser_rendu(h),
                            _ => (Vec::new(), Vec::new()),
                        };
                        let sources = crate::html::images(&blocs);
                        let provenance = crate::provenance::analyser(&message.brut);
                        self.envoyer(Ordre::Verifier {
                            uid: message.uid,
                            brut: message.brut.clone(),
                            provenance: Box::new(provenance.clone()),
                        });
                        let desabonnement = crate::lora::desabonnement_message(&message);
                        self.lecture = Some(Lecture { compte, dossier, message: *message, blocs, provenance, traceurs, sources, images: HashMap::new(), cochees: Default::default(), desabonnement });
                        // Les images jointes ne trahissent rien : toujours affichées.
                        // Les distantes : seulement pour un expéditeur de confiance.
                        let confiance = self.lecture.as_ref().is_some_and(|l| self.est_de_confiance(&l.message.de));
                        self.charger_images_de_la_lecture(confiance);
                        if let Some((_, a)) = self.action_differee.take_if(|(u, _)| *u == self.selection.unwrap_or_default()) {
                            self.appliquer_action(a);
                        }
                    }
                }
                Nouvelle::Retire { compte, dossier, uid, vers } => {
                    self.en_partance.remove(&(compte.clone(), dossier.clone(), uid));
                    self.envoyer(Ordre::Compteurs { compte: compte.clone(), dossier: Some(dossier.clone()) });
                    if let Some(v) = vers {
                        // +1 tout de suite sur le dossier d'arrivée (la Corbeille,
                        // le plus souvent), puis le chiffre exact après sa synchro.
                        let non_lu = self.liste.as_ref().and_then(|p| p.enveloppes.iter().find(|e| e.uid == uid)).is_some_and(|e| !e.lu);
                        if let Some(c) = self.compteurs.get_mut(&(compte.clone(), v.clone())) {
                            c.1 += 1;
                            c.0 += non_lu as u32;
                        }
                        self.envoyer(Ordre::Synchroniser { compte: compte.clone(), dossier: v });
                    }
                    if self.est_ouvert(&compte, &dossier) {
                        if let Some(p) = &mut self.liste {
                            p.enveloppes.retain(|e| e.uid != uid);
                            p.total = p.total.saturating_sub(1);
                        }
                        if self.selection == Some(uid) {
                            self.selection = None;
                            self.lecture = None;
                        }
                    }
                    // Nouveautés et Recherche : il n'y est plus désigné.
                    if let Some((_, _, r)) = &mut self.resultats {
                        let avant = r.len();
                        r.retain(|e| !(e.uid == uid && e.compte.as_deref() == Some(compte.as_str()) && e.dossier.as_deref() == Some(dossier.as_str())));
                        if r.len() < avant && self.selection == Some(uid) {
                            // On attendait sa lecture : il était déjà parti.
                            if self.chargement_lecture {
                                self.info = Some("Message déjà déplacé ou supprimé".into());
                            }
                            self.selection = None;
                            self.lecture = None;
                        }
                    }
                    if self.selection.is_none() {
                        self.chargement_lecture = false;
                    }
                }
                Nouvelle::RetireLot { compte, dossier, uids, fait, total, vers } => {
                    self.envoyer(Ordre::Compteurs { compte: compte.clone(), dossier: Some(dossier.clone()) });
                    if let Some((_, _, r)) = &mut self.resultats {
                        r.retain(|e| !(uids.contains(&e.uid) && e.compte.as_deref() == Some(compte.as_str()) && e.dossier.as_deref() == Some(dossier.as_str())));
                    }
                    if let Some((vc, vd)) = &vers {
                        if let Some(c) = self.compteurs.get_mut(&(vc.clone(), vd.clone())) {
                            c.1 += uids.len() as u32;
                        }
                        self.envoyer(Ordre::Synchroniser { compte: vc.clone(), dossier: vd.clone() });
                    }
                    if self.est_ouvert(&compte, &dossier) {
                        if let Some(p) = &mut self.liste {
                            p.enveloppes.retain(|e| !uids.contains(&e.uid));
                            p.total = p.total.saturating_sub(uids.len() as u32);
                        }
                        if self.selection.is_some_and(|u| uids.contains(&u)) {
                            self.selection = None;
                            self.lecture = None;
                        }
                        if let Some((l, _)) = &mut self.filtrees {
                            l.retain(|e| !uids.contains(&e.uid));
                        }
                        // La page affichée vidée : on charge la suivante.
                        if self.liste.as_ref().is_some_and(|p| p.enveloppes.is_empty() && p.total > 0) {
                            self.recharger();
                        }
                    }
                    let nom = crate::imap::decoder_mutf7(&dossier);
                    self.info = Some(match (&vers, fait >= total) {
                        (None, true) => format!("✓ {total} message(s) effacé(s) dans {nom}"),
                        (None, false) => format!("Suppression {fait}/{total} dans {nom}"),
                        (Some((vc, vd)), true) => format!("✓ {total} message(s) déplacé(s) vers {vc} › {}", crate::imap::decoder_mutf7(vd)),
                        (Some(_), false) => format!("Déplacement {fait}/{total} depuis {nom}"),
                    });
                }
                Nouvelle::Image { uid, src, taille, rgba } => {
                    if let Some(l) = self.lecture.as_mut().filter(|l| l.message.uid == uid) {
                        let image = egui::ColorImage::from_rgba_unmultiplied(taille, &rgba);
                        let t = ctx.load_texture(format!("img-{uid}-{src}"), image, egui::TextureOptions::LINEAR);
                        l.images.insert(src, t);
                    }
                }
                Nouvelle::ApercuPage { jeton, taille, rgba } => {
                    if let Some(a) = self.apercu.as_mut().filter(|a| a.jeton == jeton) {
                        let image = egui::ColorImage::from_rgba_unmultiplied(taille, &rgba);
                        a.pages.push(ctx.load_texture(format!("apercu-{jeton}-{}", a.pages.len()), image, egui::TextureOptions::LINEAR));
                    }
                }
                Nouvelle::ApercuFin { jeton, motif } => {
                    if let Some(a) = self.apercu.as_mut().filter(|a| a.jeton == jeton) {
                        a.en_cours = false;
                        a.motif = motif;
                    }
                }
                Nouvelle::Carnet(v) => self.correspondants = v,
                Nouvelle::Filtrees { jeton, enveloppes, trouves } => {
                    if jeton == self.jeton_filtre {
                        let mut enveloppes = enveloppes;
                        if let Some(o) = &self.ouvert {
                            enveloppes.retain(|e| !self.en_partance.contains(&(o.compte.clone(), o.dossier.clone(), e.uid)));
                        }
                        self.filtrees = Some((enveloppes, trouves));
                    }
                }
                Nouvelle::PiecesEnregistrees(r) => match r {
                    Ok(chemins) if chemins.is_empty() => {}
                    Ok(chemins) => {
                        let dossier = chemins[0].parent().map(|d| d.to_path_buf());
                        self.info = Some(match (chemins.as_slice(), &dossier) {
                            ([seul], _) => format!("Enregistré : {}", seul.display()),
                            (_, Some(d)) => format!("{} pièces enregistrées dans {}", chemins.len(), d.display()),
                            _ => format!("{} pièces enregistrées", chemins.len()),
                        });
                        self.prefs.dossier_pieces = dossier;
                        self.prefs.enregistrer();
                    }
                    Err(e) => self.info = Some(format!("❌ enregistrement impossible : {e}")),
                },
                Nouvelle::PiecesChoisies(chemins) => {
                    if let Some(r) = &mut self.redaction {
                        for chemin in chemins {
                            joindre(r, &chemin);
                        }
                    }
                }
                Nouvelle::Reponse { uid, message } => {
                    if let Some(r) = self.reponse.as_mut().filter(|r| r.uid == uid) {
                        r.message = Some(message.ok_or_else(|| "Réponse introuvable dans les dossiers Envoyés : supprimée depuis, ou envoyée depuis un autre compte ou un autre logiciel.".to_string()));
                    }
                }
                // Interne au fil de travail (copie vers un autre compte).
                Nouvelle::Bruts { .. } => {}
                Nouvelle::Changement { compte, dossier } => {
                    self.envoyer(Ordre::Compteurs { compte: compte.clone(), dossier: Some(dossier.clone()) });
                    // Le serveur a bougé : la synchronisation met le cache à
                    // jour, puis sa `CacheMaj` fait relire la liste.
                    self.envoyer(Ordre::Synchroniser { compte: compte.clone(), dossier: dossier.clone() });
                    if self.est_ouvert(&compte, &dossier) && crate::cache::dossier(&compte, &dossier).is_none() {
                        self.recharger();
                    }
                }
                Nouvelle::Erreur { compte, motif } => {
                    self.chargement_liste = false;
                    self.chargement_lecture = false;
                    // Un déplacement a pu échouer : ce qui était en partance
                    // revient dans la liste par une relecture.
                    let avant = self.en_partance.len();
                    self.en_partance.retain(|(c, _, _)| *c != compte);
                    if self.en_partance.len() < avant && self.ouvert.as_ref().is_some_and(|o| o.compte == compte) {
                        self.recharger();
                    }
                    if let Some(r) = self.redaction.as_mut().filter(|r| r.en_cours && r.compte == compte) {
                        r.en_cours = false;
                        r.erreur = Some(motif);
                    } else {
                        self.erreurs.insert(compte, motif);
                    }
                }
                Nouvelle::Envoye { compte, copie } => {
                    let r = self.redaction.take();
                    self.oublier_auto(r.as_ref());
                    // Une réponse partie : l'original prend le drapeau « répondu ».
                    if let Some((dossier, uid)) = r.as_ref().and_then(|r| r.origine.clone()) {
                        self.envoyer(Ordre::MarquerRepondu { compte: compte.clone(), dossier, uid });
                    }
                    // Un brouillon modifié puis envoyé : l'ancien disparaît.
                    if let Some((dossier, uid)) = r.and_then(|r| r.remplace) {
                        self.envoyer(Ordre::EffacerLot { compte: compte.clone(), dossier, uids: vec![uid] });
                    }
                    self.info = Some(match &copie {
                        Some(d) => format!("Message envoyé, copie dans {d}"),
                        None => "Message envoyé (aucun dossier Envoyés connu pour la copie)".into(),
                    });
                    // La copie vient d'être déposée côté serveur (APPEND) : le
                    // cache du dossier Envoyés ne la connaît pas encore. On le
                    // synchronise sans attendre un clic ; si le dossier est
                    // ouvert, le CacheMaj qui suit rafraîchit la liste.
                    if let Some(d) = copie {
                        self.envoyer(Ordre::Synchroniser { compte, dossier: d });
                    }
                }
                Nouvelle::Depose { compte, dossier } => {
                    // Le nouveau brouillon est déposé : l'ancien, rouvert par « Modifier », disparaît.
                    let r = self.redaction.take();
                    self.oublier_auto(r.as_ref());
                    if let Some((d, uid)) = r.and_then(|r| r.remplace) {
                        self.envoyer(Ordre::EffacerLot { compte: compte.clone(), dossier: d, uids: vec![uid] });
                    }
                    self.info = Some(format!("Brouillon enregistré dans {dossier}"));
                    if self.est_ouvert(&compte, &dossier) {
                        self.recharger();
                    }
                }
                Nouvelle::Spam { lignes, cache } => {
                    self.spam.lignes = lignes;
                    self.spam.cache = cache;
                    self.spam.charge = true;
                }
                Nouvelle::ServeursDetectes { domaine, serveurs } => {
                    self.parametres.detections.insert(domaine, Some(serveurs));
                }
                Nouvelle::Compte { mfa, resultat } => {
                    let d = &mut self.parametres.d6;
                    d.en_cours = false;
                    let attendu = mfa.is_some();
                    d.mfa = mfa;
                    d.info = Some(match resultat {
                        Ok(t) => t,
                        Err(e) => format!("❌ {e}"),
                    });
                    if !attendu {
                        // Le travail a réécrit mathis.toml (adresse du compte) et
                        // peut-être les comptes : on relit.
                        self.parametres.recharger();
                        self.scores_demandes.clear();
                    }
                }
                Nouvelle::Entite(r) => self.parametres.d6.entite = Some(r),
                Nouvelle::Scores(s) => {
                    for (c, b, a) in s {
                        self.scores.insert(c, (b, a));
                    }
                }
                Nouvelle::TestCompte { nom, resultat } => {
                    self.parametres.tests.insert(
                        nom,
                        match resultat {
                            Ok(t) => t,
                            Err(e) => format!("❌ {e}"),
                        },
                    );
                }
                Nouvelle::Filtres(r) => match r {
                    Ok(f) => {
                        self.parametres.filtres = f;
                        self.parametres.erreur_filtres = None;
                    }
                    Err(e) => self.parametres.erreur_filtres = Some(format!("Règles illisibles : {e}")),
                },
                Nouvelle::ParamInfo(i) => self.parametres.info = Some(i),
                Nouvelle::RegleExecutee { id, bilan } => {
                    if let Some(id) = id {
                        self.parametres.en_cours.remove(&id);
                    }
                    self.parametres.info = Some(bilan);
                }
                Nouvelle::Synchro { compte, etat } => {
                    if etat.is_empty() {
                        // Fin d'un tour de synchronisation : l'occupation a pu bouger.
                        // Tous les comptes, dépliés ou non : la carte affiche le quota
                        // de chacun (seul le premier compte l'avait jusqu'au 27/09).
                        self.envoyer(Ordre::Quota { compte: compte.clone() });
                        self.synchro.remove(&compte);
                    } else {
                        self.synchro.insert(compte, etat);
                    }
                }
                Nouvelle::CacheMaj { compte, dossier } => {
                    self.envoyer(Ordre::Compteurs { compte: compte.clone(), dossier: Some(dossier.clone()) });
                    if self.est_ouvert(&compte, &dossier) && !self.chargement_liste {
                        self.recharger();
                    }
                }
                Nouvelle::Logo { domaine, fichier } => match fichier {
                    Ok(f) => self.parametres.logo_choisi(&domaine, f),
                    Err(e) => self.parametres.info = Some(format!("❌ logo : {e}")),
                },
                Nouvelle::Unifiee { titre, enveloppes } => {
                    self.resultats = Some((titre.clone(), String::new(), enveloppes));
                    self.vue_unifiee = Some(titre);
                    self.recherche_en_cours = false;
                }
                Nouvelle::Range { compte, dossier } => {
                    self.envoyer(Ordre::Synchroniser { compte, dossier });
                }
                // La notification part de `synchro::dossier`, hors de la boucle
                // de rendu (sinon, fenêtre masquée, elle s'accumulait pour sortir
                // en salve au réveil de la surface). Le canal ne porte plus
                // l'arrivée que sur Android, où `android.rs` la consomme.
                #[cfg(any(target_os = "android", target_os = "ios"))]
                Nouvelle::Arrivees { .. } => {}
                Nouvelle::EnLigne(c) => {
                    self.hors_ligne.remove(&c);
                    // Revenu en ligne (compte corrigé, réseau rétabli) : l'ancienne
                    // erreur tombe et une carte restée sans dossiers les redemande.
                    self.erreurs.remove(&c);
                    if !self.dossiers.contains_key(&c) {
                        self.dossiers_demandes.remove(&c);
                    }
                }
                Nouvelle::HorsLigne { compte, motif } => {
                    // Un `HorsLigne` = une connexion ratée (essai toutes les 60 s).
                    let e = self.hors_ligne.entry(compte).or_insert((String::new(), 0));
                    *e = (motif, e.1 + 1);
                }
                Nouvelle::Resultats { compte, texte, enveloppes } => {
                    self.recherche_en_cours = false;
                    self.resultats = Some((compte, texte, enveloppes));
                    self.vue_unifiee = None;
                }
                Nouvelle::Lora { jeton, resultat } => {
                    if let Some(n) = self.lora.as_mut().filter(|n| n.jeton == jeton) {
                        use crate::lora::Resultat;
                        n.etat = match resultat {
                            Ok(Resultat::Recherche(r)) => EtatLora::Recherche(r),
                            Ok(Resultat::Tri { lignes, bilan, essai }) => EtatLora::Tri { lignes, bilan, essai },
                            Ok(Resultat::Nettoyage(p)) => EtatLora::Nettoyage(p.into_iter().map(|x| (x, true)).collect()),
                            Ok(Resultat::Regles(r)) => EtatLora::Regles(r.into_iter().map(|x| (x, true)).collect()),
                            Ok(Resultat::Resume(p)) => EtatLora::Resume(p),
                            Ok(Resultat::ARepondre(m)) => EtatLora::ARepondre(m.into_iter().map(|(c, r)| (c, r, false)).collect()),
                            Err(e) => EtatLora::Erreur(e),
                        };
                    }
                }
                Nouvelle::NettoyageFait(i) => {
                    self.lora = None;
                    self.info = Some(i);
                }
                Nouvelle::Provenance { uid, provenance } => {
                    if let Some(l) = self.lecture.as_mut().filter(|l| l.message.uid == uid) {
                        l.provenance = *provenance;
                    }
                }
                Nouvelle::Abus { uid, mut cibles } => {
                    if let Some(DialogueDossier::Spam { message, abus, .. }) = self.dialogue.as_mut() {
                        if message.uid == uid {
                            // Le signalement d'abus est un choix : rien n'est coché d'office.
                            cibles.iter_mut().for_each(|c| c.choisie = false);
                            *abus = Some(cibles);
                        }
                    }
                }
                Nouvelle::SpamInfo(i) => {
                    self.spam.info = Some(i.clone());
                    self.notifications.push((i, std::time::Instant::now()));
                }
                Nouvelle::Differes(v) => {
                    self.differes = v;
                    if self.differes.is_empty() {
                        self.voir_differes = false;
                    }
                }
                Nouvelle::AutoSauve { compte, dossier, jeton, brouillon } => {
                    if let Some(r) = self.redaction.as_mut().filter(|r| r.jeton == jeton) {
                        r.auto = *brouillon;
                        r.auto_heure = Some(chrono::Local::now().format("%H:%M").to_string());
                        // Le brouillon rouvert par « Modifier » : sa copie automatique le remplace.
                        if let Some((d, uid)) = r.remplace.take() {
                            self.envoyer(Ordre::EffacerLot { compte: compte.clone(), dossier: d, uids: vec![uid] });
                        }
                    }
                    if self.est_ouvert(&compte, &dossier) {
                        self.recharger();
                    }
                }
                Nouvelle::RedactionEchouee(motif) => {
                    if let Some(r) = &mut self.redaction {
                        r.en_cours = false;
                        r.erreur = Some(motif);
                    }
                }
            }
        }
    }

    // ── Volet gauche ────────────────────────────────────────────────────────

    /// L'élément à déplier : survolé (cf. `survol_glisse`) depuis 1 s pendant
    /// le glisser d'un message. Le survol qui change ou cesse remet à zéro.
    fn deplier_au_survol(&mut self, ctx: &egui::Context) -> Option<Depliable> {
        const DELAI: f64 = 1.0;
        let Some(cible) = ctx.data_mut(|d| d.remove_temp::<Option<Depliable>>(egui::Id::new(SURVOL_GLISSE))).flatten() else {
            self.survol_depliage = None;
            return None;
        };
        let maintenant = ctx.input(|i| i.time);
        match &self.survol_depliage {
            Some((c, debut)) if *c == cible => {
                if maintenant - debut >= DELAI {
                    self.survol_depliage = None;
                    return Some(cible);
                }
                // La souris immobile ne produit plus d'image : on en demande une.
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(DELAI - (maintenant - debut)));
            }
            _ => {
                self.survol_depliage = Some((cible, maintenant));
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(DELAI));
            }
        }
        None
    }

    /// La colonne des comptes (proposition retenue le 2026-09-22) : une carte
    /// par compte, ses dossiers système en tuiles, les autres en arbre repliable,
    /// les sous-dossiers d'INBOX remontés au premier niveau.
    fn panneau_comptes(&mut self, ui: &mut egui::Ui) {
        let sombre = ui.visuals().dark_mode;
        if let Some(e) = &self.erreur_comptes {
            message(ui, Role::Erreur, sombre, e);
        }
        if self.comptes.is_empty() && self.erreur_comptes.is_none() {
            ui.label(format!("Aucun compte. Décrivez-les dans {}", crate::comptes::chemin().display()));
        }
        let mut act = Actions::default();
        let mut basculer_compte: Option<String> = None;
        let mut basculer_dossier: Option<(String, String)> = None;
        let mut basculer_domaine: Option<String> = None;
        let mut unifier: Option<(String, Vec<(String, String)>)> = None;
        // Toute la largeur de la colonne : sinon la zone se réduit à son contenu et
        // sa barre de défilement tombe au milieu du panneau.
        egui::ScrollArea::vertical().id_salt("dossiers").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            // Une carte par domaine : un seul compte, la carte du compte ; plusieurs,
            // une ligne par compte, chacune dépliable sur ses dossiers.
            let visibles: Vec<&Compte> = ordre_par_domaine(&self.comptes).into_iter().map(|i| &self.comptes[i]).filter(|c| self.compte_visible(&c.nom)).collect();
            let mut groupes: Vec<(&str, Vec<&Compte>)> = Vec::new();
            for c in visibles {
                match groupes.last_mut() {
                    Some((d, cs)) if d.eq_ignore_ascii_case(domaine(&c.email)) => cs.push(c),
                    _ => groupes.push((domaine(&c.email), vec![c])),
                }
            }
            for (dom, cs) in groupes {
                let fond_carte = if sombre { apparence::BRUME.sombre } else { egui::Color32::WHITE };
                egui::Frame::new()
                    .fill(fond_carte)
                    .stroke(egui::Stroke::new(1.0, apparence::TRAIT.de(sombre)))
                    .corner_radius(14.0)
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if let [c] = cs[..] {
                            let ouvert = self.comptes_ouverts.get(&c.nom).copied().unwrap_or(c.defaut);
                            if self.entete_compte(ui, c, self.couleur_compte(&c.nom), ouvert, sombre, Some(&self.titre_domaine(dom))) {
                                basculer_compte = Some(c.nom.clone());
                            }
                            if ouvert {
                                if let Some(d) = self.contenu_compte(ui, c, sombre, &mut act) {
                                    basculer_dossier = Some((c.nom.clone(), d));
                                }
                            }
                            return;
                        }
                        let ouvert_dom = self.domaines_ouverts.get(dom).copied().unwrap_or(true);
                        if self.entete_domaine(ui, dom, &cs, ouvert_dom, sombre) {
                            basculer_domaine = Some(dom.to_string());
                        }
                        // Les trois tuiles du domaine, comptes additionnés : pliée
                        // ou dépliée, au-dessus des comptes.
                        if let Some(u) = self.tuiles_domaine(ui, dom, &cs, sombre) {
                            unifier = Some(u);
                        }
                        if !ouvert_dom {
                            return;
                        }
                        for c in cs {
                            let ouvert = self.comptes_ouverts.get(&c.nom).copied().unwrap_or(c.defaut);
                            if self.ligne_compte(ui, c, ouvert, sombre) {
                                basculer_compte = Some(c.nom.clone());
                            }
                            if ouvert {
                                ui.indent(("compte", &c.nom), |ui| {
                                    if let Some(d) = self.contenu_compte(ui, c, sombre, &mut act) {
                                        basculer_dossier = Some((c.nom.clone(), d));
                                    }
                                });
                            }
                        }
                    });
            }
            // Les dossiers locaux : sur ce poste seulement, sans serveur.
            let local = crate::cache::LOCAL;
            let ouvert = self.comptes_ouverts.get(local).copied().unwrap_or(false);
            let fond_carte = if sombre { apparence::BRUME.sombre } else { egui::Color32::WHITE };
            egui::Frame::new()
                .fill(fond_carte)
                .stroke(egui::Stroke::new(1.0, apparence::TRAIT.de(sombre)))
                .corner_radius(14.0)
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let teinte = couleur(Role::Discret, sombre);
                    let ligne = ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::hover());
                        ui.painter().circle_filled(r.center(), r.width() / 2.0, teinte);
                        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "LO", apparence::police_grasse(12.0), apparence::texte_sur(teinte));
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.label(egui::RichText::new("Local").gras().color(teinte));
                            ui.label(egui::RichText::new("sur ce poste, hors serveur").small().color(teinte));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(egui::RichText::new(if ouvert { "⏷" } else { "⏵" }).color(teinte));
                        });
                    });
                    survol_glisse(ui, ligne.response.rect, ouvert, Depliable::Compte(local.to_string()));
                    let r = ui
                        .interact(ligne.response.rect, egui::Id::new("carte_local"), egui::Sense::click())
                        .on_hover_text("Dossiers locaux : sur ce poste seulement, jamais envoyés au serveur");
                    if r.clicked() {
                        basculer_compte = Some(local.to_string());
                        if !self.dossiers.contains_key(local) {
                            act.charger = Some(local.to_string());
                        }
                    }
                    if !ouvert {
                        return;
                    }
                    if let Some(e) = self.erreurs.get(local) {
                        message(ui, Role::Erreur, sombre, egui::RichText::new(e).small());
                    }
                    let Some(ds) = self.dossiers.get(local) else {
                        if !self.dossiers_demandes.contains(local) {
                            act.charger = Some(local.to_string());
                        }
                        ui.spinner();
                        return;
                    };
                    self.tuiles_systeme(ui, local, ds, sombre, &mut act);
                    if let Some(d) = self.arbre_dossiers(ui, local, ds, sombre, &mut act) {
                        basculer_dossier = Some((local.to_string(), d));
                    }
                    let nouveau = egui::Button::new(egui::RichText::new("+ Nouveau dossier").color(couleur(Role::Accent, sombre))).frame(false);
                    if ui.add(nouveau).clicked() {
                        act.dialogue = Some(DialogueDossier::Creer { compte: local.to_string(), parent: String::new(), delimiteur: "/".into(), nom: String::new() });
                    }
                });
        });
        match self.deplier_au_survol(ui.ctx()) {
            Some(Depliable::Domaine(d)) => {
                self.domaines_ouverts.insert(d, true);
            }
            Some(Depliable::Compte(c)) => {
                if !self.dossiers.contains_key(&c) {
                    act.charger = Some(c.clone());
                }
                self.comptes_ouverts.insert(c, true);
            }
            Some(Depliable::Dossier(c, d)) => {
                self.dossiers_ouverts.insert((c, d));
            }
            None => {}
        }
        if let Some((titre, dossiers)) = unifier {
            self.quitter_pages();
            self.ouvert = None;
            self.recherche_en_cours = true;
            self.envoyer(Ordre::Unifier { titre, dossiers });
        }
        if let Some(d) = basculer_domaine {
            self.quitter_pages();
            let e = self.domaines_ouverts.entry(d).or_insert(true);
            *e = !*e;
        }
        if let Some(c) = basculer_compte {
            if !self.dossiers.contains_key(&c) {
                act.charger = Some(c.clone());
            }
            self.quitter_pages();
            // Cliquer un compte ferme aussi la vue Nouveaux / Recherche.
            self.resultats = None;
            let defaut = self.comptes.iter().find(|x| x.nom == c).is_some_and(|x| x.defaut);
            let e = self.comptes_ouverts.entry(c).or_insert(defaut);
            *e = !*e;
        }
        if let Some(k) = basculer_dossier {
            if !self.dossiers_ouverts.remove(&k) {
                self.dossiers_ouverts.insert(k);
            }
        }
        if let Some(c) = act.charger {
            self.dossiers_demandes.insert(c.clone());
            self.envoyer(Ordre::Dossiers { compte: c });
        }
        if act.dialogue.is_some() {
            self.dialogue = act.dialogue;
        }
        if let Some((source, vers_compte, vers_dossier)) = act.depot {
            if !(source.compte == vers_compte && source.dossier == vers_dossier && source.autres.is_empty()) {
                // Plusieurs dossiers d'origine : la sélection seule, pas de règle.
                let identiques = source.uids.first().filter(|_| source.autres.is_empty()).and_then(|u| crate::cache::identiques(&source.compte, &source.dossier, *u));
let termes = identiques.as_ref().map(|i| crate::cache::sujet_nu(&i.1).replace(',', " ")).unwrap_or_default();
                self.dialogue = Some(DialogueDossier::Deplacer { source, vers_compte, vers_dossier, identiques, portee: Portee::Selection, regle: true, termes, tous: false });
            }
        }
        if let Some((c, d)) = act.ouvrir {
            self.ouvrir(c, d);
        }
    }

    /// Le contenu d'un compte déplié : état de la connexion, tuiles et arbre.
    /// Rend le dossier dont le chevron a été cliqué.
    fn contenu_compte(&self, ui: &mut egui::Ui, c: &Compte, sombre: bool, act: &mut Actions) -> Option<String> {
        if let Some((m, _)) = self.hors_ligne.get(&c.nom) {
            // Pastille jaune (la charte ne met pas de jaune en texte) et cause
            // lisible ; le message complet dans l'info-bulle, et à copier : une
            // info-bulle ne se sélectionne pas.
            ui.horizontal(|ui| {
                apparence::rond(ui, couleur(Role::Attention, sombre));
                ui.add(egui::Label::new(egui::RichText::new(format!("hors ligne : {} — lecture du cache", cause_hors_ligne(m))).small()).selectable(true))
                    .on_hover_text(m);
                if ui.small_button("Copier").on_hover_text("Copier la réponse complète du serveur").clicked() {
                    ui.ctx().copy_text(m.clone());
                }
            });
        } else if let Some(e) = self.synchro.get(&c.nom) {
            ui.label(egui::RichText::new(format!("⟳ {e}")).small().color(couleur(Role::Info, sombre)));
        }
        if let Some(e) = self.erreurs.get(&c.nom) {
            message(ui, Role::Erreur, sombre, egui::RichText::new(e).small());
        }
        let Some(ds) = self.dossiers.get(&c.nom) else {
            // Déplié sans ses dossiers (ouvert d'office au lancement) : on les
            // demande, une seule fois.
            if !self.dossiers_demandes.contains(&c.nom) {
                act.charger = Some(c.nom.clone());
            }
            ui.spinner();
            return None;
        };
        self.tuiles_systeme(ui, &c.nom, ds, sombre, act);
        self.arbre_dossiers(ui, &c.nom, ds, sombre, act)
    }

    /// L'en-tête d'une carte de domaine : pastille du domaine et ses non-lus,
    /// nombre de comptes. Rend `true` au clic (plier / déplier).
    fn entete_domaine(&self, ui: &mut egui::Ui, dom: &str, cs: &[&Compte], ouvert: bool, sombre: bool) -> bool {
        let teinte = self.couleur_domaine(dom, sombre);
        let titre = self.titre_domaine(dom);
        let non_lus: u32 = cs.iter().map(|c| self.non_lus_sous(&c.nom, None)).sum();
        let ligne = ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::hover());
            self.avatar_domaine(ui, r, dom, &titre, teinte);
            apparence::badge_sur(ui, r, non_lus, sombre);
            // Carte pliée : le triangle signale qu'un de ses comptes ne se connecte plus.
            if cs.iter().any(|c| self.echec_connexion(&c.nom).is_some()) {
                apparence::danger_sur(ui, r, sombre);
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(egui::RichText::new(&titre).gras().color(teinte));
                let sous = format!("{} comptes · {non_lus} non lu(s)", cs.len());
                let sous = if titre.starts_with('@') { sous } else { format!("@{dom} · {sous}") };
                ui.label(egui::RichText::new(sous).small().color(couleur(Role::Discret, sombre)));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(egui::RichText::new(if ouvert { "⏷" } else { "⏵" }).color(couleur(Role::Discret, sombre)));
            });
        });
        survol_glisse(ui, ligne.response.rect, ouvert, Depliable::Domaine(dom.to_string()));
        ui.interact(ligne.response.rect, egui::Id::new(("carte_domaine", dom)), egui::Sense::click()).clicked()
    }

    /// La pastille d'un domaine : son logo en vignette s'il en a un, sinon ses
    /// deux caractères d'avatar, sinon les initiales de son titre.
    fn avatar_domaine(&self, ui: &mut egui::Ui, r: egui::Rect, dom: &str, titre: &str, teinte: egui::Color32) {
        let reglage = self.domaines.iter().find(|d| d.nom.eq_ignore_ascii_case(dom));
        if let Some(fichier) = reglage.and_then(|d| d.logo.as_deref()) {
            let cle = egui::Id::new(("logo", dom, self.generation_logos));
            let texture = ui.ctx().data(|d| d.get_temp::<Option<egui::TextureHandle>>(cle)).unwrap_or_else(|| {
                let t = image::open(crate::comptes::dossier_logos().join(fichier)).ok().map(|i| {
                    let rgba = i.to_rgba8();
                    let taille = [rgba.width() as usize, rgba.height() as usize];
                    ui.ctx().load_texture(format!("logo-{dom}"), egui::ColorImage::from_rgba_unmultiplied(taille, &rgba), egui::TextureOptions::LINEAR)
                });
                ui.ctx().data_mut(|d| d.insert_temp(cle, t.clone()));
                t
            });
            if let Some(t) = texture {
                // Fond blanc : un logo transparent reste lisible en thème sombre.
                ui.painter().circle_filled(r.center(), r.width() / 2.0, egui::Color32::WHITE);
                ui.put(r, egui::Image::new(&t).fit_to_exact_size(r.size()).corner_radius(r.width() / 2.0));
                return;
            }
        }
        ui.painter().circle_filled(r.center(), r.width() / 2.0, teinte);
        let initiales: String = match reglage.map(|d| d.avatar.trim()).filter(|a| !a.is_empty()) {
            Some(a) => a.to_string(),
            None => titre.trim_start_matches('@').chars().take_while(|x| *x != '.').filter(|x| x.is_alphanumeric()).take(2).collect::<String>().to_uppercase(),
        };
        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, initiales, apparence::police_grasse(12.0), apparence::texte_sur(teinte));
    }

    /// Un compte dans une carte de domaine : chevron, pastille et ses non-lus,
    /// partie avant l'@, occupation. Rend `true` au clic (plier / déplier).
    fn ligne_compte(&self, ui: &mut egui::Ui, c: &Compte, ouvert: bool, sombre: bool) -> bool {
        let teinte = self.couleur_compte(&c.nom);
        let infos = self.infos_compte(&c.nom);
        let non_lus = self.non_lus_sous(&c.nom, None);
        let fond = if ouvert { apparence::BRUME.de(sombre) } else { egui::Color32::TRANSPARENT };
        let cadre = egui::Frame::new().fill(fond).corner_radius(8.0).inner_margin(egui::Margin::symmetric(4, 4)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(if ouvert { "⏷" } else { "⏵" }).small().color(couleur(Role::Discret, sombre)));
                let (r, _) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::hover());
                ui.painter().rect_filled(r, 6.0, teinte);
                ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, initiales_adresse(&c.email), apparence::police_grasse(10.0), apparence::texte_sur(teinte));
                apparence::badge_sur(ui, r, non_lus, sombre);
                if self.echec_connexion(&c.nom).is_some() {
                    apparence::danger_sur(ui, r, sombre);
                }
                ui.add_space(4.0);
                let nom = egui::RichText::new(locale(&c.email));
                // Tronqué : l'occupation garde sa place à droite.
                let largeur = infos.as_ref().map_or(0.0, |(_, _, part, taille, _)| largeur_occupation(ui, *part, taille));
                let place = (ui.available_width() - largeur - 8.0).max(24.0);
                ui.scope(|ui| {
                    ui.set_max_width(place);
                    ui.add(egui::Label::new(if non_lus > 0 { nom.gras() } else { nom }).truncate());
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some((_, _, part, taille, _)) = &infos {
                        occupation(ui, *part, taille, teinte, sombre);
                    }
                });
            });
        });
        survol_glisse(ui, cadre.response.rect, ouvert, Depliable::Compte(c.nom.clone()));
        let r = ui.interact(cadre.response.rect, egui::Id::new(("ligne_compte", &c.nom)), egui::Sense::click());
        let bulle = match &infos {
            Some((.., bulle)) => format!("{} — {bulle}", c.email),
            None => c.email.clone(),
        };
        let r = match self.echec_connexion(&c.nom) {
            Some(m) => r.on_hover_text(format!("⚠ connexion impossible : {}\n{m}\n\n{bulle}", cause_hors_ligne(m))),
            None => r.on_hover_text(bulle),
        };
        r.clicked()
    }

    /// L'en-tête d'une carte de compte : pastille d'initiales, nom et compteur,
    /// anneau de quota. Rend `true` au clic (ouvrir / fermer la carte).
    /// `domaine` : la carte est celle d'un domaine d'un seul compte, titrée par
    /// lui (`@exemple.net`), le compte en sous-titre.
    fn entete_compte(&self, ui: &mut egui::Ui, c: &Compte, teinte: egui::Color32, ouvert: bool, sombre: bool, domaine_seul: Option<&str>) -> bool {
        let infos = self.infos_compte(&c.nom);
        let mut danger: Option<String> = None;
        let ligne = ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::hover());
            let dom = domaine(&c.email);
            let personnalise = self.domaines.iter().any(|d| d.nom.eq_ignore_ascii_case(dom) && (d.logo.is_some() || !d.avatar.trim().is_empty()));
            match domaine_seul {
                // Carte d'un domaine à un compte : la pastille du domaine, s'il en a une.
                Some(titre) if personnalise => self.avatar_domaine(ui, r, dom, titre, teinte),
                _ => {
                    ui.painter().circle_filled(r.center(), r.width() / 2.0, teinte);
                    let initiales = match domaine_seul {
                        Some(_) => initiales_adresse(&c.email),
                        None => c.nom.chars().filter(|x| x.is_alphanumeric()).take(2).collect::<String>().to_uppercase(),
                    };
                    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, initiales, apparence::police_grasse(12.0), apparence::texte_sur(teinte));
                }
            }
            apparence::badge_sur(ui, r, self.non_lus_sous(&c.nom, None), sombre);
            if let Some(m) = self.echec_connexion(&c.nom) {
                apparence::danger_sur(ui, r, sombre);
                danger = Some(m.to_string());
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                // Tronqué : l'occupation et le chevron gardent leur place à droite.
                let largeur = infos.as_ref().map_or(0.0, |(_, _, part, taille, _)| largeur_occupation(ui, *part, taille));
                ui.set_max_width((ui.available_width() - largeur - 28.0).max(24.0));
                ui.add(egui::Label::new(egui::RichText::new(domaine_seul.unwrap_or(&c.nom)).gras().color(teinte)).truncate());
                let compteur = match &infos {
                    Some((nl, t, ..)) => format!("{nl}/{t}"),
                    None => c.email.clone(),
                };
                let sous = match domaine_seul {
                    Some(_) => format!("{} · {compteur}", locale(&c.email)),
                    None => compteur,
                };
                ui.add(egui::Label::new(egui::RichText::new(sous).small().color(couleur(Role::Discret, sombre))).truncate());
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(egui::RichText::new(if ouvert { "⏷" } else { "⏵" }).color(couleur(Role::Discret, sombre)));
                if let Some((_, _, part, taille, _)) = &infos {
                    occupation(ui, *part, taille, teinte, sombre);
                }
            });
        });
        survol_glisse(ui, ligne.response.rect, ouvert, Depliable::Compte(c.nom.clone()));
        let r = ui.interact(ligne.response.rect, egui::Id::new(("carte_compte", &c.nom)), egui::Sense::click());
        let bulle = match &infos {
            Some((.., bulle)) => bulle.clone(),
            None => c.email.clone(),
        };
        let r = match danger {
            Some(m) => r.on_hover_text(format!("⚠ connexion impossible : {}\n{m}\n\n{bulle}", cause_hors_ligne(&m))),
            None => r.on_hover_text(bulle),
        };
        r.clicked()
    }

    /// Le motif d'un compte qui a raté au moins [`ECHECS_DANGER`] connexions de suite.
    fn echec_connexion(&self, compte: &str) -> Option<&str> {
        self.hors_ligne.get(compte).filter(|(_, n)| *n >= ECHECS_DANGER).map(|(m, _)| m.as_str())
    }

    /// Les dossiers les plus ouverts d'un compte en tuiles, sur une rangée :
    /// Réception, Envoyés, Spam. Brouillons et Corbeille vont dans l'arbre.
    fn tuiles_systeme(&self, ui: &mut egui::Ui, compte: &str, ds: &[Dossier], sombre: bool, act: &mut Actions) {
        let tuiles = dossiers_en_tuiles(ds);
        for rangee in tuiles.chunks(3) {
            ui.columns(3, |cols| {
                for (col, d) in cols.iter_mut().zip(rangee) {
                    let (icone, nom) = match d.role {
                        Some("inbox") => ("📥", "Réception".to_string()),
                        Some("sent") => ("📤", "Envoyés".to_string()),
                        Some("drafts") => ("✏", "Brouillons".to_string()),
                        Some("trash") => ("🗑", "Corbeille".to_string()),
                        _ => ("🚫", "Spam".to_string()),
                    };
                    let important = self.compteurs.get(&(compte.to_string(), d.nom.clone())).is_some_and(|v| v.3 > 0);
                    let rouge = matches!(d.role, Some("junk") | Some("trash")) || important;
                    let teinte = if rouge { couleur(Role::Alerte, sombre) } else { couleur(Role::Info, sombre) };
                    let choisi = self.est_ouvert(compte, &d.nom);
                    let fond = if choisi { couleur(Role::Accent, sombre).gamma_multiply(0.18) } else { apparence::SURFACE.de(sombre) };
                    let cadre = egui::Frame::new()
                        .fill(fond)
                        .stroke(egui::Stroke::new(1.0, if choisi { couleur(Role::Accent, sombre) } else { apparence::BRUME.de(sombre) }))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(4, 6))
                        .show(col, |ui| {
                            ui.set_width(ui.available_width());
                            ui.vertical_centered(|ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.label(egui::RichText::new(icone).size(18.0).color(teinte));
                                ui.label(egui::RichText::new(nom).small().gras().color(teinte));
                                if let Some(&(nl, t, ..)) = self.compteurs.get(&(compte.to_string(), d.nom.clone())) {
                                    let compte_pour_badge = !matches!(d.role, Some("sent" | "drafts" | "trash" | "junk"));
                                    ui.horizontal(|ui| {
                                        let texte = if nl > 0 && !compte_pour_badge { format!("{nl}/{t}") } else { t.to_string() };
                                        ui.label(egui::RichText::new(texte).small().color(couleur(Role::Discret, sombre)));
                                        if compte_pour_badge {
                                            apparence::badge(ui, nl, sombre);
                                        }
                                    });
                                }
                            });
                        });
                    let r = col.interact(cadre.response.rect, egui::Id::new(("tuile", compte, &d.nom)), egui::Sense::click());
                    self.interactions_dossier(col, &r, compte, d, sombre, act);
                }
            });
        }
    }

    /// Les tuiles d'un domaine plié : Réception, Envoyés, Spam, chacune
    /// additionnant les comptes du domaine. Rend la liste unifiée demandée.
    fn tuiles_domaine(&self, ui: &mut egui::Ui, dom: &str, cs: &[&Compte], sombre: bool) -> Option<(String, Vec<(String, String)>)> {
        let mut demande = None;
        ui.columns(3, |cols| {
            for (col, (role, icone, nom)) in cols.iter_mut().zip([("inbox", "📥", "Réception"), ("sent", "📤", "Envoyés"), ("junk", "🚫", "Spam")]) {
                let dossiers: Vec<(String, String)> = cs
                    .iter()
                    .filter_map(|c| {
                        let ds = self.arbre(&c.nom)?;
                        let d = dossiers_en_tuiles(ds).into_iter().find(|d| d.role == Some(role))?;
                        Some((c.nom.clone(), d.nom.clone()))
                    })
                    .collect();
                let (nl, total) = dossiers.iter().filter_map(|k| self.compteurs.get(k)).fold((0u32, 0u32), |(a, b), v| (a + v.0, b + v.1));
                let teinte = if role == "junk" { couleur(Role::Alerte, sombre) } else { couleur(Role::Info, sombre) };
                let cadre = egui::Frame::new()
                    .fill(apparence::SURFACE.de(sombre))
                    .stroke(egui::Stroke::new(1.0, apparence::BRUME.de(sombre)))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::symmetric(4, 6))
                    .show(col, |ui| {
                        ui.set_width(ui.available_width());
                        ui.vertical_centered(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.label(egui::RichText::new(icone).size(18.0).color(teinte));
                            ui.label(egui::RichText::new(nom).small().gras().color(teinte));
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(total.to_string()).small().color(couleur(Role::Discret, sombre)));
                                if role == "inbox" {
                                    apparence::badge(ui, nl, sombre);
                                }
                            });
                        });
                    });
                let r = col
                    .interact(cadre.response.rect, egui::Id::new(("tuile_domaine", dom, role)), egui::Sense::click())
                    .on_hover_text(format!("{nom} de tous les comptes de @{dom}"));
                if r.clicked() && !dossiers.is_empty() {
                    demande = Some((format!("{nom} · {}", self.libelle_domaine(dom)), dossiers));
                }
            }
        });
        demande
    }

    /// Les autres dossiers en arbre repliable. Les sous-dossiers d'INBOX
    /// remontent d'un niveau : INBOX a sa tuile. Rend le dossier dont le
    /// chevron a été cliqué.
    fn arbre_dossiers(&self, ui: &mut egui::Ui, compte: &str, ds: &[Dossier], sombre: bool, act: &mut Actions) -> Option<String> {
        let en_tuile: Vec<&str> = dossiers_en_tuiles(ds).iter().map(|d| d.nom.as_str()).collect();
        let systeme = |d: &Dossier| en_tuile.contains(&d.nom.as_str());
        // Un second dossier de spam (dmarc : INBOX.Junk à côté d'INBOX.spam)
        // ne s'affiche que s'il contient des messages.
        let spam_vide = |d: &Dossier| d.role == Some("junk") && self.compteurs.get(&(compte.to_string(), d.nom.clone())).is_some_and(|c| c.1 == 0);
        let autres: Vec<&Dossier> = ds.iter().filter(|d| d.selectionnable && !systeme(d) && !spam_vide(d)).collect();
        if autres.is_empty() {
            return None;
        }
        let mut chevron = None;
        ui.add_space(2.0);
        ui.label(egui::RichText::new("DOSSIERS").small().gras().color(couleur(Role::Discret, sombre)));
        for d in &autres {
            let delim = d.delimiteur.clone().unwrap_or_else(|| ".".into());
            // Les segments sous INBOX, puis les ancêtres à ouvrir pour que la ligne se voie.
            let relatif = d.nom.strip_prefix(&format!("INBOX{delim}")).unwrap_or(&d.nom);
            let segments: Vec<&str> = relatif.split(delim.as_str()).collect();
            let profondeur = segments.len().saturating_sub(1);
            let prefixe = &d.nom[..d.nom.len() - relatif.len()];
            let visible = (1..segments.len()).all(|i| self.dossiers_ouverts.contains(&(compte.to_string(), format!("{prefixe}{}", segments[..i].join(&delim)))));
            if !visible {
                continue;
            }
            let a_enfants = ds.iter().any(|x| x.nom.starts_with(&format!("{}{delim}", d.nom)));
            let ouvert = self.dossiers_ouverts.contains(&(compte.to_string(), d.nom.clone()));
            let choisi = self.est_ouvert(compte, &d.nom);
            let total = self.compteurs.get(&(compte.to_string(), d.nom.clone())).map(|v| v.1);
            // Un parent porte les non-lus de ses sous-dossiers.
            let nl = self.non_lus_sous(compte, Some(d));
            let importants = self.importants_sous(compte, Some(d));
            let mut rect_chevron = None;
            let cadre = egui::Frame::new()
                .fill(if choisi { apparence::BRUME.de(sombre) } else { egui::Color32::TRANSPARENT })
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(4, 2))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.add_space(16.0 * profondeur as f32);
                        if a_enfants {
                            let b = ui.add(egui::Button::new(egui::RichText::new(if ouvert { "⏷" } else { "⏵" }).color(couleur(Role::Discret, sombre))).frame(false));
                            rect_chevron = Some(b.rect);
                            if b.on_hover_text(if ouvert { "Fermer" } else { "Ouvrir" }).clicked() {
                                chevron = Some(d.nom.clone());
                            }
                        } else {
                            ui.add_space(18.0);
                        }
                        // Brouillons et Corbeille, sortis des tuiles, gardent leur nom et leur icône.
                        let (icone, libelle) = match d.role {
                            Some("drafts") => ("✏", "Brouillons".to_string()),
                            Some("trash") => ("🗑", "Corbeille".to_string()),
                            _ => ("📁", d.libelle()),
                        };
                        ui.label(egui::RichText::new(icone).color(if choisi { couleur(Role::Accent, sombre) } else { couleur(Role::Discret, sombre) }));
                        let nom = egui::RichText::new(libelle);
                        let nom = if nl > 0 { nom.gras() } else { nom };
                        // Rouge : le Spam, et un dossier où attend un mail important non lu.
                        let nom = if d.role == Some("junk") || importants > 0 { nom.color(couleur(Role::Alerte, sombre)) } else { nom };
                        ui.add(egui::Label::new(nom).selectable(false).truncate());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if let Some(t) = total {
                                ui.label(egui::RichText::new(t.to_string()).small().color(couleur(Role::Discret, sombre)));
                            }
                            apparence::badge(ui, nl, sombre);
                        });
                    });
                });
            // Toute la ligne ouvre le dossier (et pas seulement son nom), porte le
            // menu contextuel et reçoit le glisser-déposer. Le chevron garde son
            // rôle : un clic qui tombe dessus ouvre ou ferme la branche.
            let ligne = cadre.response.interact(egui::Sense::click());
            survol_glisse(ui, ligne.rect, ouvert || !a_enfants, Depliable::Dossier(compte.to_string(), d.nom.clone()));
            let sur_chevron = ligne.interact_pointer_pos().zip(rect_chevron).is_some_and(|(p, r)| r.contains(p));
            if sur_chevron {
                if ligne.clicked() {
                    chevron = Some(d.nom.clone());
                }
            } else {
                self.interactions_dossier(ui, &ligne, compte, d, sombre, act);
            }
        }
        chevron
    }

    /// Clic (ouvrir), glisser-déposer (cible) et menu contextuel d'un dossier,
    /// communs aux tuiles et aux lignes de l'arbre.
    fn interactions_dossier(&self, ui: &mut egui::Ui, r: &egui::Response, compte: &str, d: &Dossier, sombre: bool, act: &mut Actions) {
        if r.dnd_hover_payload::<Glisse>().is_some() {
            ui.painter().rect_stroke(r.rect.expand(2.0), 8.0, egui::Stroke::new(2.0, couleur(Role::Accent, sombre)), egui::StrokeKind::Outside);
        }
        if let Some(g) = r.dnd_release_payload::<Glisse>() {
            act.depot = Some(((*g).clone(), compte.to_string(), d.nom.clone()));
        }
        if r.clicked() {
            act.ouvrir = Some((compte.to_string(), d.nom.clone()));
        }
        r.context_menu(|ui| {
            if ui.button("Nouveau sous-dossier…").clicked() {
                act.dialogue = Some(DialogueDossier::Creer {
                    compte: compte.to_string(),
                    parent: d.nom.clone(),
                    delimiteur: d.delimiteur.clone().unwrap_or_else(|| ".".into()),
                    nom: String::new(),
                });
                ui.close();
            }
            // Corbeille et indésirables se vident d'un coup.
            if matches!(d.role, Some("trash") | Some("junk")) && ui.button("Supprimer les messages…").clicked() {
                act.dialogue = Some(DialogueDossier::Vider { compte: compte.to_string(), dossier: d.nom.clone() });
                ui.close();
            }
            // Les dossiers système ne se suppriment pas.
            if ui.add_enabled(d.role.is_none(), egui::Button::new("Supprimer…")).clicked() {
                act.dialogue = Some(DialogueDossier::Supprimer { compte: compte.to_string(), dossier: d.nom.clone(), delimiteur: d.delimiteur.clone() });
                ui.close();
            }
        });
    }

    /// L'écran du verrou : seul affiché tant que le mot de passe n'est pas donné.
    fn ecran_verrou(&mut self, ui: &mut egui::Ui) {
        let sombre = ui.visuals().dark_mode;
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.3);
            ui.heading("Mathis est verrouillé");
            ui.add_space(12.0);
            let r = ui.add(egui::TextEdit::singleline(&mut self.mdp_verrou).password(true).hint_text("mot de passe").desired_width(260.0));
            if !r.has_focus() {
                r.request_focus();
            }
            let entree = ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.add_space(8.0);
            if ui.button("Déverrouiller").clicked() || entree {
                if crate::verrou::ouvre(&self.mdp_verrou) {
                    self.verrouille = false;
                    self.erreur_verrou = None;
                } else {
                    self.erreur_verrou = Some("Mot de passe incorrect".into());
                }
                self.mdp_verrou.clear();
            }
            if let Some(e) = &self.erreur_verrou {
                message(ui, Role::Erreur, sombre, e);
            }
        });
    }

    // ── Liste des messages ──────────────────────────────────────────────────

    fn panneau_liste(&mut self, ui: &mut egui::Ui) {
        let sombre = ui.visuals().dark_mode;
        let Some(o) = self.ouvert.clone() else {
            ui.label("Choisissez un dossier.");
            return;
        };
        let total = self.liste.as_ref().map(|p| p.total).unwrap_or(0);
        let pages = total.div_ceil(PAR_PAGE).max(1);
        // Une ligne : le dossier, écrire, puis la pagination à leur suite.
        let mut ecrire = false;
        let mut page = self.page;
        ui.horizontal(|ui| {
            ui.heading(crate::imap::decoder_mutf7(o.dossier.rsplit(['.', '/']).next().unwrap_or(&o.dossier)));
            ui.label(egui::RichText::new(format!("{total} {}", if total < 2 { "message" } else { "messages" })).color(couleur(Role::Discret, sombre)));
            if self.chargement_liste {
                ui.spinner();
            }
            ecrire = bouton_ecrire(ui, sombre);
            if ui.add_enabled(page > 0, egui::Button::new("‹")).on_hover_text("Page précédente").clicked() {
                page -= 1;
            }
            ui.label(format!("{}/{}", page + 1, pages));
            if ui.add_enabled(page + 1 < pages, egui::Button::new("›")).on_hover_text("Page suivante").clicked() {
                page += 1;
            }
        });
        if page != self.page {
            self.page = page;
            self.recharger();
        }
        if ecrire {
            self.rediger(o.compte.clone(), Brouillon { html: true, ..Default::default() });
        }
        ui.horizontal(|ui| {
            // Loupe et croix dans le champ, comme la recherche de l'AppBar : la
            // croix vide le texte et rend la liste entière du dossier.
            let mut effacer = false;
            egui::Frame::new()
                .fill(ui.visuals().extreme_bg_color)
                .stroke(egui::Stroke::new(1.0, apparence::TRAIT.de(sombre)))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(6, 2))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("🔍").color(couleur(Role::Discret, sombre)));
                        ui.add(egui::TextEdit::singleline(&mut self.filtre.texte).frame(egui::Frame::NONE).hint_text("sujet ou expéditeur").desired_width(160.0));
                        let croix = ui.add_visible(
                            !self.filtre.texte.is_empty(),
                            egui::Button::new(egui::RichText::new("×").color(couleur(Role::Discret, sombre))).frame(false),
                        );
                        effacer = croix.on_hover_text("Effacer et revenir à tout le dossier").clicked();
                    });
                });
            if effacer {
                self.filtre.texte.clear();
                self.resultats = None;
            }
            ui.toggle_value(&mut self.filtre.non_lus, "Non lus");
            ui.toggle_value(&mut self.filtre.suivis, "★ Suivis");
            ui.toggle_value(&mut self.filtre.importants, egui::RichText::new("! Importants").color(couleur(Role::Alerte, sombre))).on_hover_text("Marqués importants par l'expéditeur");
            let (sens, bulle) = if self.prefs.tri_ascendant { ("Date ↑", "Plus anciens d'abord — cliquer pour inverser") } else { ("Date ↓", "Plus récents d'abord — cliquer pour inverser") };
            if ui.button(sens).on_hover_text(bulle).clicked() {
                self.prefs.tri_ascendant = !self.prefs.tri_ascendant;
                self.prefs.enregistrer();
                self.page = 0;
                self.recharger();
            }
        });
        if !self.filtre.texte.trim().is_empty() {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Chercher, texte des messages compris :").small());
                if ui.small_button("dans ce dossier").clicked() {
                    self.envoyer(Ordre::Chercher { compte: o.compte.clone(), dossier: Some(o.dossier.clone()), texte: self.filtre.texte.clone() });
                }
                if ui.small_button("dans tout le compte").clicked() {
                    self.envoyer(Ordre::Chercher { compte: o.compte.clone(), dossier: None, texte: self.filtre.texte.clone() });
                }
            });
        }
        let mut corbeille_groupes: Option<Vec<(String, String, Vec<u32>)>> = None;
        if let Some((compte, texte, r)) = &self.resultats {
            let mut fermer = false;
            ui.horizontal(|ui| {
                message(ui, Role::Info, sombre, format!("{} résultat(s) pour « {texte} » dans {compte}", r.len()));
                fermer = apparence::bouton_fermer(ui).on_hover_text("Fermer la recherche").clicked();
                if !r.is_empty() && self.bouton_corbeille(ui, r.len()) {
                    corbeille_groupes = Some(groupes(r, None));
                }
            });
            if fermer {
                self.resultats = None;
            }
        }
        ui.separator();
        // Un filtre actif porte sur TOUT le dossier : la demande part au cache
        // à chaque changement (frappe, bascule, sens du tri).
        if self.filtre.actif() {
            let demande = (o.compte.clone(), o.dossier.clone(), self.filtre.texte.trim().to_string(), self.filtre.non_lus, self.filtre.suivis, self.filtre.importants, self.prefs.tri_ascendant);
            if self.filtre_demande.as_ref() != Some(&demande) {
                self.jeton_filtre += 1;
                let (compte, dossier, texte, non_lus, suivis, importants, ascendant) = demande.clone();
                self.envoyer(Ordre::Filtrer { compte, dossier, texte, non_lus, suivis, importants, ascendant, jeton: self.jeton_filtre });
                self.filtre_demande = Some(demande);
            }
        } else {
            self.filtre_demande = None;
            self.filtrees = None;
        }
        let Some(page) = &self.liste else { return };
        let enveloppes = self.enveloppes_visibles();
        if self.resultats.is_none() && self.filtre.actif() {
            let texte = match &self.filtrees {
                Some((_, n)) => format!("{n} sur {} du dossier{}", page.total, if *n > 500 { " (500 premiers)" } else { "" }),
                None => "Recherche dans tout le dossier…".into(),
            };
            let n = self.filtrees.as_ref().map(|(e, _)| e.len()).unwrap_or(0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(texte).small().color(couleur(Role::Discret, sombre)));
                if n > 0 && self.bouton_corbeille(ui, n) {
                    corbeille_groupes = self.filtrees.as_ref().map(|(e, _)| groupes(e, Some((&o.compte, &o.dossier))));
                }
            });
        }
        if let Some(g) = corbeille_groupes {
            self.dialogue = Some(DialogueDossier::Corbeille { groupes: g });
        }
        let uid_visible = self.prefs.afficher_uid;
        let mut a_lire: Option<Enveloppe> = None;
        let mut voir_reponse: Option<u32> = None;
        let mut cocher: Option<u32> = None;
        let mut plage: Option<u32> = None;
        let mut geste: Option<(Enveloppe, ActionMessage)> = None;
        let mut groupe: Option<GesteGroupe> = None;
        let teinte_compte = self.couleur_compte(&o.compte);
        egui::ScrollArea::vertical().id_salt("liste").auto_shrink([false, false]).show(ui, |ui| {
            for e in &enveloppes {
                let choisi = self.selection == Some(e.uid) || self.multi.contains(&(o.compte.clone(), o.dossier.clone(), e.uid));
                let fond = if choisi { ui.visuals().selection.bg_fill } else { egui::Color32::TRANSPARENT };
                // Zone de l'icône ↩ : un clic dessus ouvre la réponse au lieu du message.
                let mut icone_reponse: Option<egui::Rect> = None;
                let r = egui::Frame::new()
                    .fill(fond)
                    .inner_margin(egui::Margin::symmetric(6, 4))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let de = rouge_si_important(egui::RichText::new(nom_seul(&e.de)), e.important, sombre);
                            if !e.lu {
                                // La pastille du logo : elle ne marque que le non-lu.
                                apparence::rond(ui, apparence::CIEL.de(sombre));
                            }
                            ui.label(if e.lu { de } else { de.gras() });
                            if let Some(t) = score_communautaire(&self.scores, &e.de) {
                                ui.label(egui::RichText::new("🚫").color(apparence::VIOLET)).on_hover_text(t);
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(egui::RichText::new(&e.date).small().color(couleur(Role::Discret, sombre)));
                                if uid_visible {
                                    ui.label(egui::RichText::new(format!("#{}", e.uid)).small().color(couleur(Role::Discret, sombre)));
                                }
                                pastilles_pieces(ui, &e.pieces, sombre);
                                if e.important {
                                    ui.label(egui::RichText::new("!").strong().color(couleur(Role::Alerte, sombre))).on_hover_text("Marqué important par l'expéditeur");
                                }
                                if e.marque {
                                    ui.colored_label(couleur(Role::Attention, sombre), "★");
                                }
                                if e.repondu {
                                    let r = ui.label(egui::RichText::new("↩").strong().color(couleur(Role::Accent, sombre)));
                                    icone_reponse = Some(r.rect);
                                    r.on_hover_text("Vous avez répondu — cliquer pour voir la réponse");
                                }
                            });
                        });
                        let sujet = egui::RichText::new(&e.sujet).small();
                        let sujet = if e.lu { sujet.color(couleur(Role::Discret, sombre)) } else { sujet };
                        ui.label(rouge_si_important(sujet, e.important, sombre));
                        if let Some(d) = &e.dossier {
                            ui.label(egui::RichText::new(format!("📁 {}", crate::imap::decoder_mutf7(d))).small().color(couleur(Role::Discret, sombre)));
                        }
                    })
                    .response
                    .interact(egui::Sense::click_and_drag());
                if self.defiler_vers_selection && self.selection == Some(e.uid) {
                    r.scroll_to_me(None);
                    self.defiler_vers_selection = false;
                }
                // Glisser une ligne : elle seule, ou toute la sélection si elle en fait partie.
                if r.drag_started() {
                    let cle = (o.compte.clone(), o.dossier.clone(), e.uid);
                    let uids = if self.multi.contains(&cle) {
                        self.multi.iter().filter(|(c, d, _)| *c == o.compte && *d == o.dossier).map(|k| k.2).collect()
                    } else {
                        vec![e.uid]
                    };
                    r.dnd_set_drag_payload(Glisse { compte: o.compte.clone(), dossier: o.dossier.clone(), uids, autres: Vec::new() });
                }
                // Liseré de la couleur du compte, à gauche de chaque message.
                let bord = egui::Rect::from_min_size(r.rect.min, egui::vec2(3.0, r.rect.height()));
                ui.painter().rect_filled(bord, 0.0, teinte_compte);
                // Main au survol de ↩ : l'icône est cliquable, la ligne l'est autrement.
                if icone_reponse.zip(ui.ctx().pointer_hover_pos()).is_some_and(|(z, p)| z.expand(3.0).contains(p)) {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                // Clic droit : les gestes de la barre du message lu.
                r.context_menu(|ui| {
                    // Ligne d'une sélection multiple : le geste vaut pour toute la sélection.
                    if self.multi.len() >= 2 && self.multi.contains(&(o.compte.clone(), o.dossier.clone(), e.uid)) {
                        if let Some(g) = self.menu_groupe(ui) {
                            groupe = Some(g);
                        }
                        return;
                    }
                    let (compte, dossier) = (e.compte.clone().unwrap_or_else(|| o.compte.clone()), e.dossier.clone().unwrap_or_else(|| o.dossier.clone()));
                    if self.hors_ligne.contains_key(&compte) {
                        ui.disable();
                    }
                    for (a, texte) in self.actions_possibles(&compte, &dossier, e) {
                        if ui.button(texte).clicked() {
                            geste = Some((e.clone(), a));
                            ui.close();
                        }
                    }
                });
                let sur_icone = icone_reponse.zip(r.interact_pointer_pos()).is_some_and(|(z, p)| z.expand(3.0).contains(p));
                if r.clicked() && sur_icone {
                    voir_reponse = Some(e.uid);
                } else if r.clicked() {
                    let m = ui.input(|i| i.modifiers);
                    if m.command {
                        cocher = Some(e.uid);
                    } else if m.shift {
                        plage = Some(e.uid);
                    } else {
                        a_lire = Some(e.clone());
                    }
                }
                ui.separator();
            }
        });
        // Ctrl+clic : ajoute ou retire un message ; le message affiché entre
        // d'office dans la sélection, pour qu'un Ctrl+clic en ajoute un second.
        let cles: Vec<Cle> = enveloppes.iter().map(|e| (o.compte.clone(), o.dossier.clone(), e.uid)).collect();
        let cle = |uid: u32| (o.compte.clone(), o.dossier.clone(), uid);
        self.selectionner(cocher.map(cle), plage.map(cle), &cles);
        if let Some(g) = groupe {
            self.geste_groupe(g);
        }
        if let Some(uid) = voir_reponse {
            self.reponse = Some(VueReponse { uid, message: None });
            self.envoyer(Ordre::TrouverReponse { compte: o.compte.clone(), dossier: o.dossier.clone(), uid });
        }
        if let Some(e) = a_lire {
            self.multi.clear();
            self.ancre = Some(cle(e.uid));
            self.ouvrir_message(e);
        }
        // Le geste vise le message affiché : déjà ouvert, il part tout de suite ;
        // sinon le message s'ouvre et le geste part à son arrivée.
        if let Some((e, a)) = geste {
            let (compte, dossier) = (e.compte.clone().unwrap_or_else(|| o.compte.clone()), e.dossier.clone().unwrap_or_else(|| o.dossier.clone()));
            let affiche = self.lecture.as_ref().is_some_and(|l| l.compte == compte && l.dossier == dossier && l.message.uid == e.uid);
            self.multi.clear();
            self.ancre = Some(cle(e.uid));
            if affiche {
                self.appliquer_action(a);
            } else {
                let uid = e.uid;
                self.ouvrir_message(e);
                self.action_differee = Some((uid, a));
            }
        }
    }

    /// Ctrl+clic (`cocher`) et Maj+clic (`plage`), dans une liste dont `ordre`
    /// donne les messages tels qu'ils sont affichés. Le message ouvert entre
    /// d'office dans la sélection, pour qu'un Ctrl+clic en ajoute un second.
    fn selectionner(&mut self, cocher: Option<Cle>, plage: Option<Cle>, ordre: &[Cle]) {
        let ouvert: Option<Cle> = self.lecture.as_ref().map(|l| (l.compte.clone(), l.dossier.clone(), l.message.uid));
        if let Some(c) = cocher {
            if self.multi.is_empty() {
                if let Some(o) = ouvert.clone() {
                    self.multi.insert(o);
                }
            }
            if !self.multi.remove(&c) {
                self.multi.insert(c.clone());
            }
            self.ancre = Some(c);
        }
        if let Some(c) = plage {
            let depart = self.ancre.clone().or(ouvert).unwrap_or_else(|| c.clone());
            if let (Some(i), Some(j)) = (ordre.iter().position(|x| *x == depart), ordre.iter().position(|x| *x == c)) {
                let (a, b) = (i.min(j), i.max(j));
                self.multi.extend(ordre[a..=b].iter().cloned());
            }
        }
    }

    /// Les résultats d'une recherche, tous comptes et dossiers mêlés.
    fn panneau_resultats(&mut self, ui: &mut egui::Ui) {
        let sombre = ui.visuals().dark_mode;
        let Some((compte, texte, r)) = self.resultats.clone() else { return };
        ui.horizontal(|ui| {
            match &self.vue_unifiee {
                Some(t) => ui.heading(t.as_str()),
                None if texte.is_empty() => ui.heading("Nouveaux"),
                None => ui.heading(egui::RichText::new("Recherche").color(apparence::ORANGE)),
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if apparence::bouton_fermer(ui).clicked() {
                    self.resultats = None;
                }
                if !r.is_empty() && self.bouton_corbeille(ui, r.len()) {
                    self.dialogue = Some(DialogueDossier::Corbeille { groupes: groupes(&r, None) });
                }
            });
        });
        let tronque = if r.len() >= 500 { " (500 premiers)" } else { "" };
        let resume = if self.vue_unifiee.is_some() {
            format!("{} message(s), tous les comptes du domaine, du plus récent au plus ancien{tronque}", r.len())
        } else if texte.is_empty() {
            format!("{} message(s) non lu(s) ou reçu(s) depuis la dernière visite — {compte}{tronque}", r.len())
        } else {
            format!("{} résultat(s) pour « {texte} » — {compte}{tronque}", r.len())
        };
        ui.label(egui::RichText::new(resume).color(couleur(Role::Info, sombre)));
        ui.separator();
        let uid_visible = self.prefs.afficher_uid;
        let mut a_lire = None;
        let mut cocher: Option<Cle> = None;
        let mut plage: Option<Cle> = None;
        let mut geste: Option<(Enveloppe, ActionMessage)> = None;
        let mut groupe: Option<GesteGroupe> = None;
        let cle_de = |e: &Enveloppe| (e.compte.clone().unwrap_or_default(), e.dossier.clone().unwrap_or_default(), e.uid);
        egui::ScrollArea::vertical().id_salt("resultats").auto_shrink([false, false]).show(ui, |ui| {
            for e in &r {
                let teinte = self.couleur_compte(e.compte.as_deref().unwrap_or(""));
                let choisi = (self.selection == Some(e.uid) && self.lecture.as_ref().is_some_and(|l| Some(&l.dossier) == e.dossier.as_ref()))
                    || self.multi.contains(&cle_de(e));
                let fond = if choisi { ui.visuals().selection.bg_fill } else { egui::Color32::TRANSPARENT };
                let rep = egui::Frame::new()
                    .fill(fond)
                    .inner_margin(egui::Margin::symmetric(6, 4))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let de = rouge_si_important(egui::RichText::new(nom_seul(&e.de)), e.important, sombre);
                            if !e.lu {
                                apparence::rond(ui, apparence::CIEL.de(sombre));
                            }
                            ui.label(if e.lu { de } else { de.gras() });
                            if let Some(t) = score_communautaire(&self.scores, &e.de) {
                                ui.label(egui::RichText::new("🚫").color(apparence::VIOLET)).on_hover_text(t);
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(egui::RichText::new(&e.date).small().color(couleur(Role::Discret, sombre)));
                                if uid_visible {
                                    ui.label(egui::RichText::new(format!("#{}", e.uid)).small().color(couleur(Role::Discret, sombre)));
                                }
                                pastilles_pieces(ui, &e.pieces, sombre);
                                if e.important {
                                    ui.label(egui::RichText::new("!").strong().color(couleur(Role::Alerte, sombre))).on_hover_text("Marqué important par l'expéditeur");
                                }
                            });
                        });
                        let sujet = egui::RichText::new(&e.sujet).small();
                        let sujet = if e.lu { sujet.color(couleur(Role::Discret, sombre)) } else { sujet };
                        ui.label(rouge_si_important(sujet, e.important, sombre));
                        ui.label(
                            egui::RichText::new(format!(
                                "{} · 📁 {}",
                                e.compte.as_deref().unwrap_or(""),
                                crate::imap::decoder_mutf7(e.dossier.as_deref().unwrap_or(""))
                            ))
                            .small()
                            .color(teinte),
                        );
                    })
                    .response
                    .interact(egui::Sense::click_and_drag());
                // Glisser une ligne : elle seule, ou toute la sélection si elle en fait
                // partie, regroupée par dossier d'origine (le sien d'abord).
                if rep.drag_started() {
                    let cle = cle_de(e);
                    let mut groupes: Vec<(String, String, Vec<u32>)> = Vec::new();
                    let choisis: Vec<Cle> = if self.multi.contains(&cle) { self.multi.iter().cloned().collect() } else { vec![cle.clone()] };
                    for (c, d, u) in std::iter::once(cle).chain(choisis) {
                        match groupes.iter_mut().find(|g| g.0 == c && g.1 == d) {
                            Some(g) if !g.2.contains(&u) => g.2.push(u),
                            Some(_) => {}
                            None => groupes.push((c, d, vec![u])),
                        }
                    }
                    let (compte, dossier, uids) = groupes.remove(0);
                    rep.dnd_set_drag_payload(Glisse { compte, dossier, uids, autres: groupes });
                }
                let bord = egui::Rect::from_min_size(rep.rect.min, egui::vec2(3.0, rep.rect.height()));
                ui.painter().rect_filled(bord, 0.0, teinte);
                // Clic droit : les mêmes gestes que dans la liste d'un dossier.
                rep.context_menu(|ui| {
                    // Ligne d'une sélection multiple : le geste vaut pour toute la sélection.
                    if self.multi.len() >= 2 && self.multi.contains(&cle_de(e)) {
                        if let Some(g) = self.menu_groupe(ui) {
                            groupe = Some(g);
                        }
                        return;
                    }
                    let (compte, dossier, _) = cle_de(e);
                    if self.hors_ligne.contains_key(&compte) {
                        ui.disable();
                    }
                    for (a, texte) in self.actions_possibles(&compte, &dossier, e) {
                        if ui.button(texte).clicked() {
                            geste = Some((e.clone(), a));
                            ui.close();
                        }
                    }
                });
                if rep.clicked() {
                    let m = ui.input(|i| i.modifiers);
                    if m.command {
                        cocher = Some(cle_de(e));
                    } else if m.shift {
                        plage = Some(cle_de(e));
                    } else {
                        a_lire = Some(e.clone());
                    }
                }
                ui.separator();
            }
        });
        let ordre: Vec<Cle> = r.iter().map(cle_de).collect();
        self.selectionner(cocher, plage, &ordre);
        if let Some(g) = groupe {
            self.geste_groupe(g);
        }
        if let Some(e) = a_lire {
            self.multi.clear();
            self.ancre = Some(cle_de(&e));
            if self.ouvert.is_none() {
                self.ouvert = Some(Ouvert { compte: e.compte.clone().unwrap_or_default(), dossier: e.dossier.clone().unwrap_or_default() });
            }
            self.ouvrir_message(e);
        }
        // Le geste vise le message affiché : déjà ouvert, il part tout de suite ;
        // sinon le message s'ouvre et le geste part à son arrivée.
        if let Some((e, a)) = geste {
            let (compte, dossier, uid) = cle_de(&e);
            let affiche = self.lecture.as_ref().is_some_and(|l| l.compte == compte && l.dossier == dossier && l.message.uid == uid);
            self.multi.clear();
            self.ancre = Some(cle_de(&e));
            if affiche {
                self.appliquer_action(a);
            } else {
                if self.ouvert.is_none() {
                    self.ouvert = Some(Ouvert { compte, dossier });
                }
                self.ouvrir_message(e);
                self.action_differee = Some((uid, a));
            }
        }
    }

    fn ouvrir_message(&mut self, e: Enveloppe) {
        let Some(mut o) = self.ouvert.clone() else { return };
        // Un résultat de recherche s'ouvre dans son propre dossier.
        if let (Some(d), Some(c)) = (e.dossier.clone(), e.compte.clone()) {
            o = Ouvert { compte: c, dossier: d };
        }
        self.selection = Some(e.uid);
        self.action_differee = None;
        self.lecture = None;
        self.info = None;
        self.chargement_lecture = true;
        self.maj_enveloppe(&o.compte, &o.dossier, e.uid, |x| x.lu = true);
        self.envoyer(Ordre::Lire { compte: o.compte, dossier: o.dossier, uid: e.uid, marquer_lu: !e.lu });
    }

    /// Reporte un changement d'état d'un message dans la liste du dossier
    /// (s'il est ouvert) et dans les vues Nouveaux / Recherche.
    fn maj_enveloppe(&mut self, compte: &str, dossier: &str, uid: u32, f: impl Fn(&mut Enveloppe)) {
        if self.est_ouvert(compte, dossier) {
            if let Some(e) = self.liste.as_mut().and_then(|p| p.enveloppes.iter_mut().find(|e| e.uid == uid)) {
                f(e);
            }
        }
        if let Some((_, _, r)) = &mut self.resultats {
            r.iter_mut()
                .filter(|e| e.uid == uid && e.compte.as_deref() == Some(compte) && e.dossier.as_deref() == Some(dossier))
                .for_each(&f);
        }
    }

    /// Les enveloppes telles que la liste les montre : résultats d'une
    /// recherche, sinon le filtre appliqué à tout le dossier, sinon la page.
    fn enveloppes_visibles(&self) -> Vec<Enveloppe> {
        if let Some((_, _, r)) = &self.resultats {
            return r.clone();
        }
        if self.filtre.actif() {
            return self.filtrees.as_ref().map(|(e, _)| e.clone()).unwrap_or_default();
        }
        self.liste.as_ref().map(|p| p.enveloppes.clone()).unwrap_or_default()
    }

    /// Les raccourcis clavier. Ignorés quand un champ de saisie a le focus :
    /// taper un « r » dans une recherche ne doit pas ouvrir une réponse.
    fn raccourcis(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};
        let presse = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        // Corbeille : Suppr, ou ⌘⌫ sur un clavier Mac qui n'a pas de Suppr
        // (fn+⌫ est souvent pris par la dictée).
        let suppr = || presse(Modifiers::NONE, Key::Delete) || presse(Modifiers::COMMAND, Key::Backspace);
        if presse(Modifiers::NONE, Key::Escape) {
            if self.apercu.take().is_none()
                && self.dialogue.take().is_none()
                && !std::mem::take(&mut self.aide)
                && std::mem::take(&mut self.multi).is_empty()
                && self.resultats.take().is_none()
            {
                // Une rédaction réduite n'est pas au premier plan : Échap ne l'efface pas.
                let visible = self.redaction.as_ref().is_some_and(|r| !r.reduite);
                if self.parametres.edite.take().is_none() && !(visible && self.abandonner_redaction()) {
                    self.parametres.ouvert = false;
                    self.spam.ouvert = false;
                }
            }
            return;
        }
        if ctx.egui_wants_keyboard_input() || self.dialogue.is_some() || self.apercu.is_some() {
            return;
        }
        if presse(Modifiers::COMMAND, Key::N) {
            if let Some(c) = self.ouvert.as_ref().map(|o| o.compte.clone()).or_else(|| self.comptes.first().map(|c| c.nom.clone())) {
                self.rediger(c, Brouillon { html: true, ..Default::default() });
            }
            return;
        }
        // Réduite, la rédaction laisse le clavier à la boîte.
        if self.redaction.as_ref().is_some_and(|r| !r.reduite) || self.parametres.ouvert || self.spam.ouvert {
            return;
        }
        if self.multi.len() >= 2 {
            if suppr() {
                self.actions_groupees("corbeille", None);
            }
            return;
        }
        if presse(Modifiers::NONE, Key::F5) {
            self.actualiser();
        }
        let bas = presse(Modifiers::NONE, Key::ArrowDown);
        let haut = presse(Modifiers::NONE, Key::ArrowUp);
        if bas || haut {
            let visibles = self.enveloppes_visibles();
            let rang = self.selection.and_then(|u| visibles.iter().position(|e| e.uid == u));
            let cible = match (rang, bas) {
                (None, _) => visibles.first(),
                (Some(i), true) => visibles.get(i + 1),
                (Some(i), false) => i.checked_sub(1).and_then(|j| visibles.get(j)),
            };
            if let Some(e) = cible.cloned() {
                self.ouvrir_message(e);
                self.defiler_vers_selection = true;
            }
        }
        // Suppr vaut aussi pendant le chargement du message sélectionné : en
        // rafale, le suivant n'a pas toujours fini d'arriver.
        if self.lecture.is_none() && suppr() {
            let e = self.selection.and_then(|u| self.enveloppes_visibles().into_iter().find(|e| e.uid == u));
            if let (Some(e), Some(o)) = (e, self.ouvert.clone()) {
                self.jeter_et_ouvrir_suivant(e.compte.unwrap_or(o.compte), e.dossier.unwrap_or(o.dossier), e.uid);
            }
            return;
        }
        // Le reste n'a de sens qu'avec un message affiché.
        let Some(uid) = self.lecture.as_ref().map(|l| l.message.uid) else { return };
        let suivi = self.liste.as_ref().and_then(|p| p.enveloppes.iter().find(|e| e.uid == uid)).is_some_and(|e| e.marque);
        let action = if presse(Modifiers::SHIFT, Key::R) {
            Some(ActionMessage::RepondreTous)
        } else if presse(Modifiers::NONE, Key::R) {
            Some(ActionMessage::Repondre)
        } else if presse(Modifiers::NONE, Key::F) {
            Some(ActionMessage::Transferer)
        } else if presse(Modifiers::NONE, Key::U) {
            Some(ActionMessage::MarquerLu(false))
        } else if presse(Modifiers::NONE, Key::S) {
            Some(ActionMessage::Suivre(!suivi))
        } else if suppr() {
            Some(ActionMessage::Corbeille)
        } else {
            None
        };
        if let Some(a) = action {
            self.appliquer_action(a);
        }
    }

    /// Applique un geste au message affiché (`self.lecture`).
    fn appliquer_action(&mut self, a: ActionMessage) {
        let Some(l) = &self.lecture else { return };
        let (compte, dossier, uid) = (l.compte.clone(), l.dossier.clone(), l.message.uid);
        let moi = self.comptes.iter().find(|c| c.nom == compte).map(|c| c.email.clone()).unwrap_or_default();
        match a {
            ActionMessage::Modifier => {
                let b = Brouillon::depuis_message(&l.message);
                if let Some(r) = if self.rediger(compte, b) { self.redaction.as_mut() } else { None } {
                    r.remplace = Some((dossier, uid));
                }
            }
            ActionMessage::Repondre | ActionMessage::RepondreTous => {
                let b = Brouillon::reponse(&l.message, matches!(a, ActionMessage::RepondreTous), &moi);
                let detourne = crate::securite::reponse_detournee(&l.message.de, &l.message.repondre_a);
                if let Some(r) = if self.rediger(compte, b) { self.redaction.as_mut() } else { None } {
                    r.focus_corps = true;
                    r.detourne = detourne;
                }
            }
            ActionMessage::Transferer => {
                let b = Brouillon::transfert(&l.message);
                if let Some(r) = if self.rediger(compte, b) { self.redaction.as_mut() } else { None } {
                    r.focus_corps = true;
                }
            }
            ActionMessage::MarquerLu(lu) => {
                self.maj_enveloppe(&compte, &dossier, uid, |e| e.lu = lu);
                self.envoyer(Ordre::MarquerLu { compte, dossier, uid, lu });
            }
            ActionMessage::Suivre(suivi) => {
                self.maj_enveloppe(&compte, &dossier, uid, |e| e.marque = suivi);
                self.envoyer(Ordre::Suivi { compte, dossier, uid, suivi });
            }
            ActionMessage::Confiance => {
                self.faire_confiance();
                self.charger_images_de_la_lecture(true);
            }
            ActionMessage::Corbeille => self.jeter_et_ouvrir_suivant(compte, dossier, uid),
            // Faire confiance à l'expéditeur, et le message revient en Réception.
            ActionMessage::PasUnSpam => {
                self.faire_confiance();
                self.charger_images_de_la_lecture(true);
                self.envoyer(Ordre::Deplacer { compte, dossier, uid, vers: "INBOX".to_string() });
            }
            ActionMessage::Spam => {
                match crate::spam::dossiers_spam(self.arbre(&compte).map(|v| v.as_slice()).unwrap_or_default()).1 {
                    // Déjà en quarantaine : le blocage et le signalement valent
                    // quand même, seul le déplacement est sauté.
                    Some(q) => {
                        let expediteur = l.message.de.clone();
                        let message = Box::new(l.message.clone());
                        self.envoyer(Ordre::ChercherAbus { compte: compte.clone(), message: message.clone() });
                        self.dialogue = Some(DialogueDossier::Spam { message, abus: None, compte, dossier, uid, expediteur, quarantaine: q, domaine: false, cibles: None, confirmer: false });
                    }
                    None => self.info = Some("Aucun dossier de spam connu pour ce compte".to_string()),
                }
            }
            ActionMessage::Desabonner => {
                if let Some(desabonnement) = l.desabonnement.clone() {
                    let quarantaine = crate::spam::dossiers_spam(self.arbre(&compte).map(|v| v.as_slice()).unwrap_or_default()).1;
                    let expediteur = l.message.de.clone();
                    self.dialogue = Some(DialogueDossier::Desabonner { compte, dossier, uid, expediteur, desabonnement, quarantaine });
                }
            }

        }
    }

    /// Clic droit sur une ligne de la sélection multiple : les
    /// gestes groupés, appliqués ensuite par `geste_groupe`.
    fn menu_groupe(&self, ui: &mut egui::Ui) -> Option<GesteGroupe> {
        let comptes: std::collections::BTreeSet<&String> = self.multi.iter().map(|k| &k.0).collect();
        if comptes.iter().any(|c| self.hors_ligne.contains_key(*c)) {
            ui.disable();
        }
        // Déplacer et créer une règle visent un dossier d'UN compte.
        let seul_compte = (comptes.len() == 1).then(|| comptes.iter().next().map(|c| c.to_string())).flatten();
        ui.label(egui::RichText::new(format!("{} messages sélectionnés", self.multi.len())).strong());
        ui.separator();
        let mut g = None;
        if ui.add_enabled(comptes.iter().all(|c| self.corbeille(c).is_some()), egui::Button::new("🗑  Mettre à la corbeille (Suppr)")).clicked() {
            g = Some(GesteGroupe::Simple("corbeille"));
        }
        if let Some(c) = &seul_compte {
            ui.menu_button("📁  Déplacer vers…", |ui| {
                egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
                    for d in self.arbre(c).into_iter().flatten().filter(|d| d.selectionnable) {
                        if ui.button(crate::imap::decoder_mutf7(&d.nom)).clicked() {
                            g = Some(GesteGroupe::Deplacer(d.nom.clone()));
                        }
                    }
                });
            });
        }
        ui.separator();
        for (a, texte) in [("lu", "👁  Marquer lus"), ("non_lu", "👁  Marquer non lus"), ("suivi", "☆  Suivre"), ("non_suivi", "★  Ne plus suivre")] {
            if ui.button(texte).clicked() {
                g = Some(GesteGroupe::Simple(a));
            }
        }
        ui.separator();
        if ui.button("↪  Transférer en pièces jointes (.eml)").clicked() {
            g = Some(GesteGroupe::Transferer);
        }
        if seul_compte.is_some() && ui.button("⚙  Créer une règle pour ces expéditeurs…").clicked() {
            g = Some(GesteGroupe::Regle);
        }
        if ui.button("🚫  Spam : signaler et bloquer les expéditeurs…").clicked() {
            g = Some(GesteGroupe::Spam);
        }
        if g.is_some() {
            ui.close();
        }
        g
    }

    /// Les messages de la sélection tels que la liste les montre, avec leur
    /// clé : l'expéditeur et le sujet viennent de là.
    fn enveloppes_selection(&self) -> Vec<(Cle, Enveloppe)> {
        let o = self.ouvert.clone();
        self.enveloppes_visibles()
            .into_iter()
            .filter_map(|e| {
                let defaut = o.as_ref().map(|o| (o.compte.clone(), o.dossier.clone(), e.uid));
                let propre = e.compte.clone().zip(e.dossier.clone()).map(|(c, d)| (c, d, e.uid));
                let cle = [propre, defaut].into_iter().flatten().find(|k| self.multi.contains(k))?;
                Some((cle, e))
            })
            .collect()
    }

    fn geste_groupe(&mut self, g: GesteGroupe) {
        match g {
            GesteGroupe::Simple(a) => self.actions_groupees(a, None),
            GesteGroupe::Deplacer(vers) => self.actions_groupees("deplacer", Some(vers)),
            GesteGroupe::Spam => {
                let messages: Vec<(Cle, String, String)> = self
                    .enveloppes_selection()
                    .into_iter()
                    .filter_map(|(k, e)| {
                        let q = crate::spam::dossiers_spam(self.arbre(&k.0).map(|v| v.as_slice()).unwrap_or_default()).1?;
                        Some((k, e.de, q))
                    })
                    .collect();
                if messages.is_empty() {
                    self.info = Some("Aucun dossier de spam connu pour ces comptes".into());
                } else {
                    self.dialogue = Some(DialogueDossier::SpamGroupe { messages });
                }
            }
            GesteGroupe::Regle => {
                let sel = self.enveloppes_selection();
                let Some(compte) = sel.first().map(|(k, _)| k.0.clone()) else { return };
                let mut adresses: Vec<String> = sel.iter().map(|(_, e)| crate::spam::normaliser(&crate::cache::adresse(&e.de))).collect();
                adresses.sort();
                adresses.dedup();
                let mut groupes: Vec<(String, Vec<u32>)> = Vec::new();
                for ((_, d, u), _) in &sel {
                    match groupes.iter_mut().find(|g| g.0 == *d) {
                        Some(g) => g.1.push(*u),
                        None => groupes.push((d.clone(), vec![*u])),
                    }
                }
                self.dialogue = Some(DialogueDossier::RegleSelection { compte, adresses, vers: None, deplacer: true, groupes });
            }
            GesteGroupe::Transferer => self.transferer_selection(),
        }
    }

    /// Une rédaction qui porte les messages de la sélection en pièces jointes
    /// `.eml`, lus dans le cache. Le compte d'envoi est celui du premier message.
    fn transferer_selection(&mut self) {
        let sel = self.enveloppes_selection();
        let mut pieces = Vec::new();
        for ((compte, dossier, uid), e) in &sel {
            let delimiteur = crate::cache::delimiteur(compte);
            let Some(brut) = crate::cache::Dossier::lire(compte, dossier, delimiteur.as_deref()).and_then(|d| d.brut(*uid)) else { continue };
            let nom: String = e.sujet.chars().map(|c| if c.is_alphanumeric() || " -_.,'()".contains(c) { c } else { '_' }).take(80).collect();
            let nom = if nom.trim().is_empty() { format!("message-{uid}") } else { nom.trim().to_string() };
            pieces.push(crate::smtp::Piece { nom: format!("{nom}.eml"), type_mime: "message/rfc822".into(), contenu: brut, cid: None });
        }
        if pieces.is_empty() {
            self.info = Some("Aucun de ces messages n'est dans le cache : rien à transférer".into());
            return;
        }
        let manquants = sel.len() - pieces.len();
        let sujet = match &sel[..] {
            [(_, e)] => format!("Fwd: {}", e.sujet),
            _ => format!("Fwd: {} messages", pieces.len()),
        };
        // Les dossiers locaux n'ont pas de SMTP : le premier compte envoie.
        let compte = sel.iter().map(|(k, _)| k.0.clone()).find(|c| self.comptes.iter().any(|x| x.nom == *c)).or_else(|| self.comptes.first().map(|c| c.nom.clone()));
        let Some(compte) = compte else { return };
        self.multi.clear();
        if self.rediger(compte, Brouillon { sujet, pieces, html: true, ..Default::default() }) {
            if let Some(r) = self.redaction.as_mut() {
                r.focus_corps = true;
            }
        }
        if manquants > 0 {
            self.info = Some(format!("{manquants} message(s) absent(s) du cache, non joint(s)"));
        }
    }

    /// Les gestes du message proposés pour l'enveloppe `e` de `compte`/`dossier` :
    /// ceux de la barre du message lu, pour le clic droit dans la liste.
    fn actions_possibles(&self, compte: &str, dossier: &str, e: &Enveloppe) -> Vec<(ActionMessage, String)> {
        let mut v = Vec::new();
        if self.dossier_de_role(compte, "drafts").as_deref() == Some(dossier) {
            v.push((ActionMessage::Modifier, "✏  Modifier le brouillon".to_string()));
        }
        v.extend([
            (ActionMessage::Repondre, "↩  Répondre (R)".to_string()),
            (ActionMessage::RepondreTous, "↩↩  Répondre à tous (Maj+R)".to_string()),
            (ActionMessage::Transferer, "↪  Transférer (F)".to_string()),
            if e.lu { (ActionMessage::MarquerLu(false), "👁  Marquer non lu (U)".to_string()) } else { (ActionMessage::MarquerLu(true), "👁  Marquer lu".to_string()) },
            if e.marque { (ActionMessage::Suivre(false), "★  Ne plus suivre (S)".to_string()) } else { (ActionMessage::Suivre(true), "☆  Suivre (S)".to_string()) },
        ]);
        if !self.est_de_confiance(&e.de) {
            v.push((ActionMessage::Confiance, "🛡  Faire confiance à l'expéditeur".to_string()));
        }
        if self.corbeille(compte).is_some_and(|c| c != dossier) {
            v.push((ActionMessage::Corbeille, "🗑  Mettre à la corbeille (Suppr)".to_string()));
        }
        if self.arbre(compte).is_some_and(|ds| ds.iter().any(|d| d.nom == dossier && d.role == Some("junk"))) {
            v.push((ActionMessage::PasUnSpam, "✔  Pas un spam".to_string()));
        }
        v.push((ActionMessage::Spam, "🚫  Spam : signaler et bloquer l'expéditeur".to_string()));
        v
    }

    /// Met le message ouvert à la corbeille du compte ; le suivant de la liste
    /// (sinon le précédent) s'ouvre à sa place, comme dans tout client mail.
    /// Suppr et le 🗑 du message passent par ici. Le message quitte la liste
    /// tout de suite : en rafale, le suivant ne doit pas être un message déjà
    /// jeté dont le serveur n'a pas encore confirmé le départ.
    fn jeter_et_ouvrir_suivant(&mut self, compte: String, dossier: String, uid: u32) {
        let Some(vers) = self.corbeille(&compte).filter(|c| *c != dossier) else {
            self.info = Some("Aucune corbeille connue pour ce compte".into());
            return;
        };
        self.envoyer(Ordre::Deplacer { compte: compte.clone(), dossier: dossier.clone(), uid, vers });
        self.ouvrir_suivant(compte, dossier, uid);
    }

    /// Retire `uid` des listes affichées et ouvre le message suivant (le
    /// précédent en fin de liste) : après la corbeille comme après le spam.
    fn ouvrir_suivant(&mut self, compte: String, dossier: String, uid: u32) {
        let visibles = self.enveloppes_visibles();
        let suivant = visibles
            .iter()
            .position(|e| e.uid == uid)
            .and_then(|i| visibles.get(i + 1).or_else(|| i.checked_sub(1).and_then(|j| visibles.get(j))))
            .cloned();
        if self.est_ouvert(&compte, &dossier) {
            if let Some(p) = &mut self.liste {
                p.enveloppes.retain(|e| e.uid != uid);
            }
            if let Some((f, _)) = &mut self.filtrees {
                f.retain(|e| e.uid != uid);
            }
        }
        if let Some((_, _, r)) = &mut self.resultats {
            r.retain(|e| !(e.uid == uid && e.compte.as_deref() == Some(compte.as_str()) && e.dossier.as_deref() == Some(dossier.as_str())));
        }
        self.en_partance.insert((compte.clone(), dossier.clone(), uid));
        match suivant {
            Some(e) => {
                self.ouvrir_message(e);
                self.defiler_vers_selection = true;
            }
            None => {
                self.selection = None;
                self.lecture = None;
            }
        }
    }

    /// Retient le cadre des dialogues affichés dans cette image (cf. `dialogue`).
    fn retenir_dialogues(&mut self, ctx: &egui::Context) {
        let cles = ctx.data_mut(|d| d.remove_temp::<Vec<String>>(egui::Id::new(DIALOGUES_AFFICHES))).unwrap_or_default();
        for cle in cles {
            let r = ctx.memory(|m| m.area_rect(egui::Id::new(("dialogue", cle.as_str()))));
            self.prefs.retenir(&cle, r, ctx);
        }
    }

    fn fenetres(&mut self, ctx: &egui::Context) {
        self.dialogue_lora(ctx);
        // La rédaction flotte : on la déplace, on la redimensionne, et le
        // message auquel on répond reste lisible dessous.
        if let Some(r) = self.redaction.as_ref().filter(|r| !r.reduite) {
            let titre = if r.b.sujet.trim().is_empty() { "Nouveau message".to_string() } else { r.b.sujet.clone() };
            // Barre de titre à nous : titre à gauche (egui le centre), et un X
            // qui vaut « Annuler ». La fenêtre se déplace en tirant son fond.
            let mut ouvert = true;
            let mut reduire = false;
            let centre = ctx.content_rect().center();
            // Fond bleu soutenu et liseré AZUR : elle se détache de la boîte.
            let sombre = ctx.global_style().visuals.dark_mode;
            let cadre = egui::Frame::window(&ctx.global_style())
                .fill(apparence::REDACTION_FOND.de(sombre))
                .stroke(egui::Stroke::new(2.0, apparence::AZUR.de(sombre)));
            dialogue(ctx, titre.as_str(), "redaction", &self.prefs, |w| w.pivot(egui::Align2::CENTER_CENTER).default_pos(centre).default_width(820.0).default_height(640.0))
                .title_bar(false)
                .frame(cadre)
                .show(ctx, |ui| {
                    // Le X d'abord, à droite : un titre long se tronque avant lui.
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(egui::Button::new("✖").frame(false)).on_hover_text("Annuler ce message").clicked() {
                                ouvert = false;
                            }
                            if ui.add(egui::Button::new("—").frame(false)).on_hover_text("Réduire dans la barre d'état").clicked() {
                                reduire = true;
                            }
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                ui.add(egui::Label::new(egui::RichText::new(&titre).heading()).truncate().selectable(false));
                            });
                        });
                    });
                    ui.separator();
                    self.panneau_redaction(ui);
                });
            if !ouvert {
                self.abandonner_redaction();
            } else if reduire {
                if let Some(r) = &mut self.redaction {
                    r.reduite = true;
                }
            }
        }
        if self.voir_differes {
            self.fenetre_differes(ctx);
        }
        // « Votre réponse » : la réponse envoyée, retrouvée dans Envoyés.
        if let Some(v) = &self.reponse {
            let mut ouvert = true;
            dialogue(ctx, "Votre réponse", "reponse", &self.prefs, |w| w.default_width(560.0).default_height(460.0)).open(&mut ouvert).show(ctx, |ui| {
                let sombre = ui.visuals().dark_mode;
                ui.style_mut().interaction.selectable_labels = true;
                match &v.message {
                    None => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Recherche dans les dossiers Envoyés…");
                        });
                    }
                    Some(Err(e)) => {
                        ui.colored_label(couleur(Role::Discret, sombre), e);
                    }
                    Some(Ok(m)) => {
                        ui.label(egui::RichText::new(&m.sujet).heading());
                        egui::Grid::new("entetes_reponse").num_columns(2).spacing([8.0, 2.0]).show(ui, |ui| {
                            for (k, val) in [("De", &m.de), ("À", &m.a), ("Cc", &m.cc), ("Date", &m.date)] {
                                if !val.is_empty() {
                                    ui.label(egui::RichText::new(k).color(couleur(Role::Discret, sombre)));
                                    ui.label(val);
                                    ui.end_row();
                                }
                            }
                        });
                        ui.separator();
                        let texte = m.texte.clone().filter(|t| !t.trim().is_empty()).or_else(|| m.html.as_deref().map(crate::html::en_texte)).unwrap_or_default();
                        egui::ScrollArea::vertical().id_salt("corps_reponse").auto_shrink([false, false]).show(ui, |ui| {
                            ui.add(egui::Label::new(texte).wrap());
                        });
                    }
                }
            });
            if !ouvert {
                self.reponse = None;
            }
        }
        // L'aperçu d'une pièce jointe : barre du haut (nom, Télécharger,
        // Fermer), les pages dessous. Échap le ferme.
        if let Some(a) = &self.apercu {
            let dim = ctx.content_rect().size() * 0.8;
            let (mut fermer, mut telecharger) = (false, false);
            // Fichier d'archive : `(rang, nom, enregistrer)` ; ou retour à l'archive.
            let mut element: Option<(usize, String, bool)> = None;
            let mut revenir = false;
            let n = a.pieces.len();
            let piece = &a.pieces[a.rang];
            // < > et les flèches passent d'une pièce à l'autre, en boucle.
            let mut aller: Option<usize> = None;
            if n > 1 {
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)) {
                    aller = Some((a.rang + n - 1) % n);
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)) {
                    aller = Some((a.rang + 1) % n);
                }
            }
            let centre = ctx.content_rect().center();
            dialogue(ctx, egui::RichText::new(format!("📎 {}", piece.nom)).strong(), "apercu", &self.prefs, |w| w.pivot(egui::Align2::CENTER_CENTER).default_pos(centre).default_size(dim)).show(ctx, |ui| {
                let sombre = ui.visuals().dark_mode;
                ui.horizontal(|ui| {
                    if a.retour.is_some() {
                        revenir = ui.button("⬅ Archive").on_hover_text("Revenir au contenu de l'archive").clicked();
                    }
                    if n > 1 {
                        if ui.button("<").on_hover_text("Pièce précédente (←)").clicked() {
                            aller = Some((a.rang + n - 1) % n);
                        }
                        ui.label(format!("{}/{n}", a.rang + 1));
                        if ui.button(">").on_hover_text("Pièce suivante (→)").clicked() {
                            aller = Some((a.rang + 1) % n);
                        }
                    }
                    ui.label(egui::RichText::new(taille(piece.contenu.len())).color(couleur(Role::Discret, sombre)));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        fermer = ui.button("✖ Fermer").clicked();
                        telecharger = ui.button("⬇ Télécharger").on_hover_text("Enregistrer sous…").clicked();
                    });
                });
                ui.separator();
                egui::ScrollArea::vertical().id_salt(("apercu_pages", a.jeton)).auto_shrink([false, false]).show(ui, |ui| {
                    let largeur = ui.available_width();
                    ui.vertical_centered(|ui| {
                        for t in &a.pages {
                            let [l, h] = t.size();
                            let e = (largeur / l as f32).min(1.0);
                            ui.add(egui::Image::new(t).fit_to_exact_size(egui::vec2(l as f32 * e, h as f32 * e)));
                            ui.add_space(8.0);
                        }
                        if a.en_cours {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Rendu en cours…");
                            });
                        }
                        if let Some(m) = &a.motif {
                            ui.add_space(24.0);
                            ui.label(egui::RichText::new(m).size(15.0).color(couleur(Role::Discret, sombre)));
                        }
                    });
                    if let Some(t) = &a.texte {
                        ui.add(egui::Label::new(egui::RichText::new(t).monospace()).selectable(true).wrap());
                    }
                    if let Some(v) = &a.archive {
                        ui.label(egui::RichText::new(format!("🗜 {} fichier(s) — rien n'est décompressé tant qu'on ne l'ouvre pas", v.len())).color(couleur(Role::Discret, sombre)));
                        ui.add_space(6.0);
                        egui::Grid::new(("archive", a.jeton)).num_columns(3).spacing([16.0, 6.0]).striped(true).show(ui, |ui| {
                            for e in v {
                                let nom = egui::RichText::new(&e.nom).monospace();
                                ui.label(if e.alerte.is_some() { nom.color(couleur(Role::Alerte, sombre)) } else { nom });
                                ui.label(egui::RichText::new(taille(e.taille as usize)).color(couleur(Role::Discret, sombre)));
                                ui.horizontal(|ui| {
                                    if e.ouvrable {
                                        if ui.button("👁 Aperçu").clicked() {
                                            element = Some((e.rang, e.nom.clone(), false));
                                        }
                                        if ui.button("⬇").on_hover_text("Enregistrer ce fichier sous…").clicked() {
                                            element = Some((e.rang, e.nom.clone(), true));
                                        }
                                    }
                                    if let Some(al) = &e.alerte {
                                        ui.label(egui::RichText::new(format!("⚠ {al}")).color(couleur(Role::Alerte, sombre)));
                                    }
                                });
                                ui.end_row();
                            }
                        });
                    }
                });
            });
            if telecharger {
                self.enregistrer_pieces(vec![(piece.nom.clone(), piece.contenu.clone())]);
            }
            if fermer {
                self.apercu = None;
            } else if revenir {
                if let Some((pieces, rang)) = self.apercu.as_mut().and_then(|a| a.retour.take()) {
                    self.ouvrir_apercu(pieces, rang);
                }
            } else if let Some((rang, nom, enregistrer)) = element {
                if enregistrer {
                    let zip = self.apercu.as_ref().map(|a| a.pieces[a.rang].contenu.clone()).unwrap_or_default();
                    match crate::securite::extraire_zip(&zip, rang) {
                        Ok(contenu) => self.enregistrer_pieces(vec![(nom.rsplit('/').next().unwrap_or(&nom).to_string(), contenu)]),
                        Err(e) => {
                            if let Some(a) = &mut self.apercu {
                                a.motif = Some(format!("⚠ {e}"));
                            }
                        }
                    }
                } else {
                    self.ouvrir_dans_archive(rang, &nom);
                }
            } else if let Some(rang) = aller {
                let pieces = std::mem::take(&mut self.apercu.as_mut().expect("aperçu").pieces);
                self.ouvrir_apercu(pieces, rang);
            }
        }
        // Pendant un glisser : ce qu'on emporte, sous le curseur.
        if let (Some(g), Some(p)) = (egui::DragAndDrop::payload::<Glisse>(ctx), ctx.pointer_latest_pos()) {
            egui::Area::new(egui::Id::new("glisse")).order(egui::Order::Tooltip).fixed_pos(p + egui::vec2(14.0, 10.0)).show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.label(format!("✉ {} message(s)", g.total()));
                });
            });
        }
        if self.aide {
            let mut ouvert = true;
            dialogue(ctx, "Raccourcis clavier", "raccourcis", &self.prefs, |w| w).open(&mut ouvert).show(ctx, |ui| {
                egui::Grid::new("raccourcis").num_columns(2).spacing([24.0, 6.0]).striped(true).show(ui, |ui| {
                    for (touche, effet) in RACCOURCIS {
                        ui.label(egui::RichText::new(*touche).strong().monospace());
                        ui.label(*effet);
                        ui.end_row();
                    }
                });
            });
            self.aide = ouvert;
        }
        let mut fermer = false;
        let mut ordre: Option<Ordre> = None;
        let mut ordre_abus: Option<Ordre> = None;
        let mut glisser: Vec<Ordre> = Vec::new();
        let mut vers_corbeille: Option<Vec<(String, String, Vec<u32>)>> = None;
        let mut ouvrir_url: Option<String> = None;
        let mut spam_groupe: Vec<(Cle, String, String)> = Vec::new();
// (compte, conditions, toutes requises, nom, dossier)
        let mut nouvelle_regle: Option<(String, Vec<crate::filtres::Condition>, bool, String, String)> = None;
        // Sans cadre retenu, un dialogue s'ouvre à côté du clic qui l'a appelé :
        // le repère est pris à sa première image (le pointeur est encore sur le bouton).
        if self.dialogue.is_none() {
            self.ancre_dialogue = None;
        } else if self.ancre_dialogue.is_none() {
            let pos = ctx.pointer_latest_pos().unwrap_or(ctx.content_rect().center()) + egui::vec2(12.0, 12.0);
            self.ancre_dialogue = Some(pos);
        }
        let pos_dialogue = self.ancre_dialogue.unwrap_or(ctx.content_rect().center());
        match &mut self.dialogue {
            None => {}
            Some(DialogueDossier::Lien { analyse, sans_suivi }) => {
                let sombre = ctx.global_style().visuals.dark_mode;
                dialogue(ctx, "Ouvrir le lien ?", "lien", &self.prefs, |w| w.default_pos(pos_dialogue)).default_width(460.0).show(ctx, |ui| {
                    if !analyse.domaine.is_empty() {
                        ui.horizontal(|ui| {
                            ui.label("Destination :");
                            ui.label(egui::RichText::new(&analyse.domaine).size(18.0).gras());
                        });
                    }
                    ui.add(egui::Label::new(egui::RichText::new(&analyse.url).monospace().small().color(couleur(Role::Discret, sombre))).wrap());
                    ui.add_space(6.0);
                    if analyse.alertes.is_empty() {
                        message(ui, Role::Succes, sombre, "✔ Aucun signe suspect dans l'adresse");
                    } else {
                        for a in &analyse.alertes {
                            message(ui, Role::Alerte, sombre, format!("⚠ {a}"));
                        }
                    }
                    if analyse.propre.is_some() {
                        ui.checkbox(sans_suivi, "Retirer les paramètres de suivi (utm_, fbclid…)");
                    }
                    ui.small("Rien n'a été chargé : l'adresse est jugée sur son seul texte.");
                    ui.add_space(6.0);
                    let cible = if *sans_suivi { analyse.propre.clone().unwrap_or_else(|| analyse.url.clone()) } else { analyse.url.clone() };
                    ui.horizontal(|ui| {
                        let libelle = if analyse.alertes.is_empty() { "🔗 Ouvrir dans le navigateur" } else { "🔗 Ouvrir quand même" };
                        if ui.button(libelle).clicked() {
                            ouvrir_url = Some(cible.clone());
                            fermer = true;
                        }
                        if ui.button("📋 Copier l'adresse").clicked() {
                            ui.ctx().copy_text(cible.clone());
                            fermer = true;
                        }
                        if ui.button("Annuler").clicked() {
                            fermer = true;
                        }
                    });
                });
            }
            Some(DialogueDossier::Spam { message, abus, compte, dossier, uid, expediteur, quarantaine, domaine, cibles, confirmer }) => {
                let adresse = crate::spam::normaliser(crate::cache::adresse(expediteur).as_str());
                let dom = crate::spam::domaine(&adresse).unwrap_or_default();
                let protege = crate::spam::domaine_protege(&dom);
                if protege {
                    *domaine = false;
                }
                // Les autres messages visés, relus dans le cache quand la portée change.
                if cibles.as_ref().is_none_or(|c| c.0 != *domaine) {
                    let noms: Vec<String> = self.comptes.iter().map(|c| c.nom.clone()).collect();
                    let valeur = if *domaine { dom.as_str() } else { adresse.as_str() };
                    let (mut groupes, expediteurs) = crate::cache::de_l_expediteur(&noms, valeur, *domaine);
                    // Le message signalé part par son propre chemin.
                    for g in groupes.iter_mut().filter(|g| g.0 == *compte && g.1 == *dossier) {
                        g.2.retain(|u| u != uid);
                    }
                    groupes.retain(|g| !g.2.is_empty());
                    *cibles = Some((*domaine, groupes, expediteurs));
                }
                let (groupes, expediteurs) = cibles.as_ref().map(|c| (c.1.clone(), c.2)).unwrap_or_default();
                let autres: usize = groupes.iter().map(|g| g.2.len()).sum();
                let nb_comptes = groupes.iter().map(|g| &g.0).collect::<std::collections::BTreeSet<_>>().len();
                let rouge = couleur(Role::Alerte, ctx.global_style().visuals.dark_mode);
                let mut valider = false;
                let cadre = egui::Frame::window(&ctx.global_style()).stroke(egui::Stroke::new(2.0, apparence::VIOLET));
                dialogue(ctx, "Spam", "spam", &self.prefs, |w| w.default_pos(pos_dialogue)).frame(cadre).show(ctx, |ui| {
                    if *confirmer {
                        ui.label(egui::RichText::new(format!("Bloquer tout le domaine {dom} ?")).gras().color(rouge));
                        ui.label(format!(
                            "{} message(s) de {expediteurs} expéditeur(s) distinct(s), dans {nb_comptes} compte(s), partiront en quarantaine, en plus du message signalé.",
                            autres
                        ));
                        ui.label("Tout message à venir d'une adresse de ce domaine sera bloqué.");
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            valider = ui.add(egui::Button::new(egui::RichText::new("Confirmer").color(egui::Color32::WHITE)).fill(rouge)).clicked();
                            if ui.button("Retour").clicked() {
                                *confirmer = false;
                            }
                        });
                        return;
                    }
                    ui.label(if quarantaine == dossier {
                        "Bloquer partout et signaler à Signal Spam (le message est déjà en quarantaine) :"
                    } else {
                        "Bloquer partout, signaler à Signal Spam et mettre le message en quarantaine :"
                    });
                    ui.radio_value(domaine, false, format!("l'adresse {adresse}"));
                    ui.add_enabled_ui(!protege && !dom.is_empty(), |ui| {
                        ui.radio_value(domaine, true, format!("tout le domaine {dom}"));
                    });
                    if protege {
                        ui.small(format!("{dom} est un fournisseur public : le bloquer emporterait des expéditeurs légitimes."));
                    }
                    if autres > 0 {
                        ui.label(egui::RichText::new(format!("+ {autres} autre(s) message(s) dans {nb_comptes} compte(s) partiront aussi en quarantaine")).color(rouge));
                    }
                    ui.add_space(6.0);
                    if let Some(f) = liste_abus(ui, abus, compte) {
                        ouvrir_url = Some(f);
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button(egui::RichText::new("🚫 Spam").color(apparence::VIOLET)).clicked() {
                            // Un domaine entier se confirme sur un second écran.
                            if *domaine {
                                *confirmer = true;
                            } else {
                                valider = true;
                            }
                        }
                        if ui.button("Annuler").clicked() {
                            fermer = true;
                        }
                    });
                });
                if valider {
                    let choisies = abus_choisis(abus);
                    if !choisies.is_empty() {
                        ordre_abus = Some(Ordre::EnvoyerAbus { compte: compte.clone(), message: message.clone(), cibles: choisies });
                    }
                    ordre = Some(Ordre::SignalerSpam {
                        compte: compte.clone(),
                        dossier: dossier.clone(),
                        uid: *uid,
                        expediteur: expediteur.clone(),
                        quarantaine: quarantaine.clone(),
                        domaine: *domaine,
                        cibles: groupes,
                    });
                    fermer = true;
                }
            }
            Some(DialogueDossier::Desabonner { compte, dossier, uid, expediteur, desabonnement, quarantaine }) => {
                let (url, un_clic, mailto) = (desabonnement.url.clone(), desabonnement.un_clic, desabonnement.mailto.clone());
                let comment = match (&url, un_clic, &mailto) {
                    (Some(_), true, _) => "Désabonnement automatique, en un clic.".to_string(),
                    (_, _, Some(m)) => format!("Une demande de désabonnement part par mail à {}.", m.split('?').next().unwrap_or(m)),
                    (Some(u), _, None) => format!("La page de désabonnement s'ouvre dans le navigateur :\n{}", u.chars().take(90).collect::<String>()),
                    _ => String::new(),
                };
                dialogue(ctx, "Se désabonner", "desabonner", &self.prefs, |w| w.default_pos(pos_dialogue)).show(ctx, |ui| {
                    ui.label(egui::RichText::new(format!("Se désabonner de {expediteur} ?")).strong());
                    ui.label(&comment);
                    ui.add_space(4.0);
                    match quarantaine.as_deref() {
                        Some(q) if q != dossier.as_str() => ui.small(format!("L'expéditeur sera aussi bloqué : ce message et les suivants iront dans {}.", crate::imap::decoder_mutf7(q))),
                        _ => ui.small("L'expéditeur sera aussi bloqué : ses prochains messages iront au spam."),
                    };
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.add(egui::Button::new(egui::RichText::new("✉ Se désabonner").color(egui::Color32::WHITE)).fill(apparence::ORANGE)).clicked() {
                            ordre = Some(Ordre::Desabonner {
                                compte: compte.clone(),
                                dossier: dossier.clone(),
                                uid: *uid,
                                expediteur: expediteur.clone(),
                                quarantaine: quarantaine.clone(),
                                desabonnement: desabonnement.clone(),
                            });
                            fermer = true;
                        }
                        if ui.button("Annuler").clicked() {
                            fermer = true;
                        }
                    });
                });
            }
            Some(DialogueDossier::Corbeille { groupes }) => {
                let total: usize = groupes.iter().map(|g| g.2.len()).sum();
                dialogue(ctx, "Mettre à la corbeille", "corbeille", &self.prefs, |w| w.default_pos(pos_dialogue)).show(ctx, |ui| {
                    ui.label(format!("Mettre {total} message(s) à la corbeille ?"));
                    for (compte, dossier, uids) in groupes.iter() {
                        ui.small(format!("{compte} › {} : {}", crate::imap::decoder_mutf7(dossier), uids.len()));
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button(egui::RichText::new("🗑 Corbeille").color(couleur(Role::Alerte, ui.visuals().dark_mode))).clicked() {
                            vers_corbeille = Some(std::mem::take(groupes));
                            fermer = true;
                        }
                        if ui.button("Annuler").clicked() {
                            fermer = true;
                        }
                    });
                });
            }
            Some(DialogueDossier::Deplacer { source, vers_compte, vers_dossier, identiques, portee, regle, termes, tous }) => {
                let vers = format!("{vers_compte} › {}", crate::imap::decoder_mutf7(vers_dossier));
                let meme_compte = *vers_compte == source.compte;
                dialogue(ctx, format!("Déplacer vers {vers}"), "deplacer", &self.prefs, |w| w.default_pos(pos_dialogue)).show(ctx, |ui| {
                    if source.autres.is_empty() {
                        ui.label(format!("Depuis {} › {}", source.compte, crate::imap::decoder_mutf7(&source.dossier)));
                    } else {
                        ui.label(format!("Depuis {} dossiers", source.autres.len() + 1));
                    }
                    ui.add_space(6.0);
                    ui.radio_value(portee, Portee::Selection, format!("Ce(s) message(s) seulement ({})", source.total()));
                    let liste = crate::cache::termes(termes);
                    // La sélection part toujours ; l'expéditeur ou les termes y
                    // ajoutent les messages du dossier qui correspondent.
                    let avec_selection = |mut v: Vec<u32>| {
                        v.extend(source.uids.iter().copied());
                        v.sort_unstable();
                        v.dedup();
                        v
                    };
                    let meme_sujet: Vec<u32> = identiques
                        .as_ref()
                        .map(|i| avec_selection(i.3.iter().filter(|(_, s)| crate::cache::sujet_retenu(s, &liste, *tous)).map(|(u, _)| *u).collect()))
                        .unwrap_or_default();
                    let meme_adresse: Vec<u32> = identiques.as_ref().map(|i| avec_selection(i.2.clone())).unwrap_or_default();
                    if let Some((adresse, _, _, _)) = identiques.as_ref() {
                        ui.radio_value(portee, Portee::Expediteur, format!("Tous les messages de {adresse} dans ce dossier ({})", meme_adresse.len()));
                        ui.horizontal(|ui| {
                            ui.radio_value(portee, Portee::Sujet, "Tous ceux au sujet :");
                            let r = ui.add(egui::TextEdit::singleline(termes).desired_width(260.0).hint_text("terme, autre terme"));
                            if r.changed() || r.gained_focus() {
                                *portee = Portee::Sujet;
                            }
                            ui.label(format!("({})", meme_sujet.len()));
                        });
                        if liste.len() > 1 {
                            ui.horizontal(|ui| {
                                ui.add_space(24.0);
                                ui.radio_value(tous, false, "au moins un terme (OU)");
                                ui.radio_value(tous, true, "tous les termes (ET)");
                            });
                        }
                    }
                    ui.add_space(6.0);
                    ui.add_enabled_ui(meme_compte && *portee != Portee::Selection, |ui| {
                        ui.checkbox(regle, "Créer aussi une règle de tri pour les prochains messages");
                    });
                    if !meme_compte {
                        ui.small("Règle impossible vers un autre compte pour l'instant (lot à venir). L'original part dans la corbeille du compte d'origine.");
                    } else if *portee == Portee::Selection {
                        ui.small("La règle suit l'expéditeur ou le sujet : choisissez l'une de ces options.");
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let possible = *portee != Portee::Sujet || !liste.is_empty();
                        if ui.add_enabled(possible, egui::Button::new("Déplacer")).on_disabled_hover_text("Saisir au moins un terme").clicked() {
                            let uids = match (*portee, identiques.as_ref()) {
                                (Portee::Expediteur, Some(_)) => meme_adresse.clone(),
                                (Portee::Sujet, Some(_)) => meme_sujet.clone(),
                                _ => source.uids.clone(),
                            };
                            // Un déplacement par dossier d'origine ; ce qui est déjà dans la cible reste.
                            for (compte, dossier, uids) in std::iter::once((source.compte.clone(), source.dossier.clone(), uids)).chain(source.autres.iter().cloned()) {
                                if !(compte == *vers_compte && dossier == *vers_dossier) {
                                    glisser.push(Ordre::Glisser { compte, dossier, uids, vers_compte: vers_compte.clone(), vers_dossier: vers_dossier.clone(), corbeille: None });
                                }
                            }
                            if *regle && meme_compte && *portee != Portee::Selection {
                                if let Some((adresse, _, _, _)) = identiques.as_ref() {
                                    let condition = |field: &str, value: String| crate::filtres::Condition { field: field.into(), op: "contains".into(), value };
                                    let (conditions, nom) = if *portee == Portee::Sujet {
                                        (liste.iter().map(|t| condition("subject", t.clone())).collect(), liste.join(if *tous { " + " } else { ", " }))
                                    } else {
                                        (vec![condition("from", adresse.clone())], adresse.clone())
                                    };
                                    nouvelle_regle = Some((source.compte.clone(), conditions, *tous, nom, vers_dossier.clone()));
                                }
                            }
                            fermer = true;
                        }
                        if ui.button("Annuler").clicked() {
                            fermer = true;
                        }
                    });
                });
            }
            Some(DialogueDossier::SpamGroupe { messages }) => {
                let mut adresses: Vec<String> = messages.iter().map(|m| crate::spam::normaliser(&crate::cache::adresse(&m.1))).collect();
                adresses.sort();
                adresses.dedup();
                dialogue(ctx, "Spam : signaler et bloquer", "spam-groupe", &self.prefs, |w| w.default_pos(pos_dialogue)).show(ctx, |ui| {
                    ui.label(format!("{} message(s) signalé(s) à Signal Spam et mis en quarantaine ; {} expéditeur(s) bloqué(s) :", messages.len(), adresses.len()));
                    egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                        for a in &adresses {
                            ui.small(a);
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button(egui::RichText::new("🚫 Signaler et bloquer").color(couleur(Role::Alerte, ui.visuals().dark_mode))).clicked() {
                            spam_groupe = std::mem::take(messages);
                            fermer = true;
                        }
                        if ui.button("Annuler").clicked() {
                            fermer = true;
                        }
                    });
                });
            }
            Some(DialogueDossier::RegleSelection { compte, adresses, vers, deplacer, groupes }) => {
                let dossiers: Vec<String> = self.dossiers.get(compte.as_str()).or_else(|| self.dossiers_connus.get(compte.as_str())).into_iter().flatten().filter(|d| d.selectionnable).map(|d| d.nom.clone()).collect();
                dialogue(ctx, "Règle de tri depuis la sélection", "regle-selection", &self.prefs, |w| w.default_pos(pos_dialogue)).show(ctx, |ui| {
                    ui.label(format!("Les prochains messages de ces {} expéditeur(s) ({compte}) :", adresses.len()));
                    egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                        for a in adresses.iter() {
                            ui.small(a);
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("vont dans");
                        egui::ComboBox::from_id_salt("regle_selection_vers")
                            .selected_text(vers.as_deref().map(crate::imap::decoder_mutf7).unwrap_or_else(|| "choisir un dossier…".into()))
                            .show_ui(ui, |ui| {
                                for d in &dossiers {
                                    ui.selectable_value(vers, Some(d.clone()), crate::imap::decoder_mutf7(d));
                                }
                            });
                    });
                    let n: usize = groupes.iter().map(|g| g.1.len()).sum();
                    ui.checkbox(deplacer, format!("Y déplacer aussi les {n} message(s) sélectionné(s)"));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.add_enabled(vers.is_some(), egui::Button::new("Créer la règle")).clicked() {
                            if let Some(v) = vers.clone() {
                                let conditions = adresses.iter().map(|a| crate::filtres::Condition { field: "from".into(), op: "contains".into(), value: a.clone() }).collect();
                                let nom = match &adresses[..] {
                                    [a] => a.clone(),
                                    [a, ..] => format!("{a} + {}", adresses.len() - 1),
                                    [] => String::new(),
                                };
                                if *deplacer {
                                    for (d, uids) in groupes.iter() {
                                        if *d != v {
                                            glisser.push(Ordre::Glisser { compte: compte.clone(), dossier: d.clone(), uids: uids.clone(), vers_compte: compte.clone(), vers_dossier: v.clone(), corbeille: None });
                                        }
                                    }
                                }
                                nouvelle_regle = Some((compte.clone(), conditions, false, nom, v));
                            }
                            fermer = true;
                        }
                        if ui.button("Annuler").clicked() {
                            fermer = true;
                        }
                    });
                });
            }
            Some(DialogueDossier::Creer { compte, parent, delimiteur, nom }) => {
                let titre = if parent.is_empty() { "Nouveau dossier" } else { "Nouveau sous-dossier" };
                dialogue(ctx, titre, "dossier-creer", &self.prefs, |w| w.default_pos(pos_dialogue)).show(ctx, |ui| {
                    if parent.is_empty() {
                        ui.label(format!("Dans {compte}"));
                    } else {
                        ui.label(format!("Dans {} ({compte})", crate::imap::decoder_mutf7(parent)));
                    }
                    let r = ui.add(egui::TextEdit::singleline(nom).hint_text("nom du dossier"));
                    r.request_focus();
                    let valide = !nom.trim().is_empty() && !nom.contains(delimiteur.as_str());
                    if !nom.is_empty() && nom.contains(delimiteur.as_str()) {
                        ui.small(format!("« {delimiteur} » est le séparateur du serveur : interdit dans un nom."));
                    }
                    ui.horizontal(|ui| {
                        // Le champ garde le focus à chaque image : c'est la touche seule qui valide.
                        let entree = ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if ui.add_enabled(valide, egui::Button::new("Créer")).clicked() || (entree && valide) {
                            // Le serveur attend l'UTF-7 modifié : « Santé » s'écrit `Sant&AOk-`.
                            ordre = Some(Ordre::CreerDossier {
                                compte: compte.clone(),
                                nom: if parent.is_empty() {
                                    crate::imap::encoder_mutf7(nom.trim())
                                } else {
                                    format!("{parent}{delimiteur}{}", crate::imap::encoder_mutf7(nom.trim()))
                                },
                            });
                            fermer = true;
                        }
                        if ui.button("Annuler").clicked() {
                            fermer = true;
                        }
                    });
                });
            }
            Some(DialogueDossier::Supprimer { compte, dossier, delimiteur }) => {
                dialogue(ctx, "Supprimer le dossier", "dossier-supprimer", &self.prefs, |w| w.default_pos(pos_dialogue)).show(ctx, |ui| {
                    ui.label(format!("Supprimer définitivement {} ({compte}) ?", crate::imap::decoder_mutf7(dossier)));
                    ui.small("Refusé s'il contient des messages ou des sous-dossiers.");
                    ui.horizontal(|ui| {
                        if ui.button("Supprimer").clicked() {
                            ordre = Some(Ordre::SupprimerDossier { compte: compte.clone(), dossier: dossier.clone(), delimiteur: delimiteur.clone() });
                            fermer = true;
                        }
                        if ui.button("Annuler").clicked() {
                            fermer = true;
                        }
                    });
                });
            }
            Some(DialogueDossier::Vider { compte, dossier }) => {
                let n = crate::cache::dossier(compte, dossier).map(|d| d.index.messages.len());
                dialogue(ctx, "Supprimer les messages", "dossier-vider", &self.prefs, |w| w.default_pos(pos_dialogue)).show(ctx, |ui| {
                    ui.label(format!(
                        "Supprimer définitivement {} de {} ({compte}) ?",
                        n.map(|n| format!("les {n} message(s)")).unwrap_or_else(|| "tous les messages".into()),
                        crate::imap::decoder_mutf7(dossier)
                    ));
                    ui.small("Irréversible : les messages sont effacés du serveur.");
                    ui.horizontal(|ui| {
                        if ui.button("Supprimer").clicked() {
                            ordre = Some(Ordre::ViderDossier { compte: compte.clone(), dossier: dossier.clone() });
                            fermer = true;
                        }
                        if ui.button("Annuler").clicked() {
                            fermer = true;
                        }
                    });
                });
            }
        }
        if fermer {
            self.dialogue = None;
        }
        if let Some(u) = ouvrir_url {
            ouvrir_navigateur(&u);
        }
        // Chaque dossier vers la corbeille de SON compte ; ce qui y est déjà reste.
        for (compte, dossier, uids) in vers_corbeille.unwrap_or_default() {
            match self.corbeille(&compte) {
                Some(c) if c != dossier => self.envoyer(Ordre::Glisser { compte: compte.clone(), dossier, uids, vers_compte: compte, vers_dossier: c, corbeille: None }),
                Some(_) => {}
                None => self.info = Some(format!("❌ {compte} : aucune corbeille connue")),
            }
        }
        let mut n = 0;
        for o in glisser {
            if let Ordre::Glisser { compte, dossier, uids, vers_compte, vers_dossier, .. } = o {
                let corbeille = self.corbeille(&compte);
                n += uids.len();
                self.envoyer(Ordre::Glisser { compte, dossier, uids, vers_compte, vers_dossier, corbeille });
            }
        }
        if n > 0 {
            self.info = Some(format!("Déplacement de {n} message(s)…"));
        }
        if let Some((compte, conditions, tous, nom, dossier)) = nouvelle_regle {
            let email = self.comptes.iter().find(|c| c.nom == compte).map(|c| c.email.clone());
            let r = crate::filtres::Regle {
                name: format!("{} → {}", nom, crate::imap::decoder_mutf7(&dossier)).chars().take(80).collect(),
                account: email,
                match_mode: if tous { "all" } else { "any" }.into(),
                conditions,
                action: "move".into(),
                folder: Some(dossier),
                stop: true,
                ..Default::default()
            };
            self.envoyer(Ordre::EnregistrerFiltre(Box::new(r)));
        }
        if let Some(o) = ordre_abus {
            self.envoyer(o);
        }
        if !spam_groupe.is_empty() {
            self.info = Some(format!("Spam : {} message(s) signalé(s) et mis en quarantaine…", spam_groupe.len()));
            self.multi.clear();
            for ((compte, dossier, uid), expediteur, quarantaine) in spam_groupe {
                self.envoyer(Ordre::SignalerSpam { compte, dossier, uid, expediteur, quarantaine, domaine: false, cibles: Vec::new() });
            }
        }
        // Le message part en quarantaine : le suivant s'ouvre, comme après la corbeille.
        let parti = match &ordre {
            Some(Ordre::SignalerSpam { compte, dossier, uid, quarantaine, .. }) if quarantaine != dossier => Some((compte.clone(), dossier.clone(), *uid)),
            Some(Ordre::Desabonner { compte, dossier, uid, quarantaine: Some(q), .. }) if q != dossier => Some((compte.clone(), dossier.clone(), *uid)),
            _ => None,
        };
        if let Some(o) = ordre {
            if let Ordre::ViderDossier { compte, dossier } = &o {
                if self.est_ouvert(compte, dossier) {
                    self.lecture = None;
                    self.selection = None;
                    self.multi.clear();
                }
                self.info = Some(format!("{} ({compte}) : suppression des messages en cours", crate::imap::decoder_mutf7(dossier)));
            }
            if let Ordre::SupprimerDossier { dossier, compte, .. } = &o {
                if self.est_ouvert(compte, dossier) {
                    self.ouvert = None;
                    self.liste = None;
                    self.lecture = None;
                }
            }
            self.envoyer(o);
        }
        if let Some((compte, dossier, uid)) = parti {
            self.ouvrir_suivant(compte, dossier, uid);
        }
    }

    // ── Lecture ─────────────────────────────────────────────────────────────

    /// Actions sur plusieurs messages à la fois, de dossiers et de comptes
    /// éventuellement différents : la corbeille est celle de chaque compte.
    fn actions_groupees(&mut self, action: &str, vers: Option<String>) {
        let cles: Vec<Cle> = std::mem::take(&mut self.multi).into_iter().collect();
        let mut faits = 0;
        for (compte, dossier, uid) in &cles {
            let destination = match action {
                "corbeille" => self.corbeille(compte).filter(|c| c != dossier),
                "deplacer" => vers.clone().filter(|v| v != dossier),
                _ => None,
            };
            let ordre = match action {
                "lu" | "non_lu" => Ordre::MarquerLu { compte: compte.clone(), dossier: dossier.clone(), uid: *uid, lu: action == "lu" },
                "suivi" | "non_suivi" => Ordre::Suivi { compte: compte.clone(), dossier: dossier.clone(), uid: *uid, suivi: action == "suivi" },
                _ => match destination {
                    Some(v) => Ordre::Deplacer { compte: compte.clone(), dossier: dossier.clone(), uid: *uid, vers: v },
                    None => continue,
                },
            };
            let lu = match action {
                "lu" => Some(true),
                "non_lu" => Some(false),
                _ => None,
            };
            if let Some(lu) = lu {
                self.maj_enveloppe(compte, dossier, *uid, |e| e.lu = lu);
            } else if action == "suivi" || action == "non_suivi" {
                let suivi = action == "suivi";
                self.maj_enveloppe(compte, dossier, *uid, |e| e.marque = suivi);
            } else if let Some((_, _, r)) = &mut self.resultats {
                // Déplacé : il sort des résultats, qui ne le désignent plus.
                r.retain(|e| !(e.uid == *uid && e.compte.as_ref() == Some(compte) && e.dossier.as_ref() == Some(dossier)));
            }
            self.envoyer(ordre);
            faits += 1;
        }
        if action == "corbeille" || action == "deplacer" {
            self.lecture = None;
            self.selection = None;
        }
        self.info = Some(format!(
            "{faits} message(s) {}{}",
            match action {
                "lu" => "marqués lus".to_string(),
                "non_lu" => "marqués non lus".to_string(),
                "suivi" => "suivis".to_string(),
                "non_suivi" => "plus suivis".to_string(),
                "corbeille" => "mis à la corbeille".to_string(),
                _ => format!("déplacés vers {}", crate::imap::decoder_mutf7(vers.as_deref().unwrap_or(""))),
            },
            if faits < cles.len() { format!(" ({} ignoré(s) : déjà dans ce dossier)", cles.len() - faits) } else { String::new() }
        ));
    }

    fn panneau_multi(&mut self, ui: &mut egui::Ui) {
        let n = self.multi.len();
        let comptes: std::collections::BTreeSet<String> = self.multi.iter().map(|(c, _, _)| c.clone()).collect();
        let en_ligne = comptes.iter().all(|c| !self.hors_ligne.contains_key(c));
        let corbeilles = comptes.iter().all(|c| self.corbeille(c).is_some());
        // Un déplacement vise un dossier d'UN compte : proposé seulement si la
        // sélection n'en mélange pas plusieurs.
        let seul_compte = (comptes.len() == 1).then(|| comptes.iter().next().cloned()).flatten();
        let mut action: Option<(&str, Option<String>)> = None;
        ui.heading(format!("{n} messages sélectionnés"));
        if comptes.len() > 1 {
            ui.label(format!("dans {} comptes : {}", comptes.len(), comptes.iter().cloned().collect::<Vec<_>>().join(", ")));
        }
        ui.label(egui::RichText::new("Ctrl+clic pour ajouter ou retirer, Maj+clic pour une plage, Échap pour annuler.").small());
        ui.add_space(8.0);
        ui.add_enabled_ui(en_ligne, |ui| {
            ui.horizontal(|ui| {
                if ui.add_enabled(corbeilles, egui::Button::new("🗑 Corbeille (Suppr)")).clicked() {
                    action = Some(("corbeille", None));
                }
                if ui.button("Marquer lus").clicked() {
                    action = Some(("lu", None));
                }
                if ui.button("Marquer non lus").clicked() {
                    action = Some(("non_lu", None));
                }
                if let Some(c) = &seul_compte {
                    egui::ComboBox::from_id_salt("deplacer_multi").selected_text("Déplacer vers…").show_ui(ui, |ui| {
                        for d in self.arbre(c).into_iter().flatten().filter(|d| d.selectionnable) {
                            if ui.selectable_label(false, crate::imap::decoder_mutf7(&d.nom)).clicked() {
                                action = Some(("deplacer", Some(d.nom.clone())));
                            }
                        }
                    });
                }
            });
        });
        if ui.button("Annuler la sélection").clicked() {
            self.multi.clear();
        }
        if let Some((a, v)) = action {
            self.actions_groupees(a, v);
        }
    }

    fn panneau_lecture(&mut self, ui: &mut egui::Ui) {
        let sombre = ui.visuals().dark_mode;
        if self.multi.len() >= 2 {
            self.panneau_multi(ui);
            return;
        }
        if self.chargement_lecture {
            ui.spinner();
            return;
        }
        let Some(l) = &self.lecture else {
            if let Some(i) = &self.info {
                message(ui, Role::Succes, sombre, i);
            }
            return;
        };
        let (compte, dossier, uid) = (l.compte.clone(), l.dossier.clone(), l.message.uid);
        let mut ouvrir_piece: Option<usize> = None;
        // Le choix HTML | Texte du corps, appliqué aux prefs après le volet.
        let mut basculer: Option<bool> = None;

        let teinte_compte = self.couleur_compte(&compte);
        // Ici, et seulement ici, le texte se sélectionne pour être copié : sujet,
        // en-têtes, corps. Ailleurs la sélection reste coupée (apparence.rs), le
        // curseur texte y annoncerait à tort « on écrit ici ».
        ui.style_mut().interaction.selectable_labels = true;
        // Un sujet long passe à la ligne au lieu de sortir du panneau.
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(format!(" {compte} ")).gras().color(egui::Color32::WHITE).background_color(teinte_compte));
            if self.prefs.afficher_uid {
                ui.label(egui::RichText::new(format!("#{uid}")).color(couleur(Role::Discret, sombre)));
            }
            ui.add(egui::Label::new(egui::RichText::new(&l.message.sujet).heading()).wrap());
        });
        if l.message.important {
            ui.label(egui::RichText::new("! Marqué important par l'expéditeur").strong().color(couleur(Role::Alerte, sombre)));
        }
        let largeur = ui.available_width();
        let (bande, _) = ui.allocate_exact_size(egui::vec2(largeur, 3.0), egui::Sense::hover());
        ui.painter().rect_filled(bande, 0.0, teinte_compte);
        egui::Grid::new("entetes").num_columns(2).spacing([8.0, 2.0]).show(ui, |ui| {
            for (k, v) in [("De", &l.message.de), ("À", &l.message.a), ("Cc", &l.message.cc), ("Date", &l.message.date)] {
                if !v.is_empty() {
                    ui.label(egui::RichText::new(k).color(couleur(Role::Discret, sombre)));
                    ui.label(v);
                    ui.end_row();
                }
            }
        });
        if let Some(t) = score_communautaire(&self.scores, &l.message.de) {
            ui.label(egui::RichText::new(format!(" {t} ")).strong().color(egui::Color32::WHITE).background_color(apparence::VIOLET));
        }
        let (resume, _) = l.provenance.resume();
        // Badge à la taille des en-têtes : vert si tout passe, orange si partiel,
        // rouge si quelque chose cloche.
        let (fond, texte, signe) = match l.provenance.niveau() {
            crate::provenance::Niveau::Bon => (egui::Color32::from_rgb(0x1f, 0x7a, 0x2e), egui::Color32::WHITE, "✓"),
            crate::provenance::Niveau::Partiel => (egui::Color32::from_rgb(0xf0, 0xb4, 0x3c), egui::Color32::from_rgb(0x0f, 0x1c, 0x2e), "~"),
            crate::provenance::Niveau::Probleme => (egui::Color32::from_rgb(0xb9, 0x1c, 0x1c), egui::Color32::WHITE, "⚠"),
        };
        let entete_provenance = egui::RichText::new(format!(" {signe} {resume} ")).color(texte).background_color(fond);
        egui::CollapsingHeader::new(entete_provenance).id_salt(("provenance", uid)).show(ui, |ui| {
            for a in &l.provenance.alertes {
                message(ui, Role::Alerte, sombre, format!("⚠ {a}"));
            }
            // Le titre d'un bloc repliable ne se sélectionne pas : le résumé est
            // repris ici, à copier.
            ui.add(egui::Label::new(resume.as_str()).selectable(true));
            if let Some(d) = &l.provenance.domaine_expediteur {
                ui.add(egui::Label::new(format!("Expéditeur affiché : {d}")).selectable(true));
            }
            if !l.provenance.signataires.is_empty() {
                ui.add(egui::Label::new(format!("Signé (DKIM) par : {}", l.provenance.signataires.join(", "))).selectable(true));
            }
            for (i, r) in l.provenance.relais.iter().enumerate() {
                ui.add(egui::Label::new(egui::RichText::new(format!("{}. {r}", i + 1)).small().monospace()).selectable(true));
            }
        });
        // `Some(toujours)` : charger les images, et faire confiance à l'expéditeur si `toujours`.
        let mut images: Option<bool> = None;
        // Le geste choisi dans la barre, appliqué une fois le message dessiné.
        let mut action: Option<ActionMessage> = None;
        let enveloppe = self.liste.as_ref().and_then(|p| p.enveloppes.iter().find(|e| e.uid == uid)).cloned();
        // Hors ligne, le cache se lit mais rien ne part au serveur.
        let en_ligne = !self.hors_ligne.contains_key(&compte);
        ui.scope(|ui| {
        if !en_ligne {
            ui.disable();
        }
        // Une seule ligne d'icônes, chacune avec son info-bulle, en grand : ce
        // sont les gestes les plus fréquents de la fenêtre.
        ui.horizontal(|ui| {
            ui.spacing_mut().button_padding = egui::vec2(10.0, 6.0);
            ui.spacing_mut().interact_size = egui::vec2(36.0, 32.0);
            ui.style_mut().text_styles.insert(egui::TextStyle::Button, egui::FontId::proportional(20.0));
            if self.dossier_de_role(&compte, "drafts").as_deref() == Some(dossier.as_str()) && ui.button("✏").on_hover_text("Modifier le brouillon").clicked() {
                action = Some(ActionMessage::Modifier);
            }
            if ui.button("↩").on_hover_text("Répondre (R)").clicked() {
                action = Some(ActionMessage::Repondre);
            }
            if ui.button("↩↩").on_hover_text("Répondre à tous (Maj+R)").clicked() {
                action = Some(ActionMessage::RepondreTous);
            }
            if ui.button("↪").on_hover_text("Transférer (F)").clicked() {
                action = Some(ActionMessage::Transferer);
            }
            // Ouvrir le marque lu : l'œil barré le repasse en non lu, l'œil ouvert
            // le remarque lu. Aucune police embarquée n'a d'œil fermé : le trait
            // est dessiné.
            let lu = enveloppe.as_ref().is_none_or(|e| e.lu);
            let oeil = ui.button("👁").on_hover_text(if lu { "Marquer non lu (U)" } else { "Marquer lu" });
            if lu {
                let r = oeil.rect.shrink(5.0);
                ui.painter().line_segment([r.left_bottom(), r.right_top()], egui::Stroke::new(1.5, ui.visuals().text_color()));
            }
            if oeil.clicked() {
                action = Some(ActionMessage::MarquerLu(!lu));
            }
            let suivi = enveloppe.as_ref().is_some_and(|e| e.marque);
            if ui.button(if suivi { "★" } else { "☆" }).on_hover_text(if suivi { "Ne plus suivre (S)" } else { "Suivre (S)" }).clicked() {
                action = Some(ActionMessage::Suivre(!suivi));
            }
            let confiance = self.est_de_confiance(&l.message.de);
            let bouclier = egui::RichText::new("🛡").color(if confiance { couleur(Role::Succes, sombre) } else { couleur(Role::Discret, sombre) });
            let bulle = if confiance { "Expéditeur de confiance : images affichées d'office, jamais classé spam" } else { "Faire confiance à l'expéditeur : images affichées d'office, jamais classé spam" };
            if ui.add_enabled(!confiance, egui::Button::new(bouclier)).on_hover_text(bulle).on_disabled_hover_text(bulle).clicked() {
                action = Some(ActionMessage::Confiance);
            }
            if self.corbeille(&compte).is_some_and(|c| c != dossier)
                && ui.button(egui::RichText::new("🗑").color(couleur(Role::Alerte, sombre))).on_hover_text("Mettre à la corbeille (Suppr)").clicked()
            {
                action = Some(ActionMessage::Corbeille);
            }
            // Dans un dossier de spam : le geste inverse, en un clic.
            let dans_le_spam = self.arbre(&compte).is_some_and(|ds| ds.iter().any(|d| d.nom == dossier && d.role == Some("junk")));
            if dans_le_spam
                && ui
                    .button(egui::RichText::new("✔ Pas un spam").color(couleur(Role::Succes, sombre)))
                    .on_hover_text("Faire confiance à l'expéditeur et renvoyer le message en Réception ; ses prochains messages y reviendront d'eux-mêmes")
                    .clicked()
            {
                action = Some(ActionMessage::PasUnSpam);
            }
            if ui.button(egui::RichText::new("🚫").color(apparence::VIOLET)).on_hover_text("Spam : signaler, bloquer l'expéditeur partout, et mettre en quarantaine").clicked() {
                action = Some(ActionMessage::Spam);
            }
            // Plein orange, le seul bouton rempli de la barre : il se repère d'un coup d'œil.
            if l.desabonnement.is_some()
                && ui
                    .add(egui::Button::new(egui::RichText::new("✉ Se désabonner").color(egui::Color32::WHITE)).fill(apparence::ORANGE))
                    .on_hover_text("Se désabonner de cette liste et bloquer l'expéditeur : ses prochains messages iront au spam")
                    .clicked()
            {
                action = Some(ActionMessage::Desabonner);
            }
        });
        });
        // Les cases cochées, rendues à la lecture après le volet ; et l'ordre
        // d'enregistrer celles-là, sans passer par l'aperçu.
        let mut cochees = l.cochees.clone();
        let mut enregistrer_cochees = false;
        if !l.message.pieces.is_empty() {
            ui.horizontal_wrapped(|ui| {
                let n = l.message.pieces.len();
                if n > 1 {
                    let mut tout = cochees.len() == n;
                    if ui.checkbox(&mut tout, "Tout").changed() {
                        cochees = if tout { (0..n).collect() } else { Default::default() };
                    }
                }
                let libelle = if cochees.is_empty() { "💾 Enregistrer".to_string() } else { format!("💾 Enregistrer ({})", cochees.len()) };
                if ui.add_enabled(!cochees.is_empty(), egui::Button::new(libelle)).on_hover_text("Enregistrer les pièces cochées").on_disabled_hover_text("Cocher les pièces à enregistrer").clicked() {
                    enregistrer_cochees = true;
                }
                for (i, p) in l.message.pieces.iter().enumerate() {
                    let mut cochee = cochees.contains(&i);
                    if ui.checkbox(&mut cochee, "").on_hover_text("À enregistrer").changed() {
                        if cochee {
                            cochees.insert(i);
                        } else {
                            cochees.remove(&i);
                        }
                    }
                    // Une pièce à risque le dit, en rouge, avant qu'on l'enregistre.
                    let danger = crate::securite::danger_piece(&p.nom, &p.contenu);
                    let texte = format!("{}📎 {} ({})", if danger.is_some() { "⚠ " } else { "" }, p.nom, taille(p.contenu.len()));
                    let texte = match &danger {
                        Some(_) => egui::RichText::new(texte).color(couleur(Role::Alerte, sombre)),
                        None => egui::RichText::new(texte),
                    };
                    let bulle = match &danger {
                        Some(d) if crate::securite::est_zip(&p.nom, &p.contenu) => format!("{d}\nVoir le contenu de l'archive"),
                        Some(d) => format!("{d}\nOuvrir (sans aperçu)"),
                        None => "Aperçu".into(),
                    };
                    let ext = p.nom.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
                    pastille_piece(ui, genre_piece(&ext));
                    if ui.button(texte).on_hover_text(bulle).clicked() {
                        ouvrir_piece = Some(i);
                    }
                }
            });
        }
        if let Some(i) = &self.info {
            message(ui, Role::Succes, sombre, i);
        }
        // Ce que la sécurité a écarté : traceurs, et images distantes pas encore chargées.
        let distantes = l.sources.iter().filter(|s| !s.starts_with("cid:") && !l.images.contains_key(*s)).count();
        if !l.traceurs.is_empty() || distantes > 0 {
            ui.horizontal(|ui| {
                if !l.traceurs.is_empty() {
                    let mut domaines = l.traceurs.clone();
                    domaines.sort();
                    domaines.dedup();
                    ui.label(egui::RichText::new(format!("🕵 {} traceur(s) bloqué(s)", l.traceurs.len())).small().color(couleur(Role::Alerte, sombre)))
                        .on_hover_text(format!("Images espions jamais chargées, qui auraient signalé votre lecture :\n{}", domaines.join("\n")));
                }
                if distantes > 0 {
                    ui.label(egui::RichText::new(format!("🖼 {distantes} image(s) masquée(s)")).small().color(couleur(Role::Discret, sombre)));
                    if ui.small_button("Afficher").on_hover_text("Télécharge les images de ce message (les traceurs restent bloqués)").clicked() {
                        images = Some(false);
                    }
                    if ui.small_button("Toujours pour cet expéditeur").on_hover_text("Marque l'expéditeur comme de confiance : ses images s'afficheront d'office").clicked() {
                        images = Some(true);
                    }
                }
            });
        }
        // Sélecteur HTML | Texte : proposé seulement si le message a une partie
        // HTML (sinon il n'y a rien à basculer). Le choix est gardé dans les prefs.
        let texte_force = self.prefs.corps_texte;
        if !l.blocs.is_empty() {
            ui.horizontal(|ui| {
                if ui.selectable_label(!texte_force, "HTML").clicked() && texte_force {
                    basculer = Some(false);
                }
                if ui.selectable_label(texte_force, "Texte").on_hover_text("Afficher le corps en texte brut").clicked() && !texte_force {
                    basculer = Some(true);
                }
            });
        }
        ui.separator();
        let mut lien: Option<(String, String)> = None;
        egui::ScrollArea::vertical().id_salt("corps").auto_shrink([false, false]).show(ui, |ui| {
            if !l.blocs.is_empty() && !texte_force {
                lien = message::rendre(ui, &l.blocs, &l.images);
            } else if let Some(t) = l.message.texte.as_deref().filter(|t| !t.trim().is_empty()) {
                lien = message::rendre(ui, &crate::html::depuis_texte(t), &l.images);
            } else if let Some(h) = &l.message.html {
                lien = message::rendre(ui, &crate::html::depuis_texte(&crate::html::en_texte(h)), &l.images);
            } else {
                ui.label(egui::RichText::new("(message vide)").italics());
            }
        });

        if let Some((texte, url)) = lien {
            self.dialogue = Some(DialogueDossier::Lien { analyse: crate::securite::analyser_lien(&texte, &url), sans_suivi: true });
        }
        if let Some(toujours) = images {
            self.charger_images(toujours);
        }
        if let Some(v) = basculer {
            self.prefs.corps_texte = v;
            self.prefs.enregistrer();
        }
        if let Some(l) = &mut self.lecture {
            if enregistrer_cochees {
                let pieces = cochees.iter().filter_map(|&i| l.message.pieces.get(i)).map(|p| (p.nom.clone(), p.contenu.clone())).collect();
                l.cochees = Default::default();
                self.enregistrer_pieces(pieces);
            } else {
                l.cochees = cochees;
            }
        }
        if let Some(i) = ouvrir_piece {
            let pieces = self.lecture.as_ref().expect("lecture").message.pieces.clone();
            self.ouvrir_apercu(pieces, i);
        }
        if let Some(a) = action {
            self.appliquer_action(a);
        }
    }

    /// La file des envois différés : « Reprendre » retire le message de la file
    /// et le rouvre en rédaction, pour le modifier, l'envoyer ou le reprogrammer.
    fn fenetre_differes(&mut self, ctx: &egui::Context) {
        let mut ouvert = true;
        let mut reprendre: Option<String> = None;
        dialogue(ctx, "Envois différés", "differes", &self.prefs, |w| w.default_width(640.0)).open(&mut ouvert).show(ctx, |ui| {
            let sombre = ui.visuals().dark_mode;
            egui::Grid::new("grille_differes").striped(true).num_columns(4).show(ui, |ui| {
                for d in &self.differes {
                    ui.label(crate::smtp::heure_lisible(d.le));
                    ui.label(&d.compte);
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new(if d.brouillon.sujet.trim().is_empty() { "(sans sujet)" } else { d.brouillon.sujet.as_str() }).strong());
                        ui.label(format!("À : {}", d.brouillon.a));
                        if let Some(e) = &d.erreur {
                            ui.label(egui::RichText::new(format!("Échec : {e}")).color(couleur(Role::Erreur, sombre)));
                        }
                    });
                    if ui.button("Reprendre").on_hover_text("Retirer de la file et rouvrir en rédaction").clicked() {
                        reprendre = Some(d.id.clone());
                    }
                    ui.end_row();
                }
            });
        });
        if !ouvert {
            self.voir_differes = false;
        }
        let Some(id) = reprendre else { return };
        if self.redaction.is_some() {
            self.info = Some("Terminez d'abord le message en cours de rédaction".into());
            return;
        }
        match crate::smtp::retirer_differe(&id) {
            Ok(Some(d)) => {
                self.differes.retain(|x| x.id != id);
                self.rediger(d.compte.clone(), d.brouillon.clone());
                if let Some(r) = &mut self.redaction {
                    r.origine = d.origine.clone();
                    // L'heure d'origine déjà saisie : modifier puis reprogrammer en un clic.
                    r.plus_tard = Some(crate::smtp::heure_lisible(d.le));
                    r.differe = Some(d);
                }
            }
            Ok(None) => {
                self.differes.retain(|x| x.id != id);
                self.info = Some("Ce message vient de partir".into());
            }
            Err(e) => self.info = Some(format!("File des envois différés : {e:#}")),
        }
    }

    /// Ferme la rédaction sans l'envoyer ; un envoi différé repris retourne dans
    /// la file, inchangé. Rend `false` s'il n'y avait pas de rédaction ouverte.
    fn abandonner_redaction(&mut self) -> bool {
        let Some(r) = self.redaction.take() else { return false };
        self.oublier_auto(Some(&r));
        if let Some(d) = r.differe {
            match crate::smtp::differer(&d.compte, d.brouillon, d.le, d.origine) {
                Ok(d) => {
                    self.info = Some(format!("Envoi différé conservé, le {}", crate::smtp::heure_lisible(d.le)));
                    self.differes.push(d);
                    self.differes.sort_by_key(|d| d.le);
                }
                Err(e) => self.info = Some(format!("❌ envoi différé perdu, file illisible : {e:#}")),
            }
        }
        true
    }

    /// Ouvre une rédaction. Une rédaction déjà ouverte (réduite ou non) n'est
    /// jamais écrasée : elle revient au premier plan, et `false` est rendu.
    fn rediger(&mut self, compte: String, b: Brouillon) -> bool {
        if let Some(r) = &mut self.redaction {
            r.reduite = false;
            self.info = Some("Terminez d'abord le message en cours de rédaction".into());
            return false;
        }
        self.info = None;
        if !self.dossiers.contains_key(&compte) {
            self.envoyer(Ordre::Dossiers { compte: compte.clone() });
        }
        // Une réponse au message affiché : on retient l'original, marqué répondu à l'envoi.
        let origine = self
            .lecture
            .as_ref()
            .filter(|l| b.en_reponse_a.is_some() && b.en_reponse_a == l.message.message_id)
            .map(|l| (l.dossier.clone(), l.message.uid));
        let b_ouvert = b.clone();
        self.redaction = Some(Redaction { compte, b, origine, suggestion: None, remplace: None, saisie: Default::default(), en_cours: false, erreur: None, chemin: String::new(), focus_corps: false, plus_tard: None, differe: None, reduite: false, jeton: uuid::Uuid::new_v4().to_string(), auto: b_ouvert, auto_le: None, auto_dossier: None, auto_heure: None, suspendu: None, detourne: None });
        // Écrire ramène à la boîte : Paramètres et Spam se referment.
        self.parametres.ouvert = false;
        self.spam.ouvert = false;
        true
    }

    /// Enregistrement automatique de la rédaction : dès la première
    /// modification, puis au plus une fois par minute, et seulement si elle a
    /// changé depuis le dernier dépôt. Appelé à chaque image.
    fn autosauver(&mut self, ctx: &egui::Context) {
        const INTERVALLE: std::time::Duration = std::time::Duration::from_secs(60);
        let Some(r) = &self.redaction else { return };
        if r.en_cours || r.b == r.auto {
            return;
        }
        // Le minuteur doit tourner sans événement de la fenêtre.
        ctx.request_repaint_after(std::time::Duration::from_secs(5));
        if r.auto_le.is_some_and(|t| t.elapsed() < INTERVALLE) {
            return;
        }
        let compte = r.compte.clone();
        let Some(dossier) = self.dossier_de_role(&compte, "drafts") else { return };
        let r = self.redaction.as_mut().expect("rédaction");
        r.auto_le = Some(std::time::Instant::now());
        r.auto_dossier = Some(dossier.clone());
        let o = Ordre::Autosauver { compte, dossier, jeton: r.jeton.clone(), brouillon: Some(Box::new(r.b.clone())) };
        self.envoyer(o);
    }

    /// La rédaction est terminée (envoyée, enregistrée, programmée ou
    /// abandonnée) : ses copies automatiques quittent les Brouillons.
    fn oublier_auto(&mut self, r: Option<&Redaction>) {
        if let Some((r, dossier)) = r.and_then(|r| r.auto_dossier.clone().map(|d| (r, d))) {
            self.envoyer(Ordre::Autosauver { compte: r.compte.clone(), dossier, jeton: r.jeton.clone(), brouillon: None });
        }
    }

    fn dossier_de_role(&self, compte: &str, role: &str) -> Option<String> {
        self.arbre(compte)?.iter().find(|d| d.role == Some(role)).map(|d| d.nom.clone())
    }

    fn panneau_redaction(&mut self, ui: &mut egui::Ui) {
        let sombre = ui.visuals().dark_mode;
        // Fichiers déposés dans la fenêtre : ils rejoignent les pièces jointes.
        let deposes: Vec<std::path::PathBuf> =
            ui.ctx().input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        let noms: Vec<(String, String)> = self.comptes.iter().map(|c| (c.nom.clone(), c.email.clone())).collect();
        // Le carnet : d'abord les expéditeurs de confiance et les adresses des
        // comptes, puis les correspondants (déjà écrits), du plus fréquent au plus rare.
        let mut surs: Vec<String> = self.confiance.iter().filter(|a| a.contains('@')).cloned().chain(self.comptes.iter().map(|c| c.email.to_lowercase())).collect();
        surs.sort();
        let mut vus = std::collections::HashSet::new();
        let carnet: Vec<String> = surs.into_iter().chain(self.correspondants.iter().cloned()).filter(|a| vus.insert(a.clone())).collect();
        let Some(r) = &mut self.redaction else { return };
        for chemin in deposes {
            joindre(r, &chemin);
        }
        let mut action: Option<&'static str> = None;
        // Capsule glissée d'un champ à l'autre : (champ source, adresse, champ
        // cible). Appliqué après la grille, où À/Cc/Cci sont empruntés en //.
        let mut deplacement: Option<(usize, String, usize)> = None;
        egui::Grid::new("redaction").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
            ui.label("De");
            egui::ComboBox::from_id_salt("de")
                .selected_text(noms.iter().find(|(n, _)| *n == r.compte).map(|(_, e)| e.as_str()).unwrap_or(""))
                .show_ui(ui, |ui| {
                    for (n, e) in &noms {
                        ui.selectable_value(&mut r.compte, n.clone(), e);
                    }
                });
            ui.end_row();
            let (suggestion, saisies) = (&mut r.suggestion, &mut r.saisie);
            let sombre = ui.visuals().dark_mode;
            for (i, (libelle, champ)) in [("À", &mut r.b.a), ("Cc", &mut r.b.cc), ("Cci", &mut r.b.cci)].into_iter().enumerate() {
                ui.label(libelle);
                let saisie = &mut saisies[i];
                // Une pastille par adresse (× pour la retirer, glisser son nom
                // pour la déplacer vers À / Cc / Cci), puis la saisie : virgule,
                // point-virgule, Entrée ou sortie du champ en font une pastille.
                let te = ui
                    .horizontal_wrapped(|ui| {
                        let adresses = adresses_de(champ);
                        let mut retirer = None;
                        for (k, a) in adresses.iter().enumerate() {
                            egui::Frame::new()
                                .fill(apparence::BRUME.de(sombre))
                                .corner_radius(10.0)
                                .inner_margin(egui::Margin::symmetric(8, 2))
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    // Seul le nom est la poignée de glisser : le ×
                                    // reste un bouton, et une poignée à part n'avale
                                    // pas son clic.
                                    ui.dnd_drag_source(egui::Id::new(("capsule", i, k)), (i, a.clone()), |ui| {
                                        ui.label(nom_seul(a)).on_hover_text(a);
                                    });
                                    if ui.add(egui::Button::new(egui::RichText::new("×").color(couleur(Role::Discret, sombre))).frame(false)).on_hover_text("Retirer").clicked() {
                                        retirer = Some(k);
                                    }
                                });
                        }
                        let vide_avant = saisie.is_empty();
                        let indice = if adresses.is_empty() { "adresse, puis virgule ou Entrée" } else { "" };
                        let te = ui.add(egui::TextEdit::singleline(saisie).id_salt(("champ_redaction", i)).hint_text(indice).desired_width(ui.available_width().max(180.0)));
                        if vide_avant && te.has_focus() && ui.input(|x| x.key_pressed(egui::Key::Backspace)) && !adresses.is_empty() {
                            retirer = Some(adresses.len() - 1);
                        }
                        if let Some(k) = retirer {
                            let mut v = adresses;
                            v.remove(k);
                            *champ = v.join(", ");
                        }
                        let fin = saisie.trim_end().ends_with([',', ';']) && saisie.matches('"').count() % 2 == 0;
                        if fin {
                            valider_saisie(champ, saisie);
                        }
                        te
                    })
                    .inner;
                // Capsule lâchée sur la zone de saisie de cette ligne : déplacement
                // (détecté sur le champ texte lui-même, sans widget couvrant qui
                // volerait les clics d'édition).
                if let Some(p) = te.dnd_release_payload::<(usize, String)>() {
                    if p.0 != i {
                        deplacement = Some((p.0, p.1.clone(), i));
                    }
                }
                ui.end_row();
                if te.has_focus() {
                    *suggestion = Some(i);
                }
                // Sous le champ en cours : les adresses sûres qui contiennent ce
                // qu'on tape. La liste reste affichée quand le champ perd le focus
                // au clic, sinon le clic n'arriverait jamais.
                if *suggestion == Some(i) {
                    let frappe = saisie.trim().to_lowercase();
                    let deja = champ.to_lowercase();
                    let propositions: Vec<&String> = if frappe.is_empty() { Vec::new() } else { carnet.iter().filter(|a| a.contains(&frappe) && !deja.contains(a.as_str())).take(8).collect() };
                    if !propositions.is_empty() {
                        ui.label("");
                        ui.horizontal_wrapped(|ui| {
                            for a in propositions {
                                if ui.small_button(a).on_hover_text("Cliquer pour l'ajouter").clicked() {
                                    *saisie = a.clone();
                                    valider_saisie(champ, saisie);
                                    te.request_focus();
                                }
                            }
                        });
                        ui.end_row();
                    }
                }
                // La sortie du champ valide la frappe APRÈS les suggestions : le
                // clic sur l'une d'elles fait perdre le focus dans la même image,
                // et valider avant viderait la liste sous le clic.
                if te.lost_focus() {
                    valider_saisie(champ, saisie);
                    // Entrée valide la capsule et garde la ligne : on enchaîne une
                    // adresse sans recliquer (la virgule et le clic le font déjà).
                    if ui.input(|x| x.key_pressed(egui::Key::Enter)) {
                        te.request_focus();
                    }
                }
            }
            ui.label("Sujet");
            ui.add(egui::TextEdit::singleline(&mut r.b.sujet).id_salt(("champ_redaction", 3)).desired_width(f32::INFINITY));
            ui.end_row();
        });
        // Déplacement d'une capsule lâchée sur un autre champ : retrait de la
        // source, ajout à la cible (sans doublon). Hors de la grille, où les
        // trois champs étaient empruntés simultanément.
        if let Some((src, addr, dst)) = deplacement {
            let s = champ_dest(&mut r.b, src);
            let mut v = adresses_de(s);
            v.retain(|x| x != &addr);
            *s = v.join(", ");
            let d = champ_dest(&mut r.b, dst);
            let mut v = adresses_de(d);
            if !v.iter().any(|x| x == &addr) {
                v.push(addr);
            }
            *d = v.join(", ");
        }
        ui.horizontal_wrapped(|ui| {
            let mut retirer = None;
            for (i, p) in r.b.pieces.iter().enumerate() {
                if ui.button(egui::RichText::new(format!("📎 {} ({}) ✖", p.nom, taille(p.contenu.len())))).on_hover_text("Retirer").clicked() {
                    retirer = Some(i);
                }
            }
            if let Some(i) = retirer {
                r.b.pieces.remove(i);
            }
        });
        ui.horizontal(|ui| {
            // Fenêtre native (rfd) : Windows, macOS, Linux (xdg-portal). Absente
            // sur Android, où le dépôt n'existe pas non plus — portage à part.
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if ui.button("📎 Parcourir…").on_hover_text("Choisir un ou plusieurs fichiers à joindre").clicked() {
                action = Some("parcourir");
            }
            ui.add(egui::TextEdit::singleline(&mut r.chemin).hint_text("ou saisir un chemin, ou déposer le fichier dans la fenêtre"));
            if ui.button("Joindre").clicked() && !r.chemin.trim().is_empty() {
                let chemin = std::path::PathBuf::from(r.chemin.trim());
                joindre(r, &chemin);
                if r.erreur.is_none() {
                    r.chemin.clear();
                }
            }
            // Image du presse-papier : inline à l'endroit du curseur, ou jointe
            // ( ; Ctrl+V est intercepté par egui-winit, d'où les boutons).
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if ui.button("🖼 Coller l'image").on_hover_text("Insérer l'image du presse-papier à la position du curseur").clicked() {
                match png_presse_papier() {
                    Some(png) => coller_image_inline(r, ui.ctx(), png),
                    None => r.erreur = Some("Aucune image dans le presse-papier".into()),
                }
            }
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if ui.button("📎 Image en pièce jointe").on_hover_text("Joindre l'image du presse-papier").clicked() {
                match png_presse_papier() {
                    Some(png) => {
                        let nom = format!("image-{}.png", chrono::Local::now().format("%Y%m%d-%H%M%S"));
                        r.b.pieces.push(Piece { nom, type_mime: "image/png".into(), contenu: png, cid: None });
                        r.erreur = None;
                    }
                    None => r.erreur = Some("Aucune image dans le presse-papier".into()),
                }
            }
        });
        ui.horizontal(|ui| {
            let pret = !r.en_cours && !(r.b.a.trim().is_empty() && r.b.cc.trim().is_empty() && r.b.cci.trim().is_empty() && r.saisie.iter().all(|x| x.trim().is_empty()));
            // Fonds pleins : les deux gestes qui font partir le message se repèrent d'un coup d'œil.
            let envoyer = egui::Button::new(egui::RichText::new("Envoyer").color(apparence::SUR_AZUR.de(sombre))).fill(couleur(Role::Accent, sombre));
            if ui.add_enabled(pret, envoyer).clicked() {
                action = Some("envoyer");
            }
            let brouillon = egui::Button::new(egui::RichText::new("Enregistrer le brouillon").color(egui::Color32::BLACK)).fill(couleur(Role::Succes, sombre));
            if ui.add_enabled(!r.en_cours, brouillon).clicked() {
                action = Some("brouillon");
            }
            if ui.add_enabled(pret, egui::Button::new("🕓 Plus tard…")).on_hover_text("Programmer l'envoi à une date et une heure").clicked() {
                r.plus_tard = match r.plus_tard {
                    Some(_) => None,
                    // Demain 8 h par défaut.
                    None => Some((chrono::Local::now() + chrono::Duration::days(1)).format("%Y-%m-%d 08:00").to_string()),
                };
            }
            ui.checkbox(&mut r.b.important, egui::RichText::new("! Important").color(couleur(Role::Alerte, sombre)))
                .on_hover_text("Marque le message prioritaire chez le destinataire (X-Priority, Importance)");
            if ui.button("Annuler").clicked() {
                action = Some("annuler");
            }
            if r.en_cours {
                ui.spinner();
            }
            if let Some(h) = &r.auto_heure {
                ui.label(egui::RichText::new(format!("enregistré à {h}")).small().color(couleur(Role::Discret, sombre)))
                    .on_hover_text("Copie automatique dans les Brouillons, refaite chaque minute après une modification");
            }
        });
        if let Some(heure) = &mut r.plus_tard {
            ui.horizontal(|ui| {
                ui.label("Envoyer le");
                ui.add(egui::TextEdit::singleline(heure).desired_width(140.0).hint_text("AAAA-MM-JJ HH:MM"));
                if ui.button("Programmer").clicked() {
                    action = Some("differer");
                }
                ui.label(egui::RichText::new("La fenêtre de Mathis doit être ouverte à cette heure-là").small().weak());
            });
        }
        // Une adresse tapée mais pas encore validée part quand même.
        if matches!(action, Some("envoyer" | "brouillon" | "differer")) {
            let [a, cc, cci] = &mut r.saisie;
            valider_saisie(&mut r.b.a, a);
            valider_saisie(&mut r.b.cc, cc);
            valider_saisie(&mut r.b.cci, cci);
        }
        // Contrôles avant l'envoi : destinataires visibles,
        // pièces dangereuses, liens suivis, réponse vers un Reply-To détourné.
        // Chacun se corrige d'un bouton ; corrigés, l'envoi suspendu repart.
        let moi = noms.iter().find(|(n, _)| *n == r.compte).map(|(_, e)| e.to_lowercase()).unwrap_or_default();
        if let Some(a @ ("envoyer" | "differer")) = action {
            if !alertes_envoi(&r.b, &moi, r.detourne.as_ref()).is_empty() {
                r.suspendu = Some(if a == "envoyer" { "envoyer" } else { "differer" });
                action = None;
            }
        }
        if let Some(suspendue) = r.suspendu {
            let alertes = alertes_envoi(&r.b, &moi, r.detourne.as_ref());
            let mut corrige = false;
            egui::Frame::new().fill(couleur(Role::Alerte, sombre).gamma_multiply(0.15)).inner_margin(6.0).corner_radius(4.0).show(ui, |ui| {
                ui.label(egui::RichText::new("Avant d'envoyer :").strong());
                for al in &alertes {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!("⚠ {}", al.texte()));
                        match al {
                            AlerteEnvoi::Visibles(_) => {
                                if ui.button("Passer en Cci").on_hover_text("Tous les destinataires en Cci, votre adresse en À").clicked() {
                                    passer_en_cci(&mut r.b, &moi);
                                    corrige = true;
                                }
                            }
                            AlerteEnvoi::Liens(_) => {
                                if ui.button("Nettoyer les liens").on_hover_text("Retire utm_, fbclid… des adresses du message").clicked() {
                                    r.b.corps = nettoyer_liens(&r.b.corps);
                                    corrige = true;
                                }
                            }
                            AlerteEnvoi::Detourne { expediteur, .. } => {
                                if ui.button("Répondre à l'expéditeur").clicked() {
                                    remplacer_destinataire(&mut r.b, &r.detourne.as_ref().map(|d| d.0.clone()).unwrap_or_default(), expediteur);
                                    r.detourne = None;
                                    corrige = true;
                                }
                            }
                            AlerteEnvoi::Piece(_) => {}
                        }
                    });
                }
                ui.horizontal(|ui| {
                    if ui.button("Envoyer quand même").clicked() {
                        r.suspendu = None;
                        action = Some(suspendue);
                    }
                    if ui.button("Revenir").clicked() {
                        r.suspendu = None;
                    }
                });
            });
            // Plus rien à signaler après une correction : l'envoi repart.
            if corrige && alertes_envoi(&r.b, &moi, r.detourne.as_ref()).is_empty() {
                r.suspendu = None;
                action = Some(suspendue);
            }
        }
        if let Some(e) = &r.erreur {
            message(ui, Role::Erreur, sombre, e);
        }
        ui.separator();
        // Mise en forme : les boutons (ou Ctrl+B, Ctrl+U) entourent la
        // sélection de balises, que le corps affiche en forme.
        let id_corps = egui::Id::new("corps_texte_redaction");
        let mut baliser: Option<&str> = None;
        ui.horizontal(|ui| {
            ui.add_enabled_ui(r.b.html, |ui| {
                for (balise, texte, bulle) in [
                    (crate::smtp::BALISES[0], egui::RichText::new(" G ").gras(), "Gras (Ctrl+B)"),
                    (crate::smtp::BALISES[1], egui::RichText::new(" S ").underline(), "Souligné (Ctrl+U)"),
                    (crate::smtp::BALISES[2], egui::RichText::new(" B ").strikethrough(), "Barré"),
                ] {
                    if ui.button(texte).on_hover_text(bulle).on_disabled_hover_text("Mise en forme en HTML seulement").clicked() {
                        baliser = Some(balise);
                    }
                }
            });
            ui.separator();
            let avant = r.b.html;
            ui.selectable_value(&mut r.b.html, true, "HTML").on_hover_text("Envoi en HTML (et texte) : la mise en forme est gardée");
            ui.selectable_value(&mut r.b.html, false, "Texte").on_hover_text("Envoi en texte brut : les balises sont retirées");
            if avant && !r.b.html {
                r.b.corps = crate::smtp::sans_balises(&r.b.corps);
            }
        });
        if r.b.html && ui.memory(|m| m.has_focus(id_corps)) {
            // Pris avant le champ : egui efface la ligne sur Ctrl+U.
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::B)) {
                baliser = Some(crate::smtp::BALISES[0]);
            }
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::U)) {
                baliser = Some(crate::smtp::BALISES[1]);
            }
        }
        if let Some(balise) = baliser {
            baliser_selection(ui.ctx(), id_corps, &mut r.b.corps, balise);
        }
        let html = r.b.html;
        let mut mise_en_forme = |ui: &egui::Ui, texte: &dyn egui::TextBuffer, largeur: f32| {
            let texte = texte.as_str();
            let police = egui::TextStyle::Body.resolve(ui.style());
            let (normal, faible) = (ui.visuals().text_color(), ui.visuals().weak_text_color());
            let mut job = egui::text::LayoutJob::default();
            job.wrap.max_width = largeur;
            let morceaux = if html { crate::smtp::segments(texte) } else { vec![(0..texte.len(), crate::smtp::Forme::default())] };
            // Les adresses web partent en liens dans un envoi HTML : elles s'affichent comme telles.
            let adresses = if html { crate::smtp::liens(texte) } else { Vec::new() };
            let lien = ui.visuals().hyperlink_color;
            for (plage, f) in morceaux {
                // Balise de forme ou <img> : affichée en gris atténué, sans
                // mise en forme ni lien.
                let discret = f.balise || f.image;
                let mut format = egui::TextFormat::simple(police.clone(), if discret { faible } else { normal });
                if !discret {
                    if f.gras {
                        format.font_id = apparence::police_grasse(police.size);
                    }
                    if f.souligne {
                        format.underline = egui::Stroke::new(1.0, normal);
                    }
                    if f.barre {
                        format.strikethrough = egui::Stroke::new(1.0, normal);
                    }
                }
                for (r, adresse) in crate::smtp::par_liens(plage, if discret { &adresses[..0] } else { &adresses[..] }) {
                    let mut format = format.clone();
                    if adresse.is_some() {
                        format.color = lien;
                        format.underline = egui::Stroke::new(1.0, lien);
                    }
                    job.append(&texte[r], 0.0, format);
                }
            }
            ui.ctx().fonts_mut(|f| f.layout_job(job))
        };
        // Le corps occupe ce qui reste de la fenêtre, quelle que soit sa taille.
        egui::ScrollArea::vertical().id_salt("corps_redaction").auto_shrink([false, false]).show(ui, |ui| {
            let hauteur = ui.available_height();
            // Page précédente / suivante : egui ne les gère pas dans un champ
            // texte. Pris avant le champ ; Maj étend la sélection.
            let page = if ui.memory(|m| m.has_focus(id_corps)) {
                ui.input_mut(|i| {
                    let maj = i.modifiers.shift;
                    if i.consume_key(egui::Modifiers::NONE, egui::Key::PageUp) || i.consume_key(egui::Modifiers::SHIFT, egui::Key::PageUp) {
                        Some((-1.0, maj))
                    } else if i.consume_key(egui::Modifiers::NONE, egui::Key::PageDown) || i.consume_key(egui::Modifiers::SHIFT, egui::Key::PageDown) {
                        Some((1.0, maj))
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            let sortie = egui::TextEdit::multiline(&mut r.b.corps)
                .id(id_corps)
                .layouter(&mut mise_en_forme)
                .desired_width(f32::INFINITY)
                .desired_rows(12)
                .min_size(egui::vec2(0.0, hauteur))
                .show(ui);
            if let (Some((sens, maj)), Some(plage)) = (page, sortie.state.cursor.char_range()) {
                let g = &sortie.galley;
                let ici = g.pos_from_cursor(plage.primary);
                let cible = g.cursor_from_pos(ici.center().to_vec2() + egui::vec2(0.0, sens * hauteur));
                let plage = if maj { egui::text::CCursorRange::two(plage.secondary, cible) } else { egui::text::CCursorRange::one(cible) };
                let mut etat = sortie.state.clone();
                etat.cursor.set_char_range(Some(plage));
                etat.store(ui.ctx(), id_corps);
                ui.scroll_to_rect(g.pos_from_cursor(cible).translate(sortie.galley_pos.to_vec2()), None);
                ui.ctx().request_repaint();
            }
            let champ = sortie.response;
            if r.focus_corps {
                if champ.has_focus() {
                    r.focus_corps = false;
                } else {
                    let mut etat = egui::TextEdit::load_state(ui.ctx(), id_corps).unwrap_or_default();
                    etat.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(0))));
                    etat.store(ui.ctx(), id_corps);
                    champ.request_focus();
                    ui.ctx().request_repaint();
                }
            }
        });

        match action {
            Some("annuler") => {
                self.abandonner_redaction();
            }
            Some("parcourir") => {
                self.envoyer(Ordre::ChoisirPieces);
            }
            Some(a) => {
                let (compte, b) = {
                    let r = self.redaction.as_ref().expect("rédaction");
                    (r.compte.clone(), r.b.clone())
                };
                let envoyes = self.dossier_de_role(&compte, "sent");
                let brouillons = self.dossier_de_role(&compte, "drafts");
                let r = self.redaction.as_mut().expect("rédaction");
                r.erreur = None;
                match a {
                    "envoyer" => {
                        r.en_cours = true;
                        self.envoyer(Ordre::Envoyer { compte, brouillon: Box::new(b), envoyes });
                    }
                    // Vérifié comme pour un envoi (destinataires, pièces), puis mis en file.
                    "differer" => {
                        let comptes = &self.comptes;
                        let fait = crate::smtp::lire_heure(r.plus_tard.as_deref().unwrap_or_default()).and_then(|le| {
                            let c = comptes.iter().find(|c| c.nom == compte).ok_or_else(|| anyhow::anyhow!("compte inconnu : {compte}"))?;
                            b.construire(c, false)?;
                            crate::smtp::differer(&compte, b, le, r.origine.clone())
                        });
                        match fait {
                            Err(e) => r.erreur = Some(format!("{e:#}")),
                            Ok(d) => {
                                // Un brouillon modifié puis programmé : l'ancien disparaît.
                                if let Some((dossier, uid)) = r.remplace.clone() {
                                    self.envoyer(Ordre::EffacerLot { compte: compte.clone(), dossier, uids: vec![uid] });
                                }
                                self.info = Some(format!("Envoi programmé le {}", crate::smtp::heure_lisible(d.le)));
                                self.differes.push(d);
                                self.differes.sort_by_key(|d| d.le);
                                let r = self.redaction.take();
                                self.oublier_auto(r.as_ref());
                            }
                        }
                    }
                    _ => match brouillons {
                        Some(dossier) => {
                            r.en_cours = true;
                            self.envoyer(Ordre::Deposer { compte, brouillon: Box::new(b), dossier, est_brouillon: true });
                        }
                        None => r.erreur = Some("Aucun dossier Brouillons connu pour ce compte".into()),
                    },
                }
            }
            None => {}
        }
    }

    fn panneau_spam(&mut self, ui: &mut egui::Ui) {
        let sombre = ui.visuals().dark_mode;
        if !self.spam.charge {
            self.spam.charge = true;
            self.envoyer(Ordre::ChargerSpam);
        }
        let mut decision: Option<(String, crate::spam::Decision)> = None;
        ui.horizontal(|ui| {
            ui.heading("Spam");
            for (i, t) in ["Adresses", "Domaines", "Autorisées"].iter().enumerate() {
                ui.selectable_value(&mut self.spam.filtre, i, *t);
            }
            if apparence::bouton_fermer(ui).clicked() {
                self.spam.ouvert = false;
            }
        });
        if let Some(i) = &self.spam.info {
            message(ui, Role::Info, sombre, i);
        }
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.spam.saisie).hint_text("adresse ou domaine"));
            let v = self.spam.saisie.trim().to_lowercase();
            if ui.add_enabled(!v.is_empty(), egui::Button::new("Bloquer")).clicked() {
                decision = Some((v.clone(), crate::spam::Decision::Bloquee));
            }
            if ui.add_enabled(!v.is_empty(), egui::Button::new("Autoriser")).clicked() {
                decision = Some((v, crate::spam::Decision::Autorisee));
            }
        });
        ui.separator();
        let filtre = self.spam.filtre;
        let lignes: Vec<&crate::spam::Ligne> = self
            .spam
            .lignes
            .iter()
            .filter(|l| match filtre {
                0 => l.genre == "adresse" && l.decision != crate::spam::Decision::Autorisee,
                1 => l.genre == "domaine" && l.decision != crate::spam::Decision::Autorisee,
                _ => l.decision == crate::spam::Decision::Autorisee,
            })
            .collect();
        ui.label(egui::RichText::new(format!("{} ligne(s)", lignes.len())).color(couleur(Role::Discret, sombre)));
        egui::ScrollArea::vertical().id_salt("spam").auto_shrink([false, false]).show(ui, |ui| {
            egui::Grid::new("grille_spam").num_columns(6).striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
                for t in ["Valeur", "Vu", "Dernière fois", "Décision", "Signalé", ""] {
                    ui.label(egui::RichText::new(t).gras());
                }
                ui.end_row();
                for l in lignes {
                    let texte = egui::RichText::new(&l.valeur);
                    ui.label(if l.bloque { texte.color(couleur(Role::Alerte, sombre)) } else { texte });
                    ui.label(l.occurrences.to_string());
                    ui.label(&l.dernier_vu);
                    ui.label(l.decision.libelle());
                    ui.label(l.signale.map(|c| c.to_string()).unwrap_or_else(|| "-".into()));
                    ui.horizontal(|ui| {
                        for d in [crate::spam::Decision::Bloquee, crate::spam::Decision::Autorisee, crate::spam::Decision::Auto] {
                            if d != l.decision && ui.small_button(d.libelle()).clicked() {
                                decision = Some((l.valeur.clone(), d));
                            }
                        }
                    });
                    ui.end_row();
                }
            });
        });
        if let Some((valeur, d)) = decision {
            self.spam.info = None;
            self.spam.saisie.clear();
            self.envoyer(Ordre::DeciderSpam { valeur, decision: d });
        }
    }

    /// Ouvre le dialogue de Lora sur le choix : rien ne part avant « Lancer ».
    /// Portée proposée : le dossier ouvert, sinon le premier compte.
    fn ouvrir_lora(&mut self) {
        let dossier = self.ouvert.as_ref().map(|o| (o.compte.clone(), o.dossier.clone()));
        let selection: Vec<u32> = match &dossier {
            Some((c, d)) => self.multi.iter().filter(|(x, y, _)| x == c && y == d).map(|k| k.2).collect(),
            None => Vec::new(),
        };
        let compte = dossier.as_ref().map(|d| d.0.clone()).or_else(|| self.comptes.first().map(|c| c.nom.clone())).unwrap_or_default();
        let email = self.comptes.iter().find(|c| c.nom == compte).map(|c| c.email.clone()).unwrap_or_default();
        let tache = crate::lora::Tache::Nettoyer;
        let consigne = crate::config::Config::charger().map(|c| tache.consigne_retenue(&c.lora).to_string()).unwrap_or_else(|_| tache.consigne().to_string());
        self.lora = Some(EcranLora {
            portee: if dossier.is_some() { PorteeLora::Dossier } else { PorteeLora::Compte },
            domaine: domaine(&email).to_string(),
            compte,
            perimetre: if selection.len() >= 2 { crate::lora::Perimetre::Selection(selection.clone()) } else { crate::lora::Perimetre::Derniers },
            dossier,
            tache,
            max: tache.max_defaut(),
            consigne,
            recherche: String::new(),
            regles: crate::filtres::lister().unwrap_or_default().into_iter().map(|r| (r, false)).collect(),
            derniere: None,
            selection,
            jeton: 0,
            plusieurs: false,
            etat: EtatLora::Choix,
        });
    }

    /// Pour chaque règle du dialogue : vise-t-elle un des comptes de la portée ?
    fn regles_concernees(&self, n: &EcranLora, vises: &[String]) -> Vec<bool> {
        let comptes: Vec<&Compte> = self.comptes.iter().filter(|c| vises.contains(&c.nom)).collect();
        n.regles.iter().map(|(r, _)| comptes.iter().any(|c| r.concerne(c))).collect()
    }

    /// Les comptes que vise la portée du dialogue.
    fn comptes_lora(&self, n: &EcranLora) -> Vec<String> {
        match n.portee {
            PorteeLora::Domaine => self.comptes.iter().filter(|c| domaine(&c.email) == n.domaine).map(|c| c.nom.clone()).collect(),
            PorteeLora::Compte => vec![n.compte.clone()],
            PorteeLora::Dossier => n.dossier.iter().map(|d| d.0.clone()).collect(),
        }
    }

    /// Le dialogue de Lora : toujours dans une fenêtre, de la portée
    /// et de l'action jusqu'au résultat.
    fn dialogue_lora(&mut self, ctx: &egui::Context) {
        use crate::lora::{Perimetre, Tache};
        if self.lora.is_none() {
            return;
        }
        let sombre = ctx.global_style().visuals.dark_mode;
        let consignes = crate::config::Config::charger().map(|c| c.lora).unwrap_or_default();
        // Ce que le choix affiche : domaines, comptes, et les dossiers des
        // comptes de la portée (cible de Trier).
        let mut domaines: Vec<String> = self.comptes.iter().map(|c| domaine(&c.email).to_string()).collect();
        domaines.dedup();
        let comptes: Vec<(String, String)> = self.comptes.iter().map(|c| (c.nom.clone(), c.email.clone())).collect();
        let vises = self.comptes_lora(self.lora.as_ref().expect("lora"));
        // Trier ne montre que les règles qui visent la portée : un de ses
        // comptes, leur domaine, ou tous les comptes.
        let concernees = self.regles_concernees(self.lora.as_ref().expect("lora"), &vises);
        let Some(n) = &mut self.lora else { return };
        let (mut lancer, mut appliquer, mut fermer) = (false, false, false);
        let mut lire: Option<crate::lora::Candidat> = None;
        let court = |d: &str| crate::imap::decoder_mutf7(d.rsplit(['.', '/']).next().unwrap_or(d));
        let titre = match n.portee {
            PorteeLora::Domaine => format!("✨ Lora — @{}", n.domaine),
            PorteeLora::Compte => format!("✨ Lora — {}", n.compte),
            PorteeLora::Dossier => format!("✨ Lora — {}", n.dossier.as_ref().map(|d| court(&d.1)).unwrap_or_default()),
        };
        let fenetre = dialogue(ctx, "Lora", "lora", &self.prefs, |w| w.default_width(720.0).default_height(520.0))
            .title_bar(false)
            .frame(egui::Frame::window(&ctx.global_style()).inner_margin(0));
        let plusieurs = n.plusieurs;
        let ou = move |ui: &mut egui::Ui, c: &crate::lora::Candidat| {
            if plusieurs {
                ui.label(egui::RichText::new(format!("{} › {}", c.compte, court(&c.dossier))).small());
            }
        };
        fenetre.show(ctx, |ui| {
            // Barre de titre dessinée : egui ne colore pas celle d'une Window, et
            // le dialogue prend le rose du bouton Lora.
            egui::Frame::new().fill(ROSE_LORA).corner_radius(egui::CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(titre.as_str()).heading().gras().color(egui::Color32::WHITE));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(egui::Button::new(egui::RichText::new("×").size(20.0).color(egui::Color32::WHITE)).frame(false)).on_hover_text("Fermer").clicked() {
                            fermer = true;
                        }
                    });
                });
            });
            egui::Frame::new().inner_margin(egui::Margin::same(12)).show(ui, |ui| match &mut n.etat {
                EtatLora::Choix => {
                    egui::ScrollArea::vertical().id_salt("lora_choix").auto_shrink([false, true]).show(ui, |ui| {
                        egui::Grid::new("lora_portee").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                            ui.label(egui::RichText::new("Portée").gras());
                            ui.horizontal(|ui| {
                                ui.radio_value(&mut n.portee, PorteeLora::Domaine, "Domaine");
                                ui.radio_value(&mut n.portee, PorteeLora::Compte, "Compte");
                                ui.add_enabled_ui(n.dossier.is_some(), |ui| ui.radio_value(&mut n.portee, PorteeLora::Dossier, "Dossier ouvert"));
                            });
                            ui.end_row();
                            ui.label("");
                            match n.portee {
                                PorteeLora::Domaine => {
                                    egui::ComboBox::from_id_salt("lora_domaine").selected_text(format!("@{}", n.domaine)).show_ui(ui, |ui| {
                                        for d in &domaines {
                                            ui.selectable_value(&mut n.domaine, d.clone(), format!("@{d}"));
                                        }
                                    });
                                }
                                PorteeLora::Compte => {
                                    let email = comptes.iter().find(|c| c.0 == n.compte).map(|c| c.1.clone()).unwrap_or_default();
                                    egui::ComboBox::from_id_salt("lora_compte").selected_text(email).show_ui(ui, |ui| {
                                        for (nom, email) in &comptes {
                                            ui.selectable_value(&mut n.compte, nom.clone(), email);
                                        }
                                    });
                                }
                                PorteeLora::Dossier => {
                                    ui.label(n.dossier.as_ref().map(|d| format!("{} › {}", d.0, crate::imap::decoder_mutf7(&d.1))).unwrap_or_default());
                                }
                            }
                            ui.end_row();
                            if n.tache != Tache::Trier {
                            ui.label(egui::RichText::new("Messages").gras());
                            ui.horizontal(|ui| {
                                ui.radio_value(&mut n.perimetre, Perimetre::Derniers, "les plus récents");
                                ui.radio_value(&mut n.perimetre, Perimetre::NonLus, "les non-lus");
                                if n.portee == PorteeLora::Dossier && !n.selection.is_empty() {
                                    let sel = Perimetre::Selection(n.selection.clone());
                                    let libelle = sel.libelle();
                                    ui.radio_value(&mut n.perimetre, sel, libelle);
                                }
                            });
                            ui.end_row();
                            ui.label("");
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(&mut n.max).range(1..=5000).speed(5));
                                ui.label("au plus");
                            });
                            ui.end_row();
                            }
                            ui.label(egui::RichText::new("Action").gras());
                            ui.vertical(|ui| {
                                for t in Tache::TOUTES {
                                    if ui.radio(n.tache == t, t.libelle()).clicked() && n.tache != t {
                                        n.tache = t;
                                        n.consigne = t.consigne_retenue(&consignes).to_string();
                                        n.max = t.max_defaut();
                                        // Résumer vise d'abord ce qui n'a pas été lu.
                                        if t == Tache::Resumer && n.perimetre == Perimetre::Derniers {
                                            n.perimetre = Perimetre::NonLus;
                                        }
                                    }
                                }
                            });
                            ui.end_row();
                            if n.tache == Tache::Rechercher {
                                ui.label(egui::RichText::new("Mots").gras());
                                ui.add(egui::TextEdit::singleline(&mut n.recherche).hint_text("tous les mots, \"expression exacte\", -mot pour exclure").desired_width(360.0));
                                ui.end_row();
                            }
                            if n.tache == Tache::Trier {
                                ui.label(egui::RichText::new("Règles").gras());
                                ui.vertical(|ui| {
                                    if !concernees.iter().any(|x| *x) {
                                        ui.label("Aucune règle pour cette portée : Paramètres › Règles.");
                                    }
                                    egui::ScrollArea::vertical().id_salt("lora_regles_choix").max_height(180.0).show(ui, |ui| {
                                        for ((r, coche), _) in n.regles.iter_mut().zip(&concernees).filter(|(_, v)| **v) {
                                            let portee = r.account.as_deref().unwrap_or("tous les comptes");
                                            let vers = r.folder.as_deref().map(|d| format!(" {}", crate::imap::decoder_mutf7(d))).unwrap_or_default();
                                            ui.checkbox(coche, format!("{} — [{portee}] {}{vers}{}", r.name, r.action, if r.enabled { "" } else { " · éteinte" }));
                                        }
                                    });
                                    ui.label(egui::RichText::new("Tous les messages des dossiers de la portée (corbeille, spam et brouillons exceptés) ; la portée de chaque règle reste respectée.").small().color(couleur(Role::Discret, sombre)));
                                });
                                ui.end_row();
                            }
                        });
                        if n.tache.modele() {
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("Consigne").gras());
                                let origine = n.consigne.trim() == n.tache.consigne().trim();
                                if !origine {
                                    ui.label(egui::RichText::new("modifiée, retenue pour cette action").small().color(couleur(Role::Discret, sombre)));
                                }
                                if ui.add_enabled(!origine, egui::Button::new("Consigne d'origine").small()).clicked() {
                                    n.consigne = n.tache.consigne().to_string();
                                }
                            });
                            egui::ScrollArea::vertical().id_salt("lora_consigne").max_height(140.0).show(ui, |ui| {
                                ui.add(egui::TextEdit::multiline(&mut n.consigne).desired_rows(4).desired_width(f32::INFINITY));
                            });
                            ui.label(egui::RichText::new("Le format de la réponse s'y ajoute toujours, pour que Mathis la lise.").small().color(couleur(Role::Discret, sombre)));
                        }
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new(format!("Envoyé au modèle : {}", n.tache.envoi())).small().color(couleur(Role::Discret, sombre)));
                        ui.add_space(8.0);
                        let pret = match n.tache {
                            Tache::Rechercher => !n.recherche.trim().is_empty(),
                            Tache::Trier => n.regles.iter().zip(&concernees).any(|((_, c), v)| *c && *v),
                            _ => true,
                        };
                        ui.horizontal(|ui| {
                            lancer = ui.add_enabled(pret, egui::Button::new("Lancer")).clicked();
                            fermer |= ui.button("Annuler").clicked();
                        });
                    });
                }
                EtatLora::EnCours => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(format!("Lora travaille sur {} ({} au plus)…", n.perimetre.libelle(), n.max));
                    });
                }
                EtatLora::Erreur(e) => {
                    message(ui, Role::Erreur, sombre, e.as_str());
                }
                EtatLora::Recherche(r) => {
                    ui.label(format!("{} message(s) trouvé(s) ; clic sur le sujet pour l'ouvrir.", r.len()));
                    ui.separator();
                    egui::ScrollArea::vertical().id_salt("lora_recherche").auto_shrink([false, false]).show(ui, |ui| {
                        egui::Grid::new("lora_trouves").num_columns(4).striped(true).spacing([10.0, 4.0]).show(ui, |ui| {
                            for c in r.iter() {
                                ui.label(egui::RichText::new(&c.date).small());
                                ui.label(nom_seul(&c.de));
                                if ui.link(c.sujet.chars().take(70).collect::<String>()).clicked() {
                                    lire = Some(c.clone());
                                }
                                ui.label(egui::RichText::new(format!("{} › {}", c.compte, court(&c.dossier))).small());
                                ui.end_row();
                            }
                        });
                    });
                }
                EtatLora::Tri { lignes, bilan, essai } => {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(format!("{}{bilan}", if *essai { "Aperçu à blanc : " } else { "✓ " })).gras());
                        if *essai {
                            appliquer = ui.add_enabled(!lignes.is_empty(), egui::Button::new(format!("Appliquer ({})", lignes.len()))).clicked();
                        }
                    });
                    ui.separator();
                    egui::ScrollArea::vertical().id_salt("lora_tri").auto_shrink([false, false]).show(ui, |ui| {
                        for l in lignes.iter() {
                            ui.label(egui::RichText::new(l.as_str()).small());
                        }
                    });
                }
                EtatLora::Nettoyage(props) => {
                    if props.is_empty() {
                        ui.label("Rien à nettoyer : Lora ne propose rien.");
                        return;
                    }
                    let coches = props.iter().filter(|(_, c)| *c).count();
                    ui.horizontal(|ui| {
                        ui.label(format!("{} proposition(s) ; décoche ce qui ne va pas — Lora retiendra « garder ».", props.len()));
                        if ui.small_button("tout cocher").clicked() {
                            props.iter_mut().for_each(|(_, c)| *c = true);
                        }
                        if ui.small_button("tout décocher").clicked() {
                            props.iter_mut().for_each(|(_, c)| *c = false);
                        }
                        appliquer = ui.button(format!("Appliquer ({coches})")).clicked();
                    });
                    ui.separator();
                    egui::ScrollArea::vertical().id_salt("lora_nettoyage").auto_shrink([false, false]).show(ui, |ui| {
                        egui::Grid::new("propositions").num_columns(6).striped(true).spacing([10.0, 4.0]).show(ui, |ui| {
                            for (p, coche) in props.iter_mut() {
                                ui.checkbox(coche, "");
                                let action = match &p.dossier {
                                    Some(d) => format!("{} → {}", p.action.libelle(), court(d)),
                                    None => p.action.libelle().to_string(),
                                };
                                let teinte = match p.action {
                                    crate::lora::Action::Corbeille => Role::Erreur,
                                    crate::lora::Action::Desabonner => Role::Attention,
                                    _ => Role::Info,
                                };
                                ui.colored_label(couleur(teinte, sombre), action);
                                ui.label(nom_seul(&p.candidat.de));
                                if ui.link(p.candidat.sujet.chars().take(60).collect::<String>()).clicked() {
                                    lire = Some(p.candidat.clone());
                                }
                                ou(ui, &p.candidat);
                                ui.label(egui::RichText::new(format!("{}{}", p.raison, if p.apprise { " · appris" } else { "" })).small());
                                ui.end_row();
                            }
                        });
                    });
                }
                EtatLora::Regles(regles) => {
                    if regles.is_empty() {
                        ui.label("Aucune règle à proposer : pas d'expéditeur ni de sujet récurrent vers un dossier existant.");
                        return;
                    }
                    let coches = regles.iter().filter(|(_, c)| *c).count();
                    ui.horizontal(|ui| {
                        ui.label(format!("{} règle(s) ; les cochées sont créées éteintes, à allumer dans Paramètres › Règles.", regles.len()));
                        appliquer = ui.add_enabled(coches > 0, egui::Button::new(format!("Créer ({coches})"))).clicked();
                    });
                    ui.separator();
                    egui::ScrollArea::vertical().id_salt("lora_regles").auto_shrink([false, false]).show(ui, |ui| {
                        egui::Grid::new("regles_proposees").num_columns(6).striped(true).spacing([10.0, 4.0]).show(ui, |ui| {
                            for t in ["", "Règle", "Si", "Range vers", "Pour", "Pourquoi"] {
                                ui.label(egui::RichText::new(t).gras());
                            }
                            ui.end_row();
                            for (r, coche) in regles.iter_mut() {
                                ui.checkbox(coche, "");
                                ui.label(&r.regle.name);
                                let c = &r.regle.conditions[0];
                                ui.label(format!("{} contient « {} »", if c.field == "from" { "expéditeur" } else { "sujet" }, c.value));
                                ui.label(court(r.regle.folder.as_deref().unwrap_or("")));
                                ui.label(egui::RichText::new(r.regle.account.as_deref().unwrap_or("tous")).small());
                                ui.label(egui::RichText::new(format!("{} · {} message(s) ici", r.raison, r.exemples)).small());
                                ui.end_row();
                            }
                        });
                    });
                }
                EtatLora::Resume(puces) => {
                    if puces.is_empty() {
                        ui.label("Rien à résumer.");
                        return;
                    }
                    egui::ScrollArea::vertical().id_salt("lora_resume").auto_shrink([false, false]).show(ui, |ui| {
                        for p in puces.iter() {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(format!("• {}", p.texte));
                            });
                            ui.horizontal_wrapped(|ui| {
                                ui.add_space(14.0);
                                for c in &p.messages {
                                    if ui.link(egui::RichText::new(format!("{} — {}", nom_seul(&c.de), c.sujet.chars().take(40).collect::<String>())).small()).clicked() {
                                        lire = Some(c.clone());
                                    }
                                }
                            });
                            ui.add_space(6.0);
                        }
                    });
                }
                EtatLora::ARepondre(msgs) => {
                    if msgs.is_empty() {
                        ui.label("Aucun message n'attend de réponse.");
                        return;
                    }
                    let coches = msgs.iter().filter(|(.., c)| *c).count();
                    ui.horizontal(|ui| {
                        ui.label(format!("{} message(s) attendent une réponse ; clic sur le sujet pour l'ouvrir.", msgs.len()));
                        appliquer = ui.add_enabled(coches > 0, egui::Button::new(format!("★ Marquer Suivis ({coches})"))).clicked();
                    });
                    ui.separator();
                    egui::ScrollArea::vertical().id_salt("lora_repondre").auto_shrink([false, false]).show(ui, |ui| {
                        egui::Grid::new("a_repondre").num_columns(5).striped(true).spacing([10.0, 4.0]).show(ui, |ui| {
                            for (c, raison, coche) in msgs.iter_mut() {
                                ui.checkbox(coche, "");
                                ui.label(nom_seul(&c.de));
                                if ui.link(c.sujet.chars().take(60).collect::<String>()).clicked() {
                                    lire = Some(c.clone());
                                }
                                ou(ui, c);
                                ui.label(egui::RichText::new(raison.as_str()).small());
                                ui.end_row();
                            }
                        });
                    });
                }
            });
        });
        if lancer {
            self.lancer_lora(vises);
        } else if appliquer {
            self.appliquer_lora();
        } else if fermer {
            self.lora = None;
        }
        if let Some(c) = lire {
            if self.ouvert.is_none() {
                self.ouvrir(c.compte.clone(), c.dossier.clone());
            }
            let e = Enveloppe {
                uid: c.uid,
                dossier: Some(c.dossier),
                compte: Some(c.compte),
                de: c.de,
                sujet: c.sujet,
                date: c.date,
                horodatage: c.horodatage,
                lu: c.lu,
                marque: false,
                taille: c.taille,
                pieces: Vec::new(),
                repondu: false,
                important: false,
            };
            self.ouvrir_message(e);
        }
    }

    /// « Lancer » : la consigne est retenue pour l'action, puis la demande part.
    fn lancer_lora(&mut self, comptes: Vec<String>) {
        let Some(n) = &self.lora else { return };
        if n.tache.modele() {
            if let Ok(mut c) = crate::config::Config::charger() {
                let origine = n.consigne.trim() == n.tache.consigne().trim() || n.consigne.trim().is_empty();
                let avant = c.lora.consignes.clone();
                if origine {
                    c.lora.consignes.remove(n.tache.cle());
                } else {
                    c.lora.consignes.insert(n.tache.cle().to_string(), n.consigne.clone());
                }
                if c.lora.consignes != avant {
                    if let Err(e) = c.enregistrer() {
                        self.info = Some(format!("❌ consigne non retenue : {e:#}"));
                    }
                }
            }
        }
        let regle = match n.portee {
            PorteeLora::Domaine => format!("@{}", n.domaine),
            _ => comptes.first().and_then(|c| self.comptes.iter().find(|x| &x.nom == c)).map(|c| c.email.clone()).unwrap_or_default(),
        };
        let demande = crate::lora::Demande {
            tache: n.tache,
            consigne: n.consigne.clone(),
            portee: crate::lora::Portee {
                comptes: comptes.clone(),
                dossier: if n.portee == PorteeLora::Dossier { n.dossier.as_ref().map(|d| d.1.clone()) } else { None },
                regle,
            },
            perimetre: if n.portee == PorteeLora::Dossier { n.perimetre.clone() } else if n.perimetre == crate::lora::Perimetre::NonLus { crate::lora::Perimetre::NonLus } else { crate::lora::Perimetre::Derniers },
            max: n.max,
            recherche: n.recherche.clone(),
            // Cochées ET de la portée : une règle cochée avant un changement de
            // portée ne part pas en douce.
            regles: n.regles.iter().zip(self.regles_concernees(n, &comptes)).filter(|((_, c), v)| *c && *v).map(|((r, _), _)| r.clone()).collect(),
            // Trier montre d'abord ce que les règles feraient.
            essai: true,
        };
        let jeton = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
        let n = self.lora.as_mut().expect("lora");
        n.jeton = jeton;
        n.plusieurs = n.portee != PorteeLora::Dossier || n.tache == crate::lora::Tache::Rechercher;
        n.etat = EtatLora::EnCours;
        n.derniere = Some(demande.clone());
        self.envoyer(Ordre::Lora { jeton, demande: Box::new(demande) });
    }

    /// Applique ce qui a été coché dans le résultat.
    fn appliquer_lora(&mut self) {
        let Some(n) = self.lora.as_mut() else { return };
        match std::mem::replace(&mut n.etat, EtatLora::EnCours) {
            EtatLora::Nettoyage(choix) => {
                let mut corbeilles = std::collections::HashMap::new();
                for (p, _) in &choix {
                    let c = &p.candidat.compte;
                    if !corbeilles.contains_key(c) {
                        corbeilles.insert(c.clone(), self.corbeille(c));
                    }
                }
                self.envoyer(Ordre::AppliquerNettoyage { choix, corbeilles });
            }
            EtatLora::Tri { essai: true, .. } => {
                // Après l'aperçu : la même demande, pour de bon.
                if let Some(mut d) = n.derniere.clone() {
                    d.essai = false;
                    let jeton = n.jeton.wrapping_add(1);
                    n.jeton = jeton;
                    self.envoyer(Ordre::Lora { jeton, demande: Box::new(d) });
                }
            }
            EtatLora::Regles(regles) => {
                let crees: Vec<_> = regles.into_iter().filter(|(_, c)| *c).map(|(r, _)| r.regle).collect();
                self.info = Some(format!("{} règle(s) créée(s), éteintes : à allumer dans Paramètres › Règles", crees.len()));
                for r in crees {
                    self.envoyer(Ordre::EnregistrerFiltre(Box::new(r)));
                }
                self.lora = None;
            }
            EtatLora::ARepondre(msgs) => {
                let suivis: Vec<(String, String, u32)> = msgs.iter().filter(|(.., c)| *c).map(|(c, ..)| (c.compte.clone(), c.dossier.clone(), c.uid)).collect();
                for (compte, dossier, uid) in &suivis {
                    if self.est_ouvert(compte, dossier) {
                        if let Some(e) = self.liste.as_mut().and_then(|p| p.enveloppes.iter_mut().find(|e| e.uid == *uid)) {
                            e.marque = true;
                        }
                    }
                    self.envoyer(Ordre::Suivi { compte: compte.clone(), dossier: dossier.clone(), uid: *uid, suivi: true });
                }
                // La liste reste affichée : les autres messages restent à ouvrir.
                if let Some(n) = self.lora.as_mut() {
                    n.etat = EtatLora::ARepondre(msgs.into_iter().map(|(c, r, _)| (c, r, false)).collect());
                }
                self.info = Some(format!("★ {} message(s) marqué(s) Suivis", suivis.len()));
            }
            autre => n.etat = autre,
        }
    }

    /// La corbeille du compte (`comptes::corbeille`), sur son arborescence connue.
    fn corbeille(&self, compte: &str) -> Option<String> {
        let c = self.comptes.iter().find(|c| c.nom == compte)?;
        crate::comptes::corbeille(c, self.arbre(compte).map(|v| v.as_slice()))
    }
}

/// Entoure la sélection du champ `id` de `balise` ; sans sélection, pose la
/// paire et place le curseur entre les deux. Le champ reprend le focus.
fn baliser_selection(ctx: &egui::Context, id: egui::Id, corps: &mut String, balise: &str) {
    use egui::text::{CCursor, CCursorRange};
    let Some(mut etat) = egui::TextEdit::load_state(ctx, id) else { return };
    let Some(plage) = etat.cursor.char_range() else { return };
    let [a, z] = plage.sorted_cursors().map(|c| c.index.0);
    let octet = |i: usize| corps.char_indices().nth(i).map(|(o, _)| o).unwrap_or(corps.len());
    let (oa, oz) = (octet(a), octet(z));
    corps.insert_str(oz, balise);
    corps.insert_str(oa, balise);
    let n = balise.chars().count();
    etat.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(a + n), CCursor::new(z + n))));
    etat.store(ctx, id);
    ctx.memory_mut(|m| m.request_focus(id));
}

/// L'image du presse-papier encodée en PNG. `None` s'il n'y en a pas..
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn png_presse_papier() -> Option<Vec<u8>> {
    let img = arboard::Clipboard::new().ok()?.get_image().ok()?;
    let (l, h) = (img.width as u32, img.height as u32);
    let buf = image::RgbaImage::from_raw(l, h, img.bytes.into_owned())?;
    let mut img = image::DynamicImage::ImageRgba8(buf);
    // Gabarit : bord long ≤ 1280, bord court ≤ 1080, selon l'orientation ;
    // réduction seule (jamais d'agrandissement), ratio gardé..
    let (maxw, maxh) = if l >= h { (1280, 1080) } else { (1080, 1280) };
    if l > maxw || h > maxh {
        img = img.resize(maxw, maxh, image::imageops::FilterType::Lanczos3);
    }
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

/// Insère une image (PNG) inline à la position du curseur du corps : pièce à
/// `cid`, balise `<img>` dans le corps, passage en HTML, curseur avancé..
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn coller_image_inline(r: &mut Redaction, ctx: &egui::Context, png: Vec<u8>) {
    let cid = format!("img-{}", uuid::Uuid::new_v4());
    let id_corps = egui::Id::new("corps_texte_redaction");
    let pos = egui::TextEdit::load_state(ctx, id_corps)
        .and_then(|s| s.cursor.char_range())
        .map_or_else(|| r.b.corps.chars().count(), |c| c.primary.index.into());
    let octet = r.b.corps.char_indices().nth(pos).map_or(r.b.corps.len(), |(i, _)| i);
    let balise = format!("<img src=\"cid:{cid}\">");
    r.b.corps.insert_str(octet, &balise);
    r.b.html = true;
    r.b.pieces.push(Piece { nom: format!("{cid}.png"), type_mime: "image/png".into(), contenu: png, cid: Some(cid) });
    r.erreur = None;
    // Avancer le curseur après la balise, pour taper à la suite.
    if let Some(mut etat) = egui::TextEdit::load_state(ctx, id_corps) {
        let apres = egui::text::CCursor::new(pos + balise.chars().count());
        etat.cursor.set_char_range(Some(egui::text::CCursorRange::one(apres)));
        etat.store(ctx, id_corps);
    }
    ctx.request_repaint();
}

/// Ajoute un fichier du disque aux pièces jointes de la rédaction.
fn joindre(r: &mut Redaction, chemin: &std::path::Path) {
    match std::fs::read(chemin) {
        Ok(contenu) => {
            let nom = chemin.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "fichier".into());
            r.b.pieces.push(Piece { type_mime: type_mime(&nom).into(), nom, contenu, cid: None });
            r.erreur = None;
        }
        Err(e) => r.erreur = Some(format!("{} : {e}", chemin.display())),
    }
}

fn type_mime(nom: &str) -> &'static str {
    match nom.rsplit('.').next().unwrap_or("").to_lowercase().as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "txt" | "md" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "zip" => "application/zip",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "odt" => "application/vnd.oasis.opendocument.text",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        _ => "application/octet-stream",
    }
}

/// L'élément replié survolé pendant un glisser, dans l'image en cours.
const SURVOL_GLISSE: &str = "survol_glisse";

/// Signale `cible`, repliée, si un message glissé la survole : elle se dépliera
/// après 1 s au même endroit (`Fenetre::deplier_au_survol`).
fn survol_glisse(ui: &egui::Ui, rect: egui::Rect, ouvert: bool, cible: Depliable) {
    if !ouvert && egui::DragAndDrop::has_payload_of_type::<Glisse>(ui.ctx()) && ui.rect_contains_pointer(rect) {
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new(SURVOL_GLISSE), Some(cible)));
    }
}

/// Durée d'affichage d'une notification ; le survol la retient.
const DUREE_NOTIFICATION: std::time::Duration = std::time::Duration::from_secs(6);

impl Fenetre {
    /// Les notifications du spam : empilées en bas à droite, au cadre
    /// violet, effacées après six secondes sauf sous la souris ; une erreur
    /// (`❌`) s'écrit en rouge.
    fn notifications(&mut self, ctx: &egui::Context) {
        let maintenant = std::time::Instant::now();
        self.notifications.retain(|(_, t)| maintenant.duration_since(*t) < DUREE_NOTIFICATION);
        if self.notifications.is_empty() {
            return;
        }
        let sombre = ctx.global_style().visuals.dark_mode;
        let mut survolee = false;
        egui::Area::new(egui::Id::new("notifications")).order(egui::Order::Foreground).anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -16.0)).show(ctx, |ui| {
            ui.set_max_width(420.0);
            for (texte, _) in &self.notifications {
                let r = egui::Frame::window(&ctx.global_style()).stroke(egui::Stroke::new(2.0, apparence::VIOLET)).show(ui, |ui| {
                    let role = if texte.contains('❌') { Role::Alerte } else { Role::Info };
                    ui.add(egui::Label::new(egui::RichText::new(texte).color(couleur(role, sombre))).wrap());
                });
                survolee |= r.response.hovered() || ui.rect_contains_pointer(r.response.rect);
                ui.add_space(6.0);
            }
        });
        if survolee {
            self.notifications.iter_mut().for_each(|(_, t)| *t = maintenant);
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }
}

/// Les cibles du score communautaire d'un expéditeur : son adresse, puis son domaine.
pub(crate) fn cibles_score(de: &str) -> Vec<String> {
    let a = crate::spam::normaliser(&crate::cache::adresse(de));
    let mut v = Vec::new();
    if let Some(d) = crate::spam::domaine(&a).filter(|d| !crate::spam::domaine_protege(d)) {
        v.push(d);
    }
    if a.contains('@') {
        v.insert(0, a);
    }
    v
}

/// Le libellé du score communautaire d'un expéditeur, s'il atteint le seuil :
/// celui de l'adresse d'abord, sinon celui du domaine.
pub(crate) fn score_communautaire(scores: &HashMap<String, (i64, i64)>, de: &str) -> Option<String> {
    cibles_score(de).into_iter().find_map(|c| {
        let (b, a) = scores.get(&c)?;
        let qui = if c.contains('@') { "Adresse" } else { "Domaine" };
        Some(format!("🚫 {qui} signalé(e) en spam par {} utilisateur(s) de Mathis", b - a))
    })
}

/// Les fournisseurs de l'arnaque à cocher, au bureau comme sur le
/// téléphone ; `None` = recherche en cours. Rend le formulaire touché.
pub(crate) fn liste_abus(ui: &mut egui::Ui, abus: &mut Option<Vec<crate::abus::Cible>>, compte: &str) -> Option<String> {
    let mut formulaire = None;
    ui.label("Arnaque ou hameçonnage : renvoyer aussi le message aux fournisseurs qui le portent");
    match abus.as_mut() {
        None => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.small("Recherche des fournisseurs (en-têtes, liens, RDAP)…");
            });
        }
        Some(cs) if cs.is_empty() => {
            ui.small("Aucun fournisseur trouvé pour ce message.");
        }
        Some(cs) => {
            for c in cs.iter_mut() {
                let titre = match (&c.adresse, c.formulaire_seul) {
                    (_, true) => format!("{} — formulaire seulement", c.fournisseur),
                    (Some(a), false) => format!("{} <{a}>", c.fournisseur),
                    (None, false) => format!("{} — pas de contact abuse publié", c.fournisseur),
                };
                if c.formulaire_seul || c.adresse.is_none() {
                    c.choisie = false;
                }
                ui.add_enabled_ui(c.adresse.is_some() && !c.formulaire_seul, |ui| ui.checkbox(&mut c.choisie, titre));
                ui.indent(&c.fournisseur, |ui| {
                    for m in &c.motifs {
                        ui.add(egui::Label::new(egui::RichText::new(m).small()).wrap());
                    }
                    if let Some(f) = &c.formulaire {
                        if ui.link(egui::RichText::new(format!("Formulaire : {f}")).small()).clicked() {
                            formulaire = Some(f.clone());
                        }
                    }
                });
            }
            ui.small(format!("Le message d'origine part en pièce jointe, depuis {compte}, copie dans ses Envoyés."));
        }
    }
    formulaire
}

/// Les cibles d'abus cochées, prêtes à partir.
pub(crate) fn abus_choisis(abus: &Option<Vec<crate::abus::Cible>>) -> Vec<crate::abus::Cible> {
    abus.iter().flatten().filter(|c| c.choisie && c.adresse.is_some() && !c.formulaire_seul).cloned().collect()
}

/// Les dialogues qui suivent leur contenu : leur cadre retenu ne garde que la
/// position, sinon la liste des fournisseurs d'abus, arrivée après coup, serait
/// rognée.
const DIALOGUES_AJUSTES: &[&str] = &["spam"];

/// Les dialogues affichés dans l'image en cours, dont le cadre est à retenir.
const DIALOGUES_AFFICHES: &str = "dialogues_affiches";

/// Tout dialogue de Mathis : déplaçable, redimensionnable, et rouvert au cadre
/// où on l'a laissé (`Prefs::cadre`, retenu en fin d'image par
/// `retenir_dialogues`). `defaut` le place à sa toute première ouverture.
fn dialogue<'a>(ctx: &egui::Context, titre: impl Into<egui::WidgetText>, cle: &str, prefs: &prefs::Prefs, defaut: impl FnOnce(egui::Window<'a>) -> egui::Window<'a>) -> egui::Window<'a> {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Vec<String>>(egui::Id::new(DIALOGUES_AFFICHES)).push(cle.to_string()));
    let ajuste = DIALOGUES_AJUSTES.contains(&cle);
    let w = egui::Window::new(titre).id(egui::Id::new(("dialogue", cle))).constrain(true).collapsible(false).resizable(!ajuste);
    match prefs.cadre(cle) {
        Some(r) if ajuste => w.default_pos(r.min),
        Some(r) => w.default_rect(r),
        None => defaut(w),
    }
}

/// Le champ de destinataires d'indice `i` : 0 À, 1 Cc, 2 Cci.
fn champ_dest(b: &mut Brouillon, i: usize) -> &mut String {
    match i {
        0 => &mut b.a,
        1 => &mut b.cc,
        _ => &mut b.cci,
    }
}

/// Les adresses d'un champ de destinataires, découpées comme à l'envoi.
fn adresses_de(champ: &str) -> Vec<String> {
    crate::smtp::decouper(champ).into_iter().map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect()
}

/// L'adresse nue d'une entrée `Nom <a@b>`, en minuscules.
fn adresse_nue(a: &str) -> String {
    a.rsplit('<').next().unwrap_or(a).trim_end_matches('>').trim().to_lowercase()
}

/// Les adresses que chaque destinataire verra (À et Cc), hors `moi`, sans doublon.
fn adresses_visibles(b: &crate::smtp::Brouillon, moi: &str) -> usize {
    let mut v: Vec<String> = adresses_de(&b.a).iter().chain(adresses_de(&b.cc).iter()).map(|a| adresse_nue(a)).filter(|a| a != moi).collect();
    v.sort();
    v.dedup();
    v.len()
}

/// Ce qu'il faut confirmer avant d'envoyer.
#[derive(Debug, PartialEq)]
enum AlerteEnvoi {
    /// Adresses que tous les destinataires verraient (À et Cc).
    Visibles(usize),
    /// Une pièce jointe dangereuse, et pourquoi.
    Piece(String),
    /// Nombre de liens du message qui portent des paramètres de suivi.
    Liens(usize),
    /// La réponse part vers un Reply-To d'un autre domaine que l'expéditeur.
    Detourne { vers: String, expediteur: String },
}

impl AlerteEnvoi {
    fn texte(&self) -> String {
        match self {
            AlerteEnvoi::Visibles(n) => format!("{n} destinataires verront toutes les adresses (À et Cc)"),
            AlerteEnvoi::Piece(m) => format!("pièce jointe : {m}"),
            AlerteEnvoi::Liens(n) => format!("{n} lien(s) portent des paramètres de suivi (utm_, fbclid…)"),
            AlerteEnvoi::Detourne { vers, expediteur } => format!("la réponse part vers {vers}, pas vers l'expéditeur {expediteur}"),
        }
    }
}

/// Les alertes du brouillon `b` : destinataires visibles hors réponse, pièces
/// dangereuses, liens suivis hors citations, Reply-To détourné encore en À/Cc.
fn alertes_envoi(b: &crate::smtp::Brouillon, moi: &str, detourne: Option<&(String, String)>) -> Vec<AlerteEnvoi> {
    let mut v = Vec::new();
    let n = adresses_visibles(b, moi);
    if b.en_reponse_a.is_none() && n >= 2 {
        v.push(AlerteEnvoi::Visibles(n));
    }
    for p in b.pieces.iter().filter(|p| p.cid.is_none()) {
        if let Some(m) = crate::securite::danger_piece(&p.nom, &p.contenu) {
            v.push(AlerteEnvoi::Piece(m));
        }
    }
    let n = liens_suivis(&b.corps).len();
    if n > 0 {
        v.push(AlerteEnvoi::Liens(n));
    }
    if let Some((vers, expediteur)) = detourne {
        if adresses_de(&b.a).iter().chain(adresses_de(&b.cc).iter()).any(|a| adresse_nue(a) == vers.to_lowercase()) {
            v.push(AlerteEnvoi::Detourne { vers: vers.clone(), expediteur: expediteur.clone() });
        }
    }
    v
}

/// Les liens du corps, hors lignes citées (`>`), qui ont une version sans
/// paramètres de suivi : `(plage, adresse propre)`.
fn liens_suivis(corps: &str) -> Vec<(std::ops::Range<usize>, String)> {
    crate::smtp::liens(corps)
        .into_iter()
        .filter(|l| !corps[..l.start].rsplit('\n').next().unwrap_or("").trim_start().starts_with('>'))
        .filter_map(|l| crate::securite::analyser_lien("", &corps[l.clone()]).propre.map(|p| (l, p)))
        .collect()
}

/// Le corps, liens suivis remplacés par leur version propre.
fn nettoyer_liens(corps: &str) -> String {
    let mut s = corps.to_string();
    for (l, propre) in liens_suivis(corps).into_iter().rev() {
        s.replace_range(l, &propre);
    }
    s
}

/// Remplace `vers` par `par` dans À et Cc (sans doublon).
fn remplacer_destinataire(b: &mut crate::smtp::Brouillon, vers: &str, par: &str) {
    let vers = vers.to_lowercase();
    let mut a: Vec<String> = adresses_de(&b.a).into_iter().filter(|x| adresse_nue(x) != vers).collect();
    let mut cc: Vec<String> = adresses_de(&b.cc).into_iter().filter(|x| adresse_nue(x) != vers).collect();
    let par_nu = adresse_nue(par);
    cc.retain(|x| adresse_nue(x) != par_nu);
    if !a.iter().any(|x| adresse_nue(x) == par_nu) {
        a.insert(0, par.to_string());
    }
    b.a = a.join(", ");
    b.cc = cc.join(", ");
}

/// Passe tous les destinataires de À et Cc en Cci et met `moi` seul en À.
fn passer_en_cci(b: &mut crate::smtp::Brouillon, moi: &str) {
    let mut cci = adresses_de(&b.cci);
    for a in adresses_de(&b.a).into_iter().chain(adresses_de(&b.cc)) {
        if adresse_nue(&a) != moi && !cci.iter().any(|c| adresse_nue(c) == adresse_nue(&a)) {
            cci.push(a);
        }
    }
    b.cci = cci.join(", ");
    b.cc.clear();
    b.a = moi.to_string();
}

/// Ajoute au champ les adresses tapées dans `saisie`, puis la vide.
fn valider_saisie(champ: &mut String, saisie: &mut String) {
    let nouvelles = adresses_de(saisie.trim().trim_end_matches([',', ';']));
    saisie.clear();
    if !nouvelles.is_empty() {
        let mut v = adresses_de(champ);
        v.extend(nouvelles);
        *champ = v.join(", ");
    }
}

fn nom_seul(de: &str) -> &str {
    de.split(" <").next().unwrap_or(de)
}

fn taille(n: usize) -> String {
    match n {
        n if n >= 1 << 20 => format!("{:.1} Mo", n as f64 / (1 << 20) as f64),
        n if n >= 1 << 10 => format!("{} Ko", n >> 10),
        n => format!("{n} o"),
    }
}

impl eframe::App for Fenetre {
    /// Fermeture de la fenêtre : les corbeilles des comptes qui le demandent
    /// sont vidées (10 s au plus). Un SIGTERM (fin de session) ne passe pas ici.
    // iOS (rendu wgpu) : la fenêtre du bureau n'y sert pas, elle doit
    // seulement compiler ; le trait n'y a pas de contexte OpenGL.
    #[cfg(not(target_os = "ios"))]
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let corbeilles: Vec<(Compte, String)> =
            self.comptes.iter().filter(|c| c.vider_corbeille).filter_map(|c| Some((c.clone(), self.corbeille(&c.nom)?))).collect();
        travail::vider_corbeilles(corbeilles, std::time::Duration::from_secs(10));
    }

    // egui 0.36 : le trait expose `ui(&mut Ui)` et les panneaux se montrent
    // dans un `Ui`, non plus dans un `Context`.
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.recevoir(&ui.ctx().clone());
        if self.verrouille {
            egui::CentralPanel::default().show(ui, |ui| self.ecran_verrou(ui));
            return;
        }
        self.enregistrer_prefs_si_besoin(ui.ctx());
        self.raccourcis(&ui.ctx().clone());
        self.fenetres(&ui.ctx().clone());
        self.autosauver(&ui.ctx().clone());
        self.retenir_dialogues(&ui.ctx().clone());
        self.notifications(&ui.ctx().clone());
        egui::Panel::top("appbar").show(ui, |ui| {
            ui.add_space(4.0);
            self.app_bar(ui);
            ui.add_space(2.0);
        });
        let reduite = self.redaction.as_ref().filter(|r| r.reduite).map(|r| if r.b.sujet.trim().is_empty() { "Nouveau message".to_string() } else { r.b.sujet.clone() });
        let rouvrir = egui::Panel::bottom("etat").show(ui, |ui| barre_etat(ui, reduite.as_deref())).inner;
        if rouvrir {
            if let Some(r) = &mut self.redaction {
                r.reduite = false;
            }
        }
        egui::Panel::left("comptes").resizable(true).default_size(240.0).show(ui, |ui| {
            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                ui.label(
                    egui::RichText::new(format!("Mathis {}", crate::VERSION))
                        .small()
                        .color(couleur(Role::Discret, ui.visuals().dark_mode)),
                );
                ui.separator();
                ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| self.panneau_comptes(ui));
            });
        });
        if self.parametres.ouvert {
            egui::CentralPanel::default().show(ui, |ui| self.panneau_parametres(ui));
            return;
        }
        if self.spam.ouvert {
            egui::CentralPanel::default().show(ui, |ui| self.panneau_spam(ui));
            return;
        }
        egui::Panel::left("liste").resizable(true).default_size(420.0).show(ui, |ui| {
            if self.resultats.is_some() {
                self.panneau_resultats(ui);
            } else {
                self.panneau_liste(ui);
            }
        });
        egui::CentralPanel::default().show(ui, |ui| self.panneau_lecture(ui));
    }
}

/// La barre d'état : sessions IMAP ouvertes par serveur et dernière coupure de
/// synchro, le détail par compte en infobulle. À droite, la rédaction
/// réduite : rend `true` quand on clique dessus pour la rouvrir.
fn barre_etat(ui: &mut egui::Ui, reduite: Option<&str>) -> bool {
    let mut rouvrir = false;
    let connexions = crate::imap::connexions();
    let mut par_serveur: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for (hote, _, n) in &connexions {
        *par_serveur.entry(crate::imap::nom_serveur(hote)).or_default() += n;
    }
    let discret = couleur(Role::Discret, ui.visuals().dark_mode);
    ui.horizontal(|ui| {
        let resume = if par_serveur.is_empty() {
            "aucune connexion IMAP".to_string()
        } else {
            par_serveur.iter().map(|(s, n)| format!("{s} {n}")).collect::<Vec<_>>().join(" · ")
        };
        let detail = connexions.iter().map(|(h, c, n)| format!("{c} ({}) : {n}", crate::imap::nom_serveur(h))).collect::<Vec<_>>().join("\n");
        ui.label(egui::RichText::new(format!("Connexions IMAP : {resume}")).small().color(discret))
            .on_hover_text(if detail.is_empty() { "—".into() } else { detail });
        if let Some(coupure) = crate::imap::derniere_coupure() {
            let derniere = &coupure[coupure.len() - 1];
            let serveurs: std::collections::BTreeSet<&str> = coupure.iter().map(|c| crate::imap::nom_serveur(&c.serveur)).collect();
            ui.separator();
            ui.label(
                egui::RichText::new(format!(
                    "dernière coupure {} ({} compte(s), {})",
                    derniere.quand.format("%H:%M:%S"),
                    coupure.len(),
                    serveurs.into_iter().collect::<Vec<_>>().join(", ")
                ))
                .small()
                .color(discret),
            )
            .on_hover_text(coupure.iter().map(|c| c.compte.as_str()).collect::<Vec<_>>().join("\n"));
        }
        let maj = crate::maj::disponible();
        if reduite.is_some() || maj.is_some() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Mise à jour disponible : un bouton, pas de bandeau.
                if let Some(m) = &maj {
                    let mut aide = format!("Mathis {} est disponible ({}), vous avez la {}.", m.version, m.date, crate::VERSION);
                    if !m.nouveautes.is_empty() {
                        aide.push_str("\n\nNouveautés :");
                        for n in m.nouveautes.iter().take(12) {
                            aide.push_str(&format!("\n• {}", n.replace("**", "")));
                        }
                    }
                    aide.push_str(if m.lien.is_some() { "\n\nCliquer pour télécharger l'installeur." } else { "\n\nAucun paquet publié pour ce système." });
                    let b = ui.add(egui::Button::new(egui::RichText::new(format!("↑ Mise à jour {}", m.version)).small().color(couleur(Role::Accent, ui.visuals().dark_mode))).frame(false));
                    if b.on_hover_text(aide).clicked() {
                        if let Some(lien) = &m.lien {
                            if let Err(e) = crate::systeme::ouvrir(lien) {
                                tracing::warn!("[maj] {e}");
                            }
                        }
                    }
                }
                let Some(sujet) = reduite else { return };
                let sombre = ui.visuals().dark_mode;
                let pastille = egui::Button::new(egui::RichText::new(format!("✉ {}", sujet.chars().take(40).collect::<String>())).color(apparence::ENCRE.de(sombre)))
                    .fill(apparence::REDACTION_FOND.de(sombre))
                    .stroke(egui::Stroke::new(1.0, apparence::AZUR.de(sombre)))
                    .corner_radius(8.0);
                rouvrir = ui.add(pastille).on_hover_text("Rouvrir le message en cours de rédaction").clicked();
            });
        }
    });
    // Les compteurs bougent sans événement de la fenêtre.
    ui.ctx().request_repaint_after(std::time::Duration::from_secs(2));
    rouvrir
}

pub fn lancer(config: crate::config::Config) -> anyhow::Result<()> {
    let memorisee = prefs::Prefs::charger().fenetre.filter(prefs::Fenetre::plausible);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Mathis")
        // Sous Wayland, l'app_id relie la fenêtre à son entrée de lanceur.
        .with_app_id("mathis")
        .with_inner_size(memorisee.map(|f| [f.largeur, f.hauteur]).unwrap_or([1400.0, 860.0]))
        .with_min_inner_size([720.0, 420.0]);
    // Le logo de la charte. Sous Wayland, c'est l'entrée du lanceur (app_id) qui
    // donne l'icône ; celle-ci sert sous X11.
    if let Ok(icone) = eframe::icon_data::from_png_bytes(include_bytes!("../../assets/mathis.png")) {
        viewport = viewport.with_icon(std::sync::Arc::new(icone));
    }
    if let Some(prefs::Fenetre { x: Some(x), y: Some(y), .. }) = memorisee {
        // Sans effet sous Wayland, où le compositeur place les fenêtres.
        viewport = viewport.with_position([x, y]);
    }
    // Sans vsync, comme Titan : avec, chaque swap attend le signal « frame » du
    // compositeur, qui ne vient plus pour une fenêtre minimisée ou pendant une
    // déconnexion Plasma ; le thread principal reste pris dans libEGL et la
    // demande de fermeture n'est jamais traitée, ce qui bloque l'extinction.
    // egui ne redessine qu'à la demande : sans vsync, rien ne tourne à vide.
    let options = eframe::NativeOptions {
        viewport,
        #[cfg(not(target_os = "ios"))]
        glow_options: eframe::egui_glow::GlowConfiguration { vsync: false, ..Default::default() },
        ..Default::default()
    };
    eframe::run_native("Mathis", options, Box::new(|cc| Ok(Box::new(Fenetre::new(cc, config)))))
        .map_err(|e| anyhow::anyhow!("fenêtre : {e}"))
}

/// Ce qu'un clic dans la colonne des comptes demande, appliqué après son
/// dessin (on ne modifie pas la fenêtre pendant qu'on la parcourt).
#[derive(Default)]
struct Actions {
    ouvrir: Option<(String, String)>,
    charger: Option<String>,
    dialogue: Option<DialogueDossier>,
    depot: Option<(Glisse, String, String)>,
}

/// Les deux lignes de l'occupation : les Mo (ou Go), puis le pourcentage
/// (« — % » sans quota connu).
fn textes_occupation(part: Option<f32>, taille: &str) -> (String, String) {
    (taille.to_string(), part.map_or("— %".to_string(), |x| format!("{:.0} %", x * 100.0)))
}

/// Largeur de l'occupation : l'anneau, un espace, puis le plus long des deux
/// textes. Sert aussi à tronquer le nom du compte juste ce qu'il faut.
fn largeur_occupation(ui: &egui::Ui, part: Option<f32>, taille: &str) -> f32 {
    let (haut, bas) = textes_occupation(part, taille);
    let petite = egui::TextStyle::Small.resolve(ui.style());
    let l = |t: String, f: egui::FontId| ui.painter().layout_no_wrap(t, f, egui::Color32::WHITE).size().x;
    30.0 + 4.0 + l(haut, apparence::police_grasse(petite.size)).max(l(bas, petite))
}

/// L'occupation d'un compte, pareille en carte seule et dans un domaine :
/// l'anneau, puis à sa droite les Mo et le pourcentage, à la couleur du
/// compte ; le pourcentage passe en alerte dès 90 %. Juste la largeur de son
/// texte, posée dans une mise en page de droite à gauche : collée au bord droit.
fn occupation(ui: &mut egui::Ui, part: Option<f32>, taille: &str, teinte: egui::Color32, sombre: bool) {
    let largeur = largeur_occupation(ui, part, taille);
    let (r, _) = ui.allocate_exact_size(egui::vec2(largeur, 30.0), egui::Sense::hover());
    let (centre, rayon) = (egui::pos2(r.left() + 15.0, r.center().y), 12.0);
    let p = ui.painter();
    p.circle_stroke(centre, rayon, egui::Stroke::new(4.0, apparence::BRUME.de(sombre)));
    let n = 48;
    let fin = part.unwrap_or(0.0).clamp(0.0, 1.0) * std::f32::consts::TAU;
    let points: Vec<egui::Pos2> = (0..=n)
        .map(|i| {
            let a = -std::f32::consts::FRAC_PI_2 + fin * i as f32 / n as f32;
            centre + egui::vec2(a.cos(), a.sin()) * rayon
        })
        .collect();
    p.add(egui::Shape::line(points, egui::Stroke::new(4.0, teinte)));
    let (haut, bas) = textes_occupation(part, taille);
    let couleur_bas = if part.is_some_and(|x| x >= 0.9) { couleur(Role::Alerte, sombre) } else { teinte };
    let petite = egui::TextStyle::Small.resolve(ui.style());
    let x = r.left() + 34.0;
    p.text(egui::pos2(x, r.center().y), egui::Align2::LEFT_BOTTOM, haut, apparence::police_grasse(petite.size), teinte);
    p.text(egui::pos2(x, r.center().y), egui::Align2::LEFT_TOP, bas, petite, couleur_bas);
}

/// Les pièces jointes d'une ligne de liste : PDF, DOC, XLS, IMG, ZIP, VCF, EML en pastilles de
/// couleur, 📎 pour tout le reste. Une pastille par genre, pas par fichier.
/// Posées dans une mise en page de droite à gauche : l'ordre est inversé.
/// L'expéditeur et le sujet d'un message marqué important : en rouge.
fn rouge_si_important(t: egui::RichText, important: bool, sombre: bool) -> egui::RichText {
    if important { t.color(couleur(Role::Alerte, sombre)) } else { t }
}

fn pastilles_pieces(ui: &mut egui::Ui, pieces: &[String], sombre: bool) {
    if pieces.is_empty() {
        return;
    }
    let mut genres: Vec<usize> = pieces.iter().map(|e| genre_piece(e)).collect();
    genres.sort_unstable();
    genres.dedup();
    let noms = pieces.join(", ");
    for g in genres.into_iter().rev() {
        let r = pastille_piece(ui, g).unwrap_or_else(|| ui.label(egui::RichText::new("📎").color(couleur(Role::Discret, sombre))));
        r.on_hover_text(format!("Pièce(s) jointe(s) : {noms}"));
    }
}

/// Le genre d'une extension de pièce jointe : 0 PDF, 1 DOC, 2 XLS, 3 IMG,
/// 4 ZIP (toute archive, les rapports DMARC en .xml.gz compris), 5 VCF,
/// 6 EML, 7 autre.
fn genre_piece(ext: &str) -> usize {
    match ext {
        "pdf" => 0,
        "doc" | "docx" | "docm" | "odt" | "rtf" => 1,
        "xls" | "xlsx" | "xlsm" | "ods" | "csv" => 2,
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "heic" => 3,
        "zip" | "gz" | "tgz" | "7z" | "rar" | "tar" | "bz2" | "xz" => 4,
        "vcf" => 5,
        "eml" | "msg" => 6,
        _ => 7,
    }
}

/// La pastille de couleur d'un genre de pièce jointe ; `None` pour « autre ».
fn pastille_piece(ui: &mut egui::Ui, genre: usize) -> Option<egui::Response> {
    let (texte, fond) = match genre {
        0 => (" PDF ", egui::Color32::from_rgb(0xc6, 0x28, 0x28)),
        1 => (" DOC ", egui::Color32::from_rgb(0x1e, 0x5b, 0xb8)),
        2 => (" XLS ", egui::Color32::from_rgb(0x1e, 0x7a, 0x34)),
        3 => (" IMG ", egui::Color32::from_rgb(0x7b, 0x1f, 0xa2)),
        4 => (" ZIP ", egui::Color32::from_rgb(0xa8, 0x62, 0x00)),
        5 => (" VCF ", egui::Color32::from_rgb(0x00, 0x79, 0x6b)),
        6 => (" EML ", egui::Color32::from_rgb(0x45, 0x5a, 0x64)),
        _ => return None,
    };
    Some(ui.label(egui::RichText::new(texte).small().gras().color(egui::Color32::WHITE).background_color(fond)))
}

/// « Nouveau message », en aplat azur et en gras : le geste d'écriture doit se
/// voir du premier coup d'œil, dans l'AppBar comme au-dessus de la liste.
fn bouton_ecrire(ui: &mut egui::Ui, sombre: bool) -> bool {
    let texte = egui::RichText::new("✏ Nouveau message").gras().color(apparence::SUR_AZUR.de(sombre));
    let accent = couleur(Role::Accent, sombre);
    ui.add(egui::Button::new(texte).fill(accent).stroke(egui::Stroke::new(1.5, accent)).corner_radius(8.0))
        .on_hover_text("Écrire un message (Ctrl+N)")
        .clicked()
}

/// Le bouton de Lora : « ✨ Lora » en blanc sur un aplat rose (5:1 de contraste).
/// Le rose de Lora : son bouton et la barre de son dialogue.
const ROSE_LORA: egui::Color32 = egui::Color32::from_rgb(0xb8, 0x32, 0x8a);

fn bouton_lora(ui: &mut egui::Ui) -> bool {
    const ROSE: egui::Color32 = ROSE_LORA;
    let texte = egui::RichText::new("✨ Lora").gras().color(egui::Color32::WHITE);
    ui.add(egui::Button::new(texte).fill(ROSE).stroke(egui::Stroke::new(1.5, ROSE)).corner_radius(8.0))
        .on_hover_text("Lora : nettoyer, proposer des règles, résumer, repérer ce qui attend une réponse")
        .clicked()
}

/// Ouvre une adresse dans le navigateur par défaut du poste, sans attendre.
/// `xdg-open` plutôt que la fonction `links` d'egui : Mathis est un client
/// Linux, et l'ouverture ne se fait qu'après la fenêtre de contrôle.
fn ouvrir_navigateur(url: &str) {
    if let Err(e) = std::process::Command::new("xdg-open").arg(url).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn() {
        tracing::warn!("[lien] xdg-open impossible : {e}");
    }
}

/// Des messages regroupés par `(compte, dossier)` d'origine, dans l'ordre où
/// ils apparaissent. `defaut` sert aux listes dont les lignes ne portent pas
/// leur dossier (le filtre d'un dossier).
fn groupes(enveloppes: &[Enveloppe], defaut: Option<(&str, &str)>) -> Vec<(String, String, Vec<u32>)> {
    let mut g: Vec<(String, String, Vec<u32>)> = Vec::new();
    for e in enveloppes {
        let (Some(c), Some(d)) = (e.compte.as_deref().or(defaut.map(|x| x.0)), e.dossier.as_deref().or(defaut.map(|x| x.1))) else { continue };
        match g.iter_mut().find(|x| x.0 == c && x.1 == d) {
            Some(x) => x.2.push(e.uid),
            None => g.push((c.to_string(), d.to_string(), vec![e.uid])),
        }
    }
    g
}

/// Une taille en mégaoctets, à la française : « 292 Mo », « 1 310 Mo ».
fn mo(octets: u64) -> String {
    let n = (octets as f64 / 1_048_576.0).round() as u64;
    if n > 999 {
        // Une décimale, à la française : 1 109 Mo → « 1,1 Go ».
        return format!("{:.1} Go", octets as f64 / 1_073_741_824.0).replace('.', ",");
    }
    format!("{n} Mo")
}

#[cfg(test)]
mod tests {
    #[test]
    fn controles_avant_envoi() {
        use super::{alertes_envoi, nettoyer_liens, remplacer_destinataire, AlerteEnvoi};
        let corps = "Voir https://x.fr/p?utm_source=nl&id=3 et http://y.fr/?fbclid=Z\n> cité https://z.fr/?utm_medium=a\n";
        let mut b = crate::smtp::Brouillon { a: "Arnaque <paie@escroc.io>".into(), corps: corps.into(), en_reponse_a: Some("<m@x>".into()), ..Default::default() };
        b.pieces.push(crate::smtp::Piece { nom: "facture.pdf.exe".into(), type_mime: "application/octet-stream".into(), contenu: vec![0], ..Default::default() });
        let det = ("paie@escroc.io".to_string(), "compta@client.fr".to_string());
        let al = alertes_envoi(&b, "moi@d6.fr", Some(&det));
        assert_eq!(al.len(), 3, "{al:?}");
        assert!(matches!(al[0], AlerteEnvoi::Piece(_)));
        assert_eq!(al[1], AlerteEnvoi::Liens(2));
        b.corps = nettoyer_liens(&b.corps);
        assert_eq!(b.corps, "Voir https://x.fr/p?id=3 et http://y.fr/\n> cité https://z.fr/?utm_medium=a\n");
        remplacer_destinataire(&mut b, &det.0, &det.1);
        assert_eq!(b.a, "compta@client.fr");
        b.pieces.clear();
        assert!(alertes_envoi(&b, "moi@d6.fr", Some(&det)).is_empty());
    }

    #[test]
    fn destinataires_visibles_puis_cci() {
        let mut b = crate::smtp::Brouillon { a: "Ana <ana@x.fr>, moi@d6.fr".into(), cc: "bob@y.fr, ANA@x.fr".into(), cci: "zoe@z.fr".into(), ..Default::default() };
        assert_eq!(super::adresses_visibles(&b, "moi@d6.fr"), 2);
        super::passer_en_cci(&mut b, "moi@d6.fr");
        assert_eq!(b.a, "moi@d6.fr");
        assert!(b.cc.is_empty());
        assert_eq!(b.cci, "zoe@z.fr, Ana <ana@x.fr>, bob@y.fr");
        assert_eq!(super::adresses_visibles(&b, "moi@d6.fr"), 0);
    }

    #[test]
    fn une_saisie_devient_des_adresses() {
        let mut champ = "\"Durand, Paul\" <y@x.fr>, b@y.fr".to_string();
        let mut saisie = "nouveau@z.fr;".to_string();
        super::valider_saisie(&mut champ, &mut saisie);
        assert_eq!(champ, "\"Durand, Paul\" <y@x.fr>, b@y.fr, nouveau@z.fr");
        assert!(saisie.is_empty());
        assert_eq!(super::adresses_de(&champ).len(), 3, "la virgule entre guillemets ne coupe pas");
        let mut vide = String::new();
        super::valider_saisie(&mut vide, &mut "a@b.fr, c@d.fr".to_string());
        assert_eq!(vide, "a@b.fr, c@d.fr");
    }

    use super::*;

    #[test]
    fn un_resultat_se_regroupe_par_compte_et_dossier() {
        let e = |c: Option<&str>, d: Option<&str>, uid| Enveloppe {
            uid, dossier: d.map(String::from), compte: c.map(String::from), de: String::new(), sujet: String::new(),
            date: String::new(), horodatage: 0, lu: true, marque: false, taille: 0, pieces: vec![], repondu: false, important: false,
        };
        let r = [e(Some("A"), Some("INBOX"), 1), e(Some("B"), Some("INBOX"), 2), e(Some("A"), Some("INBOX"), 3)];
        assert_eq!(groupes(&r, None), vec![("A".into(), "INBOX".into(), vec![1, 3]), ("B".into(), "INBOX".into(), vec![2])]);
        // Lignes sans dossier (filtre d'un dossier) : le dossier ouvert.
        assert_eq!(groupes(&[e(None, None, 9)], Some(("A", "Banque"))), vec![("A".into(), "Banque".into(), vec![9])]);
    }

    #[test]
    fn une_taille_se_lit_en_mo_avec_ses_milliers() {
        assert_eq!(mo(306_184_192), "292 Mo");
        assert_eq!(mo(1_047_527_424), "999 Mo");
        assert_eq!(mo(1_373_634_560), "1,3 Go");
        assert_eq!(mo(0), "0 Mo");
    }
}

/// Les initiales de la partie avant l'@ : `jean.martin` → `JM`,
/// `support` → `SU`.
fn initiales_adresse(email: &str) -> String {
    let l = locale(email);
    let mots: Vec<&str> = l.split(['.', '-', '_']).filter(|m| !m.is_empty()).collect();
    let i: String = if mots.len() >= 2 {
        mots.iter().take(2).filter_map(|m| m.chars().next()).collect()
    } else {
        l.chars().filter(|x| x.is_alphanumeric()).take(2).collect()
    };
    i.to_uppercase()
}

/// Les dossiers en tuiles : un seul par rôle, Réception, Envoyés, Spam. Un
/// compte peut avoir deux dossiers d'indésirables (`INBOX.Junk` créé par le
/// client, `INBOX.spam` rempli par le serveur) : la tuile prend `spam`, celui
/// où le spam arrive et où la quarantaine le range ; l'autre reste dans l'arbre.
fn dossiers_en_tuiles(ds: &[Dossier]) -> Vec<&Dossier> {
    ["inbox", "sent", "junk"]
        .iter()
        .filter_map(|r| {
            let mut v = ds.iter().filter(|d| d.selectionnable && d.role == Some(r));
            let premier = v.next()?;
            Some(std::iter::once(premier).chain(v).find(|d| d.libelle().eq_ignore_ascii_case("spam")).unwrap_or(premier))
        })
        .collect()
}

/// La cause d'une mise hors ligne, en clair, pour l'utilisateur.
fn cause_hors_ligne(motif: &str) -> &'static str {
    let m = motif.to_lowercase();
    if m.contains("commande du mot de passe") {
        "mot de passe introuvable au trousseau"
    } else if m.contains("authentification") {
        "identifiant ou mot de passe refusé"
    } else if m.contains("dns") || m.contains("resolve") || m.contains("lookup") {
        "serveur introuvable"
    } else if m.contains("timed out") || m.contains("délai") || m.contains("timeout") {
        "le serveur ne répond pas"
    } else if m.contains("certificat") || m.contains("certificate") || m.contains("tls") {
        "connexion sécurisée refusée"
    } else {
        "serveur injoignable"
    }
}
