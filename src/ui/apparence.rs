// Copié de Titan (titan/src/ui/apparence.rs) le 2026-09-21 : tout n'y sert pas encore.
#![allow(dead_code)]
//! Palette et polices de la fenêtre (palette refaite en).
//!
//! # Une couleur par rôle
//!
//! Six teintes de `docs/palette.svg`, une par rôle. C'est la deuxième palette
//! de la fenêtre : la première, un export Coolors de cinq teintes, n'en portait
//! pas de vert, si bien que **succès et information avaient la même couleur** —
//! un module au vert était indistinguable d'une ligne de journal ordinaire.
//!
//! # Comment ces valeurs ont été choisies
//!
//! Chaque teinte prend la **chroma maximale atteignable à sa clarté** dans le
//! gamut sRGB, en oklch. Une palette dont toutes les teintes partageraient la
//! même chroma est impossible dès qu'on couvre le cercle : le jaune n'atteint
//! une chroma élevée qu'à clarté haute, le bleu qu'à clarté basse — d'où le
//! jaune plus clair que ses voisins, qui est une contrainte du gamut et non un
//! écart de goût.
//!
//! La clarté commune, **0,64**, est ce qui a été arbitré : c'est la seule qui
//! tienne sur les DEUX fonds. Plus haut, la palette éclate sur le noir et meurt
//! sur le blanc — une famille à clarté 0,80 monte à 12:1 sur fond sombre et
//! tombe à 1,4:1 sur fond clair.
//!
//! # Ce à quoi ces teintes servent, et ce à quoi elles ne servent pas
//!
//! Contrastes mesurés contre les fonds réels d'egui (`gray(248)` et `gray(27)`) :
//!
//! ```text
//!   VERT   #26a839   clair 2,93   sombre 5,53
//!   JAUNE  #e1ba30   clair 1,75   sombre 9,24
//!   ROUGE  #f73932   clair 3,54   sombre 4,58
//!   BLEU   #2495d5   clair 3,12   sombre 5,20
//!   VIOLET #ad5cf6   clair 3,51   sombre 4,62
//!   GRIS   #565f68 / #9099a3      6,12 / 5,96
//! ```
//!
//! Aucune teinte de couleur n'atteint 4,5:1 des deux côtés — le jaune tombe à
//! 1,75:1 sur fond clair. Elles colorent des **liserés, des titres de carte et
//! des pastilles**, jamais du corps de texte : celui-ci est écrit par le gris,
//! seul à passer 5,9:1 dans les deux thèmes, ou par la couleur de texte que le
//! thème d'egui calcule lui-même.
//!
//! # Les polices viennent du système, avec un repli embarqué
//!
//! Le poste porte des Nerd Fonts installées ; les lire évite d'embarquer une
//! fonte par goût. Mais une police système peut disparaître, et le binaire doit
//! s'ouvrir quand même : IBM Plex Mono Nerd reste embarquée et sert de repli,
//! toujours.

use std::path::{Path, PathBuf};

use egui::Color32;

/// Les six couleurs de `docs/palette.svg`, une par rôle.
///
/// Les valeurs oklch qui les ont produites sont données en commentaire : ce
/// sont elles qui portent le raisonnement, l'hexadécimal n'en est que le rendu.
/// Clarté 0,64 partout sauf le jaune, à 0,80 — voir l'en-tête du module.
pub const VERT: Color32 = Color32::from_rgb(0x26, 0xa8, 0x39); // L .64 C .186 H 145
pub const JAUNE: Color32 = Color32::from_rgb(0xe1, 0xba, 0x30); // L .80 C .151 H  92
pub const ROUGE: Color32 = Color32::from_rgb(0xf7, 0x39, 0x32); // L .64 C .226 H  28
pub const BLEU: Color32 = Color32::from_rgb(0x24, 0x95, 0xd5); // L .64 C .135 H 240
pub const VIOLET: Color32 = Color32::from_rgb(0xad, 0x5c, 0xf6); // L .64 C .224 H 305
/// Deux teintes de plus, calculées par la MÊME méthode que les cinq ci-dessus
/// (clarté 0,64, chroma maximale atteignable dans le gamut sRGB) — et non
/// choisies à l'œil.
///
/// Elles existent parce que la barre d'onglets porte sept entrées quand la
/// palette n'offrait que cinq teintes utilisables : le jaune, à 1,75:1 sur fond
/// clair, ne peut pas dessiner une icône qu'on doit voir. Plutôt que de répéter
/// une couleur ou d'improviser, on complète la famille là où elle avait des
/// trous — le cyan entre le vert et le bleu, l'orange entre le rouge et le
/// jaune.
///
/// Contrastes mesurés contre les mêmes fonds que les autres :
///
/// ```text
///   CYAN   #00a0a6   clair 3,01   sombre 5,40
///   ORANGE #da6600   clair 3,36   sombre 4,82
/// ```
///
/// Elles se tiennent donc dans la fourchette de la famille (3,0 à 3,5 en clair,
/// 4,4 à 5,5 en sombre) et obéissent à la même règle : liserés, titres, icônes
/// et pastilles — jamais du corps de texte.
pub const CYAN: Color32 = Color32::from_rgb(0x00, 0xa0, 0xa6); // L .64 C .109 H 200
pub const ORANGE: Color32 = Color32::from_rgb(0xda, 0x66, 0x00); // L .64 C .169 H  50

/// Le gris du texte secondaire, en deux valeurs : c'est le seul rôle qui doit
/// rester lisible en corps de texte, donc le seul dédoublé par thème.
pub const GRIS: Color32 = Color32::from_rgb(0x56, 0x5f, 0x68); // L .48 C .018 H 250
pub const GRIS_CLAIR: Color32 = Color32::from_rgb(0x90, 0x99, 0xa3); // L .68 C .018 H 250

/// # La charte graphique de Mathis (2026-09-22)
///
/// Une palette de bleus remplace l'accent violet de Titan : le bleu porte
/// l'identité, le vert et le jaune ne portent que des états, et le rouge ne
/// signale que le courrier suspect (Spam, Junk, provenance en échec) et les
/// échecs. Référence : `projets/Mathis/charte-graphique.md` dans le vault, et le
/// design system « Mathis ». Chaque couleur a sa valeur claire et sa valeur
/// sombre ; contrastes mesurés contre `SURFACE` :
///
/// ```text
///   MARINE  clair 7,8   sombre 7,2      AZUR    clair 5,3   sombre 6,5
///   ENCRE   clair 16,2  sombre 15,4     DISCRET clair 6,3   sombre 7,4
///   ALERTE  clair 6,1   sombre 7,2      (sur ALERTE_FOND : 5,5 et 6,4)
/// ```
pub struct Teinte {
    pub clair: Color32,
    pub sombre: Color32,
}

impl Teinte {
    const fn new(clair: u32, sombre: u32) -> Self {
        Teinte { clair: hex(clair), sombre: hex(sombre) }
    }

    pub fn de(&self, sombre: bool) -> Color32 {
        if sombre { self.sombre } else { self.clair }
    }
}

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub const MARINE: Teinte = Teinte::new(0x1c4f8c, 0x6fa6e6);
pub const AZUR: Teinte = Teinte::new(0x2466c2, 0x5b9cf0);
pub const SUR_AZUR: Teinte = Teinte::new(0xffffff, 0x0b1f3a);
pub const CIEL: Teinte = Teinte::new(0x8dbdf2, 0x8dbdf2);
pub const BRUME: Teinte = Teinte::new(0xe7eff9, 0x152033);
pub const SURFACE: Teinte = Teinte::new(0xf6f9fd, 0x0d1522);
pub const ENCRE: Teinte = Teinte::new(0x0f1c2e, 0xe4ecf6);
pub const DISCRET: Teinte = Teinte::new(0x4d5e75, 0x95a6bc);
pub const TRAIT: Teinte = Teinte::new(0xd3deeb, 0x253247);
pub const ALERTE: Teinte = Teinte::new(0xb91c1c, 0xff7a70);
pub const ALERTE_FOND: Teinte = Teinte::new(0xfde8e7, 0x3a1416);
/// Fond de la fenêtre de rédaction : un bleu plus soutenu que
/// `SURFACE` et `BRUME`, pour qu'elle se détache de la boîte dessous ; liseré `AZUR`.
/// Contrastes mesurés : `ENCRE` 13,8 (clair) et 11,9 (sombre), `DISCRET` 5,3 et 5,7.
pub const REDACTION_FOND: Teinte = Teinte::new(0xdbe8f8, 0x182b47);

/// Rôle sémantique d'une couleur dans l'interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Tout va bien : module au vert, service connecté.
    Succes,
    /// À regarder : avertissement, seuil approché.
    Attention,
    /// Échec franc.
    Erreur,
    /// Texte rouge LISIBLE : dossiers Spam et Junk, provenance en échec,
    /// expéditeur bloqué. `Erreur` est trop clair pour du texte.
    Alerte,
    /// Information neutre, ligne de journal courante.
    Info,
    /// Ce qui doit attirer l'œil sans être une alerte : onglet actif, titre.
    Accent,
    /// Texte secondaire.
    Discret,
}

/// Couleur d'un rôle.
///
/// Les états (succès, attention, erreur) gardent une teinte commune aux deux
/// thèmes, à la clarté 0,64. Les rôles de la charte — marque, action, alerte,
/// texte discret — ont une valeur par thème : ils portent du texte.
pub fn couleur(role: Role, sombre: bool) -> Color32 {
    match (role, sombre) {
        (Role::Succes, _) => VERT,
        (Role::Attention, _) => JAUNE,
        (Role::Erreur, _) => ROUGE,
        (Role::Alerte, s) => ALERTE.de(s),
        (Role::Info, s) => MARINE.de(s),
        (Role::Accent, s) => AZUR.de(s),
        (Role::Discret, s) => DISCRET.de(s),
    }
}

/// Applique la palette aux éléments d'interface qu'egui colore lui-même.
///
/// Se limite aux surfaces qui portent du sens — sélection, liens, traits — et
/// laisse les fonds au thème d'egui : repeindre les fonds à la main
/// obligerait à gérer nous-mêmes le contraste du texte, que le thème calcule
/// déjà correctement.
pub fn appliquer_palette(ctx: &egui::Context) {
    // Les DEUX thèmes sont peints d'un coup, et pas seulement le thème courant :
    // egui garde un style par thème, et ne traiter que l'actif ferait perdre la
    // palette au premier basculement clair/sombre.
    for (theme, sombre) in [(egui::Theme::Dark, true), (egui::Theme::Light, false)] {
        let accent = couleur(Role::Accent, sombre);
        ctx.style_mut_of(theme, |style| {
            let v = &mut style.visuals;
            v.selection.bg_fill = accent.gamma_multiply(if sombre { 0.35 } else { 0.22 });
            v.selection.stroke.color = accent;
            v.hyperlink_color = accent;
            // Main au survol de tout ce qui se clique.
            v.interact_cursor = Some(egui::CursorIcon::PointingHand);
            v.widgets.hovered.bg_stroke.color = accent;
            v.widgets.active.bg_stroke.color = accent;
            // Les fonds de la charte : des neutres teintés de bleu. Le texte suit
            // (`ENCRE`), sinon egui garderait un gris calculé pour ses propres
            // fonds, dont le contraste n'a pas été mesuré sur ceux-ci.
            v.panel_fill = SURFACE.de(sombre);
            v.window_fill = SURFACE.de(sombre);
            v.faint_bg_color = BRUME.de(sombre);
            v.code_bg_color = BRUME.de(sombre);
            v.extreme_bg_color = if sombre { hex(0x09101a) } else { Color32::WHITE };
            v.override_text_color = Some(ENCRE.de(sombre));
            v.window_stroke.color = TRAIT.de(sombre);
            v.widgets.noninteractive.bg_stroke.color = TRAIT.de(sombre);
            v.widgets.noninteractive.bg_fill = SURFACE.de(sombre);
            v.widgets.inactive.weak_bg_fill = BRUME.de(sombre);
            v.widgets.inactive.bg_fill = BRUME.de(sombre);
            // Les libellés ne sont plus sélectionnables au curseur, et c'est un
            // choix d'affordance : egui affiche le curseur TEXTE au survol d'un
            // label sélectionnable, y compris quand ce label est en réalité un
            // bouton — le pointeur annonçait donc « on écrit ici » sur toute la
            // liste des messages. Ce qui se copie vraiment (le corps d'un
            // message) vit dans un champ de saisie, qui garde le sien.
            style.interaction.selectable_labels = false;
        });
    }
}

/// Encadré titré, posé sur un fond distinct de celui de la page.
///
/// # Pourquoi un fond dérivé et non une couleur de la palette
///
/// Les cinq teintes sont saturées : les employer en aplat derrière du texte
/// obligerait à recalculer la couleur du texte pour chaque fond, et à le refaire
/// à chaque bascule de thème. Le fond de carte est donc dérivé du fond de
/// panneau — éclairci sur un thème sombre, assombri sur un thème clair — et
/// c'est le liseré, lui, qui porte la couleur. La carte se distingue sans que le
/// contraste du texte ait à être repensé.
///
/// La `teinte` colore ce liseré : elle sert à distinguer deux cartes voisines
/// (les modules à tick des services event-driven, par exemple) sans changer leur
/// fond.
/// Un fond de surface, très légèrement teinté.
///
/// # Pourquoi si peu
///
/// La teinte sert à SÉPARER deux surfaces voisines, pas à les colorer : au-delà
/// de quelques pour cent, le fond entre en compétition avec le texte que le
/// thème écrit par-dessus, et il faudrait alors reprendre tous les contrastes de
/// lecture — ce que la palette a précisément été construite pour éviter. Le
/// mélange part donc du fond de panneau et n'emprunte qu'un huitième de la
/// teinte, un peu plus sur fond sombre où l'écart se voit moins.
pub fn fond_teinte(ui: &egui::Ui, teinte: Color32) -> Color32 {
    let sombre = ui.visuals().dark_mode;
    let base = ui.visuals().panel_fill;
    let neutre = if sombre {
        base.lerp_to_gamma(Color32::WHITE, 0.05)
    } else {
        base.lerp_to_gamma(Color32::BLACK, 0.035)
    };
    neutre.lerp_to_gamma(teinte, if sombre { 0.14 } else { 0.10 })
}

pub fn carte<R>(
    ui: &mut egui::Ui,
    titre: &str,
    teinte: Color32,
    contenu: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let sombre = ui.visuals().dark_mode;
    // Le fond emprunte désormais un peu de la teinte, là où il était neutre :
    // deux cartes voisines se distinguent d'un coup d'œil et non par la seule
    // épaisseur d'un liseré. La proportion reste faible — voir `fond_teinte` —
    // pour que le texte du thème continue de s'y lire sans réglage.
    let fond = fond_teinte(ui, teinte);

    egui::Frame::new()
        .fill(fond)
        .stroke(egui::Stroke::new(1.0, teinte.gamma_multiply(if sombre { 0.55 } else { 0.45 })))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            // Un titre vide ne réserve pas de ligne : la carte n'a alors que
            // son contenu à montrer.
            if !titre.is_empty() {
                ui.horizontal(|ui| {
                    // Le titre prend la teinte de la carte : c'est ce qui relie
                    // l'encadré à son liseré quand plusieurs se suivent.
                    ui.label(egui::RichText::new(titre).gras().color(teinte));
                });
                ui.add_space(6.0);
            }
            contenu(ui)
        })
        .inner
}

/// Famille egui du gras de la charte (Plex Sans 700).
const GRAS: &str = "gras";

/// IBM Plex, embarquée (licence OFL, `assets/fonts/OFL.txt`) : la charte en
/// fait la police de l'interface, et elle n'est installée sur aucun poste. Les
/// polices d'egui restent derrière, en repli, pour les symboles que Plex n'a
/// pas (★ ⚠ 📁 ⟳).
///
/// Le gras est une FAMILLE à part et non un attribut : egui ne synthétise pas
/// de graisse, `strong()` ne change que la couleur. D'où [`Gras::gras`].
pub fn installer_polices(ctx: &egui::Context) {
    use egui::{FontData, FontFamily, FontId, TextStyle};
    use std::sync::Arc;

    let mut f = egui::FontDefinitions::default();
    for (nom, octets) in [
        ("plex-sans", &include_bytes!("../../assets/fonts/IBMPlexSans-Regular.ttf")[..]),
        ("plex-sans-gras", &include_bytes!("../../assets/fonts/IBMPlexSans-Bold.ttf")[..]),
        ("plex-mono", &include_bytes!("../../assets/fonts/IBMPlexMono-Regular.ttf")[..]),
    ] {
        f.font_data.insert(nom.into(), Arc::new(FontData::from_static(octets)));
    }
    let repli_prop = f.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut gras = vec!["plex-sans-gras".to_string()];
    gras.extend(repli_prop.iter().cloned());
    f.families.entry(FontFamily::Proportional).or_default().insert(0, "plex-sans".into());
    f.families.entry(FontFamily::Monospace).or_default().insert(0, "plex-mono".into());
    f.families.insert(FontFamily::Name(GRAS.into()), gras);
    ctx.set_fonts(f);

    // Titres en gras (sujet du message, en-têtes de panneau).
    ctx.all_styles_mut(|style| {
        style.text_styles.insert(TextStyle::Heading, FontId::new(20.0, FontFamily::Name(GRAS.into())));
    });
}

/// La police grasse de la charte, pour un texte composé à la main (`LayoutJob`).
pub fn police_grasse(taille: f32) -> egui::FontId {
    egui::FontId::new(taille, egui::FontFamily::Name(GRAS.into()))
}

/// Un rond plein dans le fil du texte : dessiné, car « ● » manque aux
/// polices proportionnelles (Plex et les replis d'egui l'affichent en carré).
pub fn rond(ui: &mut egui::Ui, teinte: Color32) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 5.0, teinte);
    r
}

/// La pastille des non-lus, en aplat azur, dans le fil du texte (arbre,
/// tuiles, carte de compte). Rien sous 1.
pub fn badge(ui: &mut egui::Ui, n: u32, sombre: bool) {
    if n > 0 {
        ui.label(egui::RichText::new(format!(" {n} ")).small().gras().color(SUR_AZUR.de(sombre)).background_color(couleur(Role::Accent, sombre)));
    }
}

/// La même pastille posée sur le coin haut droit d'un bouton.
pub fn badge_sur(ui: &egui::Ui, bouton: egui::Rect, n: u32, sombre: bool) {
    if n == 0 {
        return;
    }
    let texte = if n > 999 { "999+".to_string() } else { n.to_string() };
    let galerie = ui.painter().layout_no_wrap(texte, police_grasse(10.0), SUR_AZUR.de(sombre));
    let taille = egui::vec2((galerie.size().x + 8.0).max(16.0), 16.0);
    let rect = egui::Rect::from_center_size(bouton.right_top() + egui::vec2(-2.0, 2.0), taille);
    ui.painter().rect_filled(rect, 8.0, couleur(Role::Accent, sombre));
    ui.painter().galley(rect.center() - galerie.size() / 2.0, galerie, SUR_AZUR.de(sombre));
}

/// Triangle de danger rouge en bas à gauche d'un avatar : compte qui ne se
/// connecte plus.
pub fn danger_sur(ui: &egui::Ui, bouton: egui::Rect, sombre: bool) {
    let base = bouton.left_bottom() + egui::vec2(-2.0, 2.0);
    triangle_danger(ui.painter(), base, 16.0, sombre);
}

/// Triangle de danger rouge à point d'exclamation blanc, posé par son coin
/// bas-gauche. Dessiné plutôt qu'en glyphe : il garde sa couleur pleine.
pub fn triangle_danger(peintre: &egui::Painter, bas_gauche: egui::Pos2, cote: f32, sombre: bool) {
    let h = cote * 0.87;
    let points = vec![bas_gauche, bas_gauche + egui::vec2(cote, 0.0), bas_gauche + egui::vec2(cote / 2.0, -h)];
    peintre.add(egui::Shape::convex_polygon(points, couleur(Role::Erreur, sombre), egui::Stroke::NONE));
    let centre = bas_gauche + egui::vec2(cote / 2.0, -h * 0.38);
    peintre.text(centre, egui::Align2::CENTER_CENTER, "!", police_grasse(cote * 0.6), Color32::WHITE);
}

/// Un message d'état (succès, attention, erreur, info) : coloré, et
/// sélectionnable pour être copié, alors que les libellés ne le sont pas
/// (cf. `selectable_labels`).
pub fn message(ui: &mut egui::Ui, role: Role, sombre: bool, texte: impl Into<egui::RichText>) -> egui::Response {
    ui.add(egui::Label::new(texte.into().color(couleur(role, sombre))).selectable(true))
}

/// Texte lisible sur un aplat : encre sur clair, blanc sur foncé.
pub fn texte_sur(fond: Color32) -> Color32 {
    let [r, g, b, _] = fond.to_array();
    if 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32 > 150.0 { hex(0x0f1c2e) } else { Color32::WHITE }
}

/// Le gras de la charte sur un texte : Plex Sans 700, en couleur forte.
pub trait Gras {
    fn gras(self) -> Self;
}

impl Gras for egui::RichText {
    fn gras(self) -> Self {
        self.strong().family(egui::FontFamily::Name(GRAS.into()))
    }
}

/// Une police utilisable, telle que la page Paramètres la propose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoliceDisponible {
    /// Nom affiché, tiré du nom de fichier.
    pub nom: String,
    /// `None` pour la police embarquée dans le binaire.
    pub chemin: Option<PathBuf>,
    /// Une variante grasse existe pour cette famille.
    pub grasse_disponible: bool,
}

/// Répertoires de polices interrogés, dans l'ordre.
///
/// Lus directement plutôt qu'en appelant `fc-list` : un sous-processus de plus
/// pour une information que trois `read_dir` donnent, et le binaire n'a alors
/// aucune dépendance à fontconfig.
fn repertoires_polices() -> Vec<PathBuf> {
    #[cfg(windows)]
    let dirs = {
        let windir = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let mut d = vec![windir.join("Fonts")];
        if let Some(local) = dirs::data_local_dir() {
            d.push(local.join(r"Microsoft\Windows\Fonts"));
        }
        d
    };
    #[cfg(target_os = "macos")]
    let dirs = {
        let mut d = vec![PathBuf::from("/System/Library/Fonts"), PathBuf::from("/Library/Fonts")];
        if let Some(home) = dirs::home_dir() {
            d.push(home.join("Library/Fonts"));
        }
        d
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let dirs = {
        let mut d = vec![PathBuf::from("/usr/share/fonts"), PathBuf::from("/usr/local/share/fonts")];
        if let Some(home) = dirs::home_dir() {
            d.push(home.join(".local/share/fonts"));
            d.push(home.join(".fonts"));
        }
        d
    };
    dirs
}

/// Nom lisible tiré d'un nom de fichier de police.
///
/// `FantasqueSansMNerdFontMono-Regular.ttf` → `FantasqueSansMNerdFontMono`. On
/// ne cherche pas à décoder la table `name` du TTF : le nom de fichier suffit à
/// choisir dans une liste, et le lire coûterait un parseur.
fn nom_famille(fichier: &str) -> String {
    fichier
        .rsplit_once('.')
        .map(|(base, _)| base)
        .unwrap_or(fichier)
        .split('-')
        .next()
        .unwrap_or(fichier)
        .to_string()
}

/// `true` si le nom de fichier désigne une variante grasse.
fn est_grasse(fichier: &str) -> bool {
    let f = fichier.to_ascii_lowercase();
    // `bolditalic` exclu : une italique grasse n'est pas ce qu'on veut pour du
    // texte courant.
    f.contains("-bold.") || f.contains("bold.tt") && !f.contains("italic")
}

/// Recense les polices à chasse fixe utilisables sur ce poste.
///
/// Le filtre porte sur le nom de fichier — `mono`, `nerd`, `plex`, `code` — et
/// c'est volontairement grossier : proposer les 900 fichiers de
/// `/usr/share/fonts` rendrait la liste inutilisable, et une famille manquante
/// se rattrape en la nommant à la main dans `ui.json`.
pub fn polices_disponibles() -> Vec<PoliceDisponible> {
    let mut trouvees: std::collections::BTreeMap<String, (Option<PathBuf>, bool)> =
        std::collections::BTreeMap::new();

    for dir in repertoires_polices() {
        let Ok(entrees) = std::fs::read_dir(&dir) else { continue };
        for entree in entrees.flatten() {
            let chemin = entree.path();
            // Un seul niveau de sous-dossier : les distributions rangent les
            // polices dans `TTF/`, `OTF/`, `noto/`… mais pas plus profond.
            let fichiers: Vec<PathBuf> = if chemin.is_dir() {
                std::fs::read_dir(&chemin)
                    .map(|it| it.flatten().map(|e| e.path()).collect())
                    .unwrap_or_default()
            } else {
                vec![chemin]
            };
            for f in fichiers {
                let Some(nom_fichier) = f.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let bas = nom_fichier.to_ascii_lowercase();
                if !(bas.ends_with(".ttf") || bas.ends_with(".otf")) {
                    continue;
                }
                if !(bas.contains("mono") || bas.contains("nerd") || bas.contains("plex")) {
                    continue;
                }
                let famille = nom_famille(nom_fichier);
                let entree = trouvees.entry(famille).or_insert((None, false));
                if est_grasse(nom_fichier) {
                    entree.1 = true;
                } else if entree.0.is_none() {
                    entree.0 = Some(f.clone());
                }
            }
        }
    }

    let mut out = vec![PoliceDisponible {
        nom: "IBM Plex Mono Nerd (embarquée)".to_string(),
        chemin: None,
        // Les DEUX variantes sont embarquées : la case « grasse » a un effet
        // même sans police système installée.
        grasse_disponible: true,
    }];
    out.extend(
        trouvees
            .into_iter()
            .filter_map(|(nom, (chemin, grasse))| {
                chemin.map(|c| PoliceDisponible {
                    nom,
                    chemin: Some(c),
                    grasse_disponible: grasse,
                })
            }),
    );
    out
}

/// Chemin de la variante grasse d'un fichier de police, si elle existe.
pub fn variante_grasse(chemin: &Path) -> Option<PathBuf> {
    let nom = chemin.file_name()?.to_str()?;
    let (base, ext) = nom.rsplit_once('.')?;
    let racine = base.split('-').next()?;
    let candidat = chemin.with_file_name(format!("{racine}-Bold.{ext}"));
    candidat.exists().then_some(candidat)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chaque_role_a_une_couleur_dans_les_deux_themes() {
        for role in [
            Role::Succes,
            Role::Attention,
            Role::Erreur,
            Role::Info,
            Role::Accent,
            Role::Discret,
        ] {
            for sombre in [true, false] {
                let c = couleur(role, sombre);
                assert_ne!(c, Color32::TRANSPARENT, "{role:?}/{sombre}");
            }
        }
    }

    /// Ce que la refonte de la palette devait régler : succès et information
    /// portaient LA MÊME couleur, faute de vert dans les cinq teintes d'origine.
    /// Un module au vert était donc indistinguable d'une ligne de journal.
    #[test]
    fn chaque_role_de_signal_a_sa_propre_couleur() {
        let signaux = [Role::Succes, Role::Attention, Role::Erreur, Role::Info, Role::Accent];
        for sombre in [true, false] {
            let mut vues: Vec<Color32> = Vec::new();
            for role in signaux {
                let c = couleur(role, sombre);
                assert!(!vues.contains(&c), "{role:?} reprend une couleur déjà employée");
                vues.push(c);
            }
        }
        assert_eq!(couleur(Role::Succes, true), VERT);
        assert_eq!(couleur(Role::Succes, false), VERT);
    }

    /// Le gris est le SEUL rôle dédoublé, et c'est délibéré : il porte du corps
    /// de texte, donc il lui faut un vrai contraste des deux côtés, là où les
    /// teintes de signal ne colorent que des liserés et des pastilles.
    #[test]
    fn seuls_les_etats_gardent_une_teinte_commune() {
        // Succès, attention, erreur : une teinte pour les deux thèmes. Les rôles
        // de la charte portent du texte, donc ont une valeur par thème.
        for role in [Role::Succes, Role::Attention, Role::Erreur] {
            assert_eq!(couleur(role, true), couleur(role, false), "{role:?}");
        }
        for role in [Role::Info, Role::Accent, Role::Alerte, Role::Discret] {
            assert_ne!(couleur(role, true), couleur(role, false), "{role:?}");
        }
    }

    /// Les valeurs annoncées en tête de module doivent être celles que le code
    /// peint : un commentaire de palette qui dérive est pire que pas de
    /// commentaire, puisqu'on s'y fie pour juger d'un contraste.
    #[test]
    fn les_teintes_valent_ce_que_l_entete_annonce() {
        for (attendu, obtenue) in [
            ("#26a839", VERT),
            ("#e1ba30", JAUNE),
            ("#f73932", ROUGE),
            ("#2495d5", BLEU),
            ("#ad5cf6", VIOLET),
            ("#565f68", GRIS),
            ("#9099a3", GRIS_CLAIR),
            ("#00a0a6", CYAN),
            ("#da6600", ORANGE),
        ] {
            let [r, v, b, _] = obtenue.to_array();
            assert_eq!(format!("#{r:02x}{v:02x}{b:02x}"), attendu);
        }
    }

    #[test]
    fn le_nom_de_famille_retire_la_variante_et_l_extension() {
        assert_eq!(nom_famille("FantasqueSansMNerdFontMono-Regular.ttf"), "FantasqueSansMNerdFontMono");
        assert_eq!(nom_famille("BlexMonoNerdFontMono-Bold.ttf"), "BlexMonoNerdFontMono");
        assert_eq!(nom_famille("DejaVuSansMono.ttf"), "DejaVuSansMono");
    }

    #[test]
    fn les_variantes_grasses_sont_reconnues_sauf_l_italique() {
        assert!(est_grasse("FantasqueSansMNerdFontMono-Bold.ttf"));
        assert!(!est_grasse("FantasqueSansMNerdFontMono-Regular.ttf"));
        assert!(!est_grasse("FantasqueSansMNerdFontMono-BoldItalic.ttf"));
    }

    /// La liste porte toujours l'embarquée en premier : c'est le seul choix qui
    /// ne peut pas disparaître du système.
    #[test]
    fn la_police_embarquee_ouvre_toujours_la_liste() {
        let liste = polices_disponibles();
        assert!(!liste.is_empty());
        assert!(liste[0].chemin.is_none());
        assert!(liste[0].nom.contains("embarquée"));
        // Elle porte sa variante grasse, sinon la case du formulaire serait
        // inerte sur le choix par défaut — le défaut constaté le 29/08.
        assert!(liste[0].grasse_disponible);
    }
}

#[cfg(test)]
mod tests_teintes_barre {
    use super::*;

    /// Contraste WCAG d'une couleur opaque sur un fond opaque.
    fn contraste(a: Color32, b: Color32) -> f32 {
        let luminance = |c: Color32| {
            let canal = |v: u8| {
                let v = v as f32 / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * canal(c.r()) + 0.7152 * canal(c.g()) + 0.0722 * canal(c.b())
        };
        let (x, y) = (luminance(a) + 0.05, luminance(b) + 0.05);
        if x > y { x / y } else { y / x }
    }

    /// Les fonds réels d'egui, ceux contre lesquels l'en-tête de module chiffre
    /// tous les contrastes de la palette.
    const CLAIR: Color32 = Color32::from_rgb(248, 248, 248);
    const SOMBRE: Color32 = Color32::from_rgb(27, 27, 27);

    /// Les deux teintes ajoutées pour la barre d'onglets doivent tenir dans la
    /// fourchette de la famille, des DEUX côtés. Le seuil de 2,9 est celui du
    /// vert, la teinte la plus faible de la palette d'origine sur fond clair :
    /// on ne descend pas en dessous de ce qui existait déjà.
    #[test]
    fn les_teintes_ajoutees_tiennent_sur_les_deux_fonds() {
        for (nom, teinte) in [("cyan", CYAN), ("orange", ORANGE)] {
            let clair = contraste(teinte, CLAIR);
            let sombre = contraste(teinte, SOMBRE);
            assert!(clair >= 2.9, "{nom} : {clair:.2} sur fond clair");
            assert!(sombre >= 4.4, "{nom} : {sombre:.2} sur fond sombre");
        }
    }

    /// Le jaune est justement celui qu'on n'emploie PAS dans la barre : ce test
    /// dit pourquoi, et se cassera le jour où quelqu'un voudra l'y mettre.
    #[test]
    fn le_jaune_ne_peut_pas_dessiner_une_icone_sur_fond_clair() {
        assert!(
            contraste(JAUNE, CLAIR) < 2.0,
            "si le jaune passait, la règle qui l'écarte de la barre n'aurait plus lieu d'être"
        );
    }

    /// Un fond de surface reste un FOND : s'il s'écartait trop du fond de page,
    /// il faudrait reprendre le contraste du texte que le thème écrit dessus.
    #[test]
    fn un_fond_teinte_reste_proche_du_fond_de_page() {
        for sombre in [true, false] {
            let page = if sombre { SOMBRE } else { CLAIR };
            for teinte in [VERT, ROUGE, BLEU, VIOLET, CYAN, ORANGE] {
                let neutre = if sombre {
                    page.lerp_to_gamma(Color32::WHITE, 0.05)
                } else {
                    page.lerp_to_gamma(Color32::BLACK, 0.035)
                };
                let fond = neutre.lerp_to_gamma(teinte, if sombre { 0.14 } else { 0.10 });
                let ecart = contraste(fond, page);
                assert!(
                    ecart < 1.6,
                    "fond teinté trop éloigné du fond de page ({ecart:.2}) — le texte du thème n'y est plus garanti"
                );
            }
        }
    }
}

/// Le bouton de fermeture de la charte : un « × » sans cadre, « Fermer » au survol.
pub fn bouton_fermer(ui: &mut egui::Ui) -> egui::Response {
    ui.add(egui::Button::new(egui::RichText::new("×").size(22.0)).frame(false)).on_hover_text("Fermer")
}
