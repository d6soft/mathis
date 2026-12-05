//! Écran Paramètres : comptes, apparence, surveillance, spam et règles
//! de tri.
//!
//! Comptes, surveillance et spam s'écrivent dans `comptes.toml` et
//! `mathis.toml` ; ils sont lus au démarrage par les tâches de fond, d'où le
//! bouton « Relancer Mathis ». Les règles de tri (`regles.json`) et la
//! surveillance (onglet Titan) sont relues à chaque tour : aucune relance.

use std::collections::HashMap;

use super::apparence::{carte, couleur, message, Gras, Role};
use super::prefs::Theme;
use super::Fenetre;
use crate::comptes::Compte;
use crate::filtres::{Condition, Regle};
use crate::imap::Dossier;
use crate::travail::Ordre;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Onglet {
    #[default]
    Comptes,
    Apparence,
    Surveillance,
    Spam,
    Filtres,
    Coffre,
    Lora,
    Securite,
}

impl Onglet {
    const TOUS: [Onglet; 8] = [Onglet::Comptes, Onglet::Apparence, Onglet::Surveillance, Onglet::Spam, Onglet::Filtres, Onglet::Coffre, Onglet::Lora, Onglet::Securite];

    fn libelle(self) -> &'static str {
        match self {
            Onglet::Comptes => "Comptes",
            Onglet::Apparence => "Apparence",
            Onglet::Surveillance => "Titan",
            Onglet::Spam => "Spam",
            Onglet::Filtres => "Règles",
            Onglet::Coffre => "Compte",
            Onglet::Lora => "Lora",
            Onglet::Securite => "Sécurité",
        }
    }
}

/// Clé du résultat du test Signal Spam dans `tests` (à côté des comptes).
pub const TEST_SIGNAL_SPAM: &str = "\u{0}signal-spam";

#[derive(Default)]
pub struct EcranParametres {
    pub ouvert: bool,
    pub(super) onglet: Onglet,
    /// Copies en cours d'édition : rien n'est écrit avant « Enregistrer ».
    config: Option<crate::config::Config>,
    comptes: Option<Vec<Compte>>,
    choisi: Option<usize>,
    /// Réglages de domaine en cours d'édition, et le domaine choisi.
    domaines: Option<Vec<crate::comptes::Domaine>>,
    domaine_choisi: Option<String>,
    mdp: String,
    mdp_signal: String,
    cle_lora: String,
    pub tests: HashMap<String, String>,
    pub filtres: Vec<Regle>,
    pub filtres_charges: bool,
    pub erreur_filtres: Option<String>,
    pub(super) edite: Option<Regle>,
    /// Règles en cours d'exécution manuelle (bouton ▶), jusqu'à leur bilan.
    pub en_cours: std::collections::HashSet<i64>,
    /// Règle dont la suppression attend confirmation : (id, nom).
    a_supprimer: Option<(i64, String)>,
    /// Compte de messagerie dont la suppression attend confirmation (son adresse).
    compte_a_supprimer: Option<String>,
    /// Titan sur ce poste : `None` = pas encore regardé, `Some(None)` = absent.
    titan: Option<Option<crate::titan::Etat>>,
    /// Arborescence de chaque compte (par adresse), lue du cache à l'ouverture de l'onglet Règles.
    arbres: HashMap<String, Vec<Dossier>>,
    pub info: Option<String>,
    a_relancer: bool,
    /// Onglet Sécurité : un verrou est-il posé (lu une fois, pas à chaque image),
    /// et les trois champs du changement de mot de passe.
    verrou_pose: Option<bool>,
    verrou_actuel: String,
    verrou_nouveau: String,
    verrou_confirmation: String,
    /// Serveurs détectés par domaine (`detecter_serveurs`) : absent = pas
    /// demandé, `None` = en cours, `Some(None)` = rien trouvé.
    pub detections: HashMap<String, Option<Option<crate::comptes::Serveurs>>>,
    /// Le domaine saisi et depuis quand : la détection part quand il ne
    /// change plus depuis 1 s, pas à chaque lettre tapée.
    attente_detection: Option<(String, f64)>,
    /// Onglet Compte : saisies de connexion et d'inscription, jeton de
    /// double authentification attendu, dernier compte rendu.
    pub(super) d6: SaisieCompte,
}

#[derive(Default)]
pub(super) struct SaisieCompte {
    inscrire: bool,
    email: String,
    mdp: String,
    code: String,
    pub(super) mfa: Option<String>,
    inscription: crate::compte::Inscription,
    pub(super) en_cours: bool,
    pub(super) info: Option<String>,
    /// Vue owner : membres de l'entité et leurs comptes ; `Some(Err)` = refus.
    pub(super) entite: Option<Result<Vec<crate::compte::MembreEntite>, String>>,
    /// Compte connecté ? Lu une fois au trousseau, pas à chaque image ;
    /// `None` = à relire (connexion, déconnexion, rechargement).
    pub(super) connecte: Option<bool>,
}

/// Range un mot de passe au trousseau et rend la commande qui le relit.
fn ranger_au_trousseau(cle: &str, libelle: &str, mdp: &str) -> anyhow::Result<String> {
    crate::systeme::ranger(cle, libelle, mdp)?;
    Ok(crate::systeme::commande_trousseau(cle))
}

impl EcranParametres {
    /// Oublie les copies en cours d'édition : relues au prochain affichage.
    pub fn recharger(&mut self) {
        self.d6.connecte = None;
        self.config = None;
        self.comptes = None;
    }

    /// La vignette choisie arrive : posée sur le domaine en cours d'édition, à
    /// enregistrer.
    pub fn logo_choisi(&mut self, domaine: &str, fichier: String) {
        let ds = self.domaines.get_or_insert_with(crate::comptes::domaines);
        if !ds.iter().any(|d| d.nom == domaine) {
            ds.push(crate::comptes::Domaine { nom: domaine.to_string(), ..Default::default() });
        }
        if let Some(d) = ds.iter_mut().find(|d| d.nom == domaine) {
            d.logo = Some(fichier);
        }
        self.info = Some(format!("Logo de @{domaine} prêt : « Enregistrer » pour le garder"));
    }

}

impl Fenetre {
    pub(super) fn panneau_parametres(&mut self, ui: &mut egui::Ui) {
        let sombre = ui.visuals().dark_mode;
        if self.parametres.config.is_none() {
            self.parametres.config = crate::config::Config::charger().ok();
        }
        if self.parametres.comptes.is_none() {
            self.parametres.comptes = Some(self.comptes.clone());
        }
        ui.horizontal(|ui| {
            ui.heading("Paramètres");
            for o in Onglet::TOUS {
                ui.selectable_value(&mut self.parametres.onglet, o, o.libelle());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if super::apparence::bouton_fermer(ui).clicked() {
                    self.parametres.ouvert = false;
                }
            });
        });
        if let Some(i) = &self.parametres.info {
            message(ui, Role::Info, sombre, i);
        }
        if self.parametres.a_relancer {
            ui.horizontal(|ui| {
                message(ui, Role::Attention, sombre, "Enregistré. Pris en compte au prochain lancement de Mathis.");
                if ui.button("Relancer Mathis").clicked() {
                    // Code non nul : `Restart=on-failure` relance le service.
                    std::process::exit(75);
                }
            });
        }
        ui.separator();
        egui::ScrollArea::vertical().id_salt("parametres").auto_shrink([false, false]).show(ui, |ui| {
            match self.parametres.onglet {
                Onglet::Comptes => self.onglet_comptes(ui),
                Onglet::Apparence => self.onglet_apparence(ui),
                Onglet::Surveillance => self.onglet_surveillance(ui),
                Onglet::Spam => self.onglet_spam(ui),
                Onglet::Filtres => self.onglet_filtres(ui),
                Onglet::Coffre => self.onglet_coffre(ui),
                Onglet::Lora => self.onglet_lora(ui),
                Onglet::Securite => self.onglet_securite(ui),
            }
        });
    }

    // ── Sécurité ───────────────────────────────────────────────────────────

    /// Le mot de passe du verrou de la fenêtre : l'actuel est exigé pour en
    /// changer ; sans verrou posé, on en pose un.
    fn onglet_securite(&mut self, ui: &mut egui::Ui) {
        let p = &mut self.parametres;
        let pose = *p.verrou_pose.get_or_insert_with(crate::verrou::pose);
        ui.label(if pose {
            "Le mot de passe de Mathis verrouille la fenêtre. La CLI et les tâches de fond (tri, spam, surveillance) n'en dépendent pas."
        } else {
            "Aucun mot de passe : la fenêtre s'ouvre sans rien demander. En poser un verrouille la fenêtre."
        });
        ui.add_space(8.0);
        egui::Grid::new("verrou").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            if pose {
                ui.label("Mot de passe actuel");
                ui.add(egui::TextEdit::singleline(&mut p.verrou_actuel).password(true).desired_width(240.0));
                ui.end_row();
            }
            ui.label("Nouveau mot de passe");
            ui.add(egui::TextEdit::singleline(&mut p.verrou_nouveau).password(true).desired_width(240.0));
            ui.end_row();
            ui.label("Confirmation");
            ui.add(egui::TextEdit::singleline(&mut p.verrou_confirmation).password(true).desired_width(240.0));
            ui.end_row();
        });
        ui.add_space(8.0);
        if ui.button(if pose { "Changer le mot de passe" } else { "Poser le mot de passe" }).clicked() {
            let resultat = if pose && !crate::verrou::ouvre(&p.verrou_actuel) {
                Err("❌ mot de passe actuel incorrect".to_string())
            } else if p.verrou_nouveau != p.verrou_confirmation {
                Err("❌ la confirmation ne correspond pas au nouveau mot de passe".to_string())
            } else {
                crate::verrou::poser(&p.verrou_nouveau).map_err(|e| format!("❌ {e:#}"))
            };
            p.info = Some(match resultat {
                Ok(()) => {
                    p.verrou_pose = Some(true);
                    "✓ mot de passe de Mathis enregistré".to_string()
                }
                Err(e) => e,
            });
            // Les champs sont vidés dans tous les cas : un mot de passe ne reste pas en mémoire.
            p.verrou_actuel.clear();
            p.verrou_nouveau.clear();
            p.verrou_confirmation.clear();
        }
    }

    // ── Comptes ────────────────────────────────────────────────────────────

    fn onglet_comptes(&mut self, ui: &mut egui::Ui) {
        let sombre = ui.visuals().dark_mode;
        let mut tester: Option<Compte> = None;
        let mut enregistrer = false;
        // Comptes en échec de connexion, lus avant d'emprunter les Paramètres.
        let echecs: HashMap<String, String> = self.comptes.iter().filter_map(|c| self.echec_connexion(&c.nom).map(|m| (c.nom.clone(), m.to_string()))).collect();
        let p = &mut self.parametres;
        let comptes = p.comptes.as_mut().expect("comptes");
        let domaines = p.domaines.get_or_insert_with(crate::comptes::domaines);
        // Les comptes groupés par domaine : un clic sur le domaine règle son nom
        // court et sa couleur, un clic sur un compte l'ouvre.
        let ordre = crate::comptes::ordre_par_domaine(comptes);
        let mut nouveau = false;
        // Glisser un compte change l'ordre : (rang tenu, rang d'insertion).
        let mut deplacement: Option<(usize, usize)> = None;
        let mut groupes: Vec<(String, Vec<usize>)> = Vec::new();
        for &i in &ordre {
            let dom = crate::comptes::domaine(&comptes[i].email).to_lowercase();
            match groupes.last_mut() {
                Some((d, v)) if *d == dom => v.push(i),
                _ => groupes.push((dom, vec![i])),
            }
        }
        egui::Grid::new("comptes_par_domaine").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            for (dom, indices) in &groupes {
                let reglage = domaines.iter().find(|d| d.nom == *dom);
                let teinte = reglage.and_then(|d| d.teinte()).unwrap_or(couleur(Role::Info, sombre));
                let libelle = match reglage.map(|d| d.nom_court.trim()).filter(|n| !n.is_empty()) {
                    Some(n) => format!("{n} (@{dom})"),
                    None => if dom.is_empty() { "(sans adresse)".to_string() } else { format!("@{dom}") },
                };
                let choisi = p.domaine_choisi.as_deref() == Some(dom.as_str());
                if ui.selectable_label(choisi, egui::RichText::new(libelle).gras().color(teinte)).on_hover_text("Nom court et couleur du domaine").clicked() {
                    p.domaine_choisi = Some(dom.clone());
                    p.choisi = None;
                }
                ui.horizontal_wrapped(|ui| {
                    for &i in indices {
                        let c = &comptes[i];
                        let rang = ordre.iter().position(|&k| k == i).unwrap_or(0);
                        if let Some(m) = echecs.get(&c.nom) {
                            let (zone, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                            super::apparence::triangle_danger(ui.painter(), zone.left_bottom(), 16.0, sombre);
                            ui.interact(zone, egui::Id::new(("danger_compte", &c.nom)), egui::Sense::hover())
                                .on_hover_text(format!("Connexion impossible depuis plusieurs essais :\n{m}"));
                        }
                        // Un seul widget pour le clic (ouvrir) et le glisser (ordre) :
                        // une zone de glisser posée par-dessus captait le clic.
                        let r = ui
                            .add(egui::Button::selectable(p.choisi == Some(i), c.nom.as_str()).sense(egui::Sense::click_and_drag()))
                            .on_hover_text(format!("{} — cliquer pour modifier, glisser pour changer l'ordre", c.email));
                        r.dnd_set_drag_payload(rang);
                        if r.clicked() {
                            p.choisi = Some(i);
                            p.domaine_choisi = None;
                            p.mdp.clear();
                        }
                        // Moitié gauche : avant ce compte ; moitié droite : après.
                        let apres = ui.ctx().pointer_interact_pos().is_some_and(|q| q.x > r.rect.center().x);
                        let cible = if apres { rang + 1 } else { rang };
                        if r.dnd_hover_payload::<usize>().is_some_and(|d| *d != rang) {
                            let x = if apres { r.rect.right() + 2.0 } else { r.rect.left() - 2.0 };
                            let (h, b) = (r.rect.top(), r.rect.bottom());
                            ui.painter().line_segment([egui::pos2(x, h), egui::pos2(x, b)], egui::Stroke::new(3.0, couleur(Role::Accent, sombre)));
                        }
                        if let Some(d) = r.dnd_release_payload::<usize>() {
                            deplacement = Some((*d, cible));
                        }
                    }
                });
                ui.end_row();
            }
        });
        if let Some((depart, cible)) = deplacement {
            let arrivee = if cible > depart { cible - 1 } else { cible };
            if arrivee != depart {
                let choisi = p.choisi.map(|k| comptes[k].nom.clone());
                *comptes = crate::comptes::deplacer(comptes, depart, arrivee);
                p.choisi = choisi.and_then(|n| comptes.iter().position(|c| c.nom == n));
                // L'ordre s'écrit sur les comptes enregistrés : une édition en
                // cours dans le formulaire n'est pas enregistrée pour autant.
                let rang = |nom: &str| comptes.iter().position(|c| c.nom == nom).unwrap_or(usize::MAX);
                let mut enregistres = self.comptes.clone();
                enregistres.sort_by_key(|c| rang(&c.nom));
                p.info = Some(match crate::comptes::enregistrer(&enregistres) {
                    Ok(()) => {
                        self.comptes = enregistres;
                        "Ordre des comptes enregistré".into()
                    }
                    Err(e) => format!("❌ ordre des comptes non enregistré : {e:#}"),
                });
            }
        }
        if ui.button("+ Nouveau compte").clicked() {
            nouveau = true;
        }
        if nouveau {
            comptes.push(Compte {
                nom: String::new(),
                email: String::new(),
                nom_affiche: String::new(),
                imap_hote: String::new(),
                imap_port: 993,
                smtp_hote: String::new(),
                smtp_port: 465,
                identifiant: String::new(),
                commande_mdp: String::new(),
                corbeille: None,
                defaut: comptes.is_empty(),
                couleur: None,
                vider_corbeille: true,
            });
            p.choisi = Some(comptes.len() - 1);
            p.domaine_choisi = None;
            p.mdp.clear();
        }
        if let Some(dom) = p.domaine_choisi.clone() {
            ui.add_space(6.0);
            let mut enregistrer_dom = false;
            carte(ui, &format!("Domaine @{dom}"), couleur(Role::Info, sombre), |ui| {
                if !domaines.iter().any(|d| d.nom == dom) {
                    domaines.push(crate::comptes::Domaine { nom: dom.clone(), ..Default::default() });
                }
                let d = domaines.iter_mut().find(|d| d.nom == dom).expect("domaine ajouté");
                egui::Grid::new("domaine").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                    ui.label("Nom court");
                    ui.add(egui::TextEdit::singleline(&mut d.nom_court).hint_text(format!("@{dom}")).desired_width(240.0));
                    ui.end_row();
                    ui.label("Avatar");
                    let r = ui.add(egui::TextEdit::singleline(&mut d.avatar).char_limit(2).hint_text("2 car.").desired_width(40.0));
                    if r.changed() {
                        d.avatar = d.avatar.chars().filter(|c| c.is_alphanumeric()).take(2).collect::<String>().to_uppercase();
                    }
                    ui.end_row();
                    ui.label("Logo");
                    ui.horizontal(|ui| {
                        match &d.logo {
                            Some(l) => ui.label(egui::RichText::new(l).small()),
                            None => ui.label(egui::RichText::new("aucun — l'avatar s'affiche").small().color(couleur(Role::Discret, sombre))),
                        };
                        if ui.small_button("Choisir une image…").clicked() {
                            let _ = self.ordres.send(Ordre::ChoisirLogo { domaine: dom.clone() });
                        }
                        if d.logo.is_some() && ui.small_button("Retirer").clicked() {
                            d.logo = None;
                        }
                    });
                    ui.end_row();
                    ui.label("Couleur");
                    ui.horizontal(|ui| {
                        choix_couleur(ui, "couleur-domaine", &mut d.couleur, couleur(Role::Info, sombre));
                        if d.couleur.is_some() && ui.small_button("par défaut").clicked() {
                            d.couleur = None;
                        }
                    });
                    ui.end_row();
                });
                ui.label(
                    egui::RichText::new("Le nom court remplace le domaine dans la barre du haut et sur la carte ; la couleur teinte sa pastille et son titre.")
                        .small()
                        .color(couleur(Role::Discret, sombre)),
                );
                if ui.button("Enregistrer").clicked() {
                    enregistrer_dom = true;
                }
            });
            if enregistrer_dom {
                // Un domaine sans réglage n'est pas écrit.
                domaines.retain(|d| !d.nom_court.trim().is_empty() || d.couleur.is_some() || !d.avatar.is_empty() || d.logo.is_some());
                let copie = domaines.clone();
                p.info = Some(match crate::comptes::enregistrer_domaines(&copie) {
                    Ok(()) => {
                        self.domaines = copie;
                        self.generation_logos += 1;
                        format!("Domaine @{dom} enregistré")
                    }
                    Err(e) => format!("❌ {e:#}"),
                });
            }
            return;
        }
        ui.add_space(6.0);
        let Some(i) = p.choisi.filter(|i| *i < comptes.len()) else {
            ui.label("Choisissez un compte, ou créez-en un.");
            return;
        };
        // Ce qui se déduit quand c'est laissé vide : montré en grisé
        // dans le champ, appliqué à l'enregistrement.
        let autres: Vec<String> = comptes.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, c)| c.nom.clone()).collect();
        // La couleur d'un compte sans couleur : celle du domaine, sinon celle
        // d'un autre compte du même domaine.
        let dom = crate::comptes::domaine(&comptes[i].email).to_lowercase();
        let couleur_defaut = domaines.iter().find(|d| !dom.is_empty() && d.nom.eq_ignore_ascii_case(&dom)).and_then(|d| d.couleur.clone()).or_else(|| {
            comptes.iter().enumerate().filter(|(j, c)| *j != i && !dom.is_empty() && crate::comptes::domaine(&c.email).eq_ignore_ascii_case(&dom)).find_map(|(_, c)| c.couleur.clone())
        });
        // Les serveurs d'un compte du même domaine, pour un compte sans serveur.
        let voisin = comptes
            .iter()
            .enumerate()
            .find(|(j, c)| *j != i && !dom.is_empty() && !c.imap_hote.trim().is_empty() && crate::comptes::domaine(&c.email).eq_ignore_ascii_case(&dom))
            .map(|(_, c)| (c.imap_hote.clone(), c.imap_port, c.smtp_hote.clone(), c.smtp_port));
        // Sans compte voisin : détection DNS puis base Thunderbird, une fois
        // le domaine stable depuis 1 s.
        if voisin.is_none() && comptes[i].imap_hote.trim().is_empty() && dom.contains('.') && !p.detections.contains_key(&dom) {
            let t = ui.input(|x| x.time);
            match &p.attente_detection {
                Some((d, t0)) if *d == dom && t - t0 >= 1.0 => {
                    p.attente_detection = None;
                    p.detections.insert(dom.clone(), None);
                    let _ = self.ordres.send(Ordre::DetecterServeurs { domaine: dom.clone() });
                }
                Some((d, _)) if *d == dom => ui.ctx().request_repaint_after(std::time::Duration::from_millis(200)),
                _ => {
                    p.attente_detection = Some((dom.clone(), t));
                    ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
                }
            }
        }
        let detection = if voisin.is_none() { p.detections.get(&dom).cloned() } else { None };
        let detecte = detection.clone().flatten().flatten();
        let voisin = voisin.or(detecte.as_ref().map(|s| (s.imap.clone(), s.port_imap, s.smtp.clone(), s.port_smtp)));
        let complet = completer(&comptes[i], &autres, couleur_defaut, voisin);
        let manque = manquants(&complet, !p.mdp.is_empty());
        let mut supprimer = false;
        let mut demande_suppression = false;
        let mut dupliquer = false;
        let mut applique: Option<Vec<Compte>> = None;
        let rouge = couleur(Role::Erreur, sombre);
        carte(ui, "Compte", couleur(Role::Info, sombre), |ui| {
            let c = &mut comptes[i];
            // Un libellé rouge signale un champ requis encore vide.
            let libelle = |ui: &mut egui::Ui, l: &str| {
                if manque.contains(&l) {
                    ui.label(egui::RichText::new(format!("{l} *")).color(rouge));
                } else {
                    ui.label(l);
                }
            };
            let champ = |ui: &mut egui::Ui, v: &mut String, indice: &str| {
                ui.add(egui::TextEdit::singleline(v).hint_text(indice).desired_width(320.0));
            };

            ui.label(egui::RichText::new("Identité").gras());
            egui::Grid::new("compte_identite").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                libelle(ui, "Adresse");
                champ(ui, &mut c.email, "prenom@domaine.fr");
                ui.end_row();
                libelle(ui, "Nom affiché");
                champ(ui, &mut c.nom_affiche, "le nom que voient vos correspondants");
                ui.end_row();
                libelle(ui, "Couleur");
                ui.horizontal(|ui| {
                    choix_couleur(ui, "couleur-compte", &mut c.couleur, complet.teinte().unwrap_or(egui::Color32::GRAY));
                    if c.couleur.is_none() && complet.couleur.is_some() {
                        ui.label(egui::RichText::new("reprise du domaine").small().color(couleur(Role::Discret, sombre)));
                    } else if c.couleur.is_some() && ui.small_button("par défaut").clicked() {
                        c.couleur = None;
                    }
                });
                ui.end_row();
                libelle(ui, "Par défaut");
                ui.checkbox(&mut c.defaut, "compte proposé pour un nouveau message");
                ui.end_row();
                libelle(ui, "Corbeille");
                ui.checkbox(&mut c.vider_corbeille, "Vider la corbeille à la fermeture de Mathis")
                    .on_hover_text("À la fermeture de la fenêtre, les messages de la corbeille sont effacés du serveur : irréversible");
                ui.end_row();
            });

            ui.add_space(6.0);
            ui.label(egui::RichText::new("Connexion").gras());
            egui::Grid::new("compte_connexion").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                libelle(ui, "Serveur IMAP");
                ui.horizontal(|ui| {
                    let indice = if complet.imap_hote.is_empty() { "imap.domaine.fr" } else { complet.imap_hote.as_str() };
                    ui.add(egui::TextEdit::singleline(&mut c.imap_hote).hint_text(indice).desired_width(240.0));
                    ui.label("port");
                    ui.add(egui::DragValue::new(&mut c.imap_port).range(1..=65535));
                });
                ui.end_row();
                libelle(ui, "Serveur SMTP");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut c.smtp_hote).hint_text(complet.smtp_hote.as_str()).desired_width(240.0));
                    ui.label("port");
                    ui.add(egui::DragValue::new(&mut c.smtp_port).range(1..=65535));
                });
                ui.end_row();
                libelle(ui, "Identifiant");
                champ(ui, &mut c.identifiant, if complet.identifiant.is_empty() { "l'adresse" } else { complet.identifiant.as_str() });
                ui.end_row();
                libelle(ui, "Mot de passe");
                let indice = if !c.commande_mdp.trim().is_empty() {
                    "laisser vide pour garder l'actuel"
                } else {
                    "requis"
                };
                ui.add(egui::TextEdit::singleline(&mut p.mdp).password(true).hint_text(indice).desired_width(320.0));
                ui.end_row();
            });
            // Ce que la détection a trouvé, ports compris (les champs port
            // gardent la valeur du compte jusqu'à l'enregistrement).
            let discret = couleur(Role::Discret, sombre);
            match &detection {
                Some(None) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(egui::RichText::new(format!("Recherche des serveurs de {dom}…")).small().color(discret));
                    });
                }
                Some(Some(Some(s))) => {
                    ui.label(
                        egui::RichText::new(format!("Détecté : IMAP {}:{}, SMTP {}:{} — {}", s.imap, s.port_imap, s.smtp, s.port_smtp, s.source))
                            .small()
                            .color(discret),
                    );
                }
                Some(Some(None)) => {
                    ui.label(egui::RichText::new(format!("Aucun serveur trouvé pour {dom} (DNS, base Thunderbird) : à saisir")).small().color(discret));
                }
                None => {}
            }

            ui.add_space(4.0);
            egui::CollapsingHeader::new("Avancé").id_salt(("compte_avance", i)).show(ui, |ui| {
                egui::Grid::new("compte_avance").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                    libelle(ui, "Nom court");
                    champ(ui, &mut c.nom, complet.nom.as_str());
                    ui.end_row();
                    libelle(ui, "Commande du mot de passe");
                    champ(ui, &mut c.commande_mdp, "remplie par le trousseau");
                    ui.end_row();
                    let mut corbeille = c.corbeille.clone().unwrap_or_default();
                    libelle(ui, "Corbeille");
                    champ(ui, &mut corbeille, "déduite du serveur si vide");
                    c.corbeille = Some(corbeille.trim().to_string()).filter(|s| !s.is_empty());
                    ui.end_row();
                });
                ui.label(
                    egui::RichText::new("Un mot de passe saisi est rangé au trousseau (secret-tool) ; seule la commande qui le relit est écrite.")
                        .small()
                        .color(couleur(Role::Discret, sombre)),
                );
            });
            if !manque.is_empty() {
                message(ui, Role::Attention, sombre, format!("À compléter : {}", manque.join(", ")));
            }
            if let Some(t) = p.tests.get(&c.nom) {
                // Le libellé ne se sélectionne pas dans la carte : bouton Copier.
                ui.horizontal(|ui| {
                    ui.label(t);
                    if ui.small_button("Copier").on_hover_text("Copier le résultat du test").clicked() {
                        ui.ctx().copy_text(t.clone());
                    }
                });
            }
            ui.horizontal(|ui| {
                if ui.add_enabled(manque.is_empty(), egui::Button::new("Enregistrer")).clicked() {
                    enregistrer = true;
                }
                if ui.add_enabled(manque.is_empty(), egui::Button::new("Tester la connexion")).clicked() {
                    tester = Some(complet.clone());
                }
                if ui.button("Dupliquer").on_hover_text("Nouveau compte sur les mêmes serveurs : il reste l'adresse et le mot de passe").clicked() {
                    dupliquer = true;
                }
                if ui.button("Supprimer ce compte").clicked() {
                    demande_suppression = true;
                }
            });
        });

        // La suppression d'un compte se confirme, comme celle d'une règle.
        if demande_suppression {
            p.compte_a_supprimer = Some(comptes[i].email.clone());
        }
        if let Some(email) = p.compte_a_supprimer.clone() {
            let mut fermer = email != comptes[i].email;
            let centre = ui.ctx().content_rect().center();
            if !fermer {
                super::dialogue(ui.ctx(), egui::RichText::new("Supprimer le compte").gras().color(couleur(Role::Alerte, sombre)), "compte-suppression", &self.prefs, |w| {
                    w.pivot(egui::Align2::CENTER_CENTER).default_pos(centre)
                })
                .show(ui.ctx(), |ui| {
                    let nom = if email.is_empty() { "nouveau compte".to_string() } else { email.clone() };
                    ui.label(format!("Supprimer le compte « {nom} » ?"));
                    ui.label("Les messages restent sur le serveur. Le compte sera aussi retiré des autres postes reliés au compte d6soft.");
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let oui = egui::Button::new(egui::RichText::new("Supprimer").color(egui::Color32::WHITE)).fill(couleur(Role::Alerte, sombre));
                        if ui.add(oui).clicked() {
                            supprimer = true;
                            fermer = true;
                        }
                        if ui.button("Annuler").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                            fermer = true;
                        }
                    });
                });
            }
            if fermer {
                p.compte_a_supprimer = None;
            }
        }
        if dupliquer {
            let modele = comptes[i].clone();
            comptes.push(Compte {
                nom: String::new(),
                email: String::new(),
                nom_affiche: String::new(),
                imap_hote: modele.imap_hote.clone(),
                imap_port: modele.imap_port,
                smtp_hote: modele.smtp_hote.clone(),
                smtp_port: modele.smtp_port,
                identifiant: String::new(),
                commande_mdp: String::new(),
                corbeille: modele.corbeille.clone(),
                defaut: false,
                couleur: None,
                vider_corbeille: true,
            });
            p.info = Some(format!("Copie des serveurs de {} : saisissez l'adresse et le mot de passe", modele.nom));
            p.choisi = Some(comptes.len() - 1);
            p.mdp.clear();
            return;
        }
        // Les déductions deviennent des valeurs avant le trousseau : sa clé est le nom court.
        if enregistrer || tester.is_some() {
            comptes[i] = complet;
        }
        // Mot de passe au trousseau avant tout test ou enregistrement : le test
        // exécute la commande, qui doit donc déjà trouver le secret.
        if (enregistrer || tester.is_some()) && !p.mdp.is_empty() {
            let c = &mut comptes[i];
            match ranger_au_trousseau(&c.nom, &format!("Mathis — {}", c.email), &p.mdp) {
                Ok(cmd) => {
                    c.commande_mdp = cmd;
                    p.mdp.clear();
                    if let Some(t) = tester.as_mut() {
                        t.commande_mdp = c.commande_mdp.clone();
                    }
                }
                Err(e) => {
                    p.info = Some(format!("❌ trousseau : {e:#}"));
                    return;
                }
            }
        }
        if supprimer {
            comptes.remove(i);
            p.choisi = None;
            enregistrer = true;
        }
        if enregistrer {
            let doublon = {
                let mut vus = std::collections::HashSet::new();
                comptes.iter().any(|c| !vus.insert(c.nom.clone()))
            };
            // Un autre compte resté incomplet (nouveau abandonné) est nommé.
            let incomplet = comptes.iter().map(|c| (c, manquants(c, false))).find(|(_, m)| !m.is_empty());
            p.info = Some(if doublon {
                "❌ deux comptes portent le même nom court".into()
            } else if let Some((c, m)) = incomplet {
                let nom = if c.email.is_empty() { "nouveau compte".to_string() } else { c.email.clone() };
                format!("❌ {nom} : à compléter ({})", m.join(", "))
            } else {
                match crate::comptes::enregistrer(comptes) {
                    Ok(()) => {
                        applique = Some(comptes.clone());
                        // Enregistré : le formulaire se referme.
                        p.choisi = None;
                        "Comptes enregistrés".into()
                    }
                    Err(e) => format!("❌ {e:#}"),
                }
            });
        }
        // Tout s'applique sans relance : noms et couleurs à la fenêtre, et le
        // fil de travail ouvre les connexions des comptes ajoutés.
        if let Some(c) = applique {
            let _ = self.ordres.send(Ordre::RechargerComptes(c.clone()));
            self.comptes = c;
        }
        let p = &mut self.parametres;
        if let Some(c) = tester {
            p.tests.insert(c.nom.clone(), "Test en cours…".into());
            let _ = self.ordres.send(Ordre::TesterCompte(Box::new(c)));
        }
    }

    // ── Apparence ──────────────────────────────────────────────────────────

    fn onglet_apparence(&mut self, ui: &mut egui::Ui) {
        let sombre = ui.visuals().dark_mode;
        carte(ui, "Thème", couleur(Role::Accent, sombre), |ui| {
            ui.horizontal(|ui| {
                for t in [Theme::Systeme, Theme::Clair, Theme::Sombre] {
                    if ui.selectable_label(self.prefs.theme == t, t.libelle()).clicked() {
                        self.prefs.theme = t;
                        ui.ctx().set_theme(t.egui());
                        self.prefs.enregistrer();
                    }
                }
            });
        });
        ui.add_space(8.0);
        carte(ui, "Taille du texte", couleur(Role::Accent, sombre), |ui| {
            let mut zoom = ui.ctx().zoom_factor();
            if ui.add(egui::Slider::new(&mut zoom, 0.6..=2.0).step_by(0.05).text("zoom")).changed() {
                ui.ctx().set_zoom_factor(zoom);
            }
            ui.label(egui::RichText::new("Aussi : Ctrl + / Ctrl − / Ctrl 0. Mémorisé d'un lancement à l'autre.").small());
        });
        ui.add_space(8.0);
        carte(ui, "Messages", couleur(Role::Accent, sombre), |ui| {
            if ui
                .checkbox(&mut self.prefs.afficher_uid, "Afficher le n° de message (#UID) dans les listes et l'en-tête")
                .on_hover_text("Le numéro que citent la CLI et les sessions Claude ; unique dans son dossier seulement")
                .changed()
            {
                self.prefs.enregistrer();
            }
        });
    }

    // ── Surveillance ───────────────────────────────────────────────────────

    /// L'onglet Titan : Mathis se branche sur Titan quand il est sur le
    /// poste, pour surveiller les dossiers que Lortask déclare. Titan fournit
    /// la liste et réveille la session Claude ; Mathis lit les boîtes.
    fn onglet_surveillance(&mut self, ui: &mut egui::Ui) {
        let sombre = ui.visuals().dark_mode;
        let p = &mut self.parametres;
        if p.titan.is_none() {
            p.titan = Some(crate::titan::etat_bloquant());
        }
        let etat = p.titan.clone().flatten();
        let Some(c) = p.config.as_mut() else { return };
        let mut enregistrer = false;
        let mut regarder = false;
        carte(ui, "Titan sur ce poste", couleur(Role::Info, sombre), |ui| {
            match &etat {
                Some(e) if e.authentifie => {
                    message(ui, Role::Succes, sombre, format!("✓ Titan {} — connecté à Lortask ({})", e.version, e.email.as_deref().unwrap_or("?")));
                }
                Some(e) => {
                    message(ui, Role::Attention, sombre, format!("⚠ Titan {} présent, mais pas connecté à Joris — `titan login`", e.version));
                }
                None => {
                    ui.colored_label(couleur(Role::Discret, sombre), "Titan n'est pas installé sur ce poste : Mathis fonctionne seul, sans surveillance des dossiers des projets.");
                }
            }
            if ui.small_button("Regarder à nouveau").clicked() {
                regarder = true;
            }
        });
        ui.add_space(8.0);
        ui.add_enabled_ui(etat.is_some(), |ui| {
            carte(ui, "Surveillance des dossiers des projets", couleur(Role::Info, sombre), |ui| {
                let s = &mut c.surveillance;
                ui.checkbox(&mut s.actif, "Surveiller les dossiers déclarés dans Lortask, et les signaler à Titan");
                ui.horizontal(|ui| {
                    ui.label("Toutes les");
                    ui.add(egui::DragValue::new(&mut s.intervalle_s).range(30..=3600));
                    ui.label("secondes");
                });
                ui.label(
                    egui::RichText::new("Titan fournit les dossiers (Lortask › projet › dossiers mail), tient l'historique et réveille la session Claude du projet. Rien n'est marqué lu.")
                        .small(),
                );
                if ui.button("Enregistrer").clicked() {
                    enregistrer = true;
                }
            });
        });
        if regarder {
            p.titan = None;
        }
        if enregistrer {
            // Pris en compte au tour suivant de la surveillance : pas de relance.
            p.info = Some(match c.enregistrer() {
                Ok(()) => "Surveillance enregistrée".into(),
                Err(e) => format!("❌ {e:#}"),
            });
        }
    }

    // ── Compte d6soft ─────────────────────────────────────────────────────────

    /// Mode local (rien ne sort du poste) ou compte d6soft : connecté, les
    /// comptes (sans mot de passe), règles, spam, réglages et Lora vivent dans
    /// le coffre Joris de ce membre, et les mises en spam nourrissent le score
    /// communautaire.
    fn onglet_coffre(&mut self, ui: &mut egui::Ui) {
        let sombre = ui.visuals().dark_mode;
        let p = &mut self.parametres;
        let Some(c) = p.config.as_mut() else { return };
        let d = &mut p.d6;
        let connecte = *d.connecte.get_or_insert_with(|| crate::compte::connecte(c));
        let mut demande: Option<crate::compte::Demande> = None;
        let mut deconnecter = false;
        let mut enregistrer = false;
        let mut demander_entite = false;
        carte(ui, "Compte d6soft", couleur(Role::Info, sombre), |ui| {
            if connecte {
                ui.label(egui::RichText::new(format!("✓ Connecté : {}", c.coffre.email)).strong());
                ui.label(
                    egui::RichText::new(
                        "Comptes de messagerie (sans mot de passe), règles, liste de spam, réglages de spam et mémoire de Lora suivent ce compte sur tous vos appareils. Vos mises en spam alimentent le score communautaire, sans que personne ne voie qui les a faites.",
                    )
                    .small(),
                );
                ui.horizontal(|ui| {
                    ui.label("Synchroniser toutes les");
                    ui.add(egui::DragValue::new(&mut c.coffre.intervalle_s).range(30..=86400));
                    ui.label("secondes");
                    if ui.button("Enregistrer").clicked() {
                        enregistrer = true;
                    }
                });
                ui.horizontal(|ui| {
                    if ui.add_enabled(!d.en_cours, egui::Button::new("⟳ Synchroniser maintenant")).clicked() {
                        demande = Some(crate::compte::Demande::Synchro);
                    }
                    if ui.button("Se déconnecter").clicked() {
                        deconnecter = true;
                    }
                    if ui.button("Comptes de l'entité").on_hover_text("Réservé au propriétaire de l'entité").clicked() {
                        d.entite = None;
                        demander_entite = true;
                    }
                });
                match &d.entite {
                    Some(Ok(membres)) => {
                        ui.separator();
                        ui.label(egui::RichText::new("Comptes de messagerie de l'entité, par membre").strong());
                        for m in membres {
                            ui.label(egui::RichText::new(format!("{} — {}", m.nom, m.email)).gras());
                            if m.comptes.is_empty() {
                                ui.weak("    aucun compte synchronisé");
                            }
                            for c in &m.comptes {
                                ui.label(format!("    {c}"));
                            }
                        }
                    }
                    Some(Err(e)) => {
                        ui.label(egui::RichText::new(format!("❌ {e}")).color(couleur(Role::Alerte, sombre)));
                    }
                    None => {}
                }
            } else {
                ui.label("Mode local : réglages, spam et règles restent sur ce poste.");
                ui.label(
                    egui::RichText::new(
                        "Avec un compte d6soft, ils vous suivent sur tous vos appareils et vos mises en spam préviennent les autres utilisateurs de Mathis.",
                    )
                    .small(),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut d.inscrire, false, "Se connecter");
                    ui.selectable_value(&mut d.inscrire, true, "Créer un compte");
                });
                ui.add_space(4.0);
                egui::Grid::new("compte_d6").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                    if d.mfa.is_some() {
                        ui.label("Code de double authentification");
                        ui.add(egui::TextEdit::singleline(&mut d.code).desired_width(120.0));
                        ui.end_row();
                    } else if d.inscrire {
                        let i = &mut d.inscription;
                        for (libelle, champ) in [
                            ("Adresse", &mut i.email),
                            ("Prénom", &mut i.prenom),
                            ("Nom", &mut i.nom),
                            ("Société", &mut i.entite),
                            ("Code postal", &mut i.code_postal),
                            ("SIRET (facultatif)", &mut i.siret),
                        ] {
                            ui.label(libelle);
                            ui.add(egui::TextEdit::singleline(champ).desired_width(260.0));
                            ui.end_row();
                        }
                    } else {
                        ui.label("Adresse");
                        ui.add(egui::TextEdit::singleline(&mut d.email).desired_width(260.0));
                        ui.end_row();
                        ui.label("Mot de passe");
                        ui.add(egui::TextEdit::singleline(&mut d.mdp).password(true).desired_width(260.0));
                        ui.end_row();
                    }
                });
                ui.add_space(4.0);
                let libelle = if d.mfa.is_some() { "Valider" } else if d.inscrire { "Créer le compte" } else { "Se connecter" };
                if ui.add_enabled(!d.en_cours, egui::Button::new(libelle)).clicked() {
                    demande = Some(if let Some(jeton) = d.mfa.clone() {
                        crate::compte::Demande::Mfa { email: d.email.clone(), jeton, code: std::mem::take(&mut d.code) }
                    } else if d.inscrire {
                        crate::compte::Demande::Inscription(d.inscription.clone())
                    } else {
                        crate::compte::Demande::Connexion { email: d.email.clone(), mdp: std::mem::take(&mut d.mdp) }
                    });
                }
                ui.label(
                    egui::RichText::new(
                        "À la première connexion, ce que ce poste a déjà (comptes, règles, spam, réglages, Lora) part dans le coffre. Les mots de passe restent au trousseau du poste.",
                    )
                    .small(),
                );
            }
            if d.en_cours {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Joris…");
                });
            }
            if let Some(i) = &d.info {
                ui.label(i);
            }
        });
        if enregistrer {
            p.info = Some(match c.enregistrer() {
                Ok(()) => "Compte enregistré".into(),
                Err(e) => format!("❌ {e:#}"),
            });
        }
        if deconnecter {
            d.connecte = None;
            d.info = Some(match crate::compte::deconnecter(c) {
                Ok(()) => "Compte oublié : Mathis est en mode local".into(),
                Err(e) => format!("❌ {e:#}"),
            });
        }
        if demander_entite {
            let _ = self.ordres.send(Ordre::EntiteComptes);
        }
        if let Some(dm) = demande {
            d.en_cours = true;
            d.info = None;
            let _ = self.ordres.send(Ordre::Compte { api: c.coffre.api.clone(), demande: dm });
        }
    }

    // ── Spam ───────────────────────────────────────────────────────────────

    fn onglet_spam(&mut self, ui: &mut egui::Ui) {
        let sombre = ui.visuals().dark_mode;
        let p = &mut self.parametres;
        let Some(c) = p.config.as_mut() else { return };
        let mut enregistrer = false;
        let mut tester_signal = false;
        carte(ui, "Liste de spammeurs", couleur(Role::Erreur, sombre), |ui| {
            let s = &mut c.spam;
            ui.checkbox(&mut s.actif, "Collecter, signaler et mettre en quarantaine");
            ui.checkbox(&mut s.appliquer, "Déplacer vraiment les messages bloqués (sinon : journal seulement)");
            ui.horizontal(|ui| {
                ui.label("Toutes les");
                ui.add(egui::DragValue::new(&mut s.intervalle_s).range(60..=86400));
                ui.label("secondes");
            });
            ui.horizontal(|ui| {
                ui.label("Purger le spam reçu il y a plus de");
                ui.add(egui::DragValue::new(&mut s.purge_jours).range(0..=365));
                ui.label("jours (0 = jamais, effacement définitif)");
            });
        });
        ui.add_space(8.0);
        carte(ui, "Signal Spam", couleur(Role::Erreur, sombre), |ui| {
            let s = &mut c.spam;
            egui::Grid::new("signalspam").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                ui.label("Compte");
                ui.add(egui::TextEdit::singleline(&mut s.signalspam_email).desired_width(320.0));
                ui.end_row();
                ui.label("Mot de passe");
                ui.add(egui::TextEdit::singleline(&mut p.mdp_signal).password(true).hint_text("laisser vide pour garder l'actuel").desired_width(320.0));
                ui.end_row();
                ui.label("Commande");
                ui.add(egui::TextEdit::singleline(&mut s.signalspam_commande_mdp).desired_width(320.0));
                ui.end_row();
            });
            ui.label(egui::RichText::new("Vide = pas de signalement ; le blocage local fonctionne sans.").small());
            ui.horizontal(|ui| {
                if ui.button("Enregistrer").clicked() {
                    enregistrer = true;
                }
                // Le test part des réglages enregistrés : un mot de passe tout
                // juste saisi s'enregistre d'abord.
                let pret = !s.signalspam_email.trim().is_empty() && !s.signalspam_commande_mdp.trim().is_empty();
                if ui.add_enabled(pret, egui::Button::new("Tester la connexion")).on_hover_text("Interroge Signal Spam sans rien signaler").clicked() {
                    tester_signal = true;
                }
            });
            if let Some(t) = p.tests.get(TEST_SIGNAL_SPAM) {
                ui.label(t);
            }
        });
        if tester_signal {
            p.tests.insert(TEST_SIGNAL_SPAM.into(), "Test en cours…".into());
            let _ = self.ordres.send(Ordre::TesterSignalSpam(Box::new(c.spam.clone())));
        }
        if enregistrer {
            if !p.mdp_signal.is_empty() {
                match ranger_au_trousseau("signal-spam", "Mathis — Signal Spam", &p.mdp_signal) {
                    Ok(cmd) => {
                        c.spam.signalspam_commande_mdp = cmd;
                        p.mdp_signal.clear();
                    }
                    Err(e) => {
                        p.info = Some(format!("❌ trousseau : {e:#}"));
                        return;
                    }
                }
            }
            p.info = Some(match c.enregistrer() {
                Ok(()) => {
                    p.a_relancer = true;
                    "Réglages du spam enregistrés".into()
                }
                Err(e) => format!("❌ {e:#}"),
            });
        }
    }

    // ── Lora ───────────────────────────────────────────────────────────────

    fn onglet_lora(&mut self, ui: &mut egui::Ui) {
        let sombre = ui.visuals().dark_mode;
        let p = &mut self.parametres;
        let Some(c) = p.config.as_mut() else { return };
        let mut enregistrer = false;
        let mut oublier = false;
        carte(ui, "Moteur de Lora", couleur(Role::Accent, sombre), |ui| {
            let l = &mut c.lora;
            ui.radio_value(&mut l.moteur, "claude".to_string(), "Claude Code local (`claude -p`, ton abonnement)");
            ui.radio_value(&mut l.moteur, "api".to_string(), "Clé API au format OpenAI (Mammouth, Anthropic, OpenAI…)");
            ui.add_space(6.0);
            egui::Grid::new("lora").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                if l.moteur == "claude" {
                    ui.label("Programme");
                    ui.text_edit_singleline(&mut l.claude_binaire);
                    ui.end_row();
                    ui.label("Modèle");
                    ui.text_edit_singleline(&mut l.claude_modele);
                    ui.end_row();
                } else {
                    ui.label("Adresse");
                    ui.add(egui::TextEdit::singleline(&mut l.api_url).desired_width(360.0));
                    ui.end_row();
                    ui.label("Modèle");
                    ui.text_edit_singleline(&mut l.modele);
                    ui.end_row();
                    ui.label("Clé API");
                    ui.add(egui::TextEdit::singleline(&mut p.cle_lora).password(true).hint_text("laisser vide pour garder l'actuelle"));
                    ui.end_row();
                }
            });
            ui.label(egui::RichText::new("Lora ne reçoit que les en-têtes des messages (expéditeur, sujet, date, taille), jamais leur texte.").small());
            if ui.button("Enregistrer").clicked() {
                enregistrer = true;
            }
        });
        ui.add_space(8.0);
        let m = crate::lora::Memoire::charger();
        let n: usize = m.comptes.values().map(|c| c.len()).sum();
        carte(ui, "Mémoire", couleur(Role::Accent, sombre), |ui| {
            ui.label(format!("{n} expéditeur(s) retenus. Un expéditeur traité 2 fois de la même façon est proposé d'office, sans appel au modèle."));
            if ui.button("Oublier toute la mémoire").clicked() {
                oublier = true;
            }
        });
        if oublier {
            let _ = std::fs::remove_file(crate::cache::racine().join("lora-memoire.json"));
            p.info = Some("Mémoire de Lora effacée".into());
        }
        if enregistrer {
            if !p.cle_lora.is_empty() {
                match ranger_au_trousseau("lora", "Mathis — Lora", &p.cle_lora) {
                    Ok(cmd) => {
                        c.lora.commande_cle = cmd;
                        p.cle_lora.clear();
                    }
                    Err(e) => {
                        p.info = Some(format!("❌ trousseau : {e:#}"));
                        return;
                    }
                }
            }
            p.info = Some(match c.enregistrer() {
                Ok(()) => {
                    p.a_relancer = true;
                    "Réglages de Lora enregistrés".into()
                }
                Err(e) => format!("❌ {e:#}"),
            });
        }
    }

    // ── Règles ─────────────────────────────────────────────────────────────

    /// Les règles, groupées par compte : « Tous les comptes » d'abord, puis
    /// chaque compte de Mathis, puis les adresses qu'aucun compte ne porte.
    fn onglet_filtres(&mut self, ui: &mut egui::Ui) {
        let sombre = ui.visuals().dark_mode;
        if !self.parametres.filtres_charges {
            self.parametres.filtres_charges = true;
            let _ = self.ordres.send(Ordre::ChargerFiltres);
            // L'arborescence de chaque compte, pour choisir un dossier et
            // signaler ceux qui manquent (hors ligne compris).
            self.parametres.arbres = self
                .comptes
                .iter()
                .filter_map(|c| crate::cache::dossiers_connus(&c.nom).map(|d| (c.email.clone(), d)))
                .collect();
            // Les dossiers locaux, sous la clé « Local » (aucune adresse ne s'écrit ainsi).
            self.parametres.arbres.insert(crate::cache::LOCAL.into(), crate::cache::dossiers_locaux());
        }
        let comptes: Vec<(String, String)> = self.comptes.iter().map(|c| (c.nom.clone(), c.email.clone())).collect();
        let mut ordre: Option<Ordre> = None;

        let mut a_supprimer = None;
        if let Some(mut r) = self.parametres.edite.take() {
            let mut garder = true;
            let titre = match r.id {
                Some(_) => format!("Modifier la règle « {} »", r.name),
                None => "Nouvelle règle".to_string(),
            };
            // Une fenêtre qu'on déplace et redimensionne : la liste reste visible dessous.
            let centre = ui.ctx().content_rect().center();
            super::dialogue(ui.ctx(), egui::RichText::new(&titre).gras().color(couleur(Role::Accent, sombre)), "regle", &self.prefs, |w| {
                w.pivot(egui::Align2::CENTER_CENTER).default_pos(centre).default_width(820.0).default_height(460.0)
            })
            .show(ui.ctx(), |ui| {
                editeur_regle(ui, &mut r, &comptes, &self.parametres.arbres);
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let valide = !r.name.trim().is_empty()
                        && r.conditions.iter().all(|c| c.field == "priority" || !c.value.trim().is_empty())
                        && (!r.a_un_dossier() || r.folder.as_deref().is_some_and(|f| !f.trim().is_empty()))
                        && (r.action != "forward" || r.destinataires().iter().all(|a| a.contains('@')) && !r.destinataires().is_empty());
                    let enregistrer = egui::Button::new(egui::RichText::new("Enregistrer").color(super::apparence::SUR_AZUR.de(sombre)))
                        .fill(couleur(Role::Accent, sombre));
                    if ui.add_enabled(valide, enregistrer).clicked() {
                        ordre = Some(Ordre::EnregistrerFiltre(Box::new(r.clone())));
                        garder = false;
                    }
                    if ui.button("Annuler").clicked() {
                        garder = false;
                    }
                    if let Some(id) = r.id {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let supprimer = egui::Button::new(egui::RichText::new("✖ Supprimer").color(couleur(Role::Alerte, sombre))).frame(false);
                            if ui.add(supprimer).clicked() {
                                a_supprimer = Some((id, r.name.clone()));
                            }
                        });
                    }
                });
            });
            if garder {
                self.parametres.edite = Some(r);
            }
            if let Some(o) = ordre.take() {
                let _ = self.ordres.send(o);
            }
        }
        if a_supprimer.is_some() {
            self.parametres.a_supprimer = a_supprimer;
        }

        // Une suppression, depuis la liste comme depuis l'éditeur, se confirme.
        if let Some((id, nom)) = self.parametres.a_supprimer.clone() {
            let mut fermer = false;
            let centre = ui.ctx().content_rect().center();
            super::dialogue(ui.ctx(), egui::RichText::new("Supprimer la règle").gras().color(couleur(Role::Alerte, sombre)), "regle-suppression", &self.prefs, |w| {
                w.pivot(egui::Align2::CENTER_CENTER).default_pos(centre)
            })
            .show(ui.ctx(), |ui| {
                    ui.label(format!("Supprimer définitivement la règle « {nom} » ?"));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let oui = egui::Button::new(egui::RichText::new("Supprimer").color(egui::Color32::WHITE)).fill(couleur(Role::Alerte, sombre));
                        if ui.add(oui).clicked() {
                            let _ = self.ordres.send(Ordre::SupprimerFiltre(id));
                            self.parametres.edite = None;
                            fermer = true;
                        }
                        if ui.button("Annuler").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                            fermer = true;
                        }
                    });
                });
            if fermer {
                self.parametres.a_supprimer = None;
            }
        }

        if let Some(c) = self.parametres.config.as_mut() {
            let bulle = "Un seul poste doit trier : deux postes rangent le même mail, et l'autre ne sait pas où il est parti";
            if ui.checkbox(&mut c.tri.actif, "Trier sur ce poste").on_hover_text(bulle).changed() {
                // Pris en compte au passage suivant du tri : pas de relance.
                self.parametres.info = Some(match c.enregistrer() {
                    Ok(()) => format!("Tri {} sur ce poste", if c.tri.actif { "activé" } else { "coupé" }),
                    Err(e) => format!("❌ {e:#}"),
                });
            }
        }
        ui.horizontal(|ui| {
            if ui.button("+ Nouvelle règle").clicked() {
                self.parametres.edite = Some(Regle { position: self.parametres.filtres.len() as i64, ..Regle::default() });
            }
            if ui.button("Importer les règles Thunderbird").on_hover_text("Lecture seule du profil ; les règles arrivent éteintes").clicked() {
                ordre = Some(Ordre::ImporterFiltres);
            }
        });
        if let Some(e) = &self.parametres.erreur_filtres {
            message(ui, Role::Erreur, sombre, e);
        }
        ui.label(
            egui::RichText::new("Les règles s'appliquent aux messages qui ARRIVENT dans l'INBOX, dans l'ordre, toutes les minutes. Gardées sur ce poste (~/.config/mathis/regles.json).")
                .small()
                .color(couleur(Role::Discret, sombre)),
        );
        ui.add_space(8.0);

        // L'arborescence suit l'ordre d'application : Tous les comptes, puis
        // chaque domaine, puis sous chaque compte les règles héritées (grisées)
        // avant les siennes. Les numéros sont ceux du passage d'un message.
        let filtres = self.parametres.filtres.clone();
        let arbres = &self.parametres.arbres;
        let accent = couleur(Role::Accent, sombre);
        let tous: Vec<&Regle> = filtres.iter().filter(|r| r.account.is_none()).collect();
        let de_domaine = |d: &str| -> Vec<&Regle> { filtres.iter().filter(|r| r.domaine().is_some_and(|x| x.eq_ignore_ascii_case(d))).collect() };
        let du_compte = |e: &str| -> Vec<&Regle> { filtres.iter().filter(|r| r.compte_precis().is_some_and(|x| x.eq_ignore_ascii_case(e))).collect() };
        // Les domaines des comptes, puis ceux qu'une règle vise sans compte Mathis.
        let mut domaines: Vec<String> = comptes.iter().filter_map(|(_, e)| e.rsplit_once('@').map(|(_, d)| format!("@{}", d.to_lowercase()))).collect();
        domaines.extend(filtres.iter().filter_map(|r| r.domaine().map(str::to_lowercase)));
        let mut vus: Vec<String> = Vec::new();
        domaines.retain(|d| !vus.contains(d) && {
            vus.push(d.clone());
            true
        });
        let mut gestes: Vec<Geste> = Vec::new();
        let en_cours = self.parametres.en_cours.clone();

        if !tous.is_empty() {
            carte(ui, "Tous les comptes", accent, |ui| {
                ui.set_width(ui.available_width());
                liste_regles(ui, &tous, 1, &comptes, arbres, &en_cours, sombre, &mut gestes);
            });
            ui.add_space(8.0);
        }
        for dom in &domaines {
            let membres: Vec<&(String, String)> = comptes.iter().filter(|(_, e)| crate::filtres::dans_domaine(e, dom)).collect();
            let regles_dom = de_domaine(dom);
            if regles_dom.is_empty() && membres.iter().all(|(_, e)| du_compte(e).is_empty()) {
                continue;
            }
            let base = 1 + tous.len();
            let teinte = membres.first().map(|(n, _)| self.couleur_compte(n)).unwrap_or(accent);
            // Un domaine d'un seul compte, sans règle de domaine : le compte seul.
            let seul = membres.len() == 1 && regles_dom.is_empty();
            let titre = match membres.first() {
                Some((n, e)) if seul => format!("{n} · {e}"),
                _ => format!("Domaine {}", &dom[1..]),
            };
            carte(ui, &titre, teinte, |ui| {
                ui.set_width(ui.available_width());
                if seul {
                    heritees(ui, &tous, 1, "tous", sombre, &mut gestes);
                    liste_regles(ui, &du_compte(&membres[0].1), base, &comptes, arbres, &en_cours, sombre, &mut gestes);
                    return;
                }
                liste_regles(ui, &regles_dom, base, &comptes, arbres, &en_cours, sombre, &mut gestes);
                for (n, e) in &membres {
                    let propres = du_compte(e);
                    ui.add_space(4.0);
                    egui::CollapsingHeader::new(egui::RichText::new(format!("{n} · {e}")).gras().color(self.couleur_compte(n)))
                        .id_salt(("regles_compte", e.as_str()))
                        .default_open(true)
                        .show(ui, |ui| {
                            heritees(ui, &tous, 1, "tous", sombre, &mut gestes);
                            heritees(ui, &regles_dom, base, "domaine", sombre, &mut gestes);
                            if propres.is_empty() {
                                ui.label(egui::RichText::new("aucune règle propre au compte").small().color(couleur(Role::Discret, sombre)));
                            }
                            liste_regles(ui, &propres, base + regles_dom.len(), &comptes, arbres, &en_cours, sombre, &mut gestes);
                        });
                }
            });
            ui.add_space(8.0);
        }
        // Les règles d'une adresse qu'aucun compte Mathis ne porte.
        let mut orphelines: Vec<String> = filtres
            .iter()
            .filter_map(|r| r.compte_precis().map(str::to_lowercase))
            .filter(|a| !comptes.iter().any(|(_, e)| e.eq_ignore_ascii_case(a)))
            .collect();
        orphelines.sort();
        orphelines.dedup();
        for a in orphelines {
            carte(ui, &format!("{a} — aucun compte Mathis"), couleur(Role::Discret, sombre), |ui| {
                ui.set_width(ui.available_width());
                liste_regles(ui, &du_compte(&a), 1, &comptes, arbres, &en_cours, sombre, &mut gestes);
            });
            ui.add_space(8.0);
        }

        let mut a_editer: Option<Regle> = None;
        for g in gestes {
            match g {
                Geste::Activer(r) => ordre = Some(Ordre::EnregistrerFiltre(Box::new(r))),
                Geste::Editer(r) => a_editer = Some(r),
                Geste::Executer(r) => {
                    let n = self.comptes.iter().filter(|c| r.concerne(c)).count();
                    self.parametres.info = Some(format!("▶ Exécution de « {} » sur l'INBOX de {n} compte(s)…", r.name));
                    if let Some(id) = r.id {
                        self.parametres.en_cours.insert(id);
                    }
                    ordre = Some(Ordre::ExecuterFiltre(Box::new(r)));
                }
                Geste::Supprimer(id, nom) => self.parametres.a_supprimer = Some((id, nom)),
                Geste::Echanger(x, y) => ordre = Some(Ordre::EchangerFiltres(x, y)),
            }
        }
        if a_editer.is_some() {
            self.parametres.edite = a_editer;
        }
        if let Some(o) = ordre {
            let _ = self.ordres.send(o);
        }
    }
}

/// Ce qu'un clic de la liste des règles demande, appliqué après le dessin.
enum Geste {
    Activer(Regle),
    Editer(Regle),
    Executer(Regle),
    Supprimer(i64, String),
    Echanger(i64, i64),
}

/// Les règles d'une portée, numérotées dans l'ordre du flux à partir de
/// `debut`, avec ↑↓ pour les réordonner dans leur portée.
#[allow(clippy::too_many_arguments)]
fn liste_regles(
    ui: &mut egui::Ui,
    regles: &[&Regle],
    debut: usize,
    comptes: &[(String, String)],
    arbres: &HashMap<String, Vec<Dossier>>,
    en_cours: &std::collections::HashSet<i64>,
    sombre: bool,
    gestes: &mut Vec<Geste>,
) {
    let discret = couleur(Role::Discret, sombre);
    for (k, r) in regles.iter().enumerate() {
        if k > 0 {
            ui.add_space(6.0);
        }
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(format!("{:>2}", debut + k)).monospace().color(discret));
            let mut actif = r.enabled;
            if ui.checkbox(&mut actif, "").on_hover_text(if actif { "Active" } else { "Éteinte" }).changed() {
                gestes.push(Geste::Activer(Regle { enabled: actif, ..(*r).clone() }));
            }
            // Colonnes de largeur fixe : les lignes s'alignent d'une règle à
            // l'autre, et rien ne se replie lettre à lettre.
            ui.allocate_ui_with_layout(egui::vec2(320.0, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(320.0);
                ui.spacing_mut().item_spacing.y = 1.0;
                let nom = egui::RichText::new(&r.name).gras();
                ui.add(egui::Label::new(if r.enabled { nom } else { nom.color(discret) }).truncate());
                ui.add(egui::Label::new(egui::RichText::new(resume_conditions(r)).small().color(discret)).truncate()).on_hover_text(conditions_en_clair(r));
            });
            ui.allocate_ui_with_layout(egui::vec2(300.0, 0.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_width(300.0);
                ui.add(egui::Label::new(action_en_clair(r, arbres)).truncate());
                if let Some(manque) = dossier_manquant(r, comptes, arbres) {
                    ui.colored_label(couleur(Role::Attention, sombre), "⚠").on_hover_text(manque);
                }
            });
            let voisin = |i: Option<usize>| i.and_then(|i| regles.get(i)).and_then(|x| x.id).zip(r.id);
            if let Some((v, moi)) = voisin(k.checked_sub(1)) {
                if ui.add(egui::Button::new("↑").frame(false)).on_hover_text("Passer avant").clicked() {
                    gestes.push(Geste::Echanger(moi, v));
                }
            } else {
                ui.add_space(14.0);
            }
            if let Some((v, moi)) = voisin(Some(k + 1)) {
                if ui.add(egui::Button::new("↓").frame(false)).on_hover_text("Passer après").clicked() {
                    gestes.push(Geste::Echanger(moi, v));
                }
            } else {
                ui.add_space(14.0);
            }
            if ui.add(egui::Button::new("✏").frame(false)).on_hover_text("Modifier").clicked() {
                gestes.push(Geste::Editer((*r).clone()));
            }
            if r.id.is_some_and(|id| en_cours.contains(&id)) {
                ui.spinner().on_hover_text("Exécution en cours…");
            } else if ui
                .add(egui::Button::new(egui::RichText::new("▶").color(couleur(Role::Accent, sombre))).frame(false))
                .on_hover_text("Exécuter : rejouer la règle sur toute l'INBOX (même éteinte)")
                .clicked()
            {
                gestes.push(Geste::Executer((*r).clone()));
            }
            if let Some(id) = r.id {
                let croix = egui::Button::new(egui::RichText::new("✖").color(couleur(Role::Alerte, sombre))).frame(false);
                if ui.add(croix).on_hover_text("Supprimer").clicked() {
                    gestes.push(Geste::Supprimer(id, r.name.clone()));
                }
            }
        });
    }
}

/// Les règles héritées (tous les comptes, domaine) rappelées sous un compte,
/// grisées, à leur numéro dans le flux ; un clic les ouvre.
fn heritees(ui: &mut egui::Ui, regles: &[&Regle], debut: usize, origine: &str, sombre: bool, gestes: &mut Vec<Geste>) {
    let discret = couleur(Role::Discret, sombre);
    for (k, r) in regles.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(format!("{:>2}", debut + k)).monospace().color(discret));
            let texte = egui::RichText::new(format!("{}  ({origine}{})", r.name, if r.enabled { "" } else { ", éteinte" })).italics().color(discret);
            if ui.add(egui::Label::new(texte).sense(egui::Sense::click())).on_hover_text(conditions_en_clair(r)).clicked() {
                gestes.push(Geste::Editer((*r).clone()));
            }
        });
    }
}

/// `INBOX.Clients.dupont` → `Clients › dupont` : décodé, sans l'INBOX de tête.
/// Le compte, avec ce qui se déduit quand c'est vide : identifiant = adresse,
/// serveur SMTP = serveur IMAP, nom court tiré de l'adresse (unique parmi
/// `autres`), couleur = `couleur_defaut` (celle du domaine ou d'un compte voisin).
///
/// Serveurs et ports, s'ils sont vides : ceux d'un compte `voisin` du même
/// domaine.
fn completer(c: &Compte, autres: &[String], couleur_defaut: Option<String>, voisin: Option<(String, u16, String, u16)>) -> Compte {
    let mut c = c.clone();
    if c.couleur.is_none() {
        c.couleur = couleur_defaut;
    }
    if c.imap_hote.trim().is_empty() {
        if let Some((imap, port_imap, smtp, port_smtp)) = voisin {
            c.imap_hote = imap;
            c.imap_port = port_imap;
            if c.smtp_hote.trim().is_empty() {
                c.smtp_hote = smtp;
                c.smtp_port = port_smtp;
            }
        }
    }
    c.email = c.email.trim().to_string();
    if c.identifiant.trim().is_empty() {
        c.identifiant = c.email.clone();
    }
    if c.smtp_hote.trim().is_empty() {
        c.smtp_hote = c.imap_hote.trim().to_string();
    }
    if c.nom.trim().is_empty() && c.email.contains('@') {
        let base = c.email.split('@').next().unwrap_or_default().to_string();
        let mut nom = base.clone();
        let mut n = 2;
        while autres.contains(&nom) {
            nom = format!("{base}-{n}");
            n += 1;
        }
        c.nom = nom;
    }
    c
}

/// Les champs requis encore vides, par libellé du formulaire.
fn manquants(c: &Compte, mdp_saisi: bool) -> Vec<&'static str> {
    let mut v = Vec::new();
    if !c.email.contains('@') {
        v.push("Adresse");
    }
    if c.imap_hote.trim().is_empty() {
        v.push("Serveur IMAP");
    }
    if c.smtp_hote.trim().is_empty() {
        v.push("Serveur SMTP");
    }
    if c.identifiant.trim().is_empty() {
        v.push("Identifiant");
    }
    if c.commande_mdp.trim().is_empty() && !mdp_saisi {
        v.push("Mot de passe");
    }
    if c.nom.trim().is_empty() {
        v.push("Nom court");
    }
    v
}

fn chemin_lisible(nom: &str, delimiteur: Option<&str>) -> String {
    let decode = crate::imap::decoder_mutf7(nom);
    let mut parties: Vec<&str> = match delimiteur.filter(|d| !d.is_empty()) {
        Some(d) => decode.split(d).collect(),
        None => vec![decode.as_str()],
    };
    if parties.len() > 1 && parties[0].eq_ignore_ascii_case("INBOX") {
        parties.remove(0);
    }
    parties.join(" › ")
}

/// Le séparateur de dossiers du compte visé par une règle, s'il est connu.
fn delimiteur_de(r: &Regle, arbres: &HashMap<String, Vec<Dossier>>) -> Option<String> {
    let a = r.compte_precis()?;
    arbres.get(a)?.iter().find_map(|d| d.delimiteur.clone())
}

/// « De contient ovh, online.net, +2 » : une ligne, pour la liste.
fn resume_conditions(r: &Regle) -> String {
    let Some(premiere) = r.conditions.first() else { return String::new() };
    let meme = r.conditions.iter().all(|c| c.field == premiere.field && c.op == premiere.op);
    if r.veut_pieces() {
        let pieces: Vec<&str> = r.conditions.iter().filter(|c| c.field == "attachment").map(|c| type_piece(&c.value)).collect();
        let textes = Regle { conditions: r.conditions.iter().filter(|c| c.field != "attachment").cloned().collect(), ..r.clone() };
        let debut = resume_conditions(&textes);
        return format!("{debut}{}PJ {}", if debut.is_empty() { "" } else { " + " }, pieces.join(" ou "));
    }
    if meme {
        let valeurs: Vec<&str> = r.conditions.iter().take(2).map(|c| c.value.as_str()).collect();
        let reste = r.conditions.len().saturating_sub(2);
        let suite = if reste > 0 { format!(", +{reste}") } else { String::new() };
        format!("{} {} {}{suite}", champ(&premiere.field), operateur(&premiere.op), valeurs.join(", "))
    } else {
        format!("{} {} {} (+{})", champ(&premiere.field), operateur(&premiere.op), premiere.value, r.conditions.len() - 1)
    }
}

/// Toutes les conditions, pour l'info-bulle.
fn conditions_en_clair(r: &Regle) -> String {
    let lien = if r.match_mode == "all" { "\net " } else { "\nou " };
    let textes: Vec<String> = r.conditions.iter().filter(|c| c.field != "attachment").map(condition_en_clair).collect();
    let pieces: Vec<&str> = r.conditions.iter().filter(|c| c.field == "attachment").map(|c| type_piece(&c.value)).collect();
    let mut t = textes.join(lien);
    if !pieces.is_empty() {
        t.push_str(&format!("\nET pièce jointe {}", pieces.join(" ou ")));
    }
    t
}

fn action_en_clair(r: &Regle, arbres: &HashMap<String, Vec<Dossier>>) -> String {
    let dossier = || match r.folder.as_deref().and_then(|d| d.strip_prefix(crate::filtres::PREFIXE_LOCAL)) {
        Some(l) => format!("Local › {}", chemin_lisible(l, Some("/"))),
        None => chemin_lisible(r.folder.as_deref().unwrap_or("?"), delimiteur_de(r, arbres).as_deref()),
    };
    let action = match r.action.as_str() {
        "move" => format!("→ {}", dossier()),
        "copy" => format!("copie → {}", dossier()),
        "read" => return "marquer lu".into(),
        "forward" => format!("transfert → {}", r.forward_to.as_deref().unwrap_or("?")),
        _ => "corbeille".into(),
    };
    if r.mark_read { format!("{action}, marquer lu") } else { action }
}

/// Les comptes où le dossier d'une règle « déplacer » n'existe pas : la règle
/// n'y fait rien. `None` si tout va bien (ou si on ne peut pas le savoir).
fn dossier_manquant(r: &Regle, comptes: &[(String, String)], arbres: &HashMap<String, Vec<Dossier>>) -> Option<String> {
    if !r.a_un_dossier() {
        return None;
    }
    let d = r.folder.as_deref()?;
    let locaux: &[Dossier] = arbres.get(crate::cache::LOCAL).map(Vec::as_slice).unwrap_or_default();
    if let Some(l) = d.strip_prefix(crate::filtres::PREFIXE_LOCAL) {
        return (!locaux.iter().any(|x| x.nom == l)).then(|| format!("Le dossier local « {} » n'existe plus.", chemin_lisible(l, Some("/"))));
    }
    match r.compte_precis() {
        Some(a) => {
            let ds = arbres.get(a)?;
            (!ds.iter().any(|x| x.nom == d)).then(|| format!("Le dossier « {d} » n'existe pas sur ce compte : la règle n'y fait rien."))
        }
        None => {
            // Un dossier local du même nom sert de repli : la règle range alors partout.
            if crate::filtres::dossier_par_nom(d, locaux).is_some() {
                return None;
            }
            let absents: Vec<&str> = comptes
                .iter()
                .filter(|(_, e)| r.domaine().is_none_or(|d| crate::filtres::dans_domaine(e, d)))
                .filter(|(_, e)| arbres.get(e).is_some_and(|ds| crate::filtres::dossier_par_nom(d, ds).is_none()))
                .map(|(n, _)| n.as_str())
                .collect();
            (!absents.is_empty()).then(|| format!("« {d} » absent de : {} — la règle y est ignorée.", absents.join(", ")))
        }
    }
}

/// L'éditeur, qui se lit comme une phrase : « Quand un message arrive sur …
/// et qu'il remplit … des conditions : … alors … ».
fn editeur_regle(ui: &mut egui::Ui, r: &mut Regle, comptes: &[(String, String)], arbres: &HashMap<String, Vec<Dossier>>) {
    let sombre = ui.visuals().dark_mode;
    let discret = couleur(Role::Discret, sombre);
    ui.horizontal(|ui| {
        ui.label("Nom");
        ui.add(egui::TextEdit::singleline(&mut r.name).hint_text("Hébergeurs, Factures…").desired_width(320.0));
    });
    ui.add_space(8.0);

    ui.horizontal(|ui| {
        ui.label("Quand un message arrive sur");
        let libelle_compte = |a: &Option<String>| match a {
            None => "Tous les comptes".to_string(),
            Some(e) if e.starts_with('@') => format!("Tout le domaine {}", &e[1..]),
            Some(e) => comptes.iter().find(|(_, x)| x.eq_ignore_ascii_case(e)).map(|(n, x)| format!("{n} · {x}")).unwrap_or_else(|| e.clone()),
        };
        let avant = r.account.clone();
        egui::ComboBox::from_id_salt("regle_compte").selected_text(libelle_compte(&r.account)).show_ui(ui, |ui| {
            ui.selectable_value(&mut r.account, None, "Tous les comptes");
            // Un domaine qui porte plusieurs comptes se vise d'un coup : `@domaine`.
            let mut domaines: Vec<String> = comptes.iter().filter_map(|(_, e)| e.rsplit_once('@').map(|(_, d)| format!("@{}", d.to_lowercase()))).collect();
            domaines.sort();
            let multiples: Vec<String> = domaines.iter().filter(|d| domaines.iter().filter(|x| x == d).count() > 1).cloned().collect();
            let mut vus: Vec<String> = Vec::new();
            for d in multiples {
                if !vus.contains(&d) {
                    ui.selectable_value(&mut r.account, Some(d.clone()), format!("Tout le domaine {}", &d[1..]));
                    vus.push(d);
                }
            }
            for (n, e) in comptes {
                ui.selectable_value(&mut r.account, Some(e.clone()), format!("{n} · {e}"));
            }
            // Une adresse qu'aucun compte ne porte reste choisissable telle quelle.
            if let Some(a) = avant.clone().filter(|a| !comptes.iter().any(|(_, e)| e.eq_ignore_ascii_case(a)) && !vus.iter().any(|d| d.eq_ignore_ascii_case(a))) {
                ui.selectable_value(&mut r.account, Some(a.clone()), a);
            }
        });
        // Changer de compte change d'arborescence : le dossier est à rechoisir.
        if r.account != avant {
            r.folder = None;
        }
    });
    ui.horizontal(|ui| {
        ui.label("et qu'il remplit");
        let texte = if r.match_mode == "all" { "toutes les conditions" } else { "une des conditions" };
        egui::ComboBox::from_id_salt("regle_mode").selected_text(texte).show_ui(ui, |ui| {
            ui.selectable_value(&mut r.match_mode, "all".to_string(), "toutes les conditions");
            ui.selectable_value(&mut r.match_mode, "any".to_string(), "une des conditions");
        });
        ui.label(":");
    });

    let mut retirer = None;
    let seule = r.conditions.len() <= 1;
    ui.indent("conditions", |ui| {
        for (i, c) in r.conditions.iter_mut().enumerate().filter(|(_, c)| c.field != "attachment") {
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt(("champ", i)).width(110.0).selected_text(champ(&c.field)).show_ui(ui, |ui| {
                    for f in ["from", "to", "subject", "any", "priority"] {
                        ui.selectable_value(&mut c.field, f.to_string(), champ(f));
                    }
                });
                // « Priorité haute » se suffit : ni opérateur ni valeur.
                if c.field != "priority" {
                    egui::ComboBox::from_id_salt(("op", i)).width(120.0).selected_text(operateur(&c.op)).show_ui(ui, |ui| {
                        for o in ["contains", "equals", "starts", "ends"] {
                            ui.selectable_value(&mut c.op, o.to_string(), operateur(o));
                        }
                    });
                    ui.add(egui::TextEdit::singleline(&mut c.value).desired_width(260.0));
                }
                let croix = egui::Button::new(egui::RichText::new("✖").color(couleur(Role::Alerte, sombre))).frame(false);
                if ui.add_enabled(!seule, croix).on_hover_text("Retirer cette condition").clicked() {
                    retirer = Some(i);
                }
            });
        }
        let ajouter = egui::Button::new(egui::RichText::new("+ Ajouter une condition").color(couleur(Role::Accent, sombre))).frame(false);
        if ui.add(ajouter).clicked() {
            r.conditions.push(Condition { field: "from".into(), op: "contains".into(), value: String::new() });
        }
    });

    // La pièce jointe s'ajoute toujours en ET aux conditions ci-dessus ; entre
    // elles, les pièces jointes sont en OU (« PDF ou XLS* »).
    ui.add_space(4.0);
    ui.label("et qui porte une pièce jointe :");
    ui.indent("pieces", |ui| {
        let mut premiere = true;
        for (i, c) in r.conditions.iter_mut().enumerate().filter(|(_, c)| c.field == "attachment") {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(if premiere { "   " } else { "ou" }).color(discret));
                egui::ComboBox::from_id_salt(("piece", i)).width(260.0).selected_text(type_piece(&c.value)).show_ui(ui, |ui| {
                    for (v, l) in TYPES_PIECE {
                        ui.selectable_value(&mut c.value, v.to_string(), l);
                    }
                });
                let croix = egui::Button::new(egui::RichText::new("✖").color(couleur(Role::Alerte, sombre))).frame(false);
                if ui.add_enabled(!seule, croix).on_hover_text("Retirer cette pièce jointe").clicked() {
                    retirer = Some(i);
                }
            });
            premiere = false;
        }
        let ajouter = egui::Button::new(egui::RichText::new("+ Exiger une pièce jointe").color(couleur(Role::Accent, sombre))).frame(false);
        if ui.add(ajouter).on_hover_text("Sans pièce jointe demandée, la règle ne regarde pas les pièces").clicked() {
            r.conditions.push(Condition { field: "attachment".into(), op: "contains".into(), value: "pdf".into() });
        }
    });
    if let Some(i) = retirer {
        r.conditions.remove(i);
    }

    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label("alors");
        let texte = match r.action.as_str() {
            "read" => "marquer lu",
            "trash" => "mettre à la corbeille",
            "copy" => "copier vers",
            "forward" => "transférer à",
            _ => "déplacer vers",
        };
        let action_avant = r.action.clone();
        egui::ComboBox::from_id_salt("regle_action").selected_text(texte).show_ui(ui, |ui| {
            ui.selectable_value(&mut r.action, "move".to_string(), "déplacer vers");
            ui.selectable_value(&mut r.action, "copy".to_string(), "copier vers")
                .on_hover_text("Le message reste dans l'INBOX ; les règles suivantes s'y appliquent encore");
            ui.selectable_value(&mut r.action, "read".to_string(), "marquer lu");
            ui.selectable_value(&mut r.action, "trash".to_string(), "mettre à la corbeille");
            ui.selectable_value(&mut r.action, "forward".to_string(), "transférer à")
                .on_hover_text("Une copie part en « Fwd: » depuis le compte ; le message reste dans l'INBOX");
        });
        // Une copie ou un transfert laisse passer les règles suivantes, par défaut.
        if r.action != action_avant && matches!(r.action.as_str(), "copy" | "forward") {
            r.stop = false;
        }
        if r.a_un_dossier() {
            choix_dossier(ui, r, comptes, arbres);
        }
        if r.action == "forward" {
            let mut a = r.forward_to.clone().unwrap_or_default();
            ui.add(egui::TextEdit::singleline(&mut a).hint_text("adresse@exemple.fr, autre@exemple.com").desired_width(320.0));
            r.forward_to = Some(a.trim().to_string()).filter(|s| !s.is_empty());
        }
        if r.action != "read" {
            ui.checkbox(&mut r.mark_read, "et marquer lu");
        }
    });
    if let Some(manque) = dossier_manquant(r, comptes, arbres) {
        message(ui, Role::Attention, sombre, egui::RichText::new(format!("⚠ {manque}")).small());
    }

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.checkbox(&mut r.enabled, "Active");
        // Un déplacement ou une corbeille sort le message de l'INBOX : la suite
        // ne le voit plus, la case n'a de sens que pour « copier » et « marquer lu ».
        if r.laisse_en_place() {
            ui.add_space(12.0);
            ui.checkbox(&mut r.stop, "Arrêter ici").on_hover_text("Les règles suivantes ne s'appliquent pas au message");
            ui.label(egui::RichText::new("(les règles suivantes sont ignorées)").small().color(discret));
        }
    });
}

/// Le dossier d'arrivée. Un compte : son arborescence. Tous les comptes : les
/// dossiers présents partout, par leur nom. Une adresse hors Mathis : saisie libre.
fn choix_dossier(ui: &mut egui::Ui, r: &mut Regle, comptes: &[(String, String)], arbres: &HashMap<String, Vec<Dossier>>) {
    let actuel = r.folder.clone().unwrap_or_default();
    let mut choix: Vec<(String, String)> = match r.compte_precis() {
        Some(a) => match arbres.get(a) {
            Some(ds) => ds.iter().filter(|d| d.selectionnable).map(|d| (d.nom.clone(), chemin_lisible(&d.nom, d.delimiteur.as_deref()))).collect(),
            None => {
                let mut libre = actuel.clone();
                ui.add(egui::TextEdit::singleline(&mut libre).hint_text("INBOX.Dossier").desired_width(220.0));
                r.folder = Some(libre.trim().to_string()).filter(|s| !s.is_empty());
                return;
            }
        },
        None => {
            // Les libellés présents sur chaque compte connu.
            let mut communs: Option<Vec<String>> = None;
            for (_, e) in comptes.iter().filter(|(_, e)| r.domaine().is_none_or(|d| crate::filtres::dans_domaine(e, d))) {
                let Some(ds) = arbres.get(e) else { continue };
                let ici: Vec<String> = ds.iter().filter(|d| d.selectionnable).map(|d| d.libelle()).collect();
                communs = Some(match communs {
                    None => ici,
                    Some(c) => c.into_iter().filter(|x| ici.iter().any(|y| y.eq_ignore_ascii_case(x))).collect(),
                });
            }
            let mut c = communs.unwrap_or_default();
            c.sort_by_key(|x| x.to_lowercase());
            c.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
            c.into_iter().map(|x| (x.clone(), x)).collect()
        }
    };
    // Les dossiers locaux, proposés à tout compte : `local:<nom>`.
    for l in arbres.get(crate::cache::LOCAL).into_iter().flatten().filter(|d| d.role.is_none()) {
        choix.push((format!("{}{}", crate::filtres::PREFIXE_LOCAL, l.nom), format!("Local › {}", chemin_lisible(&l.nom, Some("/")))));
    }
    // La valeur en place reste visible même si elle n'est plus proposée.
    if !actuel.is_empty() && !choix.iter().any(|(v, _)| *v == actuel) {
        choix.insert(0, (actuel.clone(), format!("{} ⚠", chemin_lisible(&actuel, None))));
    }
    let montre = choix.iter().find(|(v, _)| *v == actuel).map(|(_, l)| l.clone()).unwrap_or_else(|| "choisir un dossier…".into());
    egui::ComboBox::from_id_salt("regle_dossier").width(240.0).selected_text(montre).show_ui(ui, |ui| {
        for (v, l) in &choix {
            if ui.selectable_label(*v == actuel, l).clicked() {
                r.folder = Some(v.clone());
            }
        }
    });
}

/// Le bouton de couleur et son code hexadécimal, à saisir ou coller.
/// `valeur` : « #rrggbb », ou `None` pour `defaut`. Une saisie invalide est
/// encadrée en rouge et ne change rien.
fn choix_couleur(ui: &mut egui::Ui, sel: &str, valeur: &mut Option<String>, defaut: egui::Color32) {
    let hex = |t: egui::Color32| format!("#{:02x}{:02x}{:02x}", t.r(), t.g(), t.b());
    let mut teinte = valeur.as_deref().and_then(crate::comptes::teinte_hex).unwrap_or(defaut);
    if egui::color_picker::color_edit_button_srgba(ui, &mut teinte, egui::color_picker::Alpha::Opaque).changed() {
        *valeur = Some(hex(teinte));
    }
    // Pendant la saisie, le texte tapé est gardé tel quel ; hors saisie, le
    // champ suit la couleur (bouton, « par défaut »).
    let id = ui.make_persistent_id(sel);
    let mut texte = ui.data_mut(|d| d.get_temp::<String>(id)).unwrap_or_else(|| hex(teinte));
    let valide = crate::comptes::teinte_hex(&texte).is_some();
    let mut edition = egui::TextEdit::singleline(&mut texte).id(id).desired_width(80.0).hint_text("#rrggbb").font(egui::TextStyle::Monospace);
    if !valide {
        edition = edition.text_color(couleur(Role::Alerte, ui.visuals().dark_mode));
    }
    let r = ui.add(edition).on_hover_text("Code hexadécimal : #1c4f8c, 1c4f8c ou #abc");
    if r.changed() {
        if let Some(t) = crate::comptes::teinte_hex(&texte) {
            *valeur = Some(hex(t));
        }
    }
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, texte));
    } else {
        ui.data_mut(|d| d.remove::<String>(id));
    }
}

fn champ(f: &str) -> &'static str {
    match f {
        "from" => "De",
        "to" => "À",
        "subject" => "Sujet",
        "attachment" => "Pièce jointe",
        "priority" => "Priorité haute",
        _ => "N'importe où",
    }
}

/// Les types de la condition « Pièce jointe » : (valeur, libellé).
const TYPES_PIECE: [(&str, &str); 5] =
    [("any", "tout format"), ("pdf", "PDF"), ("doc", "DOC* (doc, docx, odt, rtf)"), ("xls", "XLS* (xls, xlsx, ods)"), ("csv", "CSV")];

fn type_piece(v: &str) -> &'static str {
    TYPES_PIECE.iter().find(|(x, _)| *x == v).map(|(_, l)| *l).unwrap_or("tout format")
}

fn condition_en_clair(c: &Condition) -> String {
    if c.field == "attachment" {
        format!("pièce jointe {}", type_piece(&c.value))
    } else if c.field == "priority" {
        "priorité haute".into()
    } else {
        format!("{} {} « {} »", champ(&c.field), operateur(&c.op), c.value)
    }
}

fn operateur(o: &str) -> &'static str {
    match o {
        "equals" => "est",
        "starts" => "commence par",
        "ends" => "finit par",
        _ => "contient",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vide() -> Compte {
        Compte {
            nom: String::new(),
            email: String::new(),
            nom_affiche: String::new(),
            imap_hote: String::new(),
            imap_port: 993,
            smtp_hote: String::new(),
            smtp_port: 465,
            identifiant: String::new(),
            commande_mdp: String::new(),
            corbeille: None,
            defaut: false,
            couleur: None,
            vider_corbeille: true,
        }
    }

    #[test]
    fn un_compte_duplique_se_complete_de_l_adresse() {
        let mut c = vide();
        c.imap_hote = "mail.hebergeur.net".into();
        assert_eq!(manquants(&completer(&c, &[], None, None), false), vec!["Adresse", "Identifiant", "Mot de passe", "Nom court"]);
        c.email = " contact@d6soft.fr ".into();
        let complet = completer(&c, &["contact".to_string()], Some("#276df1".into()), None);
        assert_eq!(complet.couleur.as_deref(), Some("#276df1"));
        assert_eq!(complet.identifiant, "contact@d6soft.fr");
        assert_eq!(complet.smtp_hote, "mail.hebergeur.net");
        assert_eq!(complet.nom, "contact-2");
        assert_eq!(manquants(&complet, false), vec!["Mot de passe"]);
        assert!(manquants(&complet, true).is_empty());
    }

    #[test]
    fn les_serveurs_se_deduisent_de_l_adresse() {
        let mut c = vide();
        c.email = "x@exemple.com".into();
        let v = completer(&c, &[], None, Some(("mail.hebergeur.net".into(), 993, "mail.hebergeur.net".into(), 465)));
        assert_eq!((v.imap_hote.as_str(), v.smtp_hote.as_str()), ("mail.hebergeur.net", "mail.hebergeur.net"));
        c.email = "x@inconnu.fr".into();
        assert!(manquants(&completer(&c, &[], None, None), true).contains(&"Serveur IMAP"));
    }

    #[test]
    fn un_champ_rempli_n_est_jamais_ecrase() {
        let mut c = vide();
        c.email = "a@x.fr".into();
        c.identifiant = "autre".into();
        c.smtp_hote = "smtp.x.fr".into();
        c.nom = "X".into();
        c.couleur = Some("#000000".into());
        let complet = completer(&c, &[], Some("#ffffff".into()), None);
        assert_eq!(complet.couleur.as_deref(), Some("#000000"));
        assert_eq!((complet.identifiant.as_str(), complet.smtp_hote.as_str(), complet.nom.as_str()), ("autre", "smtp.x.fr", "X"));
    }
}
