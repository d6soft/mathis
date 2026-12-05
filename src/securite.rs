//! Sécurité d'un message affiché : liens, traceurs, pièces jointes, usurpation.
//!
//! Tout se juge **hors ligne**, sur le message seul. Interroger un lien ou une
//! image pour les « vérifier » préviendrait justement l'expéditeur que le
//! message a été lu : c'est ce que les traceurs attendent.

/// Ce qu'on sait d'un lien avant de l'ouvrir.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalyseLien {
    pub url: String,
    /// Domaine réel de la destination (vide si l'adresse est illisible).
    pub domaine: String,
    /// L'adresse sans ses paramètres de suivi, si elle en avait.
    pub propre: Option<String>,
    pub alertes: Vec<String>,
}

/// Raccourcisseurs : la destination réelle est cachée derrière eux.
const RACCOURCISSEURS: &[&str] = &[
    "bit.ly", "tinyurl.com", "t.co", "goo.gl", "ow.ly", "is.gd", "buff.ly", "rebrand.ly", "cutt.ly", "t.ly", "shorturl.at", "rb.gy",
];

/// Redirecteurs de suivi des routeurs d'envoi : le clic passe par eux avant la
/// destination, qu'on ne voit donc pas.
const REDIRECTEURS: &[&str] = &[
    "list-manage.com", "mailchi.mp", "sendgrid.net", "hubspotlinks.com", "hs-sites.com", "sendibt2.com", "sendibt3.com",
    "r.mail", "email.mg", "mailgun.org", "mandrillapp.com", "sparkpostmail.com", "awstrack.me", "ct.sendgrid.net", "exacttarget.com",
];

/// Paramètres qui ne servent qu'à suivre le clic.
const PARAMETRES_SUIVI: &[&str] = &["fbclid", "gclid", "yclid", "mc_eid", "mc_cid", "_hsenc", "_hsmi", "mkt_tok", "igshid", "msclkid", "oly_enc_id", "oly_anon_id", "vero_id"];

/// Les morceaux d'une adresse web, découpés à la main : pas de dépendance pour
/// si peu, et on veut voir `utilisateur@` que les analyseurs masquent.
struct Morceaux<'a> {
    schema: &'a str,
    utilisateur: Option<&'a str>,
    hote: &'a str,
    requete: Option<&'a str>,
}

fn decouper(url: &str) -> Option<Morceaux<'_>> {
    let (schema, reste) = url.split_once("://")?;
    let fin_autorite = reste.find(['/', '?', '#']).unwrap_or(reste.len());
    let autorite = &reste[..fin_autorite];
    let (utilisateur, hote_port) = match autorite.rsplit_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, autorite),
    };
    let hote = if hote_port.starts_with('[') {
        hote_port.split(']').next().map(|h| &h[1..]).unwrap_or(hote_port)
    } else {
        hote_port.split(':').next().unwrap_or(hote_port)
    };
    let requete = reste[fin_autorite..].split_once('?').map(|(_, q)| q.split('#').next().unwrap_or(q));
    Some(Morceaux { schema, utilisateur, hote, requete })
}

/// Le domaine « enregistrable » : `news.amazon.co.uk` → `amazon.co.uk`.
fn racine(hote: &str) -> String {
    psl::domain_str(hote).unwrap_or(hote).to_lowercase()
}

/// Un domaine lisible dans un texte affiché (« www.paypal.com », « https://… »).
fn domaine_du_texte(texte: &str) -> Option<String> {
    let t = texte.trim().trim_end_matches(['/', '.', ',']);
    let t = t.strip_prefix("https://").or_else(|| t.strip_prefix("http://")).unwrap_or(t);
    let hote = t.split(['/', '?', '#', ' ']).next()?;
    let ressemble = hote.contains('.') && !hote.contains('@') && hote.chars().all(|c| c.is_alphanumeric() || c == '.' || c == '-');
    (ressemble && psl::domain_str(hote).is_some()).then(|| racine(hote))
}

pub fn analyser_lien(texte_affiche: &str, url: &str) -> AnalyseLien {
    let url = url.trim().to_string();
    let mut alertes = Vec::new();
    let Some(m) = decouper(&url) else {
        if !url.to_lowercase().starts_with("mailto:") {
            alertes.push("adresse illisible".into());
        }
        return AnalyseLien { domaine: String::new(), propre: None, alertes, url };
    };
    let hote = m.hote.to_lowercase();
    let domaine = racine(&hote);
    match m.schema.to_lowercase().as_str() {
        "https" => {}
        "http" => alertes.push("connexion non chiffrée (http)".into()),
        autre => alertes.push(format!("protocole inhabituel : {autre}")),
    }
    if let Some(u) = m.utilisateur {
        alertes.push(format!("« {u}@ » devant le domaine : le vrai site est {hote}"));
    }
    if hote.parse::<std::net::IpAddr>().is_ok() {
        alertes.push("adresse IP brute au lieu d'un nom de domaine".into());
    }
    if hote.split('.').any(|l| l.starts_with("xn--")) || !hote.is_ascii() {
        alertes.push("domaine en caractères internationaux (punycode) : lettres imitées possibles".into());
    }
    if RACCOURCISSEURS.contains(&domaine.as_str()) {
        alertes.push(format!("raccourcisseur ({domaine}) : la destination réelle est cachée"));
    } else if REDIRECTEURS.iter().any(|r| hote == *r || hote.ends_with(&format!(".{r}"))) || hote.starts_with("click.") || hote.starts_with("clicks.") {
        alertes.push("lien de suivi du routeur d'envoi : la destination finale n'est pas visible".into());
    }
    if let Some(annonce) = domaine_du_texte(texte_affiche) {
        if annonce != domaine {
            alertes.push(format!("le texte annonce {annonce}, le lien mène à {domaine}"));
        }
    }
    let propre = m.requete.and_then(|q| {
        let gardes: Vec<&str> = q
            .split('&')
            .filter(|p| {
                let nom = p.split('=').next().unwrap_or("").to_lowercase();
                !(nom.starts_with("utm_") || PARAMETRES_SUIVI.contains(&nom.as_str()))
            })
            .collect();
        if gardes.len() == q.split('&').count() {
            return None;
        }
        let base = &url[..url.find('?').unwrap_or(url.len())];
        let ancre = url.find('#').map(|i| &url[i..]).unwrap_or("");
        Some(if gardes.is_empty() { format!("{base}{ancre}") } else { format!("{base}?{}{ancre}", gardes.join("&")) })
    });
    AnalyseLien { url, domaine, propre, alertes }
}

/// Une image est un traceur si elle est minuscule (1×1, 0×0…) ou si son adresse
/// en a la forme. Elle n'est alors jamais chargée, même images affichées.
pub fn est_traceur(src: &str, largeur: Option<u32>, hauteur: Option<u32>) -> bool {
    if matches!((largeur, hauteur), (Some(l), _) | (_, Some(l)) if l <= 2) {
        return true;
    }
    let s = src.to_lowercase();
    // Un GIF sans taille déclarée dont l'adresse porte des paramètres : un
    // pixel personnalisé (`envois/1773389_71654.gif?s=24092026074524`, mail du
    // 24/09 : identifiant du destinataire et heure d'envoi). Les vraies images
    // d'un mail sont en PNG ou JPEG, ou déclarent leur taille.
    if largeur.is_none() && hauteur.is_none() {
        if let Some((chemin, _)) = s.split_once('?') {
            if chemin.ends_with(".gif") {
                return true;
            }
        }
    }
    ["/open", "/track", "pixel", "beacon", "/wf/open", "/o.gif", "/e/o/", "open.aspx", "trk.", "/imp?", "tracking"].iter().any(|m| s.contains(m))
}

/// Le domaine d'une image distante, pour la liste des traceurs.
pub fn domaine_image(src: &str) -> String {
    decouper(src).map(|m| racine(m.hote)).unwrap_or_default()
}

/// Une pièce jointe à ne pas ouvrir sans réfléchir, et pourquoi.
pub fn piece_dangereuse(nom: &str) -> Option<String> {
    const EXECUTABLES: &[&str] = &[
        "exe", "scr", "com", "bat", "cmd", "pif", "msi", "js", "jse", "vbs", "vbe", "wsf", "hta", "ps1", "jar", "lnk", "reg", "cpl", "sh",
        "appimage", "deb", "rpm", "iso", "img", "dmg", "apk",
    ];
    const MACROS: &[&str] = &["docm", "xlsm", "pptm", "dotm", "xltm", "xlam", "ppsm"];
    let bas = nom.trim().to_lowercase();
    let parties: Vec<&str> = bas.split('.').collect();
    let ext = *parties.last()?;
    if parties.len() >= 3 && EXECUTABLES.contains(&ext) {
        return Some(format!("double extension : « {nom} » est un programme (.{ext}) déguisé"));
    }
    if EXECUTABLES.contains(&ext) {
        return Some(format!("programme ou image disque (.{ext}) : ne l'ouvrez que si vous l'attendiez"));
    }
    if MACROS.contains(&ext) {
        return Some(format!("document Office à macros (.{ext}) : n'activez pas les macros"));
    }
    if matches!(ext, "html" | "htm" | "svg") {
        return Some(format!("page web jointe (.{ext}) : forme classique de faux formulaire de connexion"));
    }
    None
}

/// Taille décompressée maximale d'un fichier d'archive ouvert dans l'aperçu.
const ARCHIVE_MAX_OCTETS: u64 = 50 << 20;
/// Au-delà de ce taux de compression, un fichier est traité en bombe.
const ARCHIVE_MAX_TAUX: u64 = 100;
const ARCHIVE_MAX_FICHIERS: usize = 1000;

/// Un fichier d'une archive .zip, tel que son répertoire central le décrit :
/// rien n'est décompressé pour le lister.
#[derive(Debug, Clone, PartialEq)]
pub struct ElementArchive {
    pub rang: usize,
    pub nom: String,
    pub taille: u64,
    pub compresse: u64,
    /// Pourquoi ce fichier ne s'ouvre pas, ou demande prudence.
    pub alerte: Option<String>,
    /// Faux : l'aperçu refuse de le décompresser (bombe, chemin piégé, chiffré).
    pub ouvrable: bool,
}

pub fn est_zip(nom: &str, contenu: &[u8]) -> bool {
    nom.to_lowercase().ends_with(".zip") || contenu.starts_with(b"PK\x03\x04")
}

/// Le contenu d'une archive .zip, contrôlé. `Err` si elle est illisible.
pub fn inventaire_zip(contenu: &[u8]) -> Result<Vec<ElementArchive>, String> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(contenu)).map_err(|e| format!("Archive illisible : {e}"))?;
    if z.len() > ARCHIVE_MAX_FICHIERS {
        return Err(format!("Archive de {} fichiers : trop pour un aperçu", z.len()));
    }
    let mut v = Vec::new();
    for i in 0..z.len() {
        // Un fichier chiffré ne s'ouvre pas sans mot de passe : on le liste quand même.
        let f = match z.by_index_raw(i) {
            Ok(f) => f,
            Err(e) => return Err(format!("Archive illisible : {e}")),
        };
        if f.is_dir() {
            continue;
        }
        let (nom, taille, compresse) = (f.name().to_string(), f.size(), f.compressed_size());
        let alerte_bloquante = if f.enclosed_name().is_none() {
            Some("chemin piégé : il sortirait du dossier d'extraction".to_string())
        } else if f.encrypted() {
            Some("chiffré : illisible sans mot de passe, donc invérifiable".to_string())
        } else if taille > ARCHIVE_MAX_OCTETS {
            Some(format!("{} Mo une fois décompressé : trop pour un aperçu", taille >> 20))
        } else if compresse > 0 && taille / compresse > ARCHIVE_MAX_TAUX && taille > 1 << 20 {
            Some(format!("compressé {} fois : forme de bombe de décompression", taille / compresse))
        } else {
            None
        };
        let base = nom.rsplit('/').next().unwrap_or(&nom).to_lowercase();
        let alerte = alerte_bloquante.clone().or_else(|| piece_dangereuse(&base)).or_else(|| {
            [".zip", ".7z", ".rar", ".gz", ".tgz", ".tar", ".bz2", ".xz", ".cab"]
                .iter()
                .any(|x| base.ends_with(x))
                .then(|| "archive dans l'archive : son contenu n'est pas vérifié".to_string())
        });
        v.push(ElementArchive { rang: i, nom, taille, compresse, alerte, ouvrable: alerte_bloquante.is_none() });
    }
    Ok(v)
}

/// Décompresse le fichier `rang` de l'archive, en mémoire et plafonné : une
/// taille annoncée mensongère ne passe pas le plafond.
pub fn extraire_zip(contenu: &[u8], rang: usize) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(contenu)).map_err(|e| format!("Archive illisible : {e}"))?;
    let f = z.by_index(rang).map_err(|e| format!("Fichier illisible : {e}"))?;
    let mut sortie = Vec::new();
    f.take(ARCHIVE_MAX_OCTETS + 1).read_to_end(&mut sortie).map_err(|e| format!("Décompression impossible : {e}"))?;
    if sortie.len() as u64 > ARCHIVE_MAX_OCTETS {
        return Err("Fichier plus gros que ce qu'annonce l'archive : décompression arrêtée".into());
    }
    Ok(sortie)
}

/// Le danger d'une pièce jointe : son nom, et pour une archive .zip, les
/// fichiers qu'elle contient.
pub fn danger_piece(nom: &str, contenu: &[u8]) -> Option<String> {
    if let Some(d) = piece_dangereuse(nom) {
        return Some(d);
    }
    if !est_zip(nom, contenu) {
        return None;
    }
    match inventaire_zip(contenu) {
        Err(e) => Some(e),
        Ok(v) => v.iter().find_map(|e| e.alerte.as_ref().map(|a| format!("archive à risque : « {} », {a}", e.nom))),
    }
}

/// Un Reply-To qui mène à un autre domaine que l'expéditeur :
/// `(adresse de réponse, adresse de l'expéditeur)`.
pub fn reponse_detournee(de: &str, repondre_a: &str) -> Option<(String, String)> {
    let adresse = crate::cache::adresse(de);
    let r = crate::cache::adresse(repondre_a);
    let dom = |a: &str| a.rsplit_once('@').map(|(_, d)| racine(d)).unwrap_or_default();
    (!repondre_a.trim().is_empty() && !r.is_empty() && dom(&r) != dom(&adresse)).then_some((r, adresse))
}

/// Signes d'usurpation dans les en-têtes : une réponse détournée vers un autre
/// domaine, un nom affiché qui contient une autre adresse.
pub fn usurpation(de: &str, repondre_a: &str) -> Vec<String> {
    let mut alertes = Vec::new();
    let adresse = crate::cache::adresse(de);
    if let Some((r, _)) = reponse_detournee(de, repondre_a) {
        alertes.push(format!("la réponse partira vers {r}, pas vers l'expéditeur {adresse}"));
    }
    // « Service client <support@banque.fr> » : ok. « support@banque.fr <x@ailleurs.io> » : usurpation.
    if let Some(i) = de.rfind('<') {
        let nom = &de[..i];
        if let Some(a) = nom.split_whitespace().map(|m| m.trim_matches(['"', '\'', '(', ')', ','])).find(|m| m.contains('@') && m.contains('.')) {
            if !a.eq_ignore_ascii_case(&adresse) {
                alertes.push(format!("le nom affiché montre {a}, l'adresse réelle est {adresse}"));
            }
        }
    }
    alertes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn un_gif_parametre_sans_taille_est_un_traceur() {
        assert!(est_traceur("https://www.ennelle.fr/images/envois/1773389_71654.gif?s=24092026074524", None, None));
        assert!(!est_traceur("https://www.ennelle.fr/images/envois/1773389_71654.gif?s=1", Some(600), None));
        assert!(!est_traceur("https://exemple.fr/logo.gif", None, None));
        assert!(!est_traceur("https://exemple.fr/logo.png?v=2", None, None));
    }

    #[test]
    fn un_lien_trompeur_se_signale() {
        let a = analyser_lien("www.paypal.com", "http://paypal.com@198.51.100.7/login");
        assert!(a.alertes.iter().any(|x| x.contains("http")), "{:?}", a.alertes);
        assert!(a.alertes.iter().any(|x| x.contains("paypal.com@")), "{:?}", a.alertes);
        assert!(a.alertes.iter().any(|x| x.contains("IP brute")), "{:?}", a.alertes);
        let b = analyser_lien("Mon compte", "https://www.impots.gouv.fr/accueil");
        assert!(b.alertes.is_empty(), "{:?}", b.alertes);
        assert_eq!(b.domaine, "impots.gouv.fr", "gouv.fr est un suffixe public");
        let c = analyser_lien("https://www.amazon.fr", "https://amaz0n-secure.com/fr");
        assert!(c.alertes.iter().any(|x| x.contains("annonce amazon.fr")), "{:?}", c.alertes);
    }

    #[test]
    fn les_parametres_de_suivi_se_retirent() {
        let a = analyser_lien("", "https://x.fr/p?id=3&utm_source=news&fbclid=abc#h");
        assert_eq!(a.propre.as_deref(), Some("https://x.fr/p?id=3#h"));
        assert_eq!(analyser_lien("", "https://x.fr/p?id=3").propre, None);
    }

    fn zip_de(fichiers: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (nom, contenu) in fichiers {
            w.start_file(*nom, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(contenu).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    #[test]
    fn archives_zip_controlees() {
        let sain = zip_de(&[("rapport.xml", b"<feedback/>")]);
        let v = inventaire_zip(&sain).unwrap();
        assert_eq!((v.len(), v[0].ouvrable, v[0].alerte.clone()), (1, true, None));
        assert_eq!(extraire_zip(&sain, v[0].rang).unwrap(), b"<feedback/>");
        assert!(danger_piece("r.zip", &sain).is_none());
        // Un programme zippé rend l'archive à risque, sans empêcher de la lister.
        let exe = zip_de(&[("facture.pdf.exe", b"MZ")]);
        assert!(danger_piece("facture.zip", &exe).unwrap().contains("double extension"));
        // Chemin qui sort du dossier d'extraction : listé, jamais ouvert.
        let piege = zip_de(&[("../../.bashrc", b"x")]);
        assert!(!inventaire_zip(&piege).unwrap()[0].ouvrable);
        // 20 Mo de zéros : taux de compression d'une bombe.
        let bombe = zip_de(&[("zeros.bin", &vec![0u8; 20 << 20])]);
        let b = &inventaire_zip(&bombe).unwrap()[0];
        assert!(!b.ouvrable && b.alerte.as_ref().unwrap().contains("bombe"));
        assert!(inventaire_zip(b"PK\x03\x04pas un zip").is_err());
    }

    #[test]
    fn traceurs_pieces_et_usurpation() {
        assert!(est_traceur("https://x.io/a.gif", Some(1), Some(1)));
        assert!(est_traceur("https://t.sendgrid.net/wf/open?upn=x", None, None));
        assert!(!est_traceur("https://cdn.x.io/logo.png", Some(120), Some(40)));
        assert!(piece_dangereuse("facture.pdf.exe").unwrap().contains("double"));
        assert!(piece_dangereuse("devis.docm").is_some());
        assert!(piece_dangereuse("devis.pdf").is_none());
        assert_eq!(usurpation("Banque <info@banque.fr>", "").len(), 0);
        assert_eq!(usurpation("Banque <info@banque.fr>", "pirate@ailleurs.io").len(), 1);
        assert_eq!(usurpation("support@banque.fr <x@ailleurs.io>", "").len(), 1);
    }
}
