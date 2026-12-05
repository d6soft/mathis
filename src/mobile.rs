//! Mathis light du téléphone (Android, iOS) : un compte, son
//! INBOX, la liste, la lecture, la réponse et la rédaction.
//!
//! L'interface est propre au téléphone, le reste est celui du bureau : le même
//! worker (`travail::lancer`), la même synchronisation (limitée à l'INBOX) et
//! le même cache, rangé sous le dossier de l'application (`HOME`). Ce qui
//! diffère d'un système à l'autre (coffre du mot de passe, saisie, notifications)
//! vit dans `android.rs`, et en bas de ce fichier pour iOS.

use std::sync::mpsc::{Receiver, Sender};
use std::sync::OnceLock;

use anyhow::{Context, Result};

use crate::comptes::Compte;
use crate::ui::apparence::Gras;
use crate::imap::{Message, Page};
use crate::travail::{Nouvelle, Ordre};

const INBOX: &str = "INBOX";

/// Pour redessiner l'écran quand une saisie native rend son texte.
pub static CTX: OnceLock<egui::Context> = OnceLock::new();

/// Un message à écrire, venu d'une autre application : lien `mailto:`
/// ou partage Android. Il attend là qu'un compte soit ouvert.
static A_REDIGER: std::sync::Mutex<Option<crate::smtp::Brouillon>> = std::sync::Mutex::new(None);

/// Ouvre la rédaction sur `b` (appelée par Android ou par iOS).
pub fn rediger_depuis(b: crate::smtp::Brouillon) {
    *A_REDIGER.lock().expect("à rédiger") = Some(b);
    if let Some(ctx) = CTX.get() {
        ctx.request_repaint();
    }
}

/// Hauteur réservée en haut de l'écran, sous la barre d'état du système.
#[cfg(target_os = "android")]
const MARGE_HAUT: f32 = 44.0;
/// iPhone : barre d'état et Dynamic Island, que winit ne retranche pas.
#[cfg(target_os = "ios")]
const MARGE_HAUT: f32 = 56.0;

/// Le journal va dans `~/mathis.log` : la sortie standard d'une app mobile ne
/// va nulle part. Android : `adb shell run-as fr.d6soft.mathis cat files/mathis.log` ;
/// iOS : `xcrun devicectl device copy from --domain-type appDataContainer`.
pub fn journal() {
    let chemin = crate::config::home().join("mathis.log");
    let Ok(fichier) = std::fs::OpenOptions::new().create(true).append(true).open(chemin) else { return };
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,winit=error".into()))
        .with_ansi(false)
        .with_writer(std::sync::Mutex::new(fichier))
        .init();
    std::panic::set_hook(Box::new(|p| tracing::error!("[mobile] panique : {p}")));
}

// ---------------------------------------------------------------- Interface

/// Jetons de la rédaction (ceux du compte sont les indices de `CHAMPS`).
const J_A: usize = 10;
const J_SUJET: usize = 11;
const J_CORPS: usize = 12;
/// Saisies de la feuille Compte d6soft : adresse, mot de passe, code
/// MFA, puis les six champs de l'inscription.
const J_D6: usize = 20;

/// Un message en cours d'écriture.
struct Redaction {
    b: crate::smtp::Brouillon,
    /// L'UID du message auquel on répond : `\Answered` après l'envoi.
    repondu: Option<u32>,
    en_cours: bool,
}

/// Les champs du compte : libellé, et masqué ou non.
const CHAMPS: [(&str, bool); 5] =
    [("Adresse", false), ("Serveur IMAP", false), ("Port", false), ("Identifiant (vide = l'adresse)", false), ("Mot de passe", true)];

#[derive(Default)]
struct Formulaire {
    email: String,
    hote: String,
    port: String,
    identifiant: String,
    mdp: String,
}

impl Formulaire {
    fn champ(&mut self, i: usize) -> &mut String {
        match i {
            0 => &mut self.email,
            1 => &mut self.hote,
            2 => &mut self.port,
            3 => &mut self.identifiant,
            _ => &mut self.mdp,
        }
    }
}

pub struct Mobile {
    /// Tous les comptes ; un seul est ouvert à la fois (`compte`).
    comptes: Vec<Compte>,
    compte: Option<Compte>,
    canal: Option<(Sender<Ordre>, Receiver<Nouvelle>)>,
    /// Le dossier affiché : l'INBOX, ou les indésirables.
    dossier: String,
    /// La feuille « Spam » ouverte sur le message lu : `(domaine, confirmer)`.
    spam: Option<(bool, bool)>,
    /// Les fournisseurs de l'arnaque pour la feuille Spam ; `None`
    /// tant que la recherche tourne.
    abus: Option<Vec<crate::abus::Cible>>,
    /// Les pages chargées du dossier, par numéro (0 = les plus récents).
    pages: std::collections::BTreeMap<u32, Page>,
    message: Option<Box<Message>>,
    /// Le corps HTML du message analysé une fois à la réception :
    /// le rendu du bureau, liens compris. Vide = corps en texte.
    blocs: Vec<crate::html::Bloc>,
    /// Le lien touché, montré avec son adresse réelle avant de l'ouvrir.
    lien: Option<crate::securite::AnalyseLien>,
    /// Point de départ du doigt posé en lecture : un glissement vers la droite
    /// ramène à la liste.
    glisse: Option<egui::Pos2>,
    /// La ligne de la liste sous le doigt : elle le suit pendant le geste.
    ligne_glissee: Option<u32>,
    /// La ligne partie à la corbeille, qui finit de sortir de l'écran.
    sortante: Option<u32>,
    /// Un message ouvert : l'écran de lecture remplace la liste.
    lecture: bool,
    etat: String,
    erreur: Option<String>,
    form: Formulaire,
    redaction: Option<Redaction>,
    /// Le dossier Envoyés du compte, pour la copie de ce qui part.
    envoyes: Option<String>,
    /// Le dossier des indésirables, où « Indésirable » range le message.
    indesirables: Option<String>,
    /// La corbeille du compte, où l'icône rouge range le message (réversible).
    corbeille: Option<String>,
    /// Les dossiers du compte pour le menu : `(nom IMAP, libellé)`,
    /// sous-dossiers en retrait, rôles nommés en français.
    dossiers: Vec<(String, String)>,
    /// `(non lus, total)` par dossier, lus au serveur.
    compteurs: std::collections::HashMap<String, (u32, u32)>,
    /// Les réglages des domaines du bureau (nom court, couleur, logo), repris
    /// de `comptes.toml`.
    domaines: Vec<crate::comptes::Domaine>,
    /// Les logos des domaines, chargés une fois : `None` = illisible.
    logos: std::collections::HashMap<String, Option<egui::TextureHandle>>,
    info: Option<String>,
    /// La feuille Compte d6soft, ouverte par le bouton « d6soft ».
    d6: Option<FeuilleCompte>,
    /// Score communautaire : cible → (bloquée, autorisée), et cibles demandées.
    scores: std::collections::HashMap<String, (i64, i64)>,
    scores_demandes: std::collections::HashSet<String>,
}

#[derive(Default)]
struct FeuilleCompte {
    inscrire: bool,
    email: String,
    mdp: String,
    code: String,
    mfa: Option<String>,
    inscription: crate::compte::Inscription,
    en_cours: bool,
    info: Option<String>,
    /// L'adresse connectée, relue à l'ouverture et après chaque réponse.
    connecte: Option<String>,
}

impl FeuilleCompte {
    fn ouvrir() -> Self {
        let mut f = Self::default();
        f.relire();
        f
    }

    fn relire(&mut self) {
        let c = crate::config::Config::charger().unwrap_or_default();
        self.connecte = crate::compte::connecte(&c).then(|| c.coffre.email.clone());
    }

    fn champ(&mut self, i: usize) -> Option<&mut String> {
        let n = &mut self.inscription;
        Some(match i.checked_sub(J_D6)? {
            0 => &mut self.email,
            1 => &mut self.mdp,
            2 => &mut self.code,
            3 => &mut n.email,
            4 => &mut n.prenom,
            5 => &mut n.nom,
            6 => &mut n.entite,
            7 => &mut n.code_postal,
            8 => &mut n.siret,
            _ => return None,
        })
    }
}

impl Mobile {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        cc.egui_ctx.set_zoom_factor(1.15);
        // La police et la palette du bureau : sans elles, egui garde
        // sa police par défaut et `strong()` ne graisse rien.
        crate::ui::apparence::installer_polices(&cc.egui_ctx);
        crate::ui::apparence::appliquer_palette(&cc.egui_ctx);
        // Un libellé sélectionnable garde l'appui pour lui : la ligne ne s'ouvrirait pas.
        cc.egui_ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);
        let _ = CTX.set(cc.egui_ctx.clone());
        // iOS : les mots de passe déposés par `./deploy.sh --ios-config`.
        #[cfg(target_os = "ios")]
        importer_mdp();
        let mut m = Mobile {
            comptes: Vec::new(),
            compte: None,
            canal: None,
            pages: Default::default(),
            message: None,
            blocs: Vec::new(),
            lien: None,
            glisse: None,
            dossier: INBOX.into(),
            dossiers: Vec::new(),
            compteurs: Default::default(),
            spam: None,
            abus: None,
            ligne_glissee: None,
            sortante: None,
            lecture: false,
            etat: String::new(),
            erreur: None,
            form: Formulaire { port: "993".into(), ..Default::default() },
            redaction: None,
            envoyes: None,
            indesirables: None,
            corbeille: None,
            domaines: crate::comptes::domaines(),
            logos: Default::default(),
            info: None,
            d6: None,
            scores: Default::default(),
            scores_demandes: Default::default(),
        };
        match crate::comptes::charger() {
            Ok(cs) => {
                // Le compte par défaut, sinon le premier.
                let c = cs.iter().find(|c| c.defaut).or(cs.first()).cloned();
                m.comptes = cs;
                if let Some(c) = c {
                    m.demarrer(c, &cc.egui_ctx);
                }
            }
            Err(e) => m.erreur = Some(format!("{e:#}")),
        }
        m
    }

    /// Ouvre le compte `c` : un worker à lui, celui du compte précédent
    /// s'arrête quand son canal est lâché (une seule INBOX synchronisée).
    fn demarrer(&mut self, c: Compte, ctx: &egui::Context) {
        self.canal = None;
        self.dossier = INBOX.into();
        self.spam = None;
        self.pages.clear();
        self.message = None;
        self.lecture = false;
        self.etat.clear();
        self.erreur = None;
        self.envoyes = None;
        self.indesirables = None;
        self.dossiers.clear();
        self.compteurs.clear();
        let config = crate::config::Config::charger().unwrap_or_default();
        let (tx, brut) = crate::travail::lancer(vec![c.clone()], config.surveillance, config.spam, config.lora, ctx.clone());
        // Relais : en arrière-plan l'interface ne tourne plus, les arrivées
        // doivent pourtant notifier tout de suite.
        let (relais, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for n in brut {
                #[cfg(target_os = "android")]
                if let Nouvelle::Arrivees { messages, .. } = &n {
                    crate::android::notifier_arrivees(messages);
                }
                if relais.send(n).is_err() {
                    break;
                }
            }
        });
        let _ = tx.send(Ordre::Enveloppes { compte: c.nom.clone(), dossier: INBOX.into(), page: 0, ascendant: false });
        // Pour trouver le dossier Envoyés.
        let _ = tx.send(Ordre::Dossiers { compte: c.nom.clone() });
        // Les compteurs du menu des dossiers.
        let _ = tx.send(Ordre::Statuts { compte: c.nom.clone() });
        self.canal = Some((tx, rx));
        self.compte = Some(c);
    }

    /// La couleur d'un compte : la sienne, sinon celle de son rang dans la
    /// palette, comme au bureau.
    fn couleur_compte(&self, i: usize) -> egui::Color32 {
        use crate::ui::apparence::{BLEU, CYAN, JAUNE, ORANGE, ROUGE, VERT, VIOLET};
        const PALETTE: [egui::Color32; 7] = [BLEU, VERT, VIOLET, ORANGE, CYAN, JAUNE, ROUGE];
        self.comptes.get(i).and_then(|c| c.teinte()).unwrap_or(PALETTE[i % PALETTE.len()])
    }

    /// Le fond du menu des dossiers : la couleur du compte ouvert s'il en a
    /// une, sinon celle de son domaine, sinon le marine de la charte.
    fn couleur_fond(&self, sombre: bool) -> egui::Color32 {
        let Some(c) = &self.compte else { return crate::ui::apparence::couleur(crate::ui::apparence::Role::Info, sombre) };
        let dom = crate::comptes::domaine(&c.email);
        c.teinte()
            .or_else(|| self.domaines.iter().find(|d| d.nom.eq_ignore_ascii_case(dom)).and_then(|d| d.teinte()))
            .unwrap_or_else(|| crate::ui::apparence::couleur(crate::ui::apparence::Role::Info, sombre))
    }

    /// Le logo d'un domaine, déposé par `./deploy.sh --ios-config` dans
    /// `logos/` ; lu une fois.
    fn logo(&mut self, ctx: &egui::Context, dom: &str) -> Option<egui::TextureHandle> {
        if let Some(t) = self.logos.get(dom) {
            return t.clone();
        }
        let fichier = self.domaines.iter().find(|d| d.nom.eq_ignore_ascii_case(dom)).and_then(|d| d.logo.clone());
        let t = fichier.and_then(|f| image::open(crate::comptes::dossier_logos().join(f)).ok()).map(|i| {
            let rgba = i.to_rgba8();
            let taille = [rgba.width() as usize, rgba.height() as usize];
            ctx.load_texture(format!("logo-{dom}"), egui::ColorImage::from_rgba_unmultiplied(taille, &rgba), egui::TextureOptions::LINEAR)
        });
        self.logos.insert(dom.to_string(), t.clone());
        t
    }

    fn charger(&self, page: u32) {
        if let Some(c) = &self.compte {
            self.envoyer(Ordre::Enveloppes { compte: c.nom.clone(), dossier: self.dossier.clone(), page, ascendant: false });
        }
    }

    fn envoyer(&self, o: Ordre) {
        if let Some((tx, _)) = &self.canal {
            let _ = tx.send(o);
        }
    }

    fn recevoir(&mut self) {
        let Some((_, rx)) = &self.canal else { return };
        let mut relire = false;
        let mut repondu = None;
        while let Ok(n) = rx.try_recv() {
            match n {
                Nouvelle::Dossiers { dossiers, .. } => {
                    let role = |r: &str| dossiers.iter().find(|d| d.role == Some(r)).map(|d| d.nom.clone());
                    self.envoyes = role("sent");
                    self.indesirables = role("junk");
                    self.corbeille = role("trash");
                    self.dossiers = dossiers.iter().filter(|d| d.selectionnable).map(|d| (d.nom.clone(), libelle_dossier(d))).collect();
                }
                Nouvelle::Compteurs { valeurs, .. } => {
                    self.compteurs.extend(valeurs.into_iter().map(|(d, (non_lus, total, _, _))| (d, (non_lus, total))));
                }
                Nouvelle::RetireLot { dossier, .. } | Nouvelle::Retire { dossier, .. } if dossier == self.dossier => relire = true,
                Nouvelle::Envoye { .. } => {
                    repondu = self.redaction.take().and_then(|r| r.repondu);
                    self.info = Some("Message envoyé".into());
                }
                Nouvelle::RedactionEchouee(motif) => {
                    if let Some(r) = &mut self.redaction {
                        r.en_cours = false;
                    }
                    self.erreur = Some(motif);
                }
                Nouvelle::Page { dossier, page, contenu, .. } if dossier == self.dossier => {
                    // La ligne sortie à la corbeille n'y est plus : fin de l'animation.
                    self.sortante = None;
                    let neuves: Vec<String> = contenu
                        .enveloppes
                        .iter()
                        .flat_map(|e| crate::ui::cibles_score(&e.de))
                        .filter(|c| self.scores_demandes.insert(c.clone()))
                        .collect();
                    self.pages.insert(page, contenu);
                    if !neuves.is_empty() {
                        self.envoyer(Ordre::Scores(neuves));
                    }
                }
                Nouvelle::Scores(v) => {
                    for (c, b, a) in v {
                        self.scores.insert(c, (b, a));
                    }
                }
                Nouvelle::Compte { mfa, resultat } => {
                    if let Some(f) = self.d6.as_mut() {
                        f.en_cours = false;
                        f.mfa = mfa;
                        f.info = Some(resultat.unwrap_or_else(|e| format!("❌ {e}")));
                        f.relire();
                    }
                    self.scores_demandes.clear();
                }
                Nouvelle::Message { message, .. } => {
                    // Le HTML d'abord, comme au bureau : c'est lui qui porte les liens.
                    self.blocs = message.html.as_deref().filter(|h| !h.trim().is_empty()).map(crate::html::analyser).unwrap_or_default();
                    self.lien = None;
                    self.message = Some(message);
                }
                Nouvelle::CacheMaj { dossier, .. } if dossier == self.dossier => relire = true,
                // Compte rendu du signalement ou de la décision de spam.
                Nouvelle::SpamInfo(t) => self.info = Some(t),
                Nouvelle::Abus { uid, mut cibles } if self.message.as_ref().is_some_and(|m| m.uid == uid) => {
                    // Le signalement d'abus est un choix : rien n'est coché d'office.
                    cibles.iter_mut().for_each(|c| c.choisie = false);
                    self.abus = Some(cibles);
                }
                Nouvelle::Synchro { etat, .. } => self.etat = etat,
                Nouvelle::EnLigne(_) => self.erreur = None,
                Nouvelle::HorsLigne { motif, .. } | Nouvelle::Erreur { motif, .. } => self.erreur = Some(motif),
                _ => {}
            }
        }
        if let (Some(uid), Some(c)) = (repondu, &self.compte) {
            self.envoyer(Ordre::MarquerRepondu { compte: c.nom.clone(), dossier: self.dossier.clone(), uid });
        }
        if relire {
            // Toutes les pages déjà chargées : un message arrivé décale chacune.
            let n = self.pages.len().max(1) as u32;
            for page in 0..n {
                self.charger(page);
            }
        }
    }

    /// Premier lancement : le compte à configurer.
    fn ecran_compte(&mut self, ui: &mut egui::Ui) {
        ui.heading("Mathis");
        ui.label("Votre compte mail");
        ui.add_space(12.0);
        for (i, (libelle, secret)) in CHAMPS.into_iter().enumerate() {
            ui.label(libelle);
            if let Some(e) = champ(ui, i, libelle, self.form.champ(i), i32::from(secret)) {
                self.erreur = Some(e);
            }
            ui.add_space(6.0);
        }
        ui.add_space(8.0);
        if ui.add_sized([ui.available_width(), 44.0], egui::Button::new("Enregistrer")).clicked() {
            match self.enregistrer_compte() {
                Ok(c) => self.demarrer(c, ui.ctx()),
                Err(e) => self.erreur = Some(format!("{e:#}")),
            }
        }
    }

    fn enregistrer_compte(&mut self) -> Result<Compte> {
        let f = &self.form;
        let email = f.email.trim().to_string();
        anyhow::ensure!(email.contains('@'), "adresse invalide");
        anyhow::ensure!(!f.hote.trim().is_empty(), "serveur IMAP manquant");
        anyhow::ensure!(!f.mdp.is_empty(), "mot de passe manquant");
        let port: u16 = f.port.trim().parse().context("port invalide")?;
        let nom = email.split('@').next().unwrap_or("compte").to_string();
        enregistrer_mdp(&nom, &f.mdp)?;
        let c = Compte {
            nom,
            email: email.clone(),
            nom_affiche: String::new(),
            imap_hote: f.hote.trim().into(),
            imap_port: port,
            smtp_hote: f.hote.trim().into(),
            smtp_port: 465,
            identifiant: if f.identifiant.trim().is_empty() { email } else { f.identifiant.trim().into() },
            commande_mdp: String::new(),
            corbeille: None,
            defaut: true,
            couleur: None,
            vider_corbeille: true,
        };
        crate::comptes::enregistrer(std::slice::from_ref(&c))?;
        self.comptes = vec![c.clone()];
        self.form.mdp.clear();
        Ok(c)
    }

    fn ecran_liste(&mut self, ui: &mut egui::Ui) {
        // Par-dessus la liste, tant qu'elle est ouverte.
        self.feuille_compte(ui);
        let titre = self.compte.as_ref().map(|c| c.email.clone()).unwrap_or_default();
        let mut nouveau = false;
        let mut choisi = None;
        let mut vers_dossier = None;
        let courant = self.dossiers.iter().find(|(n, _)| *n == self.dossier).map(|(_, l)| l.trim().to_string()).unwrap_or_else(|| "Réception".into());
        ui.horizontal(|ui| {
            ui.heading(&courant);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                nouveau = ui.add_sized([96.0, 36.0], egui::Button::new("Nouveau")).clicked();
                if ui.add_sized([72.0, 36.0], egui::Button::new("d6soft")).clicked() {
                    self.d6 = Some(FeuilleCompte::ouvrir());
                }
            });
        });
        // Plusieurs comptes (repris du poste) : on passe de l'un à l'autre.
        if self.comptes.len() > 1 {
            // Le champ fermé à 44 px, la taille d'un doigt : egui le
            // cale sur `interact_size.y`.
            ui.spacing_mut().interact_size.y = 44.0;
            // Regroupés par domaine, sous son nom court, sa couleur et son
            // logo, comme au bureau ; une pastille à la couleur du compte.
            let sombre = ui.visuals().dark_mode;
            let mut groupes: Vec<(String, egui::Color32, Option<egui::TextureHandle>, Vec<(usize, String, egui::Color32)>)> = Vec::new();
            for i in crate::comptes::ordre_par_domaine(&self.comptes) {
                let c = &self.comptes[i];
                let dom = crate::comptes::domaine(&c.email).to_lowercase();
                let teinte = self.couleur_compte(i);
                let libelle = if c.nom_affiche.is_empty() { c.email.clone() } else { format!("{} — {}", c.nom_affiche, c.email) };
                if groupes.last().is_none_or(|g| g.0 != dom) {
                    let reglage = self.domaines.iter().find(|d| d.nom.eq_ignore_ascii_case(&dom));
                    let couleur = reglage.and_then(|d| d.teinte()).unwrap_or_else(|| crate::ui::apparence::couleur(crate::ui::apparence::Role::Info, sombre));
                    let logo = self.logo(ui.ctx(), &dom);
                    groupes.push((dom, couleur, logo, Vec::new()));
                }
                groupes.last_mut().unwrap().3.push((i, libelle, teinte));
            }
            let courant_i = self.comptes.iter().position(|c| c.email == titre).unwrap_or(0);
            let mut ferme = egui::text::LayoutJob::default();
            let police = egui::TextStyle::Button.resolve(ui.style());
            ferme.append("● ", 0.0, egui::TextFormat::simple(police.clone(), self.couleur_compte(courant_i)));
            ferme.append(&titre, 0.0, egui::TextFormat::simple(police, ui.visuals().text_color()));
            egui::ComboBox::from_id_salt("compte")
                .selected_text(ferme)
                .width(ui.available_width() - 8.0)
                .height(520.0)
                .show_ui(ui, |ui| {
                    for (dom, couleur, logo, comptes) in &groupes {
                        let nom = self.domaines.iter().find(|d| d.nom.eq_ignore_ascii_case(dom) && !d.nom_court.trim().is_empty()).map_or(dom.clone(), |d| d.nom_court.trim().to_string());
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if let Some(t) = logo {
                                ui.add(egui::Image::new(t).fit_to_exact_size(egui::vec2(22.0, 22.0)).corner_radius(11.0));
                            }
                            ui.label(egui::RichText::new(nom).color(*couleur).size(15.0).gras());
                        });
                        for (i, libelle, teinte) in comptes {
                            let b = egui::Button::selectable(self.comptes[*i].email == titre, (egui::RichText::new("●").color(*teinte), libelle.as_str(), egui::Atom::grow()))
                                .min_size(egui::vec2(ui.available_width(), 36.0));
                            if ui.add(b).clicked() {
                                choisi = Some(*i);
                            }
                        }
                    }
                });
        } else {
            ui.weak(&titre);
        }
        // Tous les dossiers du compte, sous le compte : même champ de 44 px.
        if !self.dossiers.is_empty() {
            // Le fond à la couleur du compte, sinon de son domaine :
            // le champ fermé et, dans la liste, le dossier ouvert.
            let fond = self.couleur_fond(ui.visuals().dark_mode);
            // Encre sur un fond clair, blanc sur un fond foncé.
            let encre = crate::ui::apparence::texte_sur(fond);
            let blanc = egui::Stroke::new(1.5, encre);
            ui.scope(|ui| {
                ui.spacing_mut().interact_size.y = 44.0;
                let w = &mut ui.visuals_mut().widgets;
                for v in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
                    v.weak_bg_fill = fond;
                    v.bg_fill = fond;
                    v.fg_stroke = blanc;
                }
                egui::ComboBox::from_id_salt("dossier")
                    .selected_text(egui::RichText::new(match self.compteurs.get(&self.dossier) {
                        Some(&(n, t)) => format!("{courant}  {}", compte_dossier(n, t)),
                        None => courant.clone(),
                    }).color(encre))
                    .popup_style(egui::style::StyleModifier::new(move |s| {
                        s.visuals.selection.bg_fill = fond;
                        s.visuals.selection.stroke = blanc;
                    }))
                    .width(ui.available_width() - 8.0)
                    .height(520.0)
                    .show_ui(ui, |ui| {
                        for (nom, libelle) in &self.dossiers {
                            // Non lus et total à droite, les non lus en gras.
                            let chiffres = match self.compteurs.get(nom) {
                                Some(&(n, t)) if n > 0 => egui::RichText::new(compte_dossier(n, t)).gras(),
                                Some(&(n, t)) => egui::RichText::new(compte_dossier(n, t)).weak(),
                                None => egui::RichText::new(""),
                            };
                            // Sur le fond coloré du dossier ouvert, l'encre calculée.
                            let chiffres = if *nom == self.dossier { chiffres.color(encre) } else { chiffres };
                            let b = egui::Button::selectable(*nom == self.dossier, (libelle.as_str(), egui::Atom::grow(), chiffres)).min_size(egui::vec2(ui.available_width(), 36.0));
                            if ui.add(b).clicked() && *nom != self.dossier {
                                vers_dossier = Some(nom.clone());
                            }
                        }
                    });
            });
        }
        if let Some(i) = choisi.filter(|&i| self.comptes[i].email != titre) {
            let c = self.comptes[i].clone();
            self.demarrer(c, ui.ctx());
            return;
        }
        if nouveau {
            self.rediger(crate::smtp::Brouillon::default(), None);
            return;
        }
        if let Some(d) = vers_dossier {
            if let Some(c) = &self.compte {
                self.envoyer(Ordre::Statuts { compte: c.nom.clone() });
            }
            self.dossier = d;
            self.pages.clear();
            self.charger(0);
            return;
        }
        if !self.etat.is_empty() {
            ui.weak(format!("⟳ {}", self.etat));
        }
        ui.separator();
        // Rien encore, ou une INBOX vide tant que la première synchro tourne.
        let Some(premiere) = self.pages.get(&0).filter(|p| !p.enveloppes.is_empty() || self.etat.is_empty()) else {
            ui.spinner();
            return;
        };
        let total = premiere.total as usize;
        let charges: usize = self.pages.values().map(|p| p.enveloppes.len()).sum();
        let mut ouvrir = None;
        let mut suite = false;
        // Glisser une ligne : à gauche la corbeille, à droite lu ↔ non lu.
        // La ligne suit le doigt et découvre la couleur de l'action.
        let en_cours = ui.input(|i| match (i.pointer.primary_down(), self.glisse, i.pointer.interact_pos()) {
            (true, Some(d), Some(f)) => Some(f - d),
            _ => None,
        });
        let appui = ui.input(|i| i.pointer.primary_pressed());
        let geste = self.glissement(ui);
        let (glissee, sortante) = (self.ligne_glissee, self.sortante);
        let sombre = ui.visuals().dark_mode;
        let mut lignes: Vec<(egui::Rect, u32, bool)> = Vec::new();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for e in self.pages.values().flat_map(|p| &p.enveloppes) {
                let de = egui::RichText::new(nom_seul(&e.de)).size(16.0);
                let largeur = ui.available_width();
                let cible = match (glissee == Some(e.uid), en_cours) {
                    _ if sortante == Some(e.uid) => -largeur,
                    // Horizontal seulement : un défilement ne déplace pas la ligne.
                    (true, Some(v)) if v.x.abs() > v.y.abs() => v.x,
                    _ => 0.0,
                };
                let suit = glissee == Some(e.uid) && en_cours.is_some();
                let dx = ui.ctx().animate_value_with_time(egui::Id::new(("glisse", e.uid)), cible, if suit { 0.0 } else { 0.2 });
                let r = ui
                    .with_visual_transform(egui::emath::TSTransform::from_translation(egui::vec2(dx, 0.0)), |ui| ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            // Le nom prend la place que la date lui laisse.
                            let taille = egui::vec2(ui.available_width() - 110.0, 22.0);
                            ui.allocate_ui_with_layout(taille, egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                if crate::ui::score_communautaire(&self.scores, &e.de).is_some() {
                                    ui.label(egui::RichText::new("🚫").color(crate::ui::apparence::VIOLET));
                                }
                                ui.add(egui::Label::new(if e.lu { de } else { de.gras() }).truncate());
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.weak(date_courte(&e.date)));
                        });
                        ui.add(egui::Label::new(&e.sujet).truncate());
                    }))
                    .inner
                    .response
                    .interact(egui::Sense::click());
                if r.clicked() {
                    ouvrir = Some(e.uid);
                }
                if dx.abs() > 1.0 {
                    fond_glisse(ui, r.rect, dx, e.lu, sombre);
                }
                lignes.push((r.rect, e.uid, e.lu));
                ui.separator();
            }
            if charges < total {
                let libelle = format!("Plus anciens ({charges} sur {total})");
                suite = ui.add_sized([ui.available_width(), 44.0], egui::Button::new(libelle)).clicked();
                ui.add_space(24.0);
            }
        });
        if suite {
            self.charger(self.pages.len() as u32);
        }
        if appui {
            let o = self.glisse;
            self.ligne_glissee = o.and_then(|o| lignes.iter().find(|(r, ..)| r.contains(o)).map(|&(_, uid, _)| uid));
        }
        if geste.is_some() || ui.input(|i| i.pointer.primary_released()) {
            self.ligne_glissee = None;
        }
        if en_cours.is_some() || self.sortante.is_some() {
            ui.ctx().request_repaint();
        }
        let touchee = geste.and_then(|(o, dx)| lignes.iter().find(|(r, ..)| r.contains(o)).map(|&(_, uid, lu)| (uid, lu, dx)));
        if let (Some((uid, lu, dx)), Some(c)) = (touchee, self.compte.clone()) {
            if dx < 0.0 {
                if let Some(vers) = self.corbeille.clone() {
                    self.envoyer(Ordre::DeplacerLot { compte: c.nom.clone(), dossier: self.dossier.clone(), uids: vec![uid], vers });
                    self.info = Some("Message mis à la corbeille".into());
                    // Elle finit de sortir, puis la relecture de l'INBOX la retire.
                    self.sortante = Some(uid);
                }
            } else {
                self.envoyer(Ordre::MarquerLu { compte: c.nom.clone(), dossier: self.dossier.clone(), uid, lu: !lu });
                // Tout de suite à l'écran, sans attendre le cache.
                if let Some(e) = self.pages.values_mut().flat_map(|p| p.enveloppes.iter_mut()).find(|e| e.uid == uid) {
                    e.lu = !lu;
                }
            }
            return;
        }
        if let (Some(uid), Some(c)) = (ouvrir, &self.compte) {
            self.message = None;
            self.lecture = true;
            self.envoyer(Ordre::Lire { compte: c.nom.clone(), dossier: self.dossier.clone(), uid, marquer_lu: true });
        }
    }

    /// Un glissement horizontal achevé dans cette image : `(origine, dx)`.
    /// Lu sur l'entrée brute, car le défilement vertical garde le glissé. Au
    /// lever du doigt, egui-winit envoie `PointerGone`, qui efface
    /// `latest_pos` : la fin se lit dans `interact_pos`, qui reste.
    fn glissement(&mut self, ui: &egui::Ui) -> Option<(egui::Pos2, f32)> {
        let (appui, relache, pos) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_released(), i.pointer.interact_pos()));
        if appui {
            self.glisse = pos;
        }
        if !relache {
            return None;
        }
        let (d, f) = (self.glisse.take()?, pos?);
        let v = f - d;
        (v.x.abs() > 90.0 && v.x.abs() > 2.0 * v.y.abs()).then_some((d, v.x))
    }

    fn ecran_lecture(&mut self, ui: &mut egui::Ui) {
        let mut action = None;
        // Glisser de gauche à droite : retour à la liste, comme le geste d'iOS.
        if self.glissement(ui).is_some_and(|(_, dx)| dx > 0.0) {
            action = Some(0);
        }
        // Une icône par action : la largeur d'un téléphone ne tient
        // pas cinq libellés. Glyphes vérifiés dans les polices d'egui.
        ui.horizontal(|ui| {
            if icone(ui, "‹", None).clicked() {
                action = Some(0);
            }
            if self.message.is_some() {
                if icone(ui, "⮪", None).on_hover_text("Répondre").clicked() {
                    action = Some(1);
                }
                if icone(ui, "⮪⮪", None).on_hover_text("Répondre à tous").clicked() {
                    action = Some(2);
                }
                if icone(ui, "⮫", None).on_hover_text("Transférer").clicked() {
                    action = Some(5);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.corbeille.is_some() && icone(ui, "🗑", Some(crate::ui::apparence::ROUGE)).on_hover_text("Corbeille").clicked() {
                        action = Some(4);
                    }
                    if self.dans_indesirables() {
                        let vert = crate::ui::apparence::couleur(crate::ui::apparence::Role::Succes, ui.visuals().dark_mode);
                        if icone(ui, "✔", Some(vert)).on_hover_text("Pas un spam").clicked() {
                            action = Some(6);
                        }
                    } else if self.indesirables.is_some() && icone_indesirable(ui).on_hover_text("Indésirable").clicked() {
                        action = Some(3);
                    }
                });
            }
        });
        match (action, &self.message, &self.compte) {
            (Some(0), ..) => {
                self.fermer_lecture();
                return;
            }
            // Indésirable : la feuille adresse / domaine, comme au bureau.
            (Some(3), Some(m), Some(c)) => {
                self.spam = Some((false, false));
                self.abus = None;
                let o = Ordre::ChercherAbus { compte: c.nom.clone(), message: m.clone() };
                self.envoyer(o);
            }
            (Some(4), Some(m), Some(c)) => {
                // Corbeille : réversible, rien n'est effacé.
                let vers = self.corbeille.clone().expect("corbeille");
                self.envoyer(Ordre::DeplacerLot { compte: c.nom.clone(), dossier: self.dossier.clone(), uids: vec![m.uid], vers });
                self.info = Some(format!("{} : corbeille", nom_seul(&m.de)));
                self.fermer_lecture();
                return;
            }
            (Some(6), Some(m), Some(c)) => {
                // Pas un spam : l'expéditeur autorisé (le coffre porte la décision
                // aux autres postes) et le message rendu à la Réception.
                let adresse = crate::spam::normaliser(&crate::cache::adresse(&m.de));
                self.envoyer(Ordre::DeciderSpam { valeur: adresse, decision: crate::spam::Decision::Autorisee });
                self.envoyer(Ordre::DeplacerLot { compte: c.nom.clone(), dossier: self.dossier.clone(), uids: vec![m.uid], vers: INBOX.into() });
                self.fermer_lecture();
                return;
            }
            (Some(5), Some(m), _) => {
                let b = crate::smtp::Brouillon::transfert(m);
                self.rediger(b, None);
                return;
            }
            (Some(a), Some(m), Some(c)) => {
                let b = crate::smtp::Brouillon::reponse(m, a == 2, &c.email);
                let uid = m.uid;
                self.rediger(b, Some(uid));
                return;
            }
            _ => {}
        }
        ui.separator();
        self.bandeau_lien(ui);
        if self.feuille_spam(ui) {
            return;
        }
        let Some(m) = &self.message else {
            ui.spinner();
            return;
        };
        let mut touche = None;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.label(egui::RichText::new(&m.sujet).size(18.0).strong());
            ui.label(&m.de);
            if let Some(t) = crate::ui::score_communautaire(&self.scores, &m.de) {
                ui.label(egui::RichText::new(t).strong().color(crate::ui::apparence::VIOLET));
            }
            ui.weak(&m.date);
            ui.separator();
            if !self.blocs.is_empty() {
                // Sans images : aucune n'est chargée sur le téléphone, pas de traceur.
                if let Some((texte, url)) = crate::ui::message::rendre(ui, &self.blocs, &Default::default()) {
                    touche = Some(crate::securite::analyser_lien(&texte, &url));
                }
            } else {
                let corps = match (&m.texte, &m.html) {
                    (Some(t), _) if !t.trim().is_empty() => t.clone(),
                    (_, Some(h)) => crate::html::en_texte(h),
                    _ => String::new(),
                };
                // Adresses en clair cliquables, contrôlées avant ouverture comme les autres.
                if let Some((texte, url)) = crate::ui::message::rendre(ui, &crate::html::depuis_texte(&corps), &Default::default()) {
                    touche = Some(crate::securite::analyser_lien(&texte, &url));
                }
            }
        });
        if touche.is_some() {
            self.lien = touche;
        }
    }

    fn dans_indesirables(&self) -> bool {
        self.indesirables.as_deref() == Some(self.dossier.as_str())
    }

    fn fermer_lecture(&mut self) {
        self.lecture = false;
        self.lien = None;
        self.glisse = None;
        self.spam = None;
    }

    /// La feuille « Spam » du message lu : bloquer l'adresse ou tout
    /// le domaine, en quarantaine et signalé, par le même ordre que le bureau.
    /// Un domaine se confirme sur un second écran ; un fournisseur public ne se
    /// bloque pas en entier. Rend vrai quand le message est parti.
    /// La feuille Compte d6soft : connexion, double authentification,
    /// inscription ; connecté, synchronisation et déconnexion. Rend `true`
    /// tant qu'elle est ouverte.
    fn feuille_compte(&mut self, ui: &mut egui::Ui) -> bool {
        let Some(mut f) = self.d6.take() else { return false };
        let mut fermer = false;
        let mut demande = None;
        let mut erreur = None;
        let ecran = ui.ctx().content_rect();
        let taille = egui::vec2(ecran.width() * 0.9, ecran.height() * 0.9);
        let ctx = ui.ctx().clone();
        egui::Window::new("Compte d6soft")
            .id(egui::Id::new("feuille_compte"))
            .collapsible(false)
            .resizable(false)
            .title_bar(false)
            .fixed_size(taille)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(&ctx, |ui| egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.label(egui::RichText::new("Compte d6soft").size(18.0).gras());
                let large = |ui: &mut egui::Ui, t: &str| ui.add_sized([ui.available_width(), 44.0], egui::Button::new(t)).clicked();
                if let Some(e) = &f.connecte {
                    ui.label(egui::RichText::new(format!("✓ Connecté : {e}")).strong());
                    ui.label("La liste de spam suit ce compte sur tous vos appareils, et vos mises en spam préviennent les autres utilisateurs de Mathis.");
                    ui.add_space(8.0);
                    if !f.en_cours && large(ui, "Synchroniser maintenant") {
                        demande = Some(crate::compte::Demande::Synchro);
                    }
                    if large(ui, "Se déconnecter") {
                        let mut c = crate::config::Config::charger().unwrap_or_default();
                        f.info = Some(crate::compte::deconnecter(&mut c).map(|_| "Compte oublié : mode local".to_string()).unwrap_or_else(|e| format!("❌ {e:#}")));
                        f.relire();
                    }
                } else {
                    ui.label("Mode local. Avec un compte d6soft, la liste de spam vous suit sur tous vos appareils.");
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut f.inscrire, false, "Se connecter");
                        ui.selectable_value(&mut f.inscrire, true, "Créer un compte");
                    });
                    ui.add_space(6.0);
                    let champs: Vec<(usize, &str, i32)> = if f.mfa.is_some() {
                        vec![(J_D6 + 2, "Code de double authentification", 0)]
                    } else if f.inscrire {
                        vec![(J_D6 + 3, "Adresse", 0), (J_D6 + 4, "Prénom", 0), (J_D6 + 5, "Nom", 0), (J_D6 + 6, "Société", 0), (J_D6 + 7, "Code postal", 0), (J_D6 + 8, "SIRET (facultatif)", 0)]
                    } else {
                        vec![(J_D6, "Adresse", 0), (J_D6 + 1, "Mot de passe", 1)]
                    };
                    for (j, libelle, genre) in champs {
                        ui.label(libelle);
                        if let Some(v) = f.champ(j) {
                            if let Some(e) = champ(ui, j, libelle, v, genre) {
                                erreur = Some(e);
                            }
                        }
                        ui.add_space(4.0);
                    }
                    let libelle = if f.mfa.is_some() { "Valider" } else if f.inscrire { "Créer le compte" } else { "Se connecter" };
                    if !f.en_cours && large(ui, libelle) {
                        demande = Some(if let Some(jeton) = f.mfa.clone() {
                            crate::compte::Demande::Mfa { email: f.email.clone(), jeton, code: std::mem::take(&mut f.code) }
                        } else if f.inscrire {
                            crate::compte::Demande::Inscription(f.inscription.clone())
                        } else {
                            crate::compte::Demande::Connexion { email: f.email.clone(), mdp: std::mem::take(&mut f.mdp) }
                        });
                    }
                }
                if f.en_cours {
                    ui.spinner();
                }
                if let Some(i) = &f.info {
                    ui.label(i);
                }
                ui.add_space(8.0);
                if large(ui, "Fermer") {
                    fermer = true;
                }
            }));
        if let Some(e) = erreur {
            f.info = Some(format!("❌ {e}"));
        }
        if let Some(d) = demande {
            f.en_cours = true;
            f.info = None;
            let api = crate::config::Config::charger().unwrap_or_default().coffre.api;
            self.envoyer(Ordre::Compte { api, demande: d });
        }
        if !fermer {
            self.d6 = Some(f);
        }
        true
    }

    fn feuille_spam(&mut self, ui: &mut egui::Ui) -> bool {
        let (Some((mut domaine, mut confirmer)), Some(m), Some(c), Some(q)) = (self.spam, &self.message, &self.compte, &self.indesirables) else { return false };
        let adresse = crate::spam::normaliser(&crate::cache::adresse(&m.de));
        let dom = crate::spam::domaine(&adresse).unwrap_or_default();
        let protege = dom.is_empty() || crate::spam::domaine_protege(&dom);
        if protege {
            domaine = false;
        }
        let rouge = crate::ui::apparence::couleur(crate::ui::apparence::Role::Alerte, ui.visuals().dark_mode);
        let (mut valider, mut annuler) = (false, false);
        let mut formulaire = None;
        let mut abus = self.abus.take();
        // Une fenêtre à 90 % de l'écran, au cadre violet du spam :
        // la liste des fournisseurs d'abus y tient.
        let ecran = ui.ctx().content_rect();
        let taille = egui::vec2(ecran.width() * 0.9, ecran.height() * 0.9);
        let cadre = egui::Frame::window(&ui.ctx().global_style()).stroke(egui::Stroke::new(3.0, crate::ui::apparence::VIOLET));
        let ctx = ui.ctx().clone();
        egui::Window::new("Spam")
            .id(egui::Id::new("feuille_spam"))
            .collapsible(false)
            .resizable(false)
            .title_bar(false)
            .frame(cadre)
            .fixed_size(taille)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(&ctx, |ui| egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.label(egui::RichText::new("Spam").size(18.0).gras().color(crate::ui::apparence::VIOLET));
            if confirmer {
                ui.label(egui::RichText::new(format!("Bloquer tout le domaine {dom} ?")).size(16.0).gras().color(rouge));
                ui.label("Tout message à venir d'une adresse de ce domaine sera bloqué.");
                ui.horizontal(|ui| {
                    valider = ui.add_sized([110.0, 40.0], egui::Button::new(egui::RichText::new("Confirmer").color(egui::Color32::WHITE)).fill(rouge)).clicked();
                    if ui.add_sized([96.0, 40.0], egui::Button::new("Retour")).clicked() {
                        confirmer = false;
                    }
                });
                return;
            }
            ui.label("Bloquer et mettre en quarantaine :");
            ui.radio_value(&mut domaine, false, format!("l'adresse {adresse}"));
            ui.add_enabled_ui(!protege, |ui| {
                ui.radio_value(&mut domaine, true, format!("tout le domaine {dom}"));
            });
            if protege && !dom.is_empty() {
                ui.small(format!("{dom} est un fournisseur public : le bloquer emporterait des expéditeurs légitimes."));
            }
            ui.separator();
            formulaire = crate::ui::liste_abus(ui, &mut abus, &c.nom);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add_sized([96.0, 40.0], egui::Button::new(egui::RichText::new("Spam").gras().color(rouge))).clicked() {
                    if domaine {
                        confirmer = true;
                    } else {
                        valider = true;
                    }
                }
                annuler = ui.add_sized([96.0, 40.0], egui::Button::new("Annuler")).clicked();
            });
        }));
        if let Some(f) = formulaire {
            ouvrir_lien(&f);
        }
        if valider {
            let choisies = crate::ui::abus_choisis(&abus);
            if !choisies.is_empty() {
                let o = Ordre::EnvoyerAbus { compte: c.nom.clone(), message: m.clone(), cibles: choisies };
                self.envoyer(o);
            }
            // Les autres messages de l'expéditeur : la passe spam des postes les
            // range, le téléphone n'a que son dossier en cache.
            let o = Ordre::SignalerSpam {
                compte: c.nom.clone(),
                dossier: self.dossier.clone(),
                uid: m.uid,
                expediteur: m.de.clone(),
                quarantaine: q.clone(),
                domaine,
                cibles: Vec::new(),
            };
            self.envoyer(o);
            self.fermer_lecture();
            return true;
        }
        self.spam = if annuler { None } else { Some((domaine, confirmer)) };
        self.abus = abus;
        false
    }

    /// Le lien touché : son domaine réel et ses alertes, avant Safari ou le
    /// navigateur Android.
    fn bandeau_lien(&mut self, ui: &mut egui::Ui) {
        let Some(l) = &self.lien else { return };
        let sombre = ui.visuals().dark_mode;
        let cible = l.propre.clone().unwrap_or_else(|| l.url.clone());
        let mut fermer = false;
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new(if l.domaine.is_empty() { "Adresse illisible" } else { l.domaine.as_str() }).size(16.0).gras());
            ui.add(egui::Label::new(egui::RichText::new(&cible).weak()).wrap());
            for a in &l.alertes {
                crate::ui::apparence::message(ui, crate::ui::apparence::Role::Attention, sombre, a.as_str());
            }
            if l.propre.is_some() {
                ui.weak("Paramètres de suivi retirés.");
            }
            ui.horizontal(|ui| {
                if !l.domaine.is_empty() && ui.add_sized([96.0, 40.0], egui::Button::new(egui::RichText::new("Ouvrir").gras())).clicked() {
                    ouvrir_lien(&cible);
                    fermer = true;
                }
                if ui.add_sized([96.0, 40.0], egui::Button::new("Annuler")).clicked() {
                    fermer = true;
                }
            });
        });
        if fermer {
            self.lien = None;
        }
    }
}

impl Mobile {
    fn rediger(&mut self, b: crate::smtp::Brouillon, repondu: Option<u32>) {
        self.info = None;
        self.erreur = None;
        self.redaction = Some(Redaction { b, repondu, en_cours: false });
    }

    /// Le texte rendu par la boîte de saisie, rangé dans son champ.
    fn saisie(&mut self) {
        #[cfg(target_os = "android")]
        let Some((i, texte)) = crate::android::prendre_saisie() else { return };
        #[cfg(target_os = "ios")]
        let Some((i, texte)) = None::<(usize, String)> else { return };
        match (i, &mut self.redaction) {
            (J_A, Some(r)) => r.b.a = texte,
            (J_SUJET, Some(r)) => r.b.sujet = texte,
            (J_CORPS, Some(r)) => r.b.corps = texte,
            (i, _) if i < CHAMPS.len() => *self.form.champ(i) = texte,
            (i, _) if i >= J_D6 => {
                if let Some(c) = self.d6.as_mut().and_then(|f| f.champ(i)) {
                    *c = texte;
                }
            }
            _ => {}
        }
    }

    fn ecran_redaction(&mut self, ui: &mut egui::Ui) {
        let Some(r) = self.redaction.as_mut() else { return };
        let mut action = None;
        ui.horizontal(|ui| {
            if ui.add_sized([96.0, 40.0], egui::Button::new("Annuler")).clicked() {
                action = Some(false);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if r.en_cours {
                    ui.spinner();
                } else if ui.add_sized([104.0, 40.0], egui::Button::new(egui::RichText::new("Envoyer").strong())).clicked() {
                    action = Some(true);
                }
            });
        });
        ui.separator();
        let mut erreur = None;
        for (jeton, libelle, valeur) in [(J_A, "À", &mut r.b.a), (J_SUJET, "Sujet", &mut r.b.sujet)] {
            ui.label(libelle);
            erreur = erreur.or(champ(ui, jeton, libelle, valeur, 0));
            ui.add_space(4.0);
        }
        if !r.b.cc.is_empty() {
            ui.weak(format!("Cc : {}", r.b.cc));
        }
        if !r.b.cci.is_empty() {
            ui.weak(format!("Cci : {}", r.b.cci));
        }
        if !r.b.pieces.is_empty() {
            ui.weak(format!("Pièces jointes : {}", r.b.pieces.iter().map(|p| p.nom.as_str()).collect::<Vec<_>>().join(", ")));
        }
        ui.label("Message");
        erreur = erreur.or(champ(ui, J_CORPS, "Message", &mut r.b.corps, 2));
        if erreur.is_some() {
            self.erreur = erreur;
        }
        match action {
            Some(false) => self.redaction = None,
            Some(true) => {
                let Some(c) = &self.compte else { return };
                let r = self.redaction.as_mut().expect("rédaction");
                if r.b.a.trim().is_empty() {
                    self.erreur = Some("destinataire manquant".into());
                    return;
                }
                r.en_cours = true;
                self.erreur = None;
                let o = Ordre::Envoyer { compte: c.nom.clone(), brouillon: Box::new(r.b.clone()), envoyes: self.envoyes.clone() };
                self.envoyer(o);
            }
            None => {}
        }
    }
}

impl eframe::App for Mobile {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.recevoir();
        self.saisie();
        // Un mailto ou un partage : la rédaction remplace l'écran en cours,
        // sauf un envoi qui part.
        if self.compte.is_some() && !self.redaction.as_ref().is_some_and(|r| r.en_cours) {
            if let Some(b) = A_REDIGER.lock().expect("à rédiger").take() {
                self.lecture = false;
                self.rediger(b, None);
            }
        }
        // Bouton retour du téléphone : on remonte d'un écran.
        if ctx.input(|i| i.key_pressed(egui::Key::BrowserBack)) {
            if self.redaction.as_ref().is_some_and(|r| !r.en_cours) {
                self.redaction = None;
            } else if self.lecture {
                self.lecture = false;
            }
        }
        egui::CentralPanel::default().show(ui, |ui| {
            // La barre d'état du système recouvre le haut de la fenêtre.
            ui.add_space(MARGE_HAUT);
            if let Some(e) = &self.erreur {
                ui.colored_label(egui::Color32::from_rgb(200, 60, 60), e);
            }
            if let Some(i) = &self.info {
                ui.colored_label(egui::Color32::from_rgb(60, 170, 90), i);
            }
            if self.compte.is_none() {
                self.ecran_compte(ui);
            } else if self.redaction.is_some() {
                self.ecran_redaction(ui);
            } else if self.lecture {
                self.ecran_lecture(ui);
            } else {
                self.ecran_liste(ui);
            }
        });
    }
}

/// `Nom <adresse>` → `Nom` ; l'adresse seule si aucun nom.
/// Le fond découvert par une ligne glissée de `dx` : rouge et 🗑 à droite
/// (corbeille), accent et « Lu » / « Non lu » à gauche.
fn fond_glisse(ui: &egui::Ui, ligne: egui::Rect, dx: f32, lu: bool, sombre: bool) {
    use crate::ui::apparence::{couleur, Role, ROUGE};
    let (zone, teinte, texte, ancre) = if dx < 0.0 {
        (egui::Rect::from_min_max(egui::pos2(ligne.right() + dx, ligne.top()), ligne.right_bottom()), ROUGE, "🗑", egui::Align2::RIGHT_CENTER)
    } else {
        (egui::Rect::from_min_max(ligne.left_top(), egui::pos2(ligne.left() + dx, ligne.bottom())), couleur(Role::Accent, sombre), if lu { "Non lu" } else { "Lu" }, egui::Align2::LEFT_CENTER)
    };
    let p = ui.painter();
    p.rect_filled(zone, 0.0, teinte);
    let pos = if dx < 0.0 { egui::pos2(zone.right() - 16.0, zone.center().y) } else { egui::pos2(zone.left() + 16.0, zone.center().y) };
    p.with_clip_rect(zone).text(pos, ancre, texte, egui::FontId::proportional(18.0), egui::Color32::WHITE);
}

/// Bouton carré de 40 px à une icône, teinte facultative.
fn icone(ui: &mut egui::Ui, glyphe: &str, teinte: Option<egui::Color32>) -> egui::Response {
    let mut t = egui::RichText::new(glyphe).size(20.0);
    if let Some(c) = teinte {
        t = t.color(c);
    }
    ui.add_sized([40.0, 40.0], egui::Button::new(t))
}

/// « Indésirable » : un sens interdit violet, dessiné, car 🚫 manque aux
/// polices d'egui (il s'affichait en carré).
fn icone_indesirable(ui: &mut egui::Ui) -> egui::Response {
    let r = ui.add_sized([40.0, 40.0], egui::Button::new(""));
    let trait_ = egui::Stroke::new(2.5, crate::ui::apparence::VIOLET);
    let c = r.rect.center();
    let rayon = 9.0;
    ui.painter().circle_stroke(c, rayon, trait_);
    let d = rayon * std::f32::consts::FRAC_1_SQRT_2;
    ui.painter().line_segment([c + egui::vec2(-d, -d), c + egui::vec2(d, d)], trait_);
    r
}

pub fn nom_seul(de: &str) -> &str {
    match de.split_once('<') {
        Some((nom, _)) if !nom.trim().is_empty() => nom.trim().trim_matches('"'),
        Some((_, adresse)) => adresse.trim_end_matches('>'),
        None => de,
    }
}

/// `2026-09-25 10:32` → `25/09 10:32` : jour et heure, sans secondes.
fn date_courte(date: &str) -> String {
    match (date.get(..10), date.get(11..16)) {
        (Some(j), Some(h)) => format!("{}/{} {h}", &j[8..10], &j[5..7]),
        _ => date.to_string(),
    }
}

/// Un champ de saisie ; `genre` : 0 texte, 1 secret, 2 multiligne. Rend l'erreur
/// éventuelle. Android : un bouton qui ouvre la boîte de saisie native, le
/// clavier n'étant pas relié aux champs d'egui ; le texte revient par `saisie`.
#[cfg(target_os = "android")]
fn champ(ui: &mut egui::Ui, jeton: usize, titre: &str, valeur: &mut String, genre: i32) -> Option<String> {
    let touche = if genre == 2 {
        // Le corps, cadre cliquable.
        let cadre = egui::Frame::new().fill(ui.visuals().extreme_bg_color).inner_margin(8.0).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(egui::Label::new(if valeur.is_empty() { "Touchez pour écrire…" } else { valeur.as_str() }).wrap());
            });
        });
        cadre.response.interact(egui::Sense::click()).clicked()
    } else {
        let affiche = if genre == 1 { "•".repeat(valeur.chars().count()) } else { valeur.clone() };
        let bouton = egui::Button::new(affiche).fill(ui.visuals().extreme_bg_color);
        ui.add_sized([ui.available_width(), 40.0], bouton).clicked()
    };
    if !touche {
        return None;
    }
    crate::android::demander_texte(jeton, titre, valeur, genre).err().map(|e| format!("{e:#}"))
}

/// iOS : un champ d'egui, que winit relie au clavier du téléphone.
#[cfg(target_os = "ios")]
fn champ(ui: &mut egui::Ui, _jeton: usize, _titre: &str, valeur: &mut String, genre: i32) -> Option<String> {
    let largeur = ui.available_width();
    let edit = match genre {
        2 => egui::TextEdit::multiline(valeur).desired_rows(12),
        1 => egui::TextEdit::singleline(valeur).password(true),
        _ => egui::TextEdit::singleline(valeur),
    };
    ui.add_sized([largeur, if genre == 2 { ui.available_height() - 8.0 } else { 40.0 }], edit.desired_width(largeur));
    None
}

// ---------------------------------------------------------------- iOS

#[cfg(target_os = "android")]
use crate::android::enregistrer_mdp;

/// Entrée de l'app iOS, appelée par `main` : la fenêtre mobile, sans CLI.
#[cfg(target_os = "ios")]
pub fn lancer() -> Result<()> {
    // Le conteneur de l'app n'est inscriptible que sous Library et Documents :
    // configuration, cache et journal vont sous Library/Application Support.
    let base = crate::config::home().join("Library/Application Support");
    std::fs::create_dir_all(&base)?;
    std::env::set_var("HOME", &base);
    journal();
    tracing::info!("[ios] Mathis {} : démarrage", crate::VERSION);
    ios_mailto::installer();
    let options = eframe::NativeOptions::default();
    let fin = eframe::run_native("Mathis", options, Box::new(|cc| Ok(Box::new(Mobile::new(cc)))));
    tracing::info!("[ios] fin de la boucle : {fin:?}");
    fin.map_err(|e| anyhow::anyhow!("fenêtre : {e}"))
}

/// Les mots de passe déjà lus au trousseau, tant que l'app vit : iOS
/// coupe les connexions en veille, et la reconnexion tombe souvent téléphone
/// verrouillé, quand le trousseau refuse (« User interaction is not allowed »).
#[cfg(target_os = "ios")]
static MDP_LUS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, String>>> = std::sync::LazyLock::new(Default::default);

/// Le mot de passe du compte, rangé dans le trousseau de l'iPhone, lu une fois.
#[cfg(target_os = "ios")]
pub fn mot_de_passe(nom: &str) -> Result<String> {
    if let Some(m) = MDP_LUS.lock().ok().and_then(|l| l.get(nom).cloned()) {
        return Ok(m);
    }
    let m = keyring::Entry::new("mathis", nom)?.get_password().with_context(|| format!("{nom} : aucun mot de passe enregistré"))?;
    if let Ok(mut l) = MDP_LUS.lock() {
        l.insert(nom.to_string(), m.clone());
    }
    Ok(m)
}

/// Les mots de passe déposés par `./deploy.sh --ios-config`, en
/// `{ "<compte>": "<mot de passe>" }` : rangés au trousseau, puis le fichier est
/// effacé, même en cas d'échec, pour qu'aucun secret ne reste en clair.
#[cfg(target_os = "ios")]
fn importer_mdp() {
    let chemin = crate::config::dossier().join("mdp-import.json");
    let Ok(texte) = std::fs::read_to_string(&chemin) else { return };
    let _ = std::fs::remove_file(&chemin);
    let mdp: std::collections::BTreeMap<String, String> = match serde_json::from_str(&texte) {
        Ok(m) => m,
        Err(e) => return tracing::warn!("[ios] import des mots de passe illisible : {e}"),
    };
    let mut ranges = 0;
    for (nom, m) in &mdp {
        match enregistrer_mdp(nom, m) {
            Ok(()) => ranges += 1,
            Err(e) => tracing::warn!("[ios] {e:#}"),
        }
    }
    tracing::info!("[ios] {ranges}/{} mot(s) de passe rangé(s) au trousseau", mdp.len());
}

/// Les compteurs d'un dossier : `3 / 120` (non lus / total), ou `120`.
fn compte_dossier(non_lus: u32, total: u32) -> String {
    if non_lus > 0 { format!("{non_lus} / {total}") } else { total.to_string() }
}

/// Le libellé d'un dossier dans le menu : le rôle en français, sinon le
/// dernier segment du nom, en retrait selon sa profondeur.
fn libelle_dossier(d: &crate::imap::Dossier) -> String {
    let segments: Vec<&str> = match d.delimiteur.as_deref().filter(|s| !s.is_empty()) {
        Some(sep) => d.nom.split(sep).collect(),
        None => vec![d.nom.as_str()],
    };
    let base = match d.role {
        Some("inbox") => "Réception",
        Some("sent") => "Envoyés",
        Some("drafts") => "Brouillons",
        Some("trash") => "Corbeille",
        Some("junk") => "Indésirables",
        Some("archive") => "Archives",
        _ => segments.last().copied().unwrap_or(&d.nom),
    };
    format!("{}{base}", "    ".repeat(segments.len().saturating_sub(1)))
}

/// Ouvre `url` dans le navigateur du téléphone. `ctx.open_url`
/// n'y fait rien : eframe est compilé sans la crate `webbrowser`.
#[cfg(target_os = "ios")]
fn ouvrir_lien(url: &str) {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::{NSDictionary, NSString, NSURL};
    let Some(u) = NSURL::URLWithString(&NSString::from_str(url)) else {
        return tracing::warn!("[ios] lien illisible");
    };
    let app: Option<Retained<AnyObject>> = unsafe { msg_send![class!(UIApplication), sharedApplication] };
    let Some(app) = app else { return };
    let options = NSDictionary::<NSString, AnyObject>::new();
    let _: () = unsafe { msg_send![&*app, openURL: &*u, options: &*options, completionHandler: std::ptr::null::<AnyObject>()] };
}

#[cfg(target_os = "android")]
fn ouvrir_lien(url: &str) {
    if let Err(e) = crate::android::ouvrir_lien(url) {
        tracing::warn!("[android] lien : {e:#}");
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn ouvrir_lien(url: &str) {
    let _ = url;
}

/// iOS : la pastille de l'icône. L'autorisation « pastilles » est
/// demandée à chaque fois : iOS ne la propose qu'une fois et répond ensuite
/// sans rien afficher ; la pastille est posée dans la réponse, si elle est oui.
#[cfg(target_os = "ios")]
pub fn pastille(n: u32) {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    #[link(name = "UserNotifications", kind = "framework")]
    extern "C" {}
    let centre: Option<Retained<AnyObject>> = unsafe { msg_send![class!(UNUserNotificationCenter), currentNotificationCenter] };
    let Some(centre) = centre else { return };
    let pour_poser = centre.clone();
    let reponse = block2::RcBlock::new(move |accorde: Bool, _erreur: *mut AnyObject| {
        if !accorde.as_bool() {
            return tracing::info!("[ios] pastilles refusées dans les réglages");
        }
        let _: () = unsafe { msg_send![&*pour_poser, setBadgeCount: n as isize, withCompletionHandler: std::ptr::null::<AnyObject>()] };
    });
    // UNAuthorizationOptionBadge
    let _: () = unsafe { msg_send![&*centre, requestAuthorizationWithOptions: 1usize, completionHandler: &*reponse] };
}

#[cfg(target_os = "ios")]
fn enregistrer_mdp(nom: &str, mdp: &str) -> Result<()> {
    keyring::Entry::new("mathis", nom)?.set_password(mdp).with_context(|| format!("{nom} : trousseau"))?;
    if let Ok(mut l) = MDP_LUS.lock() {
        l.insert(nom.to_string(), mdp.to_string());
    }
    Ok(())
}

/// Liens `mailto:` reçus d'autres apps. winit lance UIApplicationMain
/// sans délégué : un objet à nous écoute la fin du lancement (le lien d'un
/// démarrage à froid est dans ses options), puis devient le délégué de
/// l'application pour recevoir `application:openURL:options:` ensuite.
/// iOS ne confie les mailto qu'à la messagerie par défaut, ce qui exige le
/// droit `com.apple.developer.mail-client` accordé par Apple.
#[cfg(target_os = "ios")]
mod ios_mailto {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol};
    use objc2::{class, define_class, msg_send, sel, AnyThread};
    use objc2_foundation::{NSNotification, NSString, NSURL};

    extern "C" {
        static UIApplicationDidFinishLaunchingNotification: &'static NSString;
        static UIApplicationLaunchOptionsURLKey: &'static NSString;
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "MathisDelegue"]
        struct Delegue;

        impl Delegue {
            #[unsafe(method(lancement:))]
            fn lancement(&self, n: &NSNotification) {
                if let Some(info) = n.userInfo() {
                    let url: Option<Retained<NSURL>> = unsafe { msg_send![&*info, objectForKey: UIApplicationLaunchOptionsURLKey] };
                    if let Some(url) = url {
                        recevoir(&url);
                    }
                }
                let app: Option<Retained<AnyObject>> = unsafe { msg_send![class!(UIApplication), sharedApplication] };
                if let Some(app) = app {
                    let _: () = unsafe { msg_send![&*app, setDelegate: self] };
                }
            }

            #[unsafe(method(application:openURL:options:))]
            fn ouvrir(&self, _app: &AnyObject, url: &NSURL, _options: &AnyObject) -> Bool {
                Bool::new(recevoir(url))
            }
        }

        unsafe impl NSObjectProtocol for Delegue {}
    );

    fn recevoir(url: &NSURL) -> bool {
        let Some(lien) = url.absoluteString().map(|s| s.to_string()) else { return false };
        if !lien.to_ascii_lowercase().starts_with("mailto:") {
            return false;
        }
        let b = crate::smtp::Brouillon::depuis_mailto(&lien);
        tracing::info!("[ios] mailto reçu : {} destinataire(s)", crate::smtp::decouper(&b.a).len());
        super::rediger_depuis(b);
        true
    }

    /// À appeler avant `run_native` : l'observateur doit précéder le lancement.
    pub fn installer() {
        let d: Retained<Delegue> = unsafe { msg_send![Delegue::alloc(), init] };
        let centre: Retained<AnyObject> = unsafe { msg_send![class!(NSNotificationCenter), defaultCenter] };
        let _: () = unsafe {
            msg_send![&*centre, addObserver: &*d, selector: sel!(lancement:), name: UIApplicationDidFinishLaunchingNotification, object: std::ptr::null::<AnyObject>()]
        };
        // Le centre de notifications et le délégué ne retiennent pas l'objet : il vit autant que l'app.
        std::mem::forget(d);
    }
}
