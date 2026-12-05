//! Lecture du HTML des mails : d'abord en blocs, puis en texte ou à l'écran.
//!
//! # Pourquoi un analyseur ici et pas une bibliothèque
//!
//! Le module `mail_watch` portait déjà un dé-baliseur, écrit pour archiver le
//! corps d'une alerte dans une tâche. Afficher ce même corps dans la fenêtre
//! demande davantage : savoir qu'un fragment est un titre, une cellule ou un
//! lien, ce qu'une chaîne aplatie ne dit plus. Plutôt que de poser un SECOND
//! analyseur à côté du premier, celui-ci produit des blocs et le dé-balisage
//! devient une de ses sorties — [`en_texte`]. Une pièce au lieu de deux, et les
//! tests du dé-balisage protègent désormais aussi le rendu.
//!
//! Un vrai moteur HTML (html5ever et consorts) serait plus complet, mais rendre
//! du HTML de courrier ne demande pas un moteur : les messages qu'on lit ici
//! sont des rapports et des notifications, pas des pages web.

/// Un morceau de texte et la façon dont il se lit.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fragment {
    pub texte: String,
    pub gras: bool,
    pub italique: bool,
    /// Cible du lien qui enveloppe ce fragment, le cas échéant.
    pub lien: Option<String>,
    /// Une image à cette place (jamais un traceur : ceux-là sont écartés).
    pub image: Option<Image>,
    /// Couleur du texte, lue dans un `style="color:…"` ou un `<font color>`.
    pub couleur: Option<[u8; 3]>,
    /// Fond lu dans un `style="background(-color):…"` : un lien à fond devient
    /// un bouton coloré (motif « bouton » des mails).
    pub fond: Option<[u8; 3]>,
}

/// Une image du message : distante (`https://…`) ou jointe (`cid:…`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Image {
    pub src: String,
    pub alt: String,
    pub largeur: Option<u32>,
    pub hauteur: Option<u32>,
}

impl Fragment {
    fn est_vide(&self) -> bool {
        self.image.is_none() && self.texte.trim().is_empty()
    }

    /// Le saut de ligne posé dans une cellule par un `<p>`, un `<div>`, un `<br>`.
    fn est_saut(&self) -> bool {
        self.image.is_none() && self.texte == "\n"
    }
}

/// Ce qu'on sait afficher d'un message HTML.
///
/// Volontairement plat et court : ce sont les formes qu'on rencontre vraiment
/// dans un rapport de migration ou une notification, pas une modélisation du
/// HTML.
#[derive(Debug, Clone, PartialEq)]
pub enum Bloc {
    /// Niveau 1 à 6, tel que le HTML le donne.
    Titre(u8, Vec<Fragment>),
    Paragraphe(Vec<Fragment>),
    /// Une entrée de liste, puce comprise à l'affichage.
    Item(Vec<Fragment>),
    /// Lignes de cellules. La première ligne est l'en-tête si elle venait de
    /// `<th>`.
    Tableau {
        entete: bool,
        lignes: Vec<Vec<Vec<Fragment>>>,
    },
    Regle,
}

/// Balises dont l'ouverture termine le bloc courant.
const BLOCS: &[&str] = &[
    "p", "div", "br", "li", "h1", "h2", "h3", "h4", "h5", "h6", "tr", "table", "thead", "tbody",
    "ul", "ol", "hr", "blockquote", "pre",
];

/// Analyse un corps HTML en blocs affichables.
///
/// Tolérant par construction : une balise inconnue est ignorée, une balise non
/// fermée ne fait pas perdre la suite du message. Un mail mal formé doit
/// s'afficher de travers, jamais disparaître.
pub fn analyser(html: &str) -> Vec<Bloc> {
    analyser_rendu(html).0
}

/// Les blocs, et les domaines des traceurs écartés en chemin.
pub fn analyser_rendu(html: &str) -> (Vec<Bloc>, Vec<String>) {
    let mut a = Analyseur::default();
    let mut rest = html;
    // Élément masqué en cours : son nom et la profondeur de ses homonymes
    // imbriqués. Rien de ce qu'il contient n'est rendu.
    let mut cache: Option<(String, u32)> = None;

    while let Some(open) = rest.find('<') {
        if cache.is_none() {
            a.texte(&rest[..open]);
        }
        rest = &rest[open..];
        // Un commentaire va jusqu'à `-->`, pas au premier `>` : les blocs
        // Outlook `<!--[if mso]><xml>…<o:PixelsPerInch>96…<![endif]-->`
        // affichaient sinon leur contenu en tête du message.
        if let Some(apres) = rest.strip_prefix("<!--") {
            rest = apres.find("-->").map_or("", |i| &apres[i + 3..]);
            continue;
        }
        let Some(close) = rest.find('>') else {
            // `<` orphelin : c'est du texte, pas une balise.
            a.texte(rest);
            rest = "";
            break;
        };
        let brut = &rest[1..close];
        let tag = brut.trim().to_lowercase();
        rest = &rest[close + 1..];

        let fermante = tag.starts_with('/');
        let nom = tag
            .trim_start_matches('/')
            .split([' ', '\t', '\n', '/'])
            .next()
            .unwrap_or_default()
            .to_string();

        // Un `<script>`/`<style>` emporte son contenu : le rendre afficherait
        // des règles CSS au milieu du message.
        if matches!(nom.as_str(), "script" | "style") && !fermante {
            rest = apres_fermeture(rest, &nom);
            continue;
        }

        if let Some((n, profondeur)) = cache.as_mut() {
            if nom == *n && !VIDES.contains(&nom.as_str()) {
                if fermante {
                    *profondeur -= 1;
                    if *profondeur == 0 {
                        cache = None;
                    }
                } else if !tag.ends_with('/') {
                    *profondeur += 1;
                }
            }
            continue;
        }
        if !fermante && masque(&tag) {
            // Une image cachée ne sert qu'à signaler la lecture.
            if nom == "img" {
                if let Some(src) = attribut(brut, "src") {
                    a.traceurs.push(crate::securite::domaine_image(&src));
                }
            }
            if !VIDES.contains(&nom.as_str()) && !tag.ends_with('/') {
                cache = Some((nom, 1));
            }
            continue;
        }

        a.balise(&nom, fermante, brut);
    }
    if cache.is_none() {
        a.texte(rest);
    }
    let traceurs = std::mem::take(&mut a.traceurs);
    let mut blocs = a.terminer();
    blocs.iter_mut().for_each(lier_bloc);
    (blocs, traceurs)
}

/// Un corps en texte brut, en blocs : un paragraphe par ligne, adresses
/// cliquables — pour le rendre comme un HTML.
pub fn depuis_texte(texte: &str) -> Vec<Bloc> {
    let mut blocs: Vec<Bloc> = texte.lines().map(|l| Bloc::Paragraphe(vec![Fragment { texte: l.to_string(), ..Default::default() }])).collect();
    blocs.iter_mut().for_each(lier_bloc);
    blocs
}

fn lier_bloc(b: &mut Bloc) {
    match b {
        Bloc::Titre(_, f) | Bloc::Paragraphe(f) | Bloc::Item(f) => *f = lier_urls(std::mem::take(f)),
        Bloc::Tableau { lignes, .. } => lignes.iter_mut().flatten().for_each(|f| *f = lier_urls(std::mem::take(f))),
        Bloc::Regle => {}
    }
}

/// Les adresses `http(s)://` écrites en clair, sans `<a>`, deviennent des
/// liens : un fragment par adresse, le reste du texte gardé tel quel.
pub fn lier_urls(fragments: Vec<Fragment>) -> Vec<Fragment> {
    let mut sortie = Vec::with_capacity(fragments.len());
    for f in fragments {
        if f.lien.is_some() || f.image.is_some() || !f.texte.contains("http") {
            sortie.push(f);
            continue;
        }
        let mut reste = f.texte.as_str();
        while let Some(i) = reste.find("https://").into_iter().chain(reste.find("http://")).min() {
            let fin = reste[i..].find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '«' | '»')).map_or(reste.len(), |n| i + n);
            // La ponctuation qui clôt une phrase n'est pas de l'adresse.
            let url = reste[i..fin].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']']);
            let fin = i + url.len();
            if url.len() <= "https://".len() {
                sortie.push(Fragment { texte: reste[..fin].to_string(), ..f.clone() });
                reste = &reste[fin..];
                continue;
            }
            if i > 0 {
                sortie.push(Fragment { texte: reste[..i].to_string(), ..f.clone() });
            }
            sortie.push(Fragment { texte: url.to_string(), lien: Some(url.to_string()), ..f.clone() });
            reste = &reste[fin..];
        }
        if !reste.is_empty() {
            sortie.push(Fragment { texte: reste.to_string(), ..f });
        }
    }
    sortie
}

/// Les adresses des images d'un corps analysé, sans doublon, dans l'ordre.
pub fn images(blocs: &[Bloc]) -> Vec<String> {
    let mut vues: Vec<String> = Vec::new();
    let mut voir = |frs: &[Fragment]| {
        for f in frs {
            if let Some(i) = &f.image {
                if !vues.contains(&i.src) {
                    vues.push(i.src.clone());
                }
            }
        }
    };
    for b in blocs {
        match b {
            Bloc::Titre(_, frs) | Bloc::Paragraphe(frs) | Bloc::Item(frs) => voir(frs),
            Bloc::Tableau { lignes, .. } => lignes.iter().flatten().for_each(|c| voir(c)),
            Bloc::Regle => {}
        }
    }
    vues
}

/// Le HTML rendu en texte seul, tel que l'archivage d'une tâche le veut.
///
/// Les cellules d'une même ligne sont jointes par ` | `, forme retenue à
/// l'origine parce qu'elle garde le tableau lisible dans un champ de texte.
pub fn en_texte(html: &str) -> String {
    let plat = |frs: &[Fragment]| -> String {
        frs.iter().map(|f| f.texte.as_str()).collect::<String>()
    };
    let mut lignes: Vec<String> = Vec::new();
    for bloc in analyser(html) {
        match bloc {
            Bloc::Titre(_, f) | Bloc::Paragraphe(f) | Bloc::Item(f) => lignes.push(plat(&f)),
            Bloc::Tableau { lignes: ls, .. } => {
                for l in ls {
                    lignes.push(
                        l.iter()
                            .map(|c| plat(c).trim().to_string())
                            .collect::<Vec<_>>()
                            .join(" | "),
                    );
                }
            }
            Bloc::Regle => lignes.push(String::new()),
        }
    }
    lignes.join("\n").trim().to_string()
}

/// Le contenu après la fermeture de `nom`, ou rien si elle manque.
fn apres_fermeture<'a>(rest: &'a str, nom: &str) -> &'a str {
    let fin = format!("</{nom}");
    match rest.to_lowercase().find(&fin) {
        Some(i) => match rest[i..].find('>') {
            Some(gt) => &rest[i + gt + 1..],
            None => "",
        },
        None => "",
    }
}

/// État de l'analyse : le bloc en cours de constitution, et les styles ouverts.
#[derive(Default)]
struct Analyseur {
    blocs: Vec<Bloc>,
    /// Fragments du bloc courant, hors tableau.
    courant: Vec<Fragment>,
    /// Nature du bloc courant : `Some(n)` pour un titre de niveau n, `None`
    /// pour un paragraphe.
    titre: Option<u8>,
    liste: bool,
    gras: u32,
    italique: u32,
    lien: Option<String>,
    /// Couleur de texte et fond ouverts (span, font, a, td).
    couleur: Option<[u8; 3]>,
    fond: Option<[u8; 3]>,
    /// États `(couleur, fond)` empilés par `span`/`font`/`a`/`td`, restitués à
    /// la fermeture : les styles s'imbriquent sans fuir sur la suite.
    pile: Vec<(Option<[u8; 3]>, Option<[u8; 3]>)>,
    /// Tableau en cours : lignes déjà closes, ligne en cours, et si la première
    /// ligne venait de `<th>`.
    table: Option<Table>,
    /// Domaines des images espions écartées (pixels, balises de lecture).
    traceurs: Vec<String>,
}

#[derive(Default)]
struct Table {
    lignes: Vec<Vec<Vec<Fragment>>>,
    ligne: Vec<Vec<Fragment>>,
    cellule: Vec<Fragment>,
    entete: bool,
}

impl Analyseur {
    fn texte(&mut self, brut: &str) {
        if brut.is_empty() {
            return;
        }
        let decode = decode_entites(brut);
        // Les retours à la ligne du source HTML ne sont pas des retours à la
        // ligne du message : c'est l'indentation du gabarit.
        let texte = espaces_reduits(&decode);
        if texte.trim().is_empty() && !texte.is_empty() {
            // Un blanc pur ne crée pas de fragment, mais sépare deux mots
            // collés par une balise (`<b>a</b> b`).
            if let Some(dernier) = self.cible().last_mut() {
                if !dernier.texte.ends_with(' ') && !dernier.est_saut() {
                    dernier.texte.push(' ');
                }
            }
            return;
        }
        let f = Fragment {
            texte,
            gras: self.gras > 0,
            italique: self.italique > 0,
            lien: self.lien.clone(),
            image: None,
            couleur: self.couleur,
            fond: self.lien.as_ref().and(self.fond),
        };
        self.cible().push(f);
    }

    /// Là où atterrissent les fragments : la cellule courante s'il y a un
    /// tableau ouvert, le bloc courant sinon.
    fn cible(&mut self) -> &mut Vec<Fragment> {
        match self.table.as_mut() {
            Some(t) => &mut t.cellule,
            None => &mut self.courant,
        }
    }

    fn balise(&mut self, nom: &str, fermante: bool, brut: &str) {
        match nom {
            "b" | "strong" => compte(&mut self.gras, fermante),
            "i" | "em" => compte(&mut self.italique, fermante),
            "img" if !fermante => {
                let Some(src) = attribut(brut, "src") else { return };
                let taille = |nom: &str| {
                    attribut(brut, nom).and_then(|v| v.trim_end_matches("px").trim().parse::<u32>().ok()).or_else(|| {
                        let style = attribut(brut, "style")?.replace(' ', "").to_lowercase();
                        let i = style.find(&format!("{nom}:"))? + nom.len() + 1;
                        style[i..].split(['p', ';']).next()?.parse::<u32>().ok()
                    })
                };
                let (largeur, hauteur) = (taille("width"), taille("height"));
                if crate::securite::est_traceur(&src, largeur, hauteur) {
                    self.traceurs.push(crate::securite::domaine_image(&src));
                    return;
                }
                let alt = attribut(brut, "alt").unwrap_or_default();
                let f = Fragment { lien: self.lien.clone(), image: Some(Image { src, alt, largeur, hauteur }), ..Default::default() };
                self.cible().push(f);
            }
            "a" => {
                if fermante {
                    self.lien = None;
                    self.fermer_style();
                } else {
                    self.lien = attribut(brut, "href");
                    self.ouvrir_style(brut, false);
                }
            }
            "span" | "font" => {
                if fermante {
                    self.fermer_style();
                } else if !brut.trim_end().ends_with('/') {
                    self.ouvrir_style(brut, nom == "font");
                }
            }
            "table" => {
                if fermante {
                    self.fermer_table();
                } else {
                    // Un tableau imbriqué ne rouvre rien : les gabarits de mail
                    // empilent les `<table>` pour la mise en page, et les
                    // suivre produirait des grilles dans des grilles.
                    if self.table.is_none() {
                        self.fermer_bloc();
                        self.table = Some(Table::default());
                    }
                }
            }
            "tr" if !fermante => self.fin_ligne(),
            "td" | "th" => {
                if fermante {
                    self.fin_cellule();
                } else if nom == "th" {
                    if let Some(t) = self.table.as_mut() {
                        if t.lignes.is_empty() {
                            t.entete = true;
                        }
                    }
                }
            }
            "hr" if !fermante => {
                self.fermer_bloc();
                self.blocs.push(Bloc::Regle);
            }
            "li" if !fermante => {
                self.fermer_bloc();
                self.liste = true;
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" if !fermante => {
                self.fermer_bloc();
                self.titre = nom[1..].parse::<u8>().ok();
            }
            _ if !fermante && BLOCS.contains(&nom) => self.fermer_bloc(),
            _ => {}
        }
    }

    /// Ouvre un élément stylé (span, font, a) : empile l'état courant, puis
    /// applique sa couleur de texte et son fond s'il en déclare.
    fn ouvrir_style(&mut self, brut: &str, est_font: bool) {
        self.pile.push((self.couleur, self.fond));
        if let Some(style) = attribut(brut, "style") {
            if let Some(c) = valeur_style(&style, "color").as_deref().and_then(couleur_css) {
                self.couleur = Some(c);
            }
            let fond = valeur_style(&style, "background-color").or_else(|| valeur_style(&style, "background"));
            if let Some(c) = fond.as_deref().and_then(couleur_css) {
                self.fond = Some(c);
            }
        }
        if est_font {
            if let Some(c) = attribut(brut, "color").as_deref().and_then(couleur_css) {
                self.couleur = Some(c);
            }
        }
    }

    /// Ferme le dernier élément stylé : restitue couleur et fond d'avant.
    fn fermer_style(&mut self) {
        if let Some((couleur, fond)) = self.pile.pop() {
            self.couleur = couleur;
            self.fond = fond;
        }
    }

    fn fin_cellule(&mut self) {
        if let Some(t) = self.table.as_mut() {
            while t.cellule.last().is_some_and(Fragment::est_saut) {
                t.cellule.pop();
            }
            let cellule = std::mem::take(&mut t.cellule);
            t.ligne.push(cellule);
        }
    }

    fn fin_ligne(&mut self) {
        if let Some(t) = self.table.as_mut() {
            if !t.cellule.is_empty() {
                let c = std::mem::take(&mut t.cellule);
                t.ligne.push(c);
            }
            if !t.ligne.is_empty() {
                let l = std::mem::take(&mut t.ligne);
                t.lignes.push(l);
            }
        }
    }

    fn fermer_table(&mut self) {
        self.fin_ligne();
        let Some(t) = self.table.take() else {
            return;
        };
        if t.lignes.is_empty() {
            return;
        }
        // UNE SEULE COLONNE UTILE : ce n'est pas un tableau de données, c'est un
        // gabarit de mise en page — les mails en sont pleins. Le rendre en
        // grille dessinerait une colonne de bordures autour du message entier,
        // et couperait à droite des cellules qui ne passent pas à la ligne ; on
        // le rend donc en paragraphes. Les cellules VIDES ne comptent pas : les
        // gabarits en posent pour l'espacement (mail Meta du 2026-09-17 : trois
        // lignes de deux cellules vides suffisaient à en faire une « grille »).
        let utiles = |l: &Vec<Vec<Fragment>>| l.iter().filter(|c| !c.iter().all(Fragment::est_vide)).count();
        if t.lignes.iter().all(|l| utiles(l) <= 1) {
            // Les sauts de la cellule redeviennent des paragraphes.
            for l in t.lignes {
                for c in l {
                    for p in c.split(Fragment::est_saut) {
                        if !p.iter().all(Fragment::est_vide) {
                            self.blocs.push(Bloc::Paragraphe(p.to_vec()));
                        }
                    }
                }
            }
            return;
        }
        self.blocs.push(Bloc::Tableau {
            entete: t.entete,
            lignes: t.lignes,
        });
    }

    fn fermer_bloc(&mut self) {
        if let Some(t) = self.table.as_mut() {
            // Dans un tableau, un `<p>`, un `<div>` ou un `<br>` ne ferme pas la
            // cellule, mais y passe à la ligne : sans ce saut, tous les
            // paragraphes d'un mail mis en page par tableau se collaient en un
            // seul (mail « Mon Attachée de Presse » du 24/09).
            if t.cellule.last().is_some_and(|f| !f.est_saut()) {
                t.cellule.push(Fragment { texte: "\n".into(), ..Default::default() });
            }
            return;
        }
        let frs = std::mem::take(&mut self.courant);
        let titre = self.titre.take();
        let liste = std::mem::take(&mut self.liste);
        if frs.iter().all(Fragment::est_vide) {
            return;
        }
        self.blocs.push(match (titre, liste) {
            (Some(n), _) => Bloc::Titre(n, frs),
            (None, true) => Bloc::Item(frs),
            (None, false) => Bloc::Paragraphe(frs),
        });
    }

    fn terminer(mut self) -> Vec<Bloc> {
        // Un message qui s'arrête sans fermer ses balises garde quand même son
        // dernier bloc et son dernier tableau.
        self.fermer_table();
        self.fermer_bloc();
        self.blocs
    }
}

fn compte(n: &mut u32, fermante: bool) {
    if fermante {
        *n = n.saturating_sub(1);
    } else {
        *n += 1;
    }
}

/// Valeur d'un attribut dans le contenu brut d'une balise.
fn attribut(brut: &str, nom: &str) -> Option<String> {
    let bas = brut.to_lowercase();
    let i = bas.find(&format!("{nom}="))? + nom.len() + 1;
    let reste = &brut[i..];
    let delim = reste.chars().next()?;
    let valeur = if delim == '"' || delim == '\'' {
        reste[1..].split(delim).next()?
    } else {
        reste.split([' ', '\t', '\n', '>']).next()?
    };
    let valeur = decode_entites(valeur);
    (!valeur.is_empty()).then_some(valeur)
}

/// Valeur d'une propriété CSS dans un `style="…"`, au bord d'un `;` (pour que
/// `color` ne morde pas dans `background-color`). Espaces retirés, minuscules.
fn valeur_style(style: &str, prop: &str) -> Option<String> {
    let s: String = style.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
    let motif = format!("{prop}:");
    let pos = if s.starts_with(&motif) { 0 } else { s.find(&format!(";{motif}")).map(|i| i + 1)? };
    let v = s[pos + motif.len()..].split(';').next()?;
    (!v.is_empty()).then(|| v.to_string())
}

/// Une couleur CSS en RVB : `#abc`, `#aabbcc`, `rgb(…)`/`rgba(…)`, ou un des
/// quelques noms courants. `None` si on ne sait pas la lire.
fn couleur_css(v: &str) -> Option<[u8; 3]> {
    let v = v.trim().to_lowercase();
    if let Some(h) = v.strip_prefix('#') {
        let h: String = h.chars().take_while(char::is_ascii_hexdigit).collect();
        return hex_rvb(&h);
    }
    if let Some(inner) = v.strip_prefix("rgb(").or_else(|| v.strip_prefix("rgba(")).and_then(|s| s.strip_suffix(')')) {
        let n: Vec<u8> = inner.split(',').take(3).filter_map(|x| x.trim().parse::<f32>().ok()).map(|x| x.clamp(0.0, 255.0) as u8).collect();
        if n.len() == 3 {
            return Some([n[0], n[1], n[2]]);
        }
    }
    match v.as_str() {
        "white" => Some([255, 255, 255]),
        "black" => Some([0, 0, 0]),
        "red" => Some([220, 38, 38]),
        "green" => Some([22, 122, 52]),
        "blue" => Some([30, 91, 184]),
        _ => None,
    }
}

fn hex_rvb(h: &str) -> Option<[u8; 3]> {
    match h.len() {
        3 => {
            let d = |i: usize| u8::from_str_radix(&h[i..=i].repeat(2), 16).ok();
            Some([d(0)?, d(1)?, d(2)?])
        }
        6 => {
            let d = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
            Some([d(0)?, d(2)?, d(4)?])
        }
        _ => None,
    }
}

/// Espaces et retours du source HTML réduits à un blanc simple.
fn espaces_reduits(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut blanc = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !blanc {
                out.push(' ');
                blanc = true;
            }
        } else {
            out.push(c);
            blanc = false;
        }
    }
    out
}

/// Entités HTML les plus courantes dans un courrier, nommées et numériques.
pub fn decode_entites(s: &str) -> String {
    // La table complète des entités HTML5, casse comprise (`&Eacute;` ≠
    // `&eacute;`) : la vingtaine d'entités d'avant laissait passer `&rsquo;`,
    // `&ecirc;`, `&bull;` (mail Colissimo du 23/09). Une esperluette qui
    // n'ouvre aucune entité (« R&D ») reste telle quelle.
    let mut out = html_escape::decode_html_entities(s).replace('\u{a0}', " ");
    // Les invisibles, qu'ils viennent d'une entité (`&shy;`, `&zwnj;`) ou du
    // texte : les newsletters en alignent des centaines pour remplir l'aperçu.
    out.retain(|c| !INVISIBLES.contains(&c));
    out
}

/// Retire les séquences de couleur de terminal (`ESC[2m`, `ESC[0m`) : un journal
/// collé dans un mail (imports Dubnium du 16/09) les affichait en « [2m ».
pub fn sans_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        // CSI : `ESC [` paramètres, puis une lettre finale (0x40–0x7E).
        if it.peek() == Some(&'[') {
            it.next();
            for f in it.by_ref() {
                if ('\u{40}'..='\u{7e}').contains(&f) {
                    break;
                }
            }
        } else {
            it.next();
        }
    }
    out
}

/// Caractères sans rendu que les gabarits de courrier sèment pour le
/// remplissage : trait d'union conditionnel, espaces et liants de largeur
/// nulle, marque BOM.
const INVISIBLES: [char; 9] = ['\u{ad}', '\u{200b}', '\u{200c}', '\u{200d}', '\u{200e}', '\u{200f}', '\u{34f}', '\u{2060}', '\u{feff}'];

/// Une balise qui cache son contenu : `display:none`, ou `mso-hide:all`
/// (Outlook). C'est là que les newsletters rangent leur texte d'aperçu.
fn masque(tag: &str) -> bool {
    let t: String = tag.chars().filter(|c| !c.is_whitespace()).collect();
    t.contains("display:none") || t.contains("mso-hide:all")
}

/// Éléments sans contenu ni balise fermante.
const VIDES: [&str; 6] = ["br", "img", "hr", "meta", "input", "link"];

#[cfg(test)]
mod tests {
    #[test]
    fn adresses_en_clair_deviennent_des_liens() {
        let b = analyser("<p>form at: https://support.google.com/code/x. Or http://a.fr/b</p>");
        let Bloc::Paragraphe(f) = &b[0] else { panic!("{b:?}") };
        let liens: Vec<_> = f.iter().filter_map(|x| x.lien.as_deref()).collect();
        assert_eq!(liens, ["https://support.google.com/code/x", "http://a.fr/b"]);
        assert_eq!(f.iter().map(|x| x.texte.as_str()).collect::<String>(), "form at: https://support.google.com/code/x. Or http://a.fr/b");
        let t = depuis_texte("voir https://x.fr\nfin");
        assert_eq!(t.len(), 2);
        let Bloc::Paragraphe(f) = &t[0] else { panic!() };
        assert_eq!(f[1].lien.as_deref(), Some("https://x.fr"));
    }

    use super::*;

    #[test]
    fn les_paragraphes_d_un_gabarit_en_tableau_restent_separes() {
        let h = "<table><tr><td><div><p>Bonjour Pierre</p><p><br></p><p>Lorsqu'un <strong>prospect</strong> vient.</p><p>Cordialement,<br>Marie</p></div></td></tr></table>";
        let textes: Vec<String> = analyser(h)
            .into_iter()
            .map(|b| match b {
                Bloc::Paragraphe(f) => f.iter().map(|x| x.texte.as_str()).collect(),
                autre => panic!("{autre:?}"),
            })
            .collect();
        assert_eq!(textes, ["Bonjour Pierre", "Lorsqu'un prospect vient.", "Cordialement,", "Marie"]);
    }

    #[test]
    fn une_cellule_de_donnees_garde_ses_sauts() {
        let h = "<table><tr><td>A</td><td>B<br>C</td></tr><tr><td>D</td><td>E</td></tr></table>";
        let Some(Bloc::Tableau { lignes, .. }) = analyser(h).into_iter().next() else { panic!("tableau attendu") };
        assert_eq!(lignes[0][1].iter().map(|f| f.texte.as_str()).collect::<String>(), "B\nC");
    }

    #[test]
    fn un_esperluette_suivie_d_accents_ne_panique_pas() {
        assert_eq!(decode_entites("R&D répétée"), "R&D répétée");
        assert_eq!(decode_entites("a &éééééé; b"), "a &éééééé; b");
        assert_eq!(decode_entites("&eacute;t&eacute;"), "été");
    }

    fn plat(frs: &[Fragment]) -> String {
        frs.iter().map(|f| f.texte.as_str()).collect()
    }

    /// Forme exacte des alertes de supervision, relevée sur `INBOX.Supervision` le
    /// 2026-07-31 : titre, paragraphe avec du gras, et un tableau de données.
    #[test]
    fn une_alerte_de_supervision_se_lit_en_blocs() {
        let html = "<html><body><h2>Migration de la base</h2>\
<p><b>Legacy ID :</b> 1269 &rarr; <b>v3 ID :</b> 1466</p>\
<table><tr><td>users</td><td>&mdash; 22</td>\
<td><span style=\"color:#0a0;\">&#10004;</span></td></tr></table></body></html>";
        let blocs = analyser(html);

        assert_eq!(blocs.len(), 3, "{blocs:#?}");
        let Bloc::Titre(niveau, frs) = &blocs[0] else {
            panic!("premier bloc : {:?}", blocs[0]);
        };
        assert_eq!(*niveau, 2);
        assert_eq!(plat(frs), "Migration de la base");

        let Bloc::Paragraphe(frs) = &blocs[1] else {
            panic!("deuxième bloc : {:?}", blocs[1]);
        };
        // Le gras est retenu là où il est, ce qu'un texte aplati perdait.
        assert!(frs[0].gras, "« Legacy ID : » doit être gras : {frs:?}");
        assert!(!frs[1].gras);
        assert!(plat(frs).contains("1269 → "), "entité &rarr; : {frs:?}");

        let Bloc::Tableau { lignes, entete } = &blocs[2] else {
            panic!("troisième bloc : {:?}", blocs[2]);
        };
        assert!(!entete, "aucun <th> dans ce message");
        assert_eq!(lignes.len(), 1);
        assert_eq!(lignes[0].len(), 3, "trois cellules");
        assert_eq!(plat(&lignes[0][2]).trim(), "✔");
    }

    /// Le dé-balisage reste ce qu'il était : ces trois assertions viennent des
    /// tests de `mail_watch`, que ce module remplace. Elles vérifient donc que
    /// l'archivage d'une tâche n'a pas changé de sortie en chemin.
    #[test]
    fn le_texte_aplati_ne_change_pas() {
        let html = "<html><body><h2>Migration de la base</h2>\
<p><b>Legacy ID :</b> 1269 &rarr; <b>v3 ID :</b> 1466</p>\
<table><tr><td>users</td><td>&mdash; 22</td>\
<td><span style=\"color:#0a0;\">&#10004;</span></td></tr></table></body></html>";
        let out = en_texte(html);
        assert!(!out.contains('<'), "balises restantes : {out}");
        assert!(out.contains("Migration de la base"));
        assert!(out.contains("1269 → "), "entité &rarr; : {out}");
        assert!(out.contains("users | — 22 | ✔"), "tableau : {out}");

        assert_eq!(
            en_texte("<table><tr><td>a</td><td>1</td></tr><tr><td>b</td><td>2</td></tr></table>"),
            "a | 1\nb | 2",
            "une ligne par <tr>, sans ligne vide intercalée"
        );
        assert_eq!(en_texte("<style>body{color:red}</style><p>visible</p>"), "visible");
    }

    /// Les gabarits de courrier empilent les `<table>` pour placer les blocs.
    /// Rendus en grille, ils dessineraient des bordures autour du message
    /// entier ; une table d'une seule colonne redevient donc du texte.
    #[test]
    fn une_table_de_mise_en_page_ne_devient_pas_une_grille() {
        let gabarit = "<table><tr><td><p>Bonjour</p></td></tr>\
<tr><td>Votre commande est prête.</td></tr></table>";
        let blocs = analyser(gabarit);
        assert!(
            blocs.iter().all(|b| !matches!(b, Bloc::Tableau { .. })),
            "{blocs:#?}"
        );
        assert_eq!(blocs.len(), 2);

        // Des cellules vides d'espacement n'en font pas un tableau.
        let espaces = analyser("<table><tr><td></td><td>&nbsp;</td></tr><tr><td>Votre compte est prêt.</td></tr></table>");
        assert!(espaces.iter().all(|b| !matches!(b, Bloc::Tableau { .. })), "{espaces:#?}");

        // Deux colonnes : là, c'est bien un tableau de données.
        let donnees = analyser("<table><tr><td>a</td><td>1</td></tr></table>");
        assert!(matches!(donnees[0], Bloc::Tableau { .. }), "{donnees:#?}");
    }

    #[test]
    fn les_liens_gardent_leur_cible() {
        let blocs = analyser("<p>Voir <a href=\"https://d6soft.fr/x?a=1&amp;b=2\">le rapport</a></p>");
        let Bloc::Paragraphe(frs) = &blocs[0] else {
            panic!("{blocs:#?}");
        };
        let lien = frs.iter().find(|f| f.lien.is_some()).expect("un lien");
        assert_eq!(lien.texte, "le rapport");
        assert_eq!(lien.lien.as_deref(), Some("https://d6soft.fr/x?a=1&b=2"));
        // Le texte hors du lien n'en porte pas.
        assert!(frs[0].lien.is_none());
    }

    #[test]
    fn un_lien_a_fond_devient_bouton() {
        let blocs = analyser("<p><a href=\"https://x.fr\" style=\"background-color:#2563EB; color:#ffffff\">Consulter</a></p>");
        let Bloc::Paragraphe(frs) = &blocs[0] else {
            panic!("{blocs:#?}");
        };
        let b = frs.iter().find(|f| f.fond.is_some()).expect("un bouton");
        // color ne doit pas mordre dans background-color.
        assert_eq!(b.fond, Some([0x25, 0x63, 0xeb]));
        assert_eq!(b.couleur, Some([255, 255, 255]));
        assert_eq!(b.lien.as_deref(), Some("https://x.fr"));
    }

    #[test]
    fn un_style_ne_fuit_pas_apres_sa_balise() {
        let blocs = analyser("<p><span style=\"color:#ff0000\">rouge</span> normal</p>");
        let Bloc::Paragraphe(frs) = &blocs[0] else {
            panic!("{blocs:#?}");
        };
        assert_eq!(frs[0].couleur, Some([255, 0, 0]));
        assert_eq!(frs.last().unwrap().couleur, None);
    }

    #[test]
    fn l_apercu_cache_d_une_newsletter_n_est_pas_rendu() {
        let html = r#"<div style="display: none; max-height:0">Plus: an easy way &shy; &shy; &#8204; <div>imbriqué</div> fin</div>
<p>Hey!</p><span style="mso-hide:all">outlook</span><p>Deux&shy;mots</p>"#;
        let texte = en_texte(html);
        assert!(!texte.contains("shy") && !texte.contains("easy") && !texte.contains("imbriqué") && !texte.contains("outlook"), "{texte:?}");
        assert!(texte.contains("Hey!") && texte.contains("Deuxmots"), "{texte:?}");
    }

    /// Forme relevée sur les mails deux expéditeurs le 2026-09-23.
    #[test]
    fn les_commentaires_ne_sont_pas_rendus() {
        let html = "<head><!--[if gte mso 9]><xml>\n<o:OfficeDocumentSettings><o:PixelsPerInch>96</o:PixelsPerInch></o:OfficeDocumentSettings>\n</xml><![endif]--></head>\
<body><p>Votre paiement</p><!-- a > b --><p>fin</p><!-- jamais fermé";
        let texte = en_texte(html);
        assert!(!texte.contains("96") && !texte.contains("a > b") && !texte.contains("jamais"), "{texte:?}");
        assert!(texte.contains("Votre paiement") && texte.contains("fin"), "{texte:?}");
    }

    #[test]
    fn les_en_tetes_de_tableau_sont_reconnus() {
        let blocs = analyser(
            "<table><tr><th>Table</th><th>Statut</th></tr><tr><td>users</td><td>OK</td></tr></table>",
        );
        let Bloc::Tableau { entete, lignes } = &blocs[0] else {
            panic!("{blocs:#?}");
        };
        assert!(entete);
        assert_eq!(lignes.len(), 2);
        assert_eq!(plat(&lignes[0][0]), "Table");
    }

    /// Un message tronqué en plein milieu — le cas normal quand le corps
    /// dépasse la taille retenue — doit garder ce qui précède.
    #[test]
    fn un_html_mal_ferme_garde_ce_qui_precede() {
        let blocs = analyser("<h3>Rapport</h3><p>Début du texte<b>gras non fermé");
        assert_eq!(blocs.len(), 2, "{blocs:#?}");
        let Bloc::Paragraphe(frs) = &blocs[1] else {
            panic!("{blocs:#?}");
        };
        assert!(plat(frs).contains("gras non fermé"));

        // Table jamais fermée : ses lignes sortent quand même.
        let blocs = analyser("<table><tr><td>a</td><td>1</td></tr>");
        assert!(matches!(blocs.first(), Some(Bloc::Tableau { .. })), "{blocs:#?}");
    }

    #[test]
    fn les_entites_se_decodent() {
        assert_eq!(decode_entites("a &amp; b"), "a & b");
        assert_eq!(decode_entites("&#233;t&#xe9;"), "été");
        assert_eq!(decode_entites("l&#039;amicale"), "l'amicale");
        // Une esperluette isolée reste telle quelle, avec ou sans mot collé :
        // sans cette tolérance, « R&D » perdrait son esperluette.
        assert_eq!(decode_entites("A & B"), "A & B");
        assert_eq!(decode_entites("R&D sans point-virgule"), "R&D sans point-virgule");
        // Mail Colissimo du 23/09, et la casse qui compte.
        assert_eq!(decode_entites("l&rsquo;exp&eacute;diteur &bull; Un emp&ecirc;chement"), "l’expéditeur • Un empêchement");
        assert_eq!(decode_entites("&Eacute;t&eacute;"), "Été");
    }

    #[test]
    fn les_couleurs_de_terminal_sont_retirees() {
        let journal = "\u{1b}[2m2026-09-16T09:20:06Z\u{1b}[0m \u{1b}[33m WARN\u{1b}[0m \u{1b}[2msqlx::query\u{1b}[0m\u{1b}[2m:\u{1b}[0m slow";
        assert_eq!(sans_ansi(journal), "2026-09-16T09:20:06Z  WARN sqlx::query: slow");
        assert_eq!(sans_ansi("sans couleur [2m"), "sans couleur [2m", "un crochet sans ESC reste");
    }

    /// L'indentation du gabarit HTML n'est pas de la mise en forme : sans
    /// réduction, chaque paragraphe traînerait les tabulations du source.
    #[test]
    fn les_blancs_du_source_sont_reduits() {
        let blocs = analyser("<p>deux\n    mots</p>");
        let Bloc::Paragraphe(frs) = &blocs[0] else {
            panic!("{blocs:#?}");
        };
        assert_eq!(plat(frs), "deux mots");
    }
}

