//! Comptes mail de l'utilisateur.
//!
//! Ils vivent dans `~/.config/mathis/comptes.toml`. Au premier lancement, le
//! fichier n'existe pas : il est construit depuis `~/.config/titan/himalaya.toml`,
//! la configuration que Titan utilisait jusqu'ici, pour que rien ne soit à
//! ressaisir. Le fichier d'himalaya n'est ni modifié ni déplacé : Titan s'en sert
//! tant que la bascule n'est pas faite.
//!
//! Aucun mot de passe n'est écrit sur disque : chaque compte porte la commande
//! qui va le chercher au trousseau (`commande_mdp`), exécutée au moment de se
//! connecter.

use std::path::PathBuf;

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};

/// Port SMTPS implicite. himalaya ne décrivait que l'IMAP (Titan ne faisait que
/// lire) : l'hôte d'envoi est supposé être celui de réception, ce qui vaut pour
/// les hébergements mutualisés, et reste modifiable dans le fichier.
const SMTP_PORT_DEFAUT: u16 = 465;
const IMAP_PORT_DEFAUT: u16 = 993;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Compte {
    /// Nom court, unique : `alice-test`.
    pub nom: String,
    pub email: String,
    #[serde(default)]
    pub nom_affiche: String,
    pub imap_hote: String,
    #[serde(default = "imap_port_defaut")]
    pub imap_port: u16,
    pub smtp_hote: String,
    #[serde(default = "smtp_port_defaut")]
    pub smtp_port: u16,
    /// Identifiant de connexion, commun à l'IMAP et au SMTP.
    pub identifiant: String,
    /// Commande qui écrit le mot de passe sur sa sortie standard.
    pub commande_mdp: String,
    /// Dossier corbeille, s'il ne s'appelle pas `Trash`.
    #[serde(default)]
    pub corbeille: Option<String>,
    #[serde(default)]
    pub defaut: bool,
    /// Couleur du compte, `#rrggbb` ; absente = une couleur de la palette.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub couleur: Option<String>,
    /// Vider la corbeille du compte à la fermeture de la fenêtre.
    #[serde(default = "vrai")]
    pub vider_corbeille: bool,
}

fn vrai() -> bool {
    true
}
fn imap_port_defaut() -> u16 {
    IMAP_PORT_DEFAUT
}
fn smtp_port_defaut() -> u16 {
    SMTP_PORT_DEFAUT
}

/// Réglages d'un domaine (`d6soft.fr`) : les comptes s'y regroupent dans la
/// fenêtre, sous son nom court et sa couleur.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Domaine {
    /// Le domaine, en minuscules : `d6soft.fr`.
    pub nom: String,
    /// Libellé affiché à la place du domaine ; vide = le domaine.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub nom_court: String,
    /// `#rrggbb` ; absente = le bleu marine de la charte.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub couleur: Option<String>,
    /// Deux caractères pour la pastille ; vide = tirés du nom court ou du domaine.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub avatar: String,
    /// Vignette du logo, dans `~/.config/mathis/logos/` ; elle passe avant
    /// l'avatar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
}

/// Le dossier des vignettes de logo de domaine.
pub fn dossier_logos() -> PathBuf {
    crate::config::dossier().join("logos")
}

/// La corbeille d'un compte : le dossier réglé, s'il existe sur le serveur ou
/// si l'arborescence est inconnue ; sinon celui que le serveur désigne. Un
/// réglage repris d'ailleurs (`INBOX.Trash` sur un compte OVH) ne
/// bloque plus la corbeille.
pub fn corbeille(c: &Compte, dossiers: Option<&[crate::imap::Dossier]>) -> Option<String> {
    let Some(ds) = dossiers.filter(|ds| !ds.is_empty()) else { return c.corbeille.clone() };
    c.corbeille
        .clone()
        .filter(|t| ds.iter().any(|d| d.nom == *t))
        .or_else(|| ds.iter().find(|d| d.role == Some("trash")).map(|d| d.nom.clone()))
}

/// Serveurs et ports d'un domaine trouvés par `detecter_serveurs`, et d'où ils
/// viennent (affiché dans Paramètres › Comptes).
#[derive(Debug, Clone, PartialEq)]
pub struct Serveurs {
    pub imap: String,
    pub port_imap: u16,
    pub smtp: String,
    pub port_smtp: u16,
    pub source: String,
}

/// Les serveurs d'un domaine sans compte voisin : enregistrements SRV
/// (RFC 6186), sinon la base de fournisseurs de Thunderbird, interrogée pour
/// le domaine puis pour celui de son MX (un domaine hébergé chez OVH n'y est
/// pas, `ovh.net` oui). Le domaine part alors chez Mozilla.
pub async fn detecter_serveurs(domaine: &str) -> Option<Serveurs> {
    let dom = domaine.trim().trim_end_matches('.').to_lowercase();
    if dom.is_empty() {
        return None;
    }
    let dns = crate::provenance::verificateur();
    let srv = |nom: String| {
        let dns = dns.as_ref();
        async move {
            let l = dns?.0.srv_lookup(nom).await.ok()?;
            l.iter().filter(|s| s.port() > 0).min_by_key(|s| s.priority()).map(|s| (s.target().to_string().trim_end_matches('.').to_string(), s.port()))
        }
    };
    let smtp_srv = srv(format!("_submissions._tcp.{dom}.")).await;
    if let Some((imap, port_imap)) = srv(format!("_imaps._tcp.{dom}.")).await {
        // Pas de SRV d'envoi : la base de Thunderbird, sinon le serveur IMAP en 465.
        let (smtp, port_smtp) = match smtp_srv {
            Some(s) => s,
            None => ispdb(&dom).await.map(|s| (s.smtp, s.port_smtp)).unwrap_or((imap.clone(), 465)),
        };
        return Some(Serveurs { imap, port_imap, smtp, port_smtp, source: "DNS (SRV)".into() });
    }
    if let Some(s) = ispdb(&dom).await {
        return Some(s);
    }
    let mx = dns.as_ref()?.0.mx_lookup(format!("{dom}.")).await.ok()?;
    let hote = mx.iter().min_by_key(|m| m.preference())?.exchange().to_string().trim_end_matches('.').to_lowercase();
    let base = psl::domain_str(&hote)?.to_string();
    let mut s = ispdb(&base).await?;
    s.source = format!("MX {hote} → base Thunderbird ({base})");
    Some(s)
}

/// La fiche du domaine dans la base de fournisseurs de Thunderbird.
async fn ispdb(domaine: &str) -> Option<Serveurs> {
    let url = format!("https://autoconfig.thunderbird.net/v1.1/{domaine}");
    let rep = reqwest::Client::new().get(url).timeout(std::time::Duration::from_secs(8)).send().await.ok()?;
    if !rep.status().is_success() {
        return None;
    }
    let mut s = lire_ispdb(&rep.text().await.ok()?, domaine)?;
    s.source = format!("base Thunderbird ({domaine})");
    Some(s)
}

/// Le premier serveur IMAP et le premier SMTP en TLS direct (SSL) d'une fiche
/// autoconfig ; Mathis n'envoie en STARTTLS que sur un autre port que 465.
fn lire_ispdb(xml: &str, domaine: &str) -> Option<Serveurs> {
    let bloc = |ouvrant: &str, fermant: &str| -> Option<(String, u16)> {
        let mut reste = xml;
        while let Some(i) = reste.find(ouvrant) {
            let apres = &reste[i..];
            let fin = apres.find(fermant)?;
            let b = &apres[..fin];
            reste = &apres[fin..];
            let champ = |n: &str| b.split(&format!("<{n}>")).nth(1)?.split(&format!("</{n}>")).next().map(|v| v.trim().to_string());
            if champ("socketType").as_deref() == Some("SSL") {
                let hote = champ("hostname")?.replace("%EMAILDOMAIN%", domaine);
                return Some((hote, champ("port")?.parse().ok()?));
            }
        }
        None
    };
    let (imap, port_imap) = bloc("<incomingServer type=\"imap\">", "</incomingServer>")?;
    let (smtp, port_smtp) = bloc("<outgoingServer type=\"smtp\">", "</outgoingServer>")?;
    Some(Serveurs { imap, port_imap, smtp, port_smtp, source: String::new() })
}

/// Réduit une image en vignette de 96 px (PNG) pour la pastille ronde d'un
/// domaine, et rend son nom de fichier.
pub fn importer_logo(domaine: &str, source: &std::path::Path) -> Result<String> {
    let img = image::open(source).with_context(|| format!("image illisible : {}", source.display()))?;
    let vignette = vignette_ronde(&img.to_rgba8(), 96);
    std::fs::create_dir_all(dossier_logos())?;
    let nom = format!("{}.png", domaine.replace(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-', "_"));
    vignette.save_with_format(dossier_logos().join(&nom), image::ImageFormat::Png).context("vignette non écrite")?;
    Ok(nom)
}

/// Le logo recadré sur son dessin, centré dans un carré de `cote` px sur fond
/// transparent, à l'échelle qui fait tenir tout le dessin dans le rond de la
/// pastille (8 % de marge) : rien n'est rogné.
fn vignette_ronde(src: &image::RgbaImage, cote: u32) -> image::RgbaImage {
    use image::Rgba;
    let (l, h) = src.dimensions();
    if l == 0 || h == 0 {
        return image::RgbaImage::new(cote, cote);
    }
    // Le fond : transparent, ou une couleur unie, à condition que les quatre
    // coins la partagent (un dessin qui touche un coin n'est pas du fond).
    let proche = |a: &Rgba<u8>, b: &Rgba<u8>| a[3] > 200 && b[3] > 200 && (0..3).all(|i| a[i].abs_diff(b[i]) < 24);
    let coin = *src.get_pixel(0, 0);
    let uni = [(l - 1, 0), (0, h - 1), (l - 1, h - 1)].iter().all(|(x, y)| proche(src.get_pixel(*x, *y), &coin));
    let fond = |p: &Rgba<u8>| p[3] < 16 || (uni && proche(p, &coin));
    let dessin: Vec<(u32, u32)> = src.enumerate_pixels().filter(|(_, _, p)| !fond(p)).map(|(x, y, _)| (x, y)).collect();
    if dessin.is_empty() {
        return image::imageops::resize(src, cote, cote, image::imageops::FilterType::Lanczos3);
    }
    let (x0, x1) = (dessin.iter().map(|p| p.0).min().unwrap_or(0), dessin.iter().map(|p| p.0).max().unwrap_or(l - 1));
    let (y0, y1) = (dessin.iter().map(|p| p.1).min().unwrap_or(0), dessin.iter().map(|p| p.1).max().unwrap_or(h - 1));
    // Le rayon qui englobe tout le dessin, depuis le centre de son cadre.
    let (cx, cy) = ((x0 + x1) as f32 / 2.0, (y0 + y1) as f32 / 2.0);
    let rayon = dessin.iter().map(|(x, y)| ((*x as f32 - cx).powi(2) + (*y as f32 - cy).powi(2)).sqrt()).fold(0.5_f32, f32::max);
    let echelle = (cote as f32 / 2.0 * 0.92) / rayon;
    // Le cadre du dessin, où le fond uni devient transparent.
    let mut cadre = image::imageops::crop_imm(src, x0, y0, x1 - x0 + 1, y1 - y0 + 1).to_image();
    for p in cadre.pixels_mut() {
        if fond(p) {
            *p = Rgba([0, 0, 0, 0]);
        }
    }
    let (nl, nh) = (((x1 - x0 + 1) as f32 * echelle).round().max(1.0) as u32, ((y1 - y0 + 1) as f32 * echelle).round().max(1.0) as u32);
    let reduit = image::imageops::resize(&cadre, nl.min(cote), nh.min(cote), image::imageops::FilterType::Lanczos3);
    let mut sortie = image::RgbaImage::new(cote, cote);
    image::imageops::overlay(&mut sortie, &reduit, ((cote - reduit.width()) / 2) as i64, ((cote - reduit.height()) / 2) as i64);
    sortie
}

impl Domaine {
    pub fn teinte(&self) -> Option<egui::Color32> {
        teinte_hex(self.couleur.as_deref()?)
    }
}

/// Le domaine d'une adresse : `jean@exemple.fr` → `exemple.fr`.
pub fn domaine(email: &str) -> &str {
    email.rsplit_once('@').map_or(email, |(_, d)| d)
}

/// La partie d'une adresse avant l'@ : `jean.martin@exemple.fr` → `jean.martin`.
pub fn locale(email: &str) -> &str {
    email.rsplit_once('@').map_or(email, |(l, _)| l)
}

/// Les rangs des comptes regroupés par domaine : les domaines dans l'ordre de
/// leur premier compte, et dans chacun l'ordre des comptes.
pub fn ordre_par_domaine(comptes: &[Compte]) -> Vec<usize> {
    let mut domaines: Vec<String> = Vec::new();
    for c in comptes {
        let d = domaine(&c.email).to_lowercase();
        if !domaines.contains(&d) {
            domaines.push(d);
        }
    }
    domaines.iter().flat_map(|d| (0..comptes.len()).filter(move |&i| domaine(&comptes[i].email).eq_ignore_ascii_case(d))).collect()
}

/// Déplace le compte de rang `depart` au rang `arrivee` de l'ordre affiché
/// (`ordre_par_domaine`), puis regroupe par domaine : un compte ne quitte pas
/// les autres comptes de son domaine, et le premier compte d'un domaine en
/// fixe la place parmi les domaines.
pub fn deplacer(comptes: &[Compte], depart: usize, arrivee: usize) -> Vec<Compte> {
    let mut affiches: Vec<Compte> = ordre_par_domaine(comptes).into_iter().map(|i| comptes[i].clone()).collect();
    if depart >= affiches.len() {
        return affiches;
    }
    let compte = affiches.remove(depart);
    affiches.insert(arrivee.min(affiches.len()), compte);
    ordre_par_domaine(&affiches).into_iter().map(|i| affiches[i].clone()).collect()
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Fichier {
    #[serde(default, rename = "compte")]
    comptes: Vec<Compte>,
    #[serde(default, rename = "domaine", skip_serializing_if = "Vec::is_empty")]
    domaines: Vec<Domaine>,
}

/// Les réglages de domaine, lus dans `comptes.toml`.
pub fn domaines() -> Vec<Domaine> {
    std::fs::read_to_string(chemin()).ok().and_then(|t| toml::from_str::<Fichier>(&t).ok()).map(|f| f.domaines).unwrap_or_default()
}

/// Enregistre les réglages de domaine, sans toucher aux comptes.
pub fn enregistrer_domaines(domaines: &[Domaine]) -> Result<()> {
    ecrire(&charger()?, domaines)
}

pub fn chemin() -> PathBuf {
    crate::config::dossier().join("comptes.toml")
}

fn chemin_himalaya() -> PathBuf {
    crate::config::home().join(".config/titan/himalaya.toml")
}

/// Les comptes, repris d'himalaya au premier appel.
/// Relit `comptes.toml` pour une boucle de fond : un compte ajouté ou modifié
/// dans les Paramètres est pris au passage suivant, sans relancer Mathis. Un
/// fichier illisible garde la liste connue.
pub fn relire(comptes: &mut Vec<Compte>) {
    if let Ok(c) = charger() {
        *comptes = c;
    }
}

pub fn charger() -> Result<Vec<Compte>> {
    let chemin = chemin();
    if chemin.exists() {
        let texte = std::fs::read_to_string(&chemin)
            .with_context(|| format!("lecture de {}", chemin.display()))?;
        let f: Fichier = toml::from_str(&texte).with_context(|| format!("{} illisible", chemin.display()))?;
        return Ok(f.comptes);
    }
    let source = chemin_himalaya();
    let comptes = match std::fs::read_to_string(&source) {
        Ok(texte) => importer_himalaya(&texte)?,
        Err(_) => Vec::new(),
    };
    enregistrer(&comptes)?;
    if !comptes.is_empty() {
        tracing::info!("[comptes] {} compte(s) repris de {}", comptes.len(), source.display());
    }
    Ok(comptes)
}

/// Enregistre les comptes ; les réglages de domaine du fichier sont gardés.
pub fn enregistrer(comptes: &[Compte]) -> Result<()> {
    ecrire(comptes, &domaines())
}

fn ecrire(comptes: &[Compte], domaines: &[Domaine]) -> Result<()> {
    let chemin = chemin();
    if let Some(d) = chemin.parent() {
        std::fs::create_dir_all(d)?;
    }
    let corps = toml::to_string_pretty(&Fichier { comptes: comptes.to_vec(), domaines: domaines.to_vec() })?;
    let texte = format!(
        "# Comptes mail de Mathis. Aucun mot de passe ici : `commande_mdp` va le\n\
         # chercher au trousseau. smtp_hote / smtp_port ont ete deduits de l IMAP\n\
         # a la reprise depuis himalaya : a corriger si l envoi passe ailleurs.\n\n{corps}"
    );
    std::fs::write(&chemin, texte).with_context(|| format!("écriture de {}", chemin.display()))
}

/// Traduit les `[accounts.<nom>]` d'himalaya.
///
/// Seules les clés que Titan posait sont lues : `email`, `display-name`,
/// `imap.server` (`hôte:port`), `imap.sasl.plain.username`,
/// `imap.sasl.plain.password.command`, `mailbox.alias.trash`, `default`.
pub fn importer_himalaya(texte: &str) -> Result<Vec<Compte>> {
    let racine: toml::Value = toml::from_str(texte).context("himalaya.toml illisible")?;
    let Some(comptes) = racine.get("accounts").and_then(|v| v.as_table()) else {
        return Ok(Vec::new());
    };
    let mut sortie = Vec::new();
    for (nom, c) in comptes {
        let texte_de = |chemin: &[&str]| -> Option<String> {
            let mut v = c;
            for k in chemin {
                v = v.get(*k)?;
            }
            v.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
        };
        let Some(serveur) = texte_de(&["imap", "server"]) else {
            tracing::warn!("[comptes] {nom} : pas de imap.server, ignoré");
            continue;
        };
        let (hote, port) = hote_port(&serveur, IMAP_PORT_DEFAUT)?;
        let email = texte_de(&["email"]).ok_or_else(|| anyhow!("{nom} : email manquant"))?;
        sortie.push(Compte {
            nom: nom.clone(),
            identifiant: texte_de(&["imap", "sasl", "plain", "username"]).unwrap_or_else(|| email.clone()),
            commande_mdp: texte_de(&["imap", "sasl", "plain", "password", "command"])
                .ok_or_else(|| anyhow!("{nom} : imap.sasl.plain.password.command manquant"))?,
            email,
            nom_affiche: texte_de(&["display-name"]).unwrap_or_default(),
            smtp_hote: hote.clone(),
            smtp_port: SMTP_PORT_DEFAUT,
            imap_hote: hote,
            imap_port: port,
            corbeille: texte_de(&["mailbox", "alias", "trash"]),
            defaut: c.get("default").and_then(|v| v.as_bool()).unwrap_or(false),
            couleur: None,
            vider_corbeille: true,
        });
    }
    sortie.sort_by(|a, b| b.defaut.cmp(&a.defaut).then(a.nom.cmp(&b.nom)));
    Ok(sortie)
}

fn hote_port(serveur: &str, defaut: u16) -> Result<(String, u16)> {
    match serveur.rsplit_once(':') {
        Some((h, p)) => Ok((h.to_string(), p.parse().with_context(|| format!("port invalide dans {serveur}"))?)),
        None => Ok((serveur.to_string(), defaut)),
    }
}

impl Compte {
    /// Exécute `commande_mdp` et rend le mot de passe. Il n'est jamais journalisé.
    pub async fn mot_de_passe(&self) -> Result<String> {
        // Sur le téléphone, pas de trousseau à interroger : le Keystore Android.
        #[cfg(target_os = "android")]
        return crate::android::mot_de_passe(&self.nom);
        // iOS : le trousseau de l'iPhone, sans commande à lancer.
        #[cfg(target_os = "ios")]
        return crate::mobile::mot_de_passe(&self.nom);
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        crate::systeme::secret(&self.commande_mdp).await.with_context(|| format!("{} : mot de passe illisible", self.nom))
    }

    /// La couleur choisie, si elle se lit.
    pub fn teinte(&self) -> Option<egui::Color32> {
        teinte_hex(self.couleur.as_deref()?)
    }

    pub fn libelle(&self) -> &str {
        if self.nom_affiche.is_empty() { &self.email } else { &self.nom_affiche }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn le_code_hexa_se_lit_sous_ses_trois_formes() {
        let t = Some(egui::Color32::from_rgb(0x1c, 0x4f, 0x8c));
        assert_eq!(teinte_hex("#1c4f8c"), t);
        assert_eq!(teinte_hex(" 1C4F8C "), t);
        assert_eq!(teinte_hex("#abc"), Some(egui::Color32::from_rgb(0xaa, 0xbb, 0xcc)));
        assert!(teinte_hex("#12345").is_none() && teinte_hex("#zzzzzz").is_none() && teinte_hex("#éa").is_none());
    }

    #[test]
    fn une_corbeille_reglee_mais_absente_cede_a_celle_du_serveur() {
        let d = |nom: &str, role: Option<&'static str>| crate::imap::Dossier { nom: nom.into(), role, delimiteur: None, selectionnable: true };
        let mut c: Compte = toml::from_str("nom = 'a'\nemail = 'a@b.fr'\nimap_hote = 'h'\nsmtp_hote = 'h'\nidentifiant = 'a'\ncommande_mdp = 'true'\ncorbeille = 'INBOX.Trash'").unwrap();
        let ovh = [d("INBOX", Some("inbox")), d("Trash", Some("trash"))];
        assert_eq!(corbeille(&c, Some(&ovh)).as_deref(), Some("Trash"));
        assert_eq!(corbeille(&c, Some(&[d("INBOX", Some("inbox"))])), None, "aucune corbeille sur le serveur");
        assert_eq!(corbeille(&c, None).as_deref(), Some("INBOX.Trash"), "arborescence inconnue : le réglage");
        let o2 = [d("INBOX", Some("inbox")), d("INBOX.Trash", Some("trash")), d("INBOX.Corbeille2", Some("trash"))];
        c.corbeille = Some("INBOX.Corbeille2".into());
        assert_eq!(corbeille(&c, Some(&o2)).as_deref(), Some("INBOX.Corbeille2"), "le réglage présent l'emporte");
    }

    #[test]
    fn une_fiche_thunderbird_donne_imap_et_smtp_en_ssl() {
        let xml = r#"<clientConfig><emailProvider id="ovh.net">
          <incomingServer type="pop3"><hostname>pop.x</hostname><port>995</port><socketType>SSL</socketType></incomingServer>
          <incomingServer type="imap"><hostname>imap.%EMAILDOMAIN%</hostname><port>143</port><socketType>STARTTLS</socketType></incomingServer>
          <incomingServer type="imap"><hostname>ssl0.ovh.net</hostname><port>993</port><socketType>SSL</socketType></incomingServer>
          <outgoingServer type="smtp"><hostname>ssl0.ovh.net</hostname><port>587</port><socketType>STARTTLS</socketType></outgoingServer>
          <outgoingServer type="smtp"><hostname>smtp.%EMAILDOMAIN%</hostname><port>465</port><socketType>SSL</socketType></outgoingServer>
        </emailProvider></clientConfig>"#;
        let s = lire_ispdb(xml, "x.fr").unwrap();
        assert_eq!((s.imap.as_str(), s.port_imap, s.smtp.as_str(), s.port_smtp), ("ssl0.ovh.net", 993, "smtp.x.fr", 465));
        assert!(lire_ispdb("<clientConfig/>", "x.fr").is_none());
    }

    #[test]
    fn un_logo_large_tient_entier_dans_le_rond() {
        // Un bandeau noir de 280×60 sur fond blanc de 300×100 : l'ancien
        // recadrage au carré en coupait les deux bouts.
        let mut src = image::RgbaImage::from_pixel(300, 100, image::Rgba([255, 255, 255, 255]));
        for x in 10..290 {
            for y in 20..80 {
                src.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
            }
        }
        let v = vignette_ronde(&src, 96);
        assert_eq!(v.dimensions(), (96, 96));
        // Le fond blanc est devenu transparent, et le dessin est centré.
        assert_eq!(v.get_pixel(0, 0)[3], 0);
        assert!(v.get_pixel(48, 48)[3] > 200 && v.get_pixel(48, 48)[0] < 30);
        // Chaque pixel dessiné est dans le rond : rien ne sera rogné par la pastille.
        for (x, y, p) in v.enumerate_pixels() {
            if p[3] > 128 {
                let d = ((x as f32 + 0.5 - 48.0).powi(2) + (y as f32 + 0.5 - 48.0).powi(2)).sqrt();
                assert!(d <= 48.0, "pixel ({x},{y}) hors du rond");
            }
        }
        // Et les deux bouts du bandeau sont là, près des bords gauche et droit.
        let bouts = |xs: std::ops::Range<u32>| xs.into_iter().any(|x| v.get_pixel(x, 48)[3] > 128);
        assert!(bouts(2..10) && bouts(86..94));
    }

    #[test]
    fn un_compte_sans_reglage_vide_sa_corbeille_a_la_fermeture() {
        let c: Compte = toml::from_str("nom = 'a'\nemail = 'a@b.fr'\nimap_hote = 'h'\nsmtp_hote = 'h'\nidentifiant = 'a'\ncommande_mdp = 'true'").unwrap();
        assert!(c.vider_corbeille);
    }

    pub(crate) const HIMALAYA: &str = r#"
[accounts.equipe-test]
email = "support@exemple.fr"
imap.server = "mail.exemple.fr:993"
imap.sasl.plain.username = "support@exemple.fr"
imap.sasl.plain.password.command = "pass-cli get support"

[accounts.alice-test]
email = "pierre@exemple.fr"
display-name = "Pierre"
imap.server = "mail.exemple.fr"
imap.sasl.plain.password.command = "pass-cli get pierre"
mailbox.alias.trash = "INBOX.Trash"
default = true
"#;

    #[test]
    fn reprend_les_comptes_d_himalaya() {
        let c = importer_himalaya(HIMALAYA).unwrap();
        assert_eq!(c.len(), 2);
        // Le compte par défaut vient en tête.
        assert_eq!(c[0].nom, "alice-test");
        assert!(c[0].defaut);
        assert_eq!(c[0].imap_port, 993);
        assert_eq!(c[0].identifiant, "pierre@exemple.fr");
        assert_eq!(c[0].corbeille.as_deref(), Some("INBOX.Trash"));
        assert_eq!(c[0].smtp_hote, "mail.exemple.fr");
        assert_eq!(c[0].smtp_port, 465);
        assert_eq!(c[1].commande_mdp, "pass-cli get support");
    }

    #[test]
    fn le_fichier_se_relit_tel_qu_ecrit() {
        let c = importer_himalaya(HIMALAYA).unwrap();
        let domaines = vec![Domaine { nom: "exemple.fr".into(), nom_court: "EX".into(), couleur: Some("#1c4f8c".into()), avatar: "E1".into(), logo: Some("exemple.fr.png".into()) }];
        let t = toml::to_string_pretty(&Fichier { comptes: c.clone(), domaines: domaines.clone() }).unwrap();
        let relu: Fichier = toml::from_str(&t).unwrap();
        assert_eq!(relu.comptes, c);
        assert_eq!(relu.domaines, domaines);
    }

    #[test]
    fn les_comptes_se_regroupent_par_domaine_dans_l_ordre() {
        let c = |email: &str| Compte { email: email.into(), ..importer_himalaya(HIMALAYA).unwrap()[0].clone() };
        let comptes = [c("a@d6soft.fr"), c("b@exemple.net"), c("c@D6soft.fr"), c("d@autre.com")];
        assert_eq!(ordre_par_domaine(&comptes), vec![0, 2, 1, 3]);
        assert_eq!(locale("jean.martin@exemple.fr"), "jean.martin");
    }

    #[test]
    fn un_compte_se_deplace_sans_quitter_son_domaine() {
        let c = |email: &str| Compte { email: email.into(), ..importer_himalaya(HIMALAYA).unwrap()[0].clone() };
        let emails = |v: Vec<Compte>| v.into_iter().map(|c| c.email).collect::<Vec<_>>();
        // Affiché : a@d6soft, c@d6soft, b@exemple.net, d@autre.
        let comptes = [c("a@d6soft.fr"), c("b@exemple.net"), c("c@d6soft.fr"), c("d@autre.com")];
        // Dans le domaine : c passe devant a.
        assert_eq!(emails(deplacer(&comptes, 1, 0)), ["c@d6soft.fr", "a@d6soft.fr", "b@exemple.net", "d@autre.com"]);
        // d devant le premier compte d6soft : autre.com passe en tête.
        assert_eq!(emails(deplacer(&comptes, 3, 0)), ["d@autre.com", "a@d6soft.fr", "c@d6soft.fr", "b@exemple.net"]);
        // a au milieu de exemple.net : il reste avec c, et d6soft garde sa place grâce à c.
        assert_eq!(emails(deplacer(&comptes, 0, 2)), ["c@d6soft.fr", "a@d6soft.fr", "b@exemple.net", "d@autre.com"]);
    }
}

/// `#rrggbb` → couleur ; `None` si mal formé.
/// `#rrggbb`, `rrggbb` ou la forme courte `#rgb`.
pub fn teinte_hex(couleur: &str) -> Option<egui::Color32> {
    let h = couleur.trim().trim_start_matches('#');
    if h.len() == 3 && h.is_ascii() {
        let long: String = h.chars().flat_map(|c| [c, c]).collect();
        return teinte_hex(&long);
    }
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let o = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some(egui::Color32::from_rgb(o(0)?, o(2)?, o(4)?))
}
