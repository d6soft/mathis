//! Rendu à l'écran d'un corps de message analysé par [`crate::html`].
//!
//! egui n'affiche pas de HTML et ce module n'en fait pas un navigateur : il
//! peint les quelques formes que [`crate::html::Bloc`] distingue — titres,
//! paragraphes, listes, tableaux, liens. Ce qui justifie le détour plutôt que
//! le texte dé-balisé d'avant, ce sont les TABLEAUX : les rapports de migration
//! supervision sont des grilles, et les aplatir en `a | b | c` demandait de
//! compter les barres verticales pour retrouver une colonne.

use std::collections::HashMap;

use egui::RichText;

use super::apparence::{couleur, Gras, Role, SURFACE};
use crate::html::{Bloc, Fragment};

/// Ce que le rendu reçoit (les images déjà chargées) et rend (le lien cliqué).
struct Contexte<'a> {
    images: &'a HashMap<String, egui::TextureHandle>,
    clic: Option<(String, String)>,
}

/// Peint les blocs d'un message. Rien de plus qu'une suite de widgets : la
/// largeur et le défilement appartiennent à l'appelant.
///
/// Rend `(texte affiché, adresse)` du lien cliqué : le lien n'est jamais ouvert
/// ici, la fenêtre le contrôle d'abord. Une image n'apparaît que si elle est
/// dans `images` (chargée à la demande, jamais un traceur).
pub fn rendre(ui: &mut egui::Ui, blocs: &[Bloc], images: &HashMap<String, egui::TextureHandle>) -> Option<(String, String)> {
    let mut cx = Contexte { images, clic: None };
    let cx = &mut cx;
    let sombre = ui.visuals().dark_mode;
    for (rang, bloc) in blocs.iter().enumerate() {
        match bloc {
            Bloc::Titre(niveau, frs) => {
                ui.add_space(6.0);
                // Trois tailles suffisent : au-delà, l'écart entre un h4 et un
                // h5 ne se voit pas et n'apprend rien.
                let taille = match niveau {
                    1 => 20.0,
                    2 => 17.0,
                    _ => 15.0,
                };
                ui.horizontal_wrapped(|ui| {
                    for f in frs {
                        ui.label(
                            style(f, sombre)
                                .size(taille)
                                .gras()
                                .color(couleur(Role::Accent, sombre)),
                        );
                    }
                });
                ui.add_space(2.0);
            }
            Bloc::Paragraphe(frs) => {
                // Un paragraphe qui porte un bouton (lien à fond) est centré,
                // comme le motif « bouton d'appel à l'action » des mails.
                if frs.iter().any(|f| f.fond.is_some()) {
                    ui.add_space(4.0);
                    ui.vertical_centered(|ui| {
                        ui.horizontal(|ui| fragments(ui, frs, sombre, cx));
                    });
                    ui.add_space(4.0);
                } else {
                    ligne(ui, frs, sombre, cx);
                }
            }
            Bloc::Item(frs) => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("•  ").color(couleur(Role::Discret, sombre)));
                    fragments(ui, frs, sombre, cx);
                });
            }
            Bloc::Tableau { entete, lignes } => {
                ui.add_space(4.0);
                // UNE GRILLE PLUS LARGE QUE LA CARD DÉFILE, elle ne déborde
                // pas : sans cette zone, `Grid` dimensionne ses colonnes sur le
                // contenu, dépasse la card et se fait couper à droite — les
                // colonnes « Origine », « v3 » et « Statut » d'un rapport de
                // migration disparaissaient. Et comme la largeur mesurée
                // changeait d'une frame à l'autre, le tableau clignotait.
                let largeur = ui.available_width();
                egui::ScrollArea::horizontal()
                    .id_salt(("tableau_message", rang))
                    .auto_shrink([false, true])
                    .max_width(largeur)
                    .show(ui, |ui| {
                        // L'identifiant vient du RANG du bloc, pas de son
                        // adresse mémoire : les blocs sont reconstruits à chaque
                        // changement de message, une adresse ferait un
                        // identifiant neuf à chaque fois et egui perdrait l'état
                        // de la grille — donc le clignotement.
                        egui::Grid::new(("grille_message", rang))
                            .striped(true)
                            .spacing([12.0, 4.0])
                            .show(ui, |ui| {
                                // Chaque colonne a sa part de la largeur (120 px au
                                // moins) et ses cellules passent à la ligne dedans :
                                // le défilement horizontal ne sert plus qu'aux
                                // tableaux vraiment trop larges.
                                let n = lignes.iter().map(Vec::len).max().unwrap_or(1).max(1) as f32;
                                let colonne = ((largeur - 12.0 * (n - 1.0)) / n).max(120.0);
                                for (i, l) in lignes.iter().enumerate() {
                                    let en_tete = *entete && i == 0;
                                    for cellule in l {
                                        ui.vertical(|ui| {
                                            ui.set_max_width(colonne);
                                            if en_tete {
                                                ui.add(egui::Label::new(RichText::new(plat(cellule)).gras()).wrap());
                                            } else {
                                                ui.horizontal_wrapped(|ui| fragments(ui, cellule, sombre, cx));
                                            }
                                        });
                                    }
                                    ui.end_row();
                                }
                            });
                    });
                ui.add_space(4.0);
            }
            Bloc::Regle => {
                ui.separator();
            }
        }
    }
    cx.clic.take()
}

fn ligne(ui: &mut egui::Ui, frs: &[Fragment], sombre: bool, cx: &mut Contexte) {
    ui.horizontal_wrapped(|ui| fragments(ui, frs, sombre, cx));
}

/// Les fragments d'un bloc, posés côte à côte et repliés en fin de ligne.
///
/// Un widget par fragment, et non un `LayoutJob` : un lien doit rester
/// cliquable, ce qu'un texte mis en page d'un seul tenant ne permet pas.
fn fragments(ui: &mut egui::Ui, frs: &[Fragment], sombre: bool, cx: &mut Contexte) {
    // Les fragments se suivent sans espace ajouté : l'analyseur a déjà gardé
    // les blancs du source, en ajouter un doublerait les espaces autour du
    // gras.
    ui.spacing_mut().item_spacing.x = 0.0;
    for f in frs {
        if let Some(img) = &f.image {
            if let Some(t) = cx.images.get(&img.src) {
                let largeur = t.size_vec2().x.min(ui.available_width());
                let sens = if f.lien.is_some() { egui::Sense::click() } else { egui::Sense::hover() };
                let r = ui.add(egui::Image::new(t).max_width(largeur).sense(sens));
                let r = if img.alt.is_empty() { r } else { r.on_hover_text(&img.alt) };
                if let (true, Some(url)) = (r.clicked(), &f.lien) {
                    cx.clic = Some((img.alt.clone(), url.clone()));
                }
            } else if let Some(url) = &f.lien {
                // Image non chargée qui porte un lien (bouton-image) : le lien
                // reste visible, par son texte alternatif.
                let texte = if img.alt.trim().is_empty() { "[image]" } else { img.alt.trim() };
                if ui.link(RichText::new(texte).color(couleur(Role::Accent, sombre))).on_hover_text(url).clicked() {
                    cx.clic = Some((img.alt.clone(), url.clone()));
                }
            }
            continue;
        }
        // Lien à fond : un vrai bouton coloré, cliquable comme le lien.
        if let Some([r, v, b]) = f.fond {
            let bouton = egui::Button::new(style(f, sombre)).fill(egui::Color32::from_rgb(r, v, b)).corner_radius(6.0);
            let resp = ui.add(bouton);
            if let Some(url) = &f.lien {
                if resp.on_hover_text(url).clicked() {
                    cx.clic = Some((f.texte.clone(), url.clone()));
                }
            }
            continue;
        }
        match &f.lien {
            Some(url) => {
                if ui.link(style(f, sombre)).on_hover_text(url).clicked() {
                    cx.clic = Some((f.texte.clone(), url.clone()));
                }
            }
            None => {
                ui.label(style(f, sombre));
            }
        }
    }
}

/// Le texte d'un fragment, avec sa graisse et son italique.
fn style(f: &Fragment, sombre: bool) -> RichText {
    let mut t = RichText::new(&f.texte);
    if f.gras {
        t = t.gras();
    }
    if f.italique {
        t = t.italics();
    }
    // Une couleur du mail illisible sur le fond de lecture est ignorée : le
    // blanc d'un bouton dont l'aplat est posé sur la cellule parente, que
    // Mathis ne lit pas (Infomaniak), ou un texte noir en thème sombre.
    let couleur_mail = f.couleur.filter(|&c| f.fond.is_some() || lisible(c, SURFACE.de(sombre)));
    if f.lien.is_some() && f.fond.is_none() {
        // Un lien prend toujours l'accent, même si le mail le colore : c'est
        // ce qui le distingue du texte. Un bouton garde ses couleurs.
        t = t.color(couleur(Role::Accent, sombre));
    } else if let Some([r, v, b]) = couleur_mail {
        t = t.color(egui::Color32::from_rgb(r, v, b));
    } else if f.fond.is_some() {
        // Texte d'un bouton sans couleur propre : blanc, lisible sur l'aplat.
        t = t.color(egui::Color32::WHITE);
    }
    t
}

/// Contraste suffisant entre un texte et son fond : ratio WCAG d'au moins 2
/// (le gris #8e8e8e des pieds de mail passe, le #fefefe sur blanc non).
fn lisible(texte: [u8; 3], fond: egui::Color32) -> bool {
    fn luminance([r, v, b]: [u8; 3]) -> f32 {
        let canal = |c: u8| {
            let c = c as f32 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * canal(r) + 0.7152 * canal(v) + 0.0722 * canal(b)
    }
    let (a, b) = (luminance(texte), luminance([fond.r(), fond.g(), fond.b()]));
    (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 2.0
}

fn plat(frs: &[Fragment]) -> String {
    frs.iter().map(|f| f.texte.as_str()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Le rendu est réellement exécuté : c'est la seule façon d'attraper un
    /// identifiant de grille dupliqué ou un widget qui panique sur un bloc vide.
    #[test]
    fn un_message_html_se_peint() {
        let blocs = crate::html::analyser(
            "<h2>Migration de la base</h2>\
<p><b>Legacy ID :</b> 1269 &rarr; 1466 — <a href=\"https://d6soft.fr\">rapport</a></p>\
<ul><li>premier</li><li>second</li></ul>\
<table><tr><th>Table</th><th>Statut</th></tr><tr><td>users</td><td>OK</td></tr></table>\
<hr><table><tr><td>a</td><td>1</td></tr></table>",
        );
        // Deux tableaux dans le même message : le cas qui casse si les grilles
        // partagent leur identifiant.
        assert_eq!(
            blocs
                .iter()
                .filter(|b| matches!(b, Bloc::Tableau { .. }))
                .count(),
            2,
            "{blocs:#?}"
        );
        // Les polices de la fenêtre d'abord : le gras est une famille à part,
        // qu'un contexte nu ne connaît pas.
        let ctx = egui::Context::default();
        super::super::apparence::installer_polices(&ctx);
        for corps in [&blocs[..], &[]] {
            // Un corps vide ne doit pas paniquer non plus.
            ctx.run_ui(Default::default(), |ui| {
                rendre(ui, corps, &HashMap::new());
            })
            .drop_without_applying_deltas();
        }
    }

    /// Le bouton d'Infomaniak (24/10) : aplat sur le `<td>`, lien en #fefefe.
    #[test]
    fn un_lien_blanc_sans_son_aplat_reprend_la_couleur_du_theme() {
        let blocs = crate::html::analyser(
            "<table><tr><td style=\"background:#0098ff;color:#fefefe\">\
<a href=\"https://x.fr\" style=\"color:#fefefe\">Rejoindre</a></td></tr></table>",
        );
        // Un tableau d'une seule cellule est de la mise en page : un paragraphe.
        let Some(Bloc::Paragraphe(frs)) = blocs.first() else { panic!("paragraphe attendu : {blocs:?}") };
        let lien = frs.iter().find(|f| f.lien.is_some()).expect("lien du bouton");
        assert_eq!((lien.couleur, lien.fond), (Some([0xfe, 0xfe, 0xfe]), None), "aplat du td non lu");
        assert!(!lisible([0xfe, 0xfe, 0xfe], SURFACE.de(false)), "blanc sur fond clair : ignoré");
        assert!(lisible([0x8e, 0x8e, 0x8e], SURFACE.de(false)), "gris des pieds de mail : gardé");
        assert!(!lisible([0, 0, 0], SURFACE.de(true)), "noir en thème sombre : ignoré");
    }
}
