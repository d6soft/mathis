//! Cache local des mails en Maildir.
//!
//! `~/.local/share/mathis/<compte>/<dossier>/{cur,new,tmp}` : un Maildir par
//! dossier IMAP, nom décodé (`INBOX.Sant&AOk-` → `INBOX/Santé`). Les fichiers
//! portent le nom Maildir standard `<ts>.M<uid>.mathis,U=<uid>:2,<drapeaux>`
//! (`!2,` sous Windows ; S lu, F suivi, R répondu, D brouillon, T supprimé) : mutt, notmuch ou grep
//! les lisent tels quels.
//!
//! À côté, `.mathis.json` tient l'état de synchronisation du dossier
//! (UIDVALIDITY, UIDNEXT, HIGHESTMODSEQ) et l'index des en-têtes : la liste
//! s'affiche depuis lui, sans ouvrir des milliers de fichiers.
//!
//! Le serveur reste maître : le cache n'est écrit que par la synchronisation,
//! ou après qu'une action a été confirmée par le serveur.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::imap::{Enveloppe, Message, Page};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Entree {
    pub fichier: String,
    pub de: String,
    pub sujet: String,
    pub date: String,
    pub horodatage: i64,
    pub drapeaux: Vec<String>,
    pub taille: u32,
    /// Extensions des pièces jointes (`pdf`, `docx`…), hors images insérées
    /// dans le corps. `None` : pas encore lu (index d'avant ce champ).
    #[serde(default)]
    pub pieces: Option<Vec<String>>,
    /// Marqué prioritaire par l'expéditeur.
    #[serde(default)]
    pub important: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Index {
    pub uidvalidity: u32,
    pub uidnext: u32,
    #[serde(default)]
    pub highestmodseq: Option<u64>,
    /// La première synchronisation est allée au bout.
    #[serde(default)]
    pub complet: bool,
    /// Version du calcul des pièces jointes des entrées (`reparer_pieces`).
    #[serde(default)]
    pub version_pieces: u32,
    pub messages: BTreeMap<u32, Entree>,
}

/// À incrémenter quand `extensions_pieces` change de résultat, ou qu'un
/// champ tiré du message s'ajoute à l'index (4 : `important`).
const VERSION_PIECES: u32 = 5;

/// Séparateur Maildir des drapeaux : `:2,` ; `!2,` sous Windows, où `:` est
/// interdit dans un nom de fichier (usage des Maildir portés sous Windows).
const DRAPEAUX: &str = if cfg!(windows) { "!2," } else { ":2," };

/// La racine du cache.
pub fn racine() -> PathBuf {
    crate::config::donnees()
}

/// Le Maildir d'un dossier : nom décodé, séparateur du serveur remplacé par `/`.
pub fn chemin(compte: &str, dossier: &str, delimiteur: Option<&str>) -> PathBuf {
    let decode = crate::imap::decoder_mutf7(dossier);
    let mut p = racine().join(nettoyer(compte));
    let parties: Vec<&str> = match delimiteur.filter(|d| !d.is_empty()) {
        Some(d) => decode.split(d).collect(),
        None => vec![decode.as_str()],
    };
    for x in parties {
        p = p.join(nettoyer(x));
    }
    p
}

/// Le séparateur de dossiers du serveur d'un compte, noté par la
/// synchronisation : il faut le connaître pour retrouver un Maildir.
pub fn delimiteur(compte: &str) -> Option<String> {
    std::fs::read_to_string(racine().join(nettoyer(compte)).join(".delimiteur")).ok().map(|s| s.trim().to_string())
}

pub fn noter_delimiteur(compte: &str, d: &str) {
    let dir = racine().join(nettoyer(compte));
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join(".delimiteur"), d);
}

/// Un dossier tel que noté dans `.dossiers.json`.
#[derive(Serialize, Deserialize)]
struct DossierNote {
    nom: String,
    delimiteur: Option<String>,
    selectionnable: bool,
    role: Option<String>,
}

/// Note l'arborescence du compte, pour l'afficher hors ligne.
pub fn noter_dossiers(compte: &str, dossiers: &[crate::imap::Dossier]) {
    let notes: Vec<DossierNote> = dossiers
        .iter()
        .map(|d| DossierNote {
            nom: d.nom.clone(),
            delimiteur: d.delimiteur.clone(),
            selectionnable: d.selectionnable,
            role: d.role.map(String::from),
        })
        .collect();
    let dir = racine().join(nettoyer(compte));
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(t) = serde_json::to_string(&notes) {
        let _ = std::fs::write(dir.join(".dossiers.json"), t);
    }
    // Une liste sans INBOX n'est pas une liste : c'est une connexion morte, et
    // elle viderait tout le cache (cf. l'incident du 21/09).
    if dossiers.iter().any(|d| d.nom.eq_ignore_ascii_case("INBOX")) {
        let attendus = dossiers.iter().map(|d| chemin(compte, &d.nom, d.delimiteur.as_deref())).collect();
        for p in purger_disparus(&dir, &attendus) {
            tracing::info!("[cache] {compte} : {} retiré (absent du serveur)", p.display());
        }
    }
}

/// Retire du cache les Maildirs de `base` absents de `attendus` (supprimés
/// dans Mathis ou ailleurs) et rend ceux qui sont partis.
fn purger_disparus(base: &Path, attendus: &std::collections::HashSet<PathBuf>) -> Vec<PathBuf> {
    let mut maildirs = Vec::new();
    let mut a_voir = vec![base.to_path_buf()];
    while let Some(p) = a_voir.pop() {
        let Ok(entrees) = std::fs::read_dir(&p) else { continue };
        for e in entrees.flatten() {
            let sous = e.path();
            if sous.is_dir() && !matches!(e.file_name().to_str(), Some("cur" | "new" | "tmp")) {
                a_voir.push(sous);
            }
        }
        if p.join(".mathis.json").exists() {
            maildirs.push(p);
        }
    }
    // Les plus profonds d'abord : un parent se retire une fois ses enfants partis.
    maildirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    let partis: Vec<PathBuf> = maildirs.into_iter().filter(|p| !attendus.contains(p)).collect();
    for p in &partis {
        for f in ["cur", "new", "tmp"] {
            let _ = std::fs::remove_dir_all(p.join(f));
        }
        let _ = std::fs::remove_file(p.join(".mathis.json"));
        // Vide, il part ; sinon il abrite encore un dossier suivi.
        let _ = std::fs::remove_dir(p);
    }
    partis
}

/// La dernière arborescence connue du compte : hors ligne, le serveur ne peut
/// plus la donner.
pub fn dossiers_connus(compte: &str) -> Option<Vec<crate::imap::Dossier>> {
    const ROLES: [&str; 6] = ["inbox", "sent", "drafts", "trash", "junk", "archive"];
    let t = std::fs::read_to_string(racine().join(nettoyer(compte)).join(".dossiers.json")).ok()?;
    let notes: Vec<DossierNote> = serde_json::from_str(&t).ok()?;
    Some(
        notes
            .into_iter()
            .map(|n| crate::imap::Dossier {
                role: n.role.and_then(|r| ROLES.into_iter().find(|x| *x == r)),
                nom: n.nom,
                delimiteur: n.delimiteur,
                selectionnable: n.selectionnable,
            })
            .collect(),
    )
}

/// Le compte pseudo des dossiers locaux : un Maildir comme les autres,
/// sur le poste seulement, que la synchronisation ne touche jamais.
pub const LOCAL: &str = "Local";
/// Sa corbeille, créée au premier besoin : supprimer y range, vider efface.
pub const CORBEILLE_LOCALE: &str = "Corbeille";

/// Les dossiers locaux, triés, la corbeille comprise (créée s'il le faut).
pub fn dossiers_locaux() -> Vec<crate::imap::Dossier> {
    if dossier(LOCAL, CORBEILLE_LOCALE).is_none() {
        let _ = creer_local(CORBEILLE_LOCALE);
    }
    let mut v: Vec<crate::imap::Dossier> = tous(LOCAL)
        .into_iter()
        .map(|(nom, _)| crate::imap::Dossier {
            role: (nom == CORBEILLE_LOCALE).then_some("trash"),
            nom,
            delimiteur: Some("/".into()),
            selectionnable: true,
        })
        .collect();
    v.sort_by_key(|d| crate::imap::decoder_mutf7(&d.nom).to_lowercase());
    v
}

/// Crée un dossier local (`nom` en UTF-7 modifié, `/` entre les niveaux).
pub fn creer_local(nom: &str) -> Result<()> {
    anyhow::ensure!(!nom.trim().is_empty(), "nom vide");
    noter_delimiteur(LOCAL, "/");
    anyhow::ensure!(dossier(LOCAL, nom).is_none(), "{} existe déjà", crate::imap::decoder_mutf7(nom));
    let mut d = Dossier::ouvrir(LOCAL, nom, Some("/"))?;
    d.index.uidvalidity = 1;
    d.index.uidnext = 1;
    d.index.complet = true;
    d.enregistrer()
}

/// Supprime un dossier local vide et sans sous-dossier ; rend le refus sinon.
pub fn supprimer_local(nom: &str) -> Result<()> {
    let d = dossier(LOCAL, nom).context("dossier local inconnu")?;
    let lisible = crate::imap::decoder_mutf7(nom);
    anyhow::ensure!(d.index.messages.is_empty(), "{lisible} contient {} message(s) : à vider d'abord", d.index.messages.len());
    let prefixe = format!("{nom}/");
    anyhow::ensure!(!tous(LOCAL).iter().any(|(n, _)| n.starts_with(&prefixe)), "{lisible} a des sous-dossiers : à supprimer d'abord");
    for f in ["cur", "new", "tmp"] {
        let _ = std::fs::remove_dir_all(d.chemin.join(f));
    }
    std::fs::remove_file(d.chemin.join(".mathis.json"))?;
    let _ = std::fs::remove_dir(&d.chemin);
    Ok(())
}

/// Range un message brut dans un dossier local ; rend son UID local.
pub fn deposer_local(nom: &str, brut: &[u8], drapeaux: Vec<String>) -> Result<u32> {
    let mut d = dossier(LOCAL, nom).with_context(|| format!("dossier local {} inconnu", crate::imap::decoder_mutf7(nom)))?;
    let uid = d.index.uidnext.max(1);
    let recu = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|t| t.as_secs() as i64).unwrap_or(0);
    d.ajouter(uid, drapeaux, recu, brut)?;
    d.index.uidnext = uid + 1;
    d.enregistrer()?;
    Ok(uid)
}

/// Vrai si le dossier local contient déjà ce `Message-ID` (copie rejouée).
pub fn local_a_message_id(nom: &str, message_id: &str) -> bool {
    let Some(d) = dossier(LOCAL, nom) else { return false };
    d.index.messages.values().any(|e| {
        std::fs::read(d.chemin.join("cur").join(&e.fichier))
            .ok()
            .and_then(|b| mail_parser::MessageParser::default().parse_headers(&b).and_then(|m| m.message_id().map(|x| x == message_id)))
            .unwrap_or(false)
    })
}

/// Le dossier en cache, s'il a déjà été synchronisé.
pub fn dossier(compte: &str, dossier: &str) -> Option<Dossier> {
    Dossier::lire(compte, dossier, delimiteur(compte).as_deref())
}

/// Répercute un drapeau confirmé par le serveur.
pub fn poser_drapeau(compte: &str, nom: &str, uid: u32, drapeau: &str, poser: bool) {
    let Some(mut d) = dossier(compte, nom) else { return };
    let Some(e) = d.index.messages.get(&uid) else { return };
    let mut f: Vec<String> = e.drapeaux.iter().filter(|x| *x != drapeau).cloned().collect();
    if poser {
        f.push(drapeau.to_string());
    }
    d.drapeaux(uid, f);
    let _ = d.enregistrer();
}

/// Répercute un déplacement ou une suppression confirmé par le serveur. Le
/// message réapparaîtra dans son nouveau dossier à la synchronisation.
pub fn retirer(compte: &str, nom: &str, uid: u32) {
    let Some(mut d) = dossier(compte, nom) else { return };
    d.retirer(uid);
    let _ = d.enregistrer();
}

/// Les messages en cache d'un expéditeur, ou de tout son domaine, dans tous
/// les dossiers des `comptes` hors spam, corbeille, envoyés et brouillons :
/// `(compte, dossier, uids)` et le nombre d'expéditeurs distincts.
pub fn de_l_expediteur(comptes: &[String], valeur: &str, domaine: bool) -> (Vec<(String, String, Vec<u32>)>, usize) {
    let mut groupes = Vec::new();
    let mut expediteurs = std::collections::BTreeSet::new();
    for compte in comptes {
        let connus = dossiers_connus(compte).unwrap_or_default();
        let (spam, _) = crate::spam::dossiers_spam(&connus);
        let exclu = |nom: &str| spam.iter().any(|s| s == nom) || connus.iter().any(|d| d.nom == nom && matches!(d.role, Some("trash" | "sent" | "drafts" | "junk")));
        for (nom, d) in tous(compte) {
            if exclu(&nom) {
                continue;
            }
            let uids: Vec<u32> = d
                .index
                .messages
                .iter()
                .filter_map(|(uid, e)| {
                    let a = crate::spam::normaliser(&adresse(&e.de));
                    crate::spam::correspond(&a, valeur, domaine).then(|| {
                        expediteurs.insert(a);
                        *uid
                    })
                })
                .collect();
            if !uids.is_empty() {
                groupes.push((compte.clone(), nom, uids));
            }
        }
    }
    (groupes, expediteurs.len())
}

/// Tous les dossiers en cache d'un compte : `(nom IMAP, Dossier)`. Le nom IMAP
/// est reconstruit depuis le chemin, séparateur et encodage compris.
pub fn tous(compte: &str) -> Vec<(String, Dossier)> {
    parcourir(compte)
        .into_iter()
        .filter_map(|(nom, p)| {
            let index = serde_json::from_str::<Index>(&std::fs::read_to_string(p.join(".mathis.json")).ok()?).ok()?;
            Some((nom, Dossier { chemin: p, index }))
        })
        .collect()
}

/// Les dossiers en cache d'un compte qui ont un index : `(nom serveur, Maildir)`.
fn parcourir(compte: &str) -> Vec<(String, PathBuf)> {
    let base = racine().join(nettoyer(compte));
    let delim = delimiteur(compte).unwrap_or_else(|| ".".into());
    let mut sortie = Vec::new();
    let mut pile = vec![base.clone()];
    while let Some(dir) = pile.pop() {
        let Ok(entrees) = std::fs::read_dir(&dir) else { continue };
        for e in entrees.flatten() {
            let p = e.path();
            if !p.is_dir() || matches!(p.file_name().and_then(|n| n.to_str()), Some("cur" | "new" | "tmp")) {
                continue;
            }
            pile.push(p.clone());
            if p.join(".mathis.json").exists() {
                let rel = p.strip_prefix(&base).unwrap_or(&p);
                let nom = rel
                    .components()
                    .map(|c| crate::imap::encoder_mutf7(&c.as_os_str().to_string_lossy()))
                    .collect::<Vec<_>>()
                    .join(&delim);
                sortie.push((nom, p));
            }
        }
    }
    sortie
}

/// La date d'écriture de chaque index du cache, tous comptes : `(compte,
/// dossier) → date`. Un simple `stat` par dossier, rien n'est lu.
pub fn dates_index() -> std::collections::HashMap<(String, String), std::time::SystemTime> {
    let Ok(comptes) = std::fs::read_dir(racine()) else { return Default::default() };
    comptes
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .flat_map(|compte| {
            parcourir(&compte).into_iter().filter_map(move |(dossier, p)| {
                let date = std::fs::metadata(p.join(".mathis.json")).and_then(|m| m.modified()).ok()?;
                Some(((compte.clone(), dossier), date))
            })
        })
        .collect()
}

/// Un segment de chemin sûr : ni `/`, ni `..`, ni vide.
fn nettoyer(s: &str) -> String {
    let t: String = s.chars().map(|c| if matches!(c, '/' | '\\' | '\0') { '_' } else { c }).collect();
    match t.as_str() {
        "" | "." | ".." => "_".to_string(),
        _ => t,
    }
}

/// Les drapeaux IMAP (`Seen`, `Flagged`…) en lettres Maildir, triées.
pub fn lettres(drapeaux: &[String]) -> String {
    let mut l: Vec<char> = drapeaux
        .iter()
        .filter_map(|d| match d.as_str() {
            "Draft" => Some('D'),
            "Flagged" => Some('F'),
            "Answered" => Some('R'),
            "Seen" => Some('S'),
            "Deleted" => Some('T'),
            _ => None,
        })
        .collect();
    l.sort_unstable();
    l.dedup();
    l.into_iter().collect()
}

pub struct Dossier {
    pub chemin: PathBuf,
    pub index: Index,
}

impl Dossier {
    pub fn ouvrir(compte: &str, dossier: &str, delimiteur: Option<&str>) -> Result<Self> {
        let chemin = chemin(compte, dossier, delimiteur);
        for sous in ["cur", "new", "tmp"] {
            std::fs::create_dir_all(chemin.join(sous)).with_context(|| format!("création de {}", chemin.display()))?;
        }
        let index = std::fs::read_to_string(chemin.join(".mathis.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let mut d = Self { chemin, index };
        d.reparer_sujets();
        d.reparer_pieces();
        Ok(d)
    }

    /// Les sujets indexés avant le recollage des mots encodés (`imap::sujet`)
    /// gardent leurs `�` : ils sont relus une fois dans le message en cache.
    fn reparer_sujets(&mut self) {
        let cur = self.chemin.join("cur");
        let mut change = false;
        for e in self.index.messages.values_mut().filter(|e| e.sujet.contains('\u{FFFD}')) {
            let Ok(brut) = std::fs::read(cur.join(&e.fichier)) else { continue };
            let Some(m) = mail_parser::MessageParser::default().parse_headers(&brut[..]) else { continue };
            if let Some(s) = crate::imap::sujet(&m).filter(|s| *s != e.sujet) {
                e.sujet = s;
                change = true;
            }
        }
        if change {
            let _ = self.enregistrer();
        }
    }

    /// Un index d'avant `VERSION_PIECES` est complété une fois : pièces (les
    /// images jointes par Gmail portent un `Content-ID`) et priorité.
    fn reparer_pieces(&mut self) {
        if self.index.version_pieces >= VERSION_PIECES {
            return;
        }
        let cur = self.chemin.join("cur");
        for e in self.index.messages.values_mut() {
            let Ok(brut) = std::fs::read(cur.join(&e.fichier)) else { continue };
            if e.pieces.is_some() {
                e.pieces = Some(extensions_pieces(&brut));
            }
            e.important = mail_parser::MessageParser::default().parse_headers(&brut[..]).is_some_and(|m| crate::imap::prioritaire(&m));
        }
        self.index.version_pieces = VERSION_PIECES;
        let _ = self.enregistrer();
    }

    /// Lecture seule : l'index d'un dossier jamais synchronisé est vide.
    pub fn lire(compte: &str, dossier: &str, delimiteur: Option<&str>) -> Option<Self> {
        let chemin = chemin(compte, dossier, delimiteur);
        let index = serde_json::from_str(&std::fs::read_to_string(chemin.join(".mathis.json")).ok()?).ok()?;
        Some(Self { chemin, index })
    }

    /// Écrit l'index, atomiquement : la fenêtre peut le lire à tout moment.
    pub fn enregistrer(&self) -> Result<()> {
        let tmp = self.chemin.join(".mathis.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&self.index)?)?;
        std::fs::rename(tmp, self.chemin.join(".mathis.json"))?;
        Ok(())
    }

    /// Range un message téléchargé : écrit dans `tmp/`, puis renommé dans
    /// `cur/` — jamais de fichier à moitié écrit dans le Maildir.
    pub fn ajouter(&mut self, uid: u32, drapeaux: Vec<String>, recu: i64, brut: &[u8]) -> Result<()> {
        let fichier = format!("{recu}.M{uid}.mathis,U={uid}{DRAPEAUX}{}", lettres(&drapeaux));
        let tmp = self.chemin.join("tmp").join(&fichier);
        std::fs::write(&tmp, brut)?;
        std::fs::rename(&tmp, self.chemin.join("cur").join(&fichier))?;
        let entete = mail_parser::MessageParser::default().parse_headers(brut);
        let important = entete.as_ref().is_some_and(crate::imap::prioritaire);
        let (de, sujet, date, horodatage) = match &entete {
            Some(m) => {
                let (date, ts) = crate::imap::date_lisible(m.date());
                (crate::imap::adresses(m.from()), crate::imap::sujet(m).unwrap_or_else(|| "(sans objet)".into()), date, ts)
            }
            None => (String::new(), "(illisible)".into(), String::new(), recu),
        };
        let ancien = self.index.messages.insert(
            uid,
            Entree { fichier, de, sujet, date, horodatage: if horodatage == 0 { recu } else { horodatage }, drapeaux, taille: brut.len() as u32, pieces: Some(extensions_pieces(brut)), important },
        );
        if let Some(a) = ancien {
            let _ = std::fs::remove_file(self.chemin.join("cur").join(a.fichier));
        }
        Ok(())
    }

    /// Change les drapeaux d'un message : c'est le nom du fichier qui les porte.
    pub fn drapeaux(&mut self, uid: u32, drapeaux: Vec<String>) {
        let Some(e) = self.index.messages.get_mut(&uid) else { return };
        let base = e.fichier.split(DRAPEAUX).next().unwrap_or(&e.fichier).to_string();
        let nouveau = format!("{base}{DRAPEAUX}{}", lettres(&drapeaux));
        if nouveau != e.fichier {
            let cur = self.chemin.join("cur");
            if std::fs::rename(cur.join(&e.fichier), cur.join(&nouveau)).is_ok() {
                e.fichier = nouveau;
            }
        }
        e.drapeaux = drapeaux;
    }

    /// Le message tel que reçu, octets compris.
    pub fn brut(&self, uid: u32) -> Option<Vec<u8>> {
        std::fs::read(self.chemin.join("cur").join(&self.index.messages.get(&uid)?.fichier)).ok()
    }

    pub fn retirer(&mut self, uid: u32) {
        if let Some(e) = self.index.messages.remove(&uid) {
            let _ = std::fs::remove_file(self.chemin.join("cur").join(e.fichier));
        }
    }

    /// Tout effacer : l'UIDVALIDITY a changé, les UID ne désignent plus rien.
    pub fn vider(&mut self) {
        for uid in self.index.messages.keys().copied().collect::<Vec<_>>() {
            self.retirer(uid);
        }
        self.index = Index::default();
    }

    /// `(non lus, total, octets)` d'après l'index : aucun fichier ouvert.
    /// `(non lus, total, octets, importants non lus)`.
    pub fn compteurs(&self) -> (u32, u32, u64, u32) {
        let m = self.index.messages.values();
        let non_lus = m.clone().filter(|e| !e.drapeaux.iter().any(|x| x == "Seen"));
        let importants = non_lus.clone().filter(|e| e.important).count();
        let octets = m.map(|e| e.taille as u64).sum();
        (non_lus.count() as u32, self.index.messages.len() as u32, octets, importants as u32)
    }

    /// Une page de la liste. `ascendant` : les plus anciens d'abord — le tri
    /// précède le découpage, la page 1 est donc celle des plus anciens.
    pub fn page(&self, page: u32, par_page: u32, ascendant: bool) -> Page {
        let mut tous: Vec<(&u32, &Entree)> = self.index.messages.iter().collect();
        tous.sort_by(|a, b| b.1.horodatage.cmp(&a.1.horodatage).then(b.0.cmp(a.0)));
        if ascendant {
            tous.reverse();
        }
        let enveloppes = tous
            .into_iter()
            .skip((page * par_page) as usize)
            .take(par_page as usize)
            .map(|(uid, e)| Enveloppe {
                uid: *uid,
                dossier: None,
                compte: None,
                de: e.de.clone(),
                sujet: e.sujet.clone(),
                date: e.date.clone(),
                horodatage: e.horodatage,
                lu: e.drapeaux.iter().any(|d| d == "Seen"),
                marque: e.drapeaux.iter().any(|d| d == "Flagged"),
                taille: e.taille,
                pieces: e.pieces.clone().unwrap_or_default(),
                repondu: e.drapeaux.iter().any(|d| d == "Answered"),
                important: e.important,
            })
            .collect();
        Page { total: self.index.messages.len() as u32, enveloppes }
    }

    /// Lit les pièces jointes des messages indexés avant que l'index ne les
    /// retienne, en mémoire seulement. Rend `true` si quelque chose a été lu.
    pub fn completer_pieces(&mut self, uids: &[u32]) -> bool {
        let mut change = false;
        for uid in uids {
            let Some(e) = self.index.messages.get_mut(uid) else { continue };
            if e.pieces.is_none() {
                let brut = std::fs::read(self.chemin.join("cur").join(&e.fichier)).unwrap_or_default();
                e.pieces = Some(extensions_pieces(&brut));
                change = true;
            }
        }
        change
    }

    pub fn message(&self, uid: u32) -> Option<Message> {
        let e = self.index.messages.get(&uid)?;
        let brut = std::fs::read(self.chemin.join("cur").join(&e.fichier)).ok()?;
        crate::imap::analyser(uid, brut).ok()
    }

    /// Recherche : sujet et expéditeur par l'index, puis le texte des messages
    /// par parcours des fichiers. Rend les UID trouvés, les plus récents d'abord.
    pub fn chercher(&self, texte: &str, dans_le_corps: bool) -> Vec<u32> {
        let t = texte.trim().to_lowercase();
        if t.is_empty() {
            return Vec::new();
        }
        let mut trouves: Vec<(&u32, &Entree)> = self
            .index
            .messages
            .iter()
            .filter(|(_, e)| {
                e.sujet.to_lowercase().contains(&t)
                    || e.de.to_lowercase().contains(&t)
                    || (dans_le_corps && corps_contient(&self.chemin.join("cur").join(&e.fichier), &t))
            })
            .collect();
        trouves.sort_by(|a, b| b.1.horodatage.cmp(&a.1.horodatage));
        trouves.into_iter().map(|(u, _)| *u).collect()
    }
}

/// Les champs où chercher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Champs {
    pub de: bool,
    pub a: bool,
    pub sujet: bool,
    pub corps: bool,
}

impl Default for Champs {
    fn default() -> Self {
        Self { de: true, a: true, sujet: true, corps: true }
    }
}

/// Recherche plein texte dans tous les dossiers en cache d'un compte : chaque
/// mot ou `"expression exacte"` doit se trouver dans un des champs choisis, et
/// aucun `-mot` exclu (cf. [`Requete`]). Expéditeur et sujet
/// se lisent dans l'index ; destinataires et corps demandent d'ouvrir le
/// fichier, ce qui n'est fait que si l'index ne suffit pas à conclure.
pub fn chercher_partout(compte: &str, texte: &str, champs: Champs, max: usize) -> Vec<Enveloppe> {
    let requete = Requete::analyser(texte);
    if requete.requis.is_empty() {
        return Vec::new();
    }
    let mut sortie = Vec::new();
    for (nom, d) in tous(compte) {
        for (uid, e) in &d.index.messages {
            let mut rapide = String::new();
            if champs.de {
                rapide.push_str(&e.de);
                rapide.push(SEPARATEUR);
            }
            if champs.sujet {
                rapide.push_str(&e.sujet);
            }
            let lent = (champs.a || champs.corps).then(|| texte_lent(&d.chemin.join("cur").join(&e.fichier), champs));
            if requete.correspond(&normaliser(&rapide), || lent.map(|t| normaliser(&t))) {
                sortie.push(enveloppe(compte, &nom, *uid, e));
            }
        }
    }
    sortie.sort_by(|a, b| b.horodatage.cmp(&a.horodatage));
    sortie.truncate(max);
    sortie
}

/// Sépare deux champs dans le texte comparé : une expression entre guillemets
/// ne doit pas enjamber l'expéditeur et le sujet.
const SEPARATEUR: char = '\u{1}';

/// Une recherche analysée : mots nus et `"expressions exactes"` tous exigés,
/// `-mot` ou `-"expression"` exclus. En minuscules, espaces réduits.
#[derive(Debug, PartialEq)]
pub struct Requete {
    pub requis: Vec<String>,
    pub exclus: Vec<String>,
}

impl Requete {
    pub fn analyser(texte: &str) -> Self {
        let mut r = Requete { requis: Vec::new(), exclus: Vec::new() };
        let mut reste = texte.trim();
        while !reste.is_empty() {
            let exclu = reste.starts_with('-') && reste.len() > 1;
            if exclu {
                reste = &reste[1..];
            }
            let (terme, suite) = match reste.strip_prefix('"') {
                // Guillemet non refermé : l'expression court jusqu'au bout.
                Some(r) => r.split_once('"').unwrap_or((r, "")),
                None => reste.split_once(char::is_whitespace).unwrap_or((reste, "")),
            };
            let terme = normaliser(terme);
            if !terme.is_empty() {
                if exclu { &mut r.exclus } else { &mut r.requis }.push(terme);
            }
            reste = suite.trim_start();
        }
        r
    }

    /// `rapide` : expéditeur et sujet, lus dans l'index. `lent` : destinataires
    /// et corps, qui demandent d'ouvrir le fichier — appelé seulement si
    /// l'index ne suffit pas à conclure. Les deux déjà passés par [`normaliser`].
    pub fn correspond(&self, rapide: &str, lent: impl FnOnce() -> Option<String>) -> bool {
        if self.exclus.iter().any(|t| rapide.contains(t.as_str())) {
            return false;
        }
        let manquants: Vec<&String> = self.requis.iter().filter(|t| !rapide.contains(t.as_str())).collect();
        if manquants.is_empty() && self.exclus.is_empty() {
            return true;
        }
        match lent() {
            Some(l) => manquants.iter().all(|t| l.contains(t.as_str())) && !self.exclus.iter().any(|t| l.contains(t.as_str())),
            None => manquants.is_empty(),
        }
    }
}

/// Minuscules et blancs réduits à une espace : `"votre reçu"` retrouve
/// « Votre\n  reçu » d'un corps de message repassé à la ligne.
fn normaliser(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Non-lus de l'INBOX de chaque compte configuré, d'après le cache.
pub fn non_lus_reception() -> u32 {
    let comptes = crate::comptes::charger().unwrap_or_default();
    comptes.iter().filter_map(|c| dossier(&c.nom, "INBOX")).map(|d| d.compteurs().0).sum()
}

/// Non lus, total et octets de chaque dossier en cache d'un compte, pour
/// l'arborescence : `(nom IMAP, (non lus, total, octets))`.
pub fn compteurs(compte: &str) -> Vec<(String, (u32, u32, u64, u32))> {
    tous(compte).into_iter().map(|(nom, d)| (nom, d.compteurs())).collect()
}

/// L'adresse seule d'un expéditeur affiché : `Nom <a@b.fr>` → `a@b.fr`.
pub fn adresse(de: &str) -> String {
    let a = match (de.rfind('<'), de.rfind('>')) {
        (Some(i), Some(j)) if i < j => &de[i + 1..j],
        _ => de,
    };
    a.trim().to_lowercase()
}

/// Un sujet sans ses préfixes de réponse ou de transfert (`Re:`, `Fwd:`,
/// `TR:`…), pour retrouver les messages d'une même conversation.
pub fn sujet_nu(sujet: &str) -> String {
    let mut s = sujet.trim();
    loop {
        let bas = s.to_lowercase();
        let Some(p) = ["re:", "fwd:", "fw:", "tr:", "réf:", "ref:", "aw:"].iter().find(|p| bas.starts_with(*p)) else { break };
        s = s[p.len()..].trim_start();
    }
    s.to_lowercase()
}

/// Pour le glisser : l'adresse et le sujet de `uid`, les messages du dossier
/// qui ont la même adresse, et le sujet nu (préfixes retirés, minuscules) de
/// chaque message, où chercher les termes saisis.
pub fn identiques(compte: &str, dossier: &str, uid: u32) -> Option<(String, String, Vec<u32>, Vec<(u32, String)>)> {
    let d = self::dossier(compte, dossier)?;
    let e = d.index.messages.get(&uid)?;
    let a = adresse(&e.de);
    let meme_adresse = d.index.messages.iter().filter(|(_, x)| adresse(&x.de) == a).map(|(u, _)| *u).collect();
    let sujets = d.index.messages.iter().map(|(u, x)| (*u, sujet_nu(&x.sujet))).collect();
    Some((a, e.sujet.clone(), meme_adresse, sujets))
}

/// Les termes d'un champ « a, b, c » : sans blancs autour, en minuscules, non vides.
pub fn termes(saisie: &str) -> Vec<String> {
    saisie.split(',').map(|t| t.trim().to_lowercase()).filter(|t| !t.is_empty()).collect()
}

/// Le sujet (déjà en minuscules) contient-il un des termes, ou tous si `tous` ?
pub fn sujet_retenu(sujet: &str, termes: &[String], tous: bool) -> bool {
    !termes.is_empty() && if tous { termes.iter().all(|t| sujet.contains(t.as_str())) } else { termes.iter().any(|t| sujet.contains(t.as_str())) }
}

/// Le filtre de la liste d'un dossier, sur TOUT le dossier et non la page
/// chargée : sujet et expéditeur (même syntaxe que [`Requete`]), non lus,
/// suivis, importants, triés selon `ascendant`. Rend `(messages, nombre trouvé)`.
#[allow(clippy::too_many_arguments)]
pub fn filtrer(compte: &str, dossier: &str, texte: &str, non_lus: bool, suivis: bool, importants: bool, ascendant: bool, max: usize) -> (Vec<Enveloppe>, usize) {
    let Some(d) = self::dossier(compte, dossier) else { return (Vec::new(), 0) };
    let requete = Requete::analyser(texte);
    let mut trouves: Vec<(&u32, &Entree)> = d
        .index
        .messages
        .iter()
        .filter(|(_, e)| {
            let lu = e.drapeaux.iter().any(|x| x == "Seen");
            let suivi = e.drapeaux.iter().any(|x| x == "Flagged");
            (!non_lus || !lu)
                && (!suivis || suivi)
                && (!importants || e.important)
                && requete.correspond(&normaliser(&format!("{}{SEPARATEUR}{}", e.de, e.sujet)), || None)
        })
        .collect();
    trouves.sort_by(|a, b| b.1.horodatage.cmp(&a.1.horodatage).then(b.0.cmp(a.0)));
    if ascendant {
        trouves.reverse();
    }
    let n = trouves.len();
    let enveloppes = trouves
        .into_iter()
        .take(max)
        .map(|(uid, e)| Enveloppe { dossier: None, compte: None, ..enveloppe(compte, dossier, *uid, e) })
        .collect();
    (enveloppes, n)
}

/// Les extensions des pièces jointes d'un message brut, en minuscules. Les
/// images insérées dans le corps (`Content-ID`) n'en sont pas : ce sont des
/// logos et des illustrations, pas des pièces. Les parties sans nom ou `message/*` d'un
/// avis de non-remise (`multipart/report`) non plus ; un message joint sans nom
/// compte comme `eml`.
pub fn extensions_pieces(brut: &[u8]) -> Vec<String> {
    use mail_parser::MimeHeaders;
    let Some(m) = mail_parser::MessageParser::default().parse(brut) else { return Vec::new() };
    let rapport = m.content_type().is_some_and(|c| c.ctype().eq_ignore_ascii_case("multipart") && c.subtype().is_some_and(|s| s.eq_ignore_ascii_case("report")));
    // Corps HTML : une image dont le Content-ID y est cité (<img src="cid:…">)
    // est une image insérée (logo de signature), jamais une pièce jointe.
    let html = m.body_html(0).map(|h| h.into_owned()).unwrap_or_default();
    m.attachments()
        .filter(|p| {
            let technique = p.attachment_name().is_none()
                || p.content_type().is_some_and(|c| c.ctype().eq_ignore_ascii_case("message") || c.subtype().is_some_and(|s| s.eq_ignore_ascii_case("rfc822-headers")));
            !(rapport && technique)
        })
        // Une image n'est écartée que si elle est insérée dans le corps : son
        // Content-ID y est référencé et elle ne se déclare pas « attachment ».
        // Une image jointe qui porte un Content-ID sans être citée reste une
        // vraie pièce (Gmail met un Content-ID à toutes ses pièces).
        .filter(|p| {
            let image = p.content_type().is_some_and(|c| c.ctype().eq_ignore_ascii_case("image"));
            let jointe = p.content_disposition().is_some_and(|d| d.ctype().eq_ignore_ascii_case("attachment"));
            let inseree = image
                && !jointe
                && p.content_id().is_some_and(|cid| html.contains(&format!("cid:{}", cid.trim_matches(['<', '>']))));
            !inseree
        })
        .map(|p| {
            let nom = p.attachment_name().unwrap_or("");
            let ext = nom.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
            let message = p.content_type().is_some_and(|c| c.ctype().eq_ignore_ascii_case("message") && c.subtype().is_some_and(|s| s.eq_ignore_ascii_case("rfc822")));
            if ext.is_empty() && message { "eml".to_string() } else { ext }
        })
        .collect()
}

/// La réponse envoyée à un message : cherchée dans les dossiers Envoyés du
/// compte, parmi les messages dont `In-Reply-To` ou `References` cite son
/// `Message-ID`. La plus récente si plusieurs. `(dossier, uid)`.
pub fn trouver_reponse(compte: &str, dossier: &str, uid: u32) -> Option<(String, u32)> {
    let origine = self::dossier(compte, dossier)?;
    let e = origine.index.messages.get(&uid)?;
    let brut = std::fs::read(origine.chemin.join("cur").join(&e.fichier)).ok()?;
    let id = mail_parser::MessageParser::default().parse_headers(&brut[..])?.message_id()?.to_string();
    let mut trouve: Option<(i64, String, u32)> = None;
    for (nom, d) in tous(compte) {
        if crate::imap::role(&nom, &[]) != Some("sent") {
            continue;
        }
        for (u, x) in &d.index.messages {
            let Ok(b) = std::fs::read(d.chemin.join("cur").join(&x.fichier)) else { continue };
            let Some(h) = mail_parser::MessageParser::default().parse_headers(&b[..]) else { continue };
            let cite = |v: &mail_parser::HeaderValue| match v {
                mail_parser::HeaderValue::Text(t) => t.as_ref() == id,
                mail_parser::HeaderValue::TextList(l) => l.iter().any(|t| t.as_ref() == id),
                _ => false,
            };
            if (cite(h.in_reply_to()) || cite(h.references())) && trouve.as_ref().is_none_or(|t| x.horodatage > t.0) {
                trouve = Some((x.horodatage, nom.clone(), *u));
            }
        }
    }
    trouve.map(|(_, d, u)| (d, u))
}

/// Les adresses auxquelles on a écrit (À et Cc des dossiers Envoyés en cache
/// de ces comptes), de la plus fréquente à la plus rare : le carnet des
/// suggestions de destinataires.
pub fn correspondants(comptes: &[String]) -> Vec<String> {
    let mut freq: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    for compte in comptes {
        for (nom, d) in tous(compte) {
            if crate::imap::role(&nom, &[]) != Some("sent") {
                continue;
            }
            for e in d.index.messages.values() {
                let Ok(b) = std::fs::read(d.chemin.join("cur").join(&e.fichier)) else { continue };
                let Some(h) = mail_parser::MessageParser::default().parse_headers(&b[..]) else { continue };
                for liste in [h.to(), h.cc()].into_iter().flatten() {
                    for a in liste.iter().filter_map(|x| x.address()) {
                        let a = a.trim().to_lowercase();
                        if a.contains('@') {
                            *freq.entry(a).or_default() += 1;
                        }
                    }
                }
            }
        }
    }
    let mut v: Vec<(String, u32)> = freq.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v.into_iter().map(|(a, _)| a).collect()
}

/// Le bouton « New » : les messages non lus, et ceux REÇUS après `depuis`
/// (secondes Unix) même déjà lus ailleurs, dans tous les dossiers du compte
/// sauf indésirables, corbeille, envoyés et brouillons — ce qu'on n'attend
/// pas de voir arriver.
///
/// « Reçu » se lit dans le nom du fichier Maildir (`<INTERNALDATE>.M<uid>…`),
/// pas dans la date d'en-tête, que l'expéditeur choisit.
pub fn nouveaux(compte: &str, depuis: i64, max: usize) -> Vec<Enveloppe> {
    let mut sortie = Vec::new();
    for (nom, d) in tous(compte) {
        if matches!(crate::imap::role(&nom, &[]), Some("junk" | "trash" | "sent" | "drafts")) {
            continue;
        }
        for (uid, e) in &d.index.messages {
            let recu = e.fichier.split('.').next().and_then(|t| t.parse::<i64>().ok()).unwrap_or(e.horodatage);
            if !e.drapeaux.iter().any(|x| x == "Seen") || recu > depuis {
                sortie.push(enveloppe(compte, &nom, *uid, e));
            }
        }
    }
    sortie.sort_by(|a, b| b.horodatage.cmp(&a.horodatage));
    sortie.truncate(max);
    sortie
}

/// Une entrée d'index, telle qu'une liste multi-dossiers l'affiche.
fn enveloppe(compte: &str, dossier: &str, uid: u32, e: &Entree) -> Enveloppe {
    Enveloppe {
        uid,
        dossier: Some(dossier.to_string()),
        compte: Some(compte.to_string()),
        de: e.de.clone(),
        sujet: e.sujet.clone(),
        date: e.date.clone(),
        horodatage: e.horodatage,
        lu: e.drapeaux.iter().any(|x| x == "Seen"),
        marque: e.drapeaux.iter().any(|x| x == "Flagged"),
        taille: e.taille,
        pieces: e.pieces.clone().unwrap_or_default(),
        repondu: e.drapeaux.iter().any(|x| x == "Answered"),
        important: e.important,
    }
}

/// Destinataires et corps d'un message, en minuscules, selon les champs.
fn texte_lent(fichier: &Path, champs: Champs) -> String {
    let Ok(brut) = std::fs::read(fichier) else { return String::new() };
    let Some(m) = mail_parser::MessageParser::default().parse(&brut[..]) else { return String::new() };
    let mut t = String::new();
    if champs.a {
        t.push_str(&crate::imap::adresses(m.to()));
        t.push('\n');
        t.push_str(&crate::imap::adresses(m.cc()));
        t.push('\n');
    }
    if champs.corps {
        match (m.body_text(0), m.body_html(0)) {
            (Some(x), _) if !x.trim().is_empty() => t.push_str(&x),
            (_, Some(h)) => t.push_str(&crate::html::en_texte(&h)),
            _ => {}
        }
    }
    t.to_lowercase()
}

/// Le texte d'un message contient-il `t` (déjà en minuscules) ? Décodé par
/// mail-parser : une recherche sur le brut raterait l'encodage base64 ou
/// quoted-printable.
fn corps_contient(fichier: &Path, t: &str) -> bool {
    let Ok(brut) = std::fs::read(fichier) else { return false };
    let Some(m) = mail_parser::MessageParser::default().parse(&brut[..]) else { return false };
    m.body_text(0).is_some_and(|x| x.to_lowercase().contains(t))
        || m.body_html(0).is_some_and(|x| crate::html::en_texte(&x).to_lowercase().contains(t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn les_termes_du_sujet_se_combinent_en_et_ou_en_ou() {
        let t = termes(" Facture , devis,, ");
        assert_eq!(t, ["facture", "devis"]);
        assert!(sujet_retenu("votre facture de novembre", &t, false));
        assert!(!sujet_retenu("votre facture de novembre", &t, true));
        assert!(sujet_retenu("devis et facture", &t, true));
        assert!(!sujet_retenu("bonjour", &termes(""), false));
    }

    #[test]
    fn une_recherche_distingue_mots_expressions_et_exclusions() {
        let r = Requete::analyser(r#"  "Votre   reçu" don -banque -"nouvelle facture" "#);
        assert_eq!(r.requis, vec!["votre reçu".to_string(), "don".into()]);
        assert_eq!(r.exclus, vec!["banque".to_string(), "nouvelle facture".into()]);
        // Guillemet non refermé, tiret seul : pas de panique, pas de terme vide.
        assert_eq!(Requete::analyser(r#""votre reçu"#).requis, vec!["votre reçu".to_string()]);
        assert_eq!(Requete::analyser("- a"), Requete { requis: vec!["a".into()], exclus: vec![] });
    }

    #[test]
    fn une_expression_exige_des_mots_cote_a_cote() {
        let r = Requete::analyser(r#""votre reçu""#);
        // Le cas de la banque : les deux mots présents, mais séparés.
        assert!(!r.correspond("banque", || Some(normaliser("vous avez reçu votre facture"))));
        assert!(r.correspond(&normaliser("Amicale\u{1}Votre reçu de don"), || panic!("l'index suffit")));
        assert!(r.correspond("mammouth", || Some(normaliser("Voici votre\n reçu"))));
        // Une expression n'enjambe pas deux champs.
        assert!(!r.correspond(&normaliser("votre\u{1}reçu"), || None));
    }

    #[test]
    fn un_mot_exclu_ecarte_le_message_meme_dans_le_corps() {
        let r = Requete::analyser("reçu -banque");
        assert!(!r.correspond("support@banque.com\u{1}reçu", || None));
        assert!(!r.correspond("banque\u{1}reçu", || Some("paiement banque".into())));
        assert!(r.correspond("amicale\u{1}reçu", || Some("merci".into())));
    }

    #[test]
    fn les_drapeaux_imap_deviennent_des_lettres_maildir() {
        assert_eq!(lettres(&["Seen".into(), "Flagged".into(), "Recent".into()]), "FS");
        assert_eq!(lettres(&[]), "");
    }

    #[test]
    fn le_chemin_d_un_dossier_est_decode_et_sur() {
        let p = chemin("alice-test", "INBOX.Sant&AOk-", Some("."));
        assert!(p.ends_with("alice-test/INBOX/Santé"), "{}", p.display());
        let p = chemin("x", "INBOX.../etc", Some("."));
        assert!(!p.to_string_lossy().contains("/../"), "{}", p.display());
    }

    #[test]
    fn adresse_et_sujet_se_ramenent_a_l_essentiel() {
        assert_eq!(adresse("Banque.com <Support@Banque.com>"), "support@banque.com");
        assert_eq!(adresse("a@b.fr"), "a@b.fr");
        assert_eq!(sujet_nu("RE: Fwd: TR: Votre reçu"), "votre reçu");
        assert_eq!(sujet_nu("Relance client"), "relance client", "« Re » sans deux-points n'est pas un préfixe");
    }

    #[test]
    fn les_pieces_jointes_se_lisent_sans_les_images_du_corps() {
        let brut = b"From: a@x.fr\r\nSubject: Devis\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"B\"\r\n\r\n\
--B\r\nContent-Type: text/html\r\n\r\n<p>Voir <img src=\"cid:logo\"></p>\r\n\
--B\r\nContent-Type: image/png\r\nContent-ID: <logo>\r\nContent-Disposition: inline; filename=\"logo.png\"\r\n\r\nPNG\r\n\
--B\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"Devis 2026.PDF\"\r\n\r\n%PDF\r\n\
--B--\r\n";
        assert_eq!(extensions_pieces(brut), vec!["pdf".to_string()]);
        assert!(extensions_pieces(b"From: a@x.fr\r\n\r\ntexte").is_empty());
        // Gmail : Content-ID sur une vraie pièce jointe.
        let gmail = b"From: a@x.fr\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"B\"\r\n\r\n\
--B\r\nContent-Type: text/plain\r\n\r\nPhotos\r\n\
--B\r\nContent-Type: image/jpeg; name=\"photo.jpeg\"\r\nContent-Disposition: attachment; filename=\"photo.jpeg\"\r\nContent-ID: <f_1>\r\n\r\nJPG\r\n\
--B--\r\n";
        assert_eq!(extensions_pieces(gmail), vec!["jpeg".to_string()]);
        // Avis de non-remise : ni le statut ni le message renvoyé ne sont des pièces.
        let ndr = b"From: MAILER-DAEMON@x.fr\r\nMIME-Version: 1.0\r\nContent-Type: multipart/report; report-type=delivery-status; boundary=\"B\"\r\n\r\n\
--B\r\nContent-Type: text/plain\r\n\r\nEchec\r\n\
--B\r\nContent-Type: message/delivery-status; name=\"ATT00001\"\r\nContent-Disposition: attachment; filename=\"ATT00001\"\r\n\r\nAction: failed\r\n\r\n\
--B\r\nContent-Type: message/rfc822\r\n\r\nFrom: a@x.fr\r\nSubject: t\r\n\r\ncorps\r\n\
--B--\r\n";
        assert!(extensions_pieces(ndr).is_empty());
        // Hors avis, un message joint sans nom est un eml.
        let joint = b"From: a@x.fr\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"B\"\r\n\r\n\
--B\r\nContent-Type: text/plain\r\n\r\nVoir\r\n\
--B\r\nContent-Type: message/rfc822\r\n\r\nFrom: b@x.fr\r\nSubject: t\r\n\r\ncorps\r\n\
--B--\r\n";
        assert_eq!(extensions_pieces(joint), vec!["eml".to_string()]);
        // Une image à Content-ID non citée dans le corps est une vraie pièce,
        // même en disposition « inline » : distinguo signature / vraie PJ.
        let img = b"From: a@x.fr\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"B\"\r\n\r\n\
--B\r\nContent-Type: text/html\r\n\r\n<p>Bonjour</p>\r\n\
--B\r\nContent-Type: image/png\r\nContent-ID: <f_2>\r\nContent-Disposition: inline; filename=\"capture.png\"\r\n\r\nPNG\r\n\
--B--\r\n";
        assert_eq!(extensions_pieces(img), vec!["png".to_string()]);
    }

    #[test]
    fn la_page_un_depend_du_sens_du_tri() {
        let mut d = Dossier { chemin: std::path::PathBuf::from("/inexistant"), index: Index::default() };
        for (uid, ts) in [(1, 100), (2, 300), (3, 200)] {
            let e = Entree { fichier: String::new(), de: String::new(), sujet: format!("m{uid}"), date: String::new(), horodatage: ts, drapeaux: vec![], taille: 0, pieces: None, important: false };
            d.index.messages.insert(uid, e);
        }
        let sujets = |p: Page| p.enveloppes.into_iter().map(|e| e.sujet).collect::<Vec<_>>();
        assert_eq!(sujets(d.page(0, 2, false)), ["m2", "m3"]);
        // Croissant : la première page est celle des plus anciens, pas la
        // page décroissante retournée.
        assert_eq!(sujets(d.page(0, 2, true)), ["m1", "m3"]);
        assert_eq!(sujets(d.page(1, 2, true)), ["m2"]);
    }

    #[test]
    fn un_dossier_absent_du_serveur_quitte_le_cache() {
        let base = std::env::temp_dir().join(format!("mathis-purge-test-{}", std::process::id()));
        for d in ["INBOX", "INBOX/Projets", "INBOX/Projets/répondus", "INBOX/Garde", "INBOX/Garde/Enfant"] {
            for s in ["cur", "new", "tmp"] {
                std::fs::create_dir_all(base.join(d).join(s)).unwrap();
            }
            std::fs::write(base.join(d).join(".mathis.json"), "{}").unwrap();
        }
        // « Garde » a disparu du serveur mais son enfant y est encore.
        let attendus = ["INBOX", "INBOX/Garde/Enfant"].iter().map(|d| base.join(d)).collect();
        let mut partis = purger_disparus(&base, &attendus);
        partis.sort();
        assert_eq!(partis, ["INBOX/Garde", "INBOX/Projets", "INBOX/Projets/répondus"].map(|d| base.join(d)));
        assert!(!base.join("INBOX/Projets").exists(), "parent et enfant partis");
        assert!(base.join("INBOX/Garde/Enfant/.mathis.json").exists(), "l'enfant suivi reste");
        assert!(!base.join("INBOX/Garde/.mathis.json").exists());
        assert!(base.join("INBOX/.mathis.json").exists());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn un_message_se_range_se_relit_et_change_de_drapeaux() {
        let dir = std::env::temp_dir().join(format!("mathis-cache-test-{}", std::process::id()));
        let mut d = Dossier { chemin: dir.clone(), index: Index::default() };
        for s in ["cur", "new", "tmp"] {
            std::fs::create_dir_all(dir.join(s)).unwrap();
        }
        let brut = b"From: Andre <a@x.fr>\r\nSubject: Bonjour\r\nDate: Mon, 21 Sep 2026 10:32:00 +0200\r\n\r\nle texte du message";
        d.ajouter(7, vec!["Seen".into()], 1_790_000_000, brut).unwrap();
        assert!(d.index.messages[&7].fichier.ends_with(&format!("{DRAPEAUX}S")));
        assert_eq!(d.page(0, 50, false).enveloppes[0].sujet, "Bonjour");
        assert_eq!(d.message(7).unwrap().sujet, "Bonjour");
        d.drapeaux(7, vec!["Seen".into(), "Flagged".into()]);
        assert!(d.index.messages[&7].fichier.ends_with(&format!("{DRAPEAUX}FS")));
        assert!(d.message(7).is_some(), "le fichier renommé se relit");
        assert_eq!(d.chercher("texte du", true), vec![7]);
        assert!(d.chercher("texte du", false).is_empty());
        d.retirer(7);
        assert_eq!(std::fs::read_dir(dir.join("cur")).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }
}
