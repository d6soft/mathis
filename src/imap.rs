//! Transport IMAP natif (lot 2) : dossiers, enveloppes, lecture, drapeaux,
//! déplacement, et IDLE pour le temps réel.
//!
//! Remplace les appels au programme `himalaya` de Titan : une connexion TLS par
//! compte, gardée ouverte, au lieu d'un processus par opération.
//!
//! # Lecture sans effet de bord
//!
//! Tout se lit en `BODY.PEEK[…]` : ouvrir un message ne le marque pas lu à
//! l'insu de l'utilisateur. Le marquer est un geste explicite ([`Session::marquer_lu`]),
//! que la fenêtre fait quand l'utilisateur l'ouvre — comme tout client mail —
//! mais que la surveillance des projets (lot 4) ne fera jamais.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use futures::TryStreamExt;
use mail_parser::MimeHeaders;
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;

use crate::comptes::Compte;

type Flux = TlsStream<TcpStream>;

/// Délai d'établissement d'une connexion : un serveur qui ne répond pas doit
/// échouer en le disant, pas geler le compte.
const DELAI_CONNEXION: Duration = Duration::from_secs(20);

/// Au-delà, le serveur coupe un IDLE (RFC 2177 : 30 min) : on le relance avant.
pub const DUREE_IDLE: Duration = Duration::from_secs(25 * 60);
/// En-tête qui signe les brouillons enregistrés automatiquement d'une même
/// rédaction : chaque dépôt remplace le précédent.
pub const ENTETE_REDACTION: &str = "X-Mathis-Redaction";

/// Le message n'est plus dans le dossier (déplacé ou supprimé entre-temps) :
/// ce n'est pas une panne de connexion, rien ne sert de rejouer.
#[derive(Debug)]
pub struct Introuvable;

impl std::fmt::Display for Introuvable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("déjà déplacé ou supprimé")
    }
}

impl std::error::Error for Introuvable {}

#[derive(Debug, Clone, PartialEq)]
pub struct Dossier {
    pub nom: String,
    pub delimiteur: Option<String>,
    pub selectionnable: bool,
    /// `inbox`, `sent`, `drafts`, `trash`, `junk`, `archive` si le serveur le dit
    /// (RFC 6154) ou si le nom le laisse deviner.
    pub role: Option<&'static str>,
}

impl Dossier {
    /// Le dernier segment du nom, décodé, pour l'affichage :
    /// `INBOX.Sant&AOk-` → `Santé`.
    pub fn libelle(&self) -> String {
        let segment = match self.delimiteur.as_deref().filter(|d| !d.is_empty()) {
            Some(d) => self.nom.rsplit(d).next().unwrap_or(&self.nom),
            None => &self.nom,
        };
        decoder_mutf7(segment)
    }

    /// Profondeur dans l'arborescence, pour l'indentation.
    pub fn profondeur(&self) -> usize {
        match self.delimiteur.as_deref().filter(|d| !d.is_empty()) {
            Some(d) => self.nom.matches(d).count(),
            None => 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Enveloppe {
    pub uid: u32,
    /// Le dossier du message, quand la liste en mélange plusieurs (recherche).
    pub dossier: Option<String>,
    /// Son compte, quand la liste mélange plusieurs comptes (recherche).
    pub compte: Option<String>,
    pub de: String,
    pub sujet: String,
    /// Date du message, lisible (`2026-09-21 10:32`).
    pub date: String,
    /// Horodatage pour le tri, secondes Unix.
    pub horodatage: i64,
    pub lu: bool,
    pub marque: bool,
    pub taille: u32,
    /// Extensions des pièces jointes (`pdf`, `xlsx`…) ; vide si aucune ou inconnue.
    pub pieces: Vec<String>,
    /// Le message a reçu une réponse (`\Answered`).
    pub repondu: bool,
    /// L'expéditeur l'a marqué prioritaire (`X-Priority`, `Importance`).
    pub important: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PieceJointe {
    pub nom: String,
    pub type_mime: String,
    pub contenu: Vec<u8>,
    /// `Content-ID` d'une image insérée dans le corps (`<img src="cid:…">`).
    pub cid: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub uid: u32,
    pub de: String,
    /// `Reply-To`, vide s'il n'y en a pas.
    pub repondre_a: String,
    pub a: String,
    pub cc: String,
    pub sujet: String,
    pub date: String,
    /// En-tête `Date:` au format RFC 3339 (signalement à Titan, JSON de la CLI).
    pub date_iso: Option<String>,
    pub message_id: Option<String>,
    pub references: Vec<String>,
    pub texte: Option<String>,
    pub html: Option<String>,
    pub pieces: Vec<PieceJointe>,
    /// Marqué prioritaire par l'expéditeur.
    pub important: bool,
    /// Le message brut, tel que reçu : sert à répondre, transférer, et à la
    /// surveillance qui l'archive dans une tâche.
    pub brut: Vec<u8>,
}

/// Une page d'enveloppes, la plus récente en tête.
#[derive(Debug, Clone)]
pub struct Page {
    pub total: u32,
    pub enveloppes: Vec<Enveloppe>,
}

/// Les sessions IMAP que Mathis tient ouvertes, par (serveur, compte), et les
/// dernières coupures vues par la synchro : la barre d'état les affiche.
static OUVERTES: std::sync::Mutex<std::collections::BTreeMap<(String, String), usize>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());
static COUPURES: std::sync::Mutex<std::collections::VecDeque<Coupure>> = std::sync::Mutex::new(std::collections::VecDeque::new());

/// Une connexion de synchro perdue : quand, quel compte, quel serveur.
#[derive(Clone, Debug)]
pub struct Coupure {
    pub quand: chrono::DateTime<chrono::Local>,
    pub compte: String,
    pub serveur: String,
}

/// Compte une session de plus tant qu'il vit.
struct Ouverte(String, String);

impl Ouverte {
    fn new(compte: &Compte) -> Self {
        let cle = (compte.imap_hote.clone(), compte.nom.clone());
        *OUVERTES.lock().unwrap_or_else(|e| e.into_inner()).entry(cle.clone()).or_default() += 1;
        Self(cle.0, cle.1)
    }
}

impl Drop for Ouverte {
    fn drop(&mut self) {
        let mut o = OUVERTES.lock().unwrap_or_else(|e| e.into_inner());
        let cle = (std::mem::take(&mut self.0), std::mem::take(&mut self.1));
        if let Some(n) = o.get_mut(&cle) {
            *n -= 1;
            if *n == 0 {
                o.remove(&cle);
            }
        }
    }
}

/// Sessions ouvertes : (serveur, compte, nombre).
pub fn connexions() -> Vec<(String, String, usize)> {
    OUVERTES.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|((h, c), n)| (h.clone(), c.clone(), *n)).collect()
}

/// Note la perte de la connexion de synchro d'un compte (les 100 dernières).
pub fn noter_coupure(compte: &Compte) {
    let mut c = COUPURES.lock().unwrap_or_else(|e| e.into_inner());
    if c.len() >= 100 {
        c.pop_front();
    }
    c.push_back(Coupure { quand: chrono::Local::now(), compte: compte.nom.clone(), serveur: compte.imap_hote.clone() });
}

/// La dernière coupure, avec les comptes tombés dans les 5 s qui la précèdent :
/// l'hébergeur coupe tous les comptes d'un coup.
pub fn derniere_coupure() -> Option<Vec<Coupure>> {
    let c = COUPURES.lock().unwrap_or_else(|e| e.into_inner());
    let derniere = c.back()?.quand;
    Some(c.iter().filter(|x| derniere - x.quand <= chrono::Duration::seconds(5)).cloned().collect())
}

/// Nom court d'un serveur : `mail.hebergeur.net` → `hebergeur`.
pub fn nom_serveur(hote: &str) -> &str {
    let parts: Vec<&str> = hote.split('.').collect();
    if parts.len() >= 2 { parts[parts.len() - 2] } else { hote }
}

pub struct Session {
    inner: async_imap::Session<Flux>,
    /// Tient le compte des sessions ouvertes, pour la barre d'état.
    _ouverte: Ouverte,
    /// Le dossier actuellement ouvert, et s'il l'a été en lecture seule.
    ouvert: Option<(String, bool)>,
    /// Dernière commande réussie : au-delà de quelques dizaines de secondes de
    /// silence, le serveur a pu fermer la connexion (hébergeur mutualisé : ~5 min).
    pub utilisee: std::time::Instant,
}

fn tls() -> TlsConnector {
    let mut racines = RootCertStore::empty();
    racines.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = ClientConfig::builder().with_root_certificates(racines).with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

impl Session {
    /// Ouvre une session IMAPS (TLS implicite) et s'authentifie.
    pub async fn ouvrir(compte: &Compte) -> Result<Self> {
        let mdp = compte.mot_de_passe().await?;
        let tcp = tokio::time::timeout(
            DELAI_CONNEXION,
            TcpStream::connect((compte.imap_hote.as_str(), compte.imap_port)),
        )
        .await
        .map_err(|_| anyhow!("{} : {}:{} ne répond pas", compte.nom, compte.imap_hote, compte.imap_port))?
        .with_context(|| format!("{} : connexion à {}", compte.nom, compte.imap_hote))?;
        // Sondes TCP sur la connexion muette (IDLE) : la box n'oublie plus la
        // connexion, et une coupure se voit en moins d'une minute. Sans ça, la
        // fenêtre attendait le timeout du noyau, plusieurs minutes (07/10).
        let sondes = socket2::TcpKeepalive::new().with_time(Duration::from_secs(30)).with_interval(Duration::from_secs(10));
        #[cfg(not(windows))]
        let sondes = sondes.with_retries(3);
        if let Err(e) = socket2::SockRef::from(&tcp).set_tcp_keepalive(&sondes) {
            tracing::warn!("[imap] {} : keepalive TCP non posé ({e})", compte.nom);
        }
        let nom_serveur = tokio_rustls::rustls::pki_types::ServerName::try_from(compte.imap_hote.clone())
            .map_err(|_| anyhow!("nom de serveur invalide : {}", compte.imap_hote))?;
        let flux = tls()
            .connect(nom_serveur, tcp)
            .await
            .with_context(|| format!("{} : négociation TLS", compte.nom))?;
        let mut client = async_imap::Client::new(flux);
        // Le serveur salue avant toute commande : il faut lire ce message.
        client
            .read_response()
            .await
            .ok_or_else(|| anyhow!("{} : pas de salutation du serveur", compte.nom))??;
        let inner = client
            .login(&compte.identifiant, &mdp)
            .await
            .map_err(|(e, _)| anyhow!("{} : authentification refusée ({e})", compte.nom))?;
        Ok(Self { inner, _ouverte: Ouverte::new(compte), ouvert: None, utilisee: std::time::Instant::now() })
    }

    /// Vrai si la connexion répond encore. l'hébergeur ferme une connexion restée
    /// muette ~5 min, et async-imap lit alors la fin du flux comme une réponse
    /// vide mais réussie (EXAMINE, LIST, FETCH, et même son `noop()`) : seule la
    /// vérification du statut final signale `ConnectionLost`.
    pub async fn vivante(&mut self) -> bool {
        let ok = matches!(
            tokio::time::timeout(Duration::from_secs(10), self.inner.run_command_and_check_ok("NOOP")).await,
            Ok(Ok(_))
        );
        if ok {
            self.utilisee = std::time::Instant::now();
        }
        ok
    }

    pub async fn fermer(mut self) {
        let _ = self.inner.logout().await;
    }

    /// Stockage utilisé et limite du compte, en Kio (extension QUOTA :
    /// les hébergeurs mutualisés la proposent). `None` si le serveur n'en dit rien.
    pub async fn quota(&mut self) -> Result<Option<(u64, u64)>> {
        let (_, quotas) = self.inner.get_quota_root("INBOX").await?;
        Ok(quotas
            .iter()
            .flat_map(|q| &q.resources)
            .find(|r| matches!(r.name, async_imap::types::QuotaResourceName::Storage))
            .map(|r| (r.usage, r.limit)))
    }

    pub async fn dossiers(&mut self) -> Result<Vec<Dossier>> {
        let noms: Vec<_> = self.inner.list(Some(""), Some("*")).await?.try_collect().await?;
        let mut sortie: Vec<Dossier> = noms
            .iter()
            .map(|n| {
                let attributs: Vec<String> =
                    n.attributes().iter().map(|a| format!("{a:?}").to_lowercase()).collect();
                Dossier {
                    nom: n.name().to_string(),
                    delimiteur: n.delimiter().map(String::from),
                    selectionnable: !attributs.iter().any(|a| a.contains("noselect")),
                    role: role(n.name(), &attributs),
                }
            })
            .collect();
        // Sans INBOX, ce n'est pas une liste : c'est une connexion fermée lue
        // comme une réponse vide (carte de compte vide le 23/09).
        if !sortie.iter().any(|d| d.nom.eq_ignore_ascii_case("INBOX")) {
            bail!("liste des dossiers sans INBOX (connexion perdue ?)");
        }
        // INBOX d'abord, puis l'ordre alphabétique, qui garde les sous-dossiers
        // sous leur parent.
        sortie.sort_by(|a, b| {
            (a.role != Some("inbox"), a.nom.to_lowercase()).cmp(&(b.role != Some("inbox"), b.nom.to_lowercase()))
        });
        Ok(sortie)
    }

    /// Ouvre un dossier, en lecture seule (`EXAMINE`) ou en écriture (`SELECT`).
    /// Ne rouvre pas un dossier déjà ouvert dans le même mode.
    async fn ouvrir_dossier(&mut self, dossier: &str, ecriture: bool) -> Result<u32> {
        let mb = if ecriture {
            self.inner.select(dossier).await
        } else {
            self.inner.examine(dossier).await
        }
        .with_context(|| format!("ouverture de {dossier}"))?;
        tracing::debug!("[imap] {} {dossier} : exists={} uid_next={:?}", if ecriture { "SELECT" } else { "EXAMINE" }, mb.exists, mb.uid_next);
        self.ouvert = Some((dossier.to_string(), !ecriture));
        Ok(mb.exists)
    }

    /// Une page d'enveloppes, la plus récente en tête. `page` commence à 0.
    pub async fn enveloppes(&mut self, dossier: &str, page: u32, par_page: u32, ascendant: bool) -> Result<Page> {
        let mut total = self.ouvrir_dossier(dossier, false).await?;
        // Un dossier plein affiché vide a été vu une fois (21/09, après un
        // rafraîchissement IDLE), sans être reproduit : un EXAMINE qui annonce
        // zéro est rejoué une fois avant d'être cru.
        if total == 0 {
            total = self.ouvrir_dossier(dossier, false).await?;
            if total > 0 {
                tracing::warn!("[imap] {dossier} : EXAMINE a d'abord annoncé 0 message, puis {total}");
            }
        }
        if total == 0 {
            return Ok(Page { total, enveloppes: Vec::new() });
        }
        // Numéros de séquence : 1 = le plus ancien, `total` = le plus récent.
        // Décroissant : les pages partent du haut ; croissant, du bas.
        let (bas, haut) = if ascendant {
            let bas = page * par_page + 1;
            (bas, (bas + par_page - 1).min(total))
        } else {
            let haut = total.saturating_sub(page * par_page);
            (haut.saturating_sub(par_page - 1).max(1), haut)
        };
        if haut == 0 || bas > haut {
            return Ok(Page { total, enveloppes: Vec::new() });
        }
        let fetches: Vec<_> = self
            .inner
            .fetch(format!("{bas}:{haut}"), "(UID FLAGS RFC822.SIZE BODY.PEEK[HEADER])")
            .await?
            .try_collect()
            .await?;
        let mut enveloppes: Vec<Enveloppe> = fetches
            .iter()
            .filter_map(|f| {
                let uid = f.uid?;
                let drapeaux: Vec<String> = f.flags().map(|d| format!("{d:?}")).collect();
                let entete = mail_parser::MessageParser::default().parse_headers(f.header().unwrap_or_default())?;
                let (date, horodatage) = date_lisible(entete.date());
                Some(Enveloppe {
                    uid,
                    dossier: None,
                    compte: None,
                    de: adresses(entete.from()),
                    sujet: sujet(&entete).unwrap_or_else(|| "(sans objet)".into()),
                    date,
                    horodatage,
                    lu: drapeaux.iter().any(|d| d == "Seen"),
                    marque: drapeaux.iter().any(|d| d == "Flagged"),
                    taille: f.size.unwrap_or(0),
                    pieces: Vec::new(),
                    repondu: drapeaux.iter().any(|d| d == "Answered"),
                    important: prioritaire(&entete),
                })
            })
            .collect();
        enveloppes.sort_by(|a, b| b.horodatage.cmp(&a.horodatage).then(b.uid.cmp(&a.uid)));
        if ascendant {
            enveloppes.reverse();
        }
        Ok(Page { total, enveloppes })
    }

    /// Les messages bruts d'un lot, sans les marquer lus : `(uid, brut, lu)`.
    /// Pour les copier dans un autre compte, qu'IMAP ne sait pas viser.
    pub async fn bruts(&mut self, dossier: &str, uids: &[u32]) -> Result<Vec<(u32, Vec<u8>, bool)>> {
        let lot = uids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        self.ouvrir_dossier(dossier, false).await?;
        let fetches: Vec<_> = self.inner.uid_fetch(&lot, "(UID FLAGS BODY.PEEK[])").await?.try_collect().await?;
        Ok(fetches
            .iter()
            .filter_map(|f| {
                let lu = f.flags().any(|d| matches!(d, async_imap::types::Flag::Seen));
                Some((f.uid?, f.body()?.to_vec(), lu))
            })
            .collect())
    }

    /// Le message complet, sans le marquer lu.
    pub async fn message(&mut self, dossier: &str, uid: u32) -> Result<Message> {
        if self.ouvert.as_ref().map(|(d, _)| d.as_str()) != Some(dossier) {
            self.ouvrir_dossier(dossier, false).await?;
        }
        let fetches: Vec<_> = self.inner.uid_fetch(uid.to_string(), "(UID BODY.PEEK[])").await?.try_collect().await?;
        let brut = fetches
            .iter()
            .find_map(|f| f.body().map(<[u8]>::to_vec))
            .ok_or_else(|| anyhow::Error::new(Introuvable).context(format!("message {uid} introuvable dans {dossier}")))?;
        analyser(uid, brut)
    }

    /// Pose ou retire `\Seen`.
    pub async fn marquer_lu(&mut self, dossier: &str, uid: u32, lu: bool) -> Result<()> {
        self.drapeau(dossier, uid, "\\Seen", lu).await
    }

    /// Pose `\Answered` : le message a reçu une réponse.
    pub async fn marquer_repondu(&mut self, dossier: &str, uid: u32) -> Result<()> {
        self.drapeau(dossier, uid, "\\Answered", true).await
    }

    /// Pose `$Forwarded` : le message a été transféré (règle de tri).
    pub async fn marquer_transfere(&mut self, dossier: &str, uid: u32) -> Result<()> {
        self.drapeau(dossier, uid, "$Forwarded", true).await
    }

    /// Pose ou retire `\Flagged`.
    pub async fn marquer_suivi(&mut self, dossier: &str, uid: u32, suivi: bool) -> Result<()> {
        self.drapeau(dossier, uid, "\\Flagged", suivi).await
    }

    /// Pose `\Seen` sur un lot (mise en quarantaine).
    pub async fn marquer_lus(&mut self, dossier: &str, uids: &[u32]) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        self.ouvrir_dossier(dossier, true).await?;
        let lot = uids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        let _: Vec<_> = self.inner.uid_store(&lot, "+FLAGS.SILENT (\\Seen)").await?.try_collect().await?;
        Ok(())
    }

    /// Les messages reçus (`INTERNALDATE`) il y a plus de `jours` jours, en
    /// lecture seule.
    pub async fn anciens(&mut self, dossier: &str, jours: u32) -> Result<Vec<u32>> {
        self.ouvrir_dossier(dossier, false).await?;
        let avant = (chrono::Local::now() - chrono::Duration::days(jours as i64)).format("%d-%b-%Y");
        let mut uids: Vec<u32> = self.inner.uid_search(format!("BEFORE {avant}")).await?.into_iter().collect();
        uids.sort_unstable();
        Ok(uids)
    }

    async fn drapeau(&mut self, dossier: &str, uid: u32, drapeau: &str, poser: bool) -> Result<()> {
        self.ouvrir_dossier(dossier, true).await?;
        let signe = if poser { '+' } else { '-' };
        let _: Vec<_> = self
            .inner
            .uid_store(uid.to_string(), format!("{signe}FLAGS.SILENT ({drapeau})"))
            .await?
            .try_collect()
            .await?;
        Ok(())
    }

    /// Déplace un message. `MOVE` (RFC 6851) si le serveur le connaît, sinon
    /// copie, marquage `\Deleted` et effacement de ce seul message.
    pub async fn deplacer(&mut self, dossier: &str, uid: u32, destination: &str) -> Result<()> {
        self.deplacer_lot(dossier, &[uid], destination).await
    }

    /// Vrai si le dossier contient déjà ce `Message-ID` : une copie rejouée
    /// (bouton « Exécuter ») ne fait pas de doublon.
    pub async fn a_message_id(&mut self, dossier: &str, message_id: &str) -> Result<bool> {
        self.ouvrir_dossier(dossier, false).await?;
        let mid = message_id.replace('"', "");
        Ok(!self.inner.uid_search(format!("HEADER Message-ID \"<{mid}>\"")).await?.is_empty())
    }

    /// Copie un message : l'original reste en place (règle « copier vers »).
    pub async fn copier(&mut self, dossier: &str, uid: u32, destination: &str) -> Result<()> {
        if dossier == destination {
            return Ok(());
        }
        self.ouvrir_dossier(dossier, true).await?;
        self.inner.uid_copy(uid.to_string(), destination).await?;
        Ok(())
    }

    /// Déplace un lot de messages en une commande (glisser-déposer, tri).
    pub async fn deplacer_lot(&mut self, dossier: &str, uids: &[u32], destination: &str) -> Result<()> {
        if dossier == destination || uids.is_empty() {
            return Ok(());
        }
        let lot = uids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        self.ouvrir_dossier(dossier, true).await?;
        let caps = self.inner.capabilities().await?;
        if caps.has_str("MOVE") {
            self.inner.uid_mv(&lot, destination).await?;
            return Ok(());
        }
        self.inner.uid_copy(&lot, destination).await?;
        let _: Vec<_> = self
            .inner
            .uid_store(&lot, "+FLAGS.SILENT (\\Deleted)")
            .await?
            .try_collect()
            .await?;
        if caps.has_str("UIDPLUS") {
            let _: Vec<_> = self.inner.uid_expunge(&lot).await?.try_collect().await?;
        } else {
            let _: Vec<_> = self.inner.expunge().await?.try_collect().await?;
        }
        Ok(())
    }

    /// L'expéditeur des `max` messages les plus récents d'un dossier, en
    /// lecture seule : `(uid, adresse)`. Un dossier absent rend une liste vide
    /// (toutes les boîtes n'ont pas de `INBOX.Junk`).
    pub async fn expediteurs(&mut self, dossier: &str, max: u32) -> Result<Vec<(u32, String)>> {
        let total = match self.ouvrir_dossier(dossier, false).await {
            Ok(t) => t,
            Err(_) => return Ok(Vec::new()),
        };
        if total == 0 {
            return Ok(Vec::new());
        }
        let bas = total.saturating_sub(max.saturating_sub(1)).max(1);
        let fetches: Vec<_> = self
            .inner
            .fetch(format!("{bas}:{total}"), "(UID BODY.PEEK[HEADER.FIELDS (FROM)])")
            .await?
            .try_collect()
            .await?;
        Ok(fetches
            .iter()
            .filter_map(|f| {
                let brut = f.header().or_else(|| f.body()).or_else(|| f.text())?;
                let m = mail_parser::MessageParser::default().parse_headers(brut)?;
                let adresse = m.from()?.first()?.address()?.to_string();
                Some((f.uid?, adresse))
            })
            .collect())
    }

    /// Les en-têtes (minuscules) des messages d'UID ≥ `depuis`, et l'UID à
    /// partir duquel reprendre au passage suivant. Lecture seule.
    pub async fn entetes_depuis(
        &mut self,
        dossier: &str,
        depuis: u32,
    ) -> Result<(Vec<(u32, crate::filtres::Entetes)>, u32)> {
        let mb = self.inner.examine(dossier).await?;
        self.ouvert = Some((dossier.to_string(), true));
        let suivant = mb.uid_next.unwrap_or(depuis);
        if suivant <= depuis || mb.exists == 0 {
            return Ok((Vec::new(), suivant.max(depuis)));
        }
        // `UID n:*` rend toujours au moins le dernier message, même d'UID < n :
        // on refiltre donc sur l'UID.
        let fetches: Vec<_> = self
            .inner
            .uid_fetch(format!("{depuis}:*"), "(UID BODY.PEEK[HEADER.FIELDS (FROM TO CC SUBJECT MESSAGE-ID X-PRIORITY IMPORTANCE PRIORITY X-MSMAIL-PRIORITY)])")
            .await?
            .try_collect()
            .await?;
        let mut sortie = Vec::new();
        for f in &fetches {
            let Some(uid) = f.uid.filter(|u| *u >= depuis) else { continue };
            let brut = f.header().or_else(|| f.body()).or_else(|| f.text()).unwrap_or_default();
            let Some(m) = mail_parser::MessageParser::default().parse_headers(brut) else { continue };
            let a = [adresses(m.to()), adresses(m.cc())].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
            sortie.push((
                uid,
                crate::filtres::Entetes {
                    de: adresses(m.from()).to_lowercase(),
                    a: a.to_lowercase(),
                    sujet: sujet(&m).unwrap_or_default().to_lowercase(),
                    message_id: m.message_id().map(str::to_string),
                    pieces: None,
                    important: prioritaire(&m),
                },
            ));
        }
        let max = sortie.iter().map(|(u, _)| u + 1).max().unwrap_or(depuis);
        Ok((sortie, suivant.max(max)))
    }

    /// Les messages non lus d'un dossier, avec leur `Message-ID` — sans rien
    /// marquer : `EXAMINE` (lecture seule) et `BODY.PEEK`. Sert la
    /// surveillance, qui ne doit jamais changer l'état que l'utilisateur voit.
    pub async fn non_lus(&mut self, dossier: &str) -> Result<Vec<(u32, Option<String>)>> {
        self.ouvrir_dossier(dossier, false).await?;
        let mut uids: Vec<u32> = self.inner.uid_search("UNSEEN").await?.into_iter().collect();
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        uids.sort_unstable();
        let ensemble = uids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        let fetches: Vec<_> = self.inner.uid_fetch(ensemble, "(UID BODY.PEEK[HEADER])").await?.try_collect().await?;
        Ok(fetches
            .iter()
            .filter_map(|f| {
                let id = mail_parser::MessageParser::default()
                    .parse_headers(f.header().unwrap_or_default())
                    .and_then(|m| m.message_id().map(String::from));
                Some((f.uid?, id))
            })
            .collect())
    }

    /// Le message complet et sa date de réception serveur (`INTERNALDATE`),
    /// sans le marquer lu.
    pub async fn message_recu(&mut self, dossier: &str, uid: u32) -> Result<(Message, Option<String>)> {
        self.ouvrir_dossier(dossier, false).await?;
        let fetches: Vec<_> =
            self.inner.uid_fetch(uid.to_string(), "(UID INTERNALDATE BODY.PEEK[])").await?.try_collect().await?;
        let f = fetches.iter().find(|f| f.body().is_some()).ok_or_else(|| anyhow!("message {uid} introuvable"))?;
        let recu = f.internal_date().map(|d| d.to_rfc3339());
        Ok((analyser(uid, f.body().unwrap_or_default().to_vec())?, recu))
    }

    /// L'état d'un dossier pour la synchronisation, en lecture seule :
    /// `(uidvalidity, uidnext, highestmodseq, exists)`.
    /// `(non lus, total)` d'un dossier, sans l'ouvrir (STATUS, RFC 3501 §6.3.10).
    pub async fn statut(&mut self, dossier: &str) -> Result<(u32, u32)> {
        let mb = self.inner.status(dossier, "(MESSAGES UNSEEN)").await.with_context(|| format!("STATUS {dossier}"))?;
        Ok((mb.unseen.unwrap_or(0), mb.exists))
    }

    pub async fn etat_dossier(&mut self, dossier: &str) -> Result<(u32, u32, Option<u64>, u32)> {
        let mb = self.inner.examine(dossier).await.with_context(|| format!("ouverture de {dossier}"))?;
        self.ouvert = Some((dossier.to_string(), true));
        // Une réponse SANS UIDVALIDITY n'est pas un dossier vide : c'est une
        // connexion morte dont la réponse est restée vide. La lire comme un
        // dossier (UIDVALIDITY 0, 0 message) a fait vider dix dossiers du cache
        // en quelques millisecondes le 21/09 à 15:24, juste avant un « Broken
        // pipe ». Tout serveur conforme la renvoie (RFC 3501 §6.3.1).
        let uidvalidity = mb
            .uid_validity
            .filter(|u| *u != 0)
            .ok_or_else(|| anyhow!("{dossier} : réponse sans UIDVALIDITY (connexion perdue ?)"))?;
        Ok((uidvalidity, mb.uid_next.unwrap_or(1), mb.highest_modseq, mb.exists))
    }

    /// Tous les UID du dossier ouvert : ce qui manque au cache y arrive, ce qui
    /// n'y est plus a été supprimé ou déplacé ailleurs.
    pub async fn tous_les_uid(&mut self) -> Result<Vec<u32>> {
        let mut u: Vec<u32> = self.inner.uid_search("ALL").await?.into_iter().collect();
        u.sort_unstable();
        Ok(u)
    }

    /// Les drapeaux des messages du dossier ouvert, tous (`depuis = None`) ou
    /// seulement ceux qui ont changé depuis ce modseq (CONDSTORE).
    pub async fn drapeaux(&mut self, depuis: Option<u64>) -> Result<Vec<(u32, Vec<String>)>> {
        let requete = match depuis {
            Some(m) => format!("(UID FLAGS) (CHANGEDSINCE {m})"),
            None => "(UID FLAGS)".to_string(),
        };
        let fetches: Vec<_> = self.inner.uid_fetch("1:*", requete).await?.try_collect().await?;
        Ok(fetches
            .iter()
            .filter_map(|f| Some((f.uid?, f.flags().map(|d| format!("{d:?}")).collect())))
            .collect())
    }

    /// Télécharge des messages entiers du dossier ouvert, sans les marquer lus :
    /// `(uid, drapeaux, horodatage de réception, brut)`.
    /// [`Self::telecharger`] dans un dossier nommé : le tri ouvre d'autres
    /// dossiers en chemin (contrôle d'une copie), l'INBOX n'est plus forcément
    /// celui qui est sélectionné.
    pub async fn telecharger_de(&mut self, dossier: &str, uids: &[u32]) -> Result<Vec<(u32, Vec<String>, i64, Vec<u8>)>> {
        self.ouvrir_dossier(dossier, false).await?;
        self.telecharger(uids).await
    }

    pub async fn telecharger(&mut self, uids: &[u32]) -> Result<Vec<(u32, Vec<String>, i64, Vec<u8>)>> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let ensemble = uids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        let fetches: Vec<_> =
            self.inner.uid_fetch(ensemble, "(UID FLAGS INTERNALDATE BODY.PEEK[])").await?.try_collect().await?;
        Ok(fetches
            .iter()
            .filter_map(|f| {
                Some((
                    f.uid?,
                    f.flags().map(|d| format!("{d:?}")).collect(),
                    f.internal_date().map(|d| d.timestamp()).unwrap_or(0),
                    f.body()?.to_vec(),
                ))
            })
            .collect())
    }

    /// Crée un dossier (nom complet, séparateur compris).
    pub async fn creer_dossier(&mut self, nom: &str) -> Result<()> {
        self.inner.create(nom).await.with_context(|| format!("création de {nom}"))?;
        // Abonné, sinon certains clients (Thunderbird) ne le montrent pas.
        let _ = self.inner.run_command_and_check_ok(&format!("SUBSCRIBE \"{nom}\"")).await;
        Ok(())
    }

    /// Efface définitivement tous les messages d'un dossier (corbeille,
    /// indésirables) : `\Deleted` sur tous, puis `EXPUNGE`. Rend leur nombre.
    pub async fn vider(&mut self, dossier: &str) -> Result<u32> {
        let n = self.ouvrir_dossier(dossier, true).await?;
        if n == 0 {
            return Ok(0);
        }
        let _: Vec<_> = self.inner.store("1:*", "+FLAGS.SILENT (\\Deleted)").await?.try_collect().await?;
        let _: Vec<_> = self.inner.expunge().await?.try_collect().await?;
        Ok(n)
    }

    /// Efface définitivement un lot de messages (vidage de la corbeille ou des
    /// indésirables, lot par lot pour que la liste se vide sous les yeux).
    pub async fn effacer(&mut self, dossier: &str, uids: &[u32]) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        self.ouvrir_dossier(dossier, true).await?;
        let lot = uids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        let _: Vec<_> = self.inner.uid_store(&lot, "+FLAGS.SILENT (\\Deleted)").await?.try_collect().await?;
        let _: Vec<_> = self.inner.expunge().await?.try_collect().await?;
        Ok(())
    }

    /// Supprime un dossier **vide et sans sous-dossier** : IMAP DELETE est
    /// définitif, et un dossier plein emporterait ses messages.
    /// Supprime un dossier vide. `Ok(Some(motif))` : refus du serveur ou de
    /// Mathis (messages, sous-dossiers), à montrer tel quel. `Err` : la
    /// connexion est en cause, l'ordre sera rejoué sur une connexion neuve.
    pub async fn supprimer_dossier(&mut self, nom: &str, delimiteur: Option<&str>) -> Result<Option<String>> {
        let n = match self.inner.examine(nom).await {
            Ok(mb) => mb.exists,
            // Inconnu du serveur : déjà supprimé (un premier essai coupé juste
            // après le DELETE) ou jamais existé.
            Err(async_imap::error::Error::No(m)) => {
                self.ouvert = None;
                let reste: Vec<_> = self.inner.list(Some(""), Some(nom)).await?.try_collect().await?;
                return Ok((!reste.is_empty()).then(|| format!("ouverture de {nom} : {m}")));
            }
            Err(e) => return Err(e).with_context(|| format!("ouverture de {nom}")),
        };
        self.ouvert = None;
        if n > 0 {
            return Ok(Some(format!("{nom} contient {n} message(s) : à vider d'abord")));
        }
        if let Some(d) = delimiteur.filter(|d| !d.is_empty()) {
            let motif = format!("{nom}{d}*");
            let enfants: Vec<_> = self.inner.list(Some(""), Some(&motif)).await?.try_collect().await?;
            if !enfants.is_empty() {
                return Ok(Some(format!("{nom} a {} sous-dossier(s) : à supprimer d'abord", enfants.len())));
            }
        }
        // Un dossier sélectionné ne se supprime pas partout : on en sort.
        let _ = self.inner.examine("INBOX").await;
        match self.inner.delete(nom).await {
            Ok(_) => {}
            Err(async_imap::error::Error::No(m)) => return Ok(Some(format!("suppression de {nom} refusée : {m}"))),
            Err(e) => return Err(e).with_context(|| format!("suppression de {nom}")),
        }
        let _ = self.inner.run_command_and_check_ok(&format!("UNSUBSCRIBE \"{nom}\"")).await;
        Ok(None)
    }

    /// Dépose un message dans un dossier (Envoyés, Brouillons).
    pub async fn deposer(&mut self, dossier: &str, drapeaux: Option<&str>, brut: &[u8]) -> Result<()> {
        self.inner.append(dossier, drapeaux, None, brut).await?;
        Ok(())
    }

    /// Enregistrement automatique d'une rédaction : dépose `brut` (s'il
    /// y en a un) dans les Brouillons, PUIS efface les dépôts précédents de la
    /// même rédaction, reconnus à leur en-tête `X-Mathis-Redaction: jeton`. Il y
    /// a donc toujours au moins une copie. Sans `brut` : efface seulement.
    pub async fn remplacer_auto(&mut self, dossier: &str, jeton: &str, brut: Option<&[u8]>) -> Result<()> {
        self.ouvrir_dossier(dossier, true).await?;
        let anciens: Vec<u32> = self.inner.uid_search(format!("HEADER {ENTETE_REDACTION} \"{jeton}\"")).await?.into_iter().collect();
        if let Some(b) = brut {
            self.inner.append(dossier, Some("(\\Seen \\Draft)"), None, b).await?;
        }
        if anciens.is_empty() {
            return Ok(());
        }
        let lot = anciens.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        let _: Vec<_> = self.inner.uid_store(&lot, "+FLAGS.SILENT (\\Deleted)").await?.try_collect().await?;
        // UIDPLUS : n'efface que nos anciens dépôts, pas un \Deleted laissé par un autre client.
        if self.inner.capabilities().await?.has_str("UIDPLUS") {
            let _: Vec<_> = self.inner.uid_expunge(&lot).await?.try_collect().await?;
        } else {
            let _: Vec<_> = self.inner.expunge().await?.try_collect().await?;
        }
        Ok(())
    }

    /// Attend un changement dans `dossier` (nouveau message, effacement,
    /// drapeau), au plus [`DUREE_IDLE`]. Rend la session, et `true` s'il s'est
    /// passé quelque chose.
    ///
    /// IDLE monopolise la connexion : la fenêtre en ouvre donc une seconde,
    /// réservée à l'attente, pour que la lecture reste possible pendant ce temps.
    pub async fn attendre(mut self, dossier: &str, arret: tokio::sync::watch::Receiver<bool>) -> Result<(Self, bool)> {
        self.ouvrir_dossier(dossier, false).await?;
        let mut idle = self.inner.idle();
        idle.init().await.context("IDLE refusé par le serveur")?;
        let (attente, stop) = idle.wait_with_timeout(DUREE_IDLE);
        let mut arret = arret;
        let reponse = tokio::select! {
            r = attente => Some(r?),
            _ = arret.changed() => None,
        };
        drop(stop);
        // Une connexion morte ne répond jamais au DONE : 10 s, puis reconnexion.
        let inner = tokio::time::timeout(Duration::from_secs(10), idle.done())
            .await
            .map_err(|_| anyhow!("fin d'IDLE : le serveur ne répond plus"))?
            .context("fin d'IDLE")?;
        let changement = matches!(reponse, Some(async_imap::extensions::idle::IdleResponse::NewData(_)));
        Ok((Self { inner, _ouverte: self._ouverte, ouvert: Some((dossier.to_string(), true)), utilisee: std::time::Instant::now() }, changement))
    }
}

/// Décode un nom de dossier IMAP (UTF-7 modifié, RFC 3501 §5.1.3) :
/// `Sant&AOk-` → `Santé`, `&-` → `&`. Un nom mal formé est rendu tel quel.
pub fn decoder_mutf7(nom: &str) -> String {
    let mut sortie = String::with_capacity(nom.len());
    let mut reste = nom;
    while let Some(debut) = reste.find('&') {
        sortie.push_str(&reste[..debut]);
        let apres = &reste[debut + 1..];
        let Some(fin) = apres.find('-') else {
            sortie.push_str(&reste[debut..]);
            return sortie;
        };
        let code = &apres[..fin];
        if code.is_empty() {
            sortie.push('&');
        } else {
            match base64_mutf7(code) {
                Some(t) => sortie.push_str(&t),
                None => sortie.push_str(&reste[debut..debut + fin + 2]),
            }
        }
        reste = &apres[fin + 1..];
    }
    sortie.push_str(reste);
    sortie
}

/// Encode un nom saisi (`Santé`) en UTF-7 modifié (`Sant&AOk-`).
pub fn encoder_mutf7(nom: &str) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+,";
    let mut sortie = String::new();
    let mut tampon: Vec<u16> = Vec::new();
    let vider = |tampon: &mut Vec<u16>, sortie: &mut String| {
        if tampon.is_empty() {
            return;
        }
        let octets: Vec<u8> = tampon.iter().flat_map(|u| u.to_be_bytes()).collect();
        sortie.push('&');
        for c in octets.chunks(3) {
            let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
            let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
            sortie.push(T[(n >> 18) as usize & 63] as char);
            sortie.push(T[(n >> 12) as usize & 63] as char);
            if c.len() > 1 {
                sortie.push(T[(n >> 6) as usize & 63] as char);
            }
            if c.len() > 2 {
                sortie.push(T[n as usize & 63] as char);
            }
        }
        sortie.push('-');
        tampon.clear();
    };
    for ch in nom.chars() {
        if ch == '&' {
            vider(&mut tampon, &mut sortie);
            sortie.push_str("&-");
        } else if (' '..='~').contains(&ch) {
            vider(&mut tampon, &mut sortie);
            sortie.push(ch);
        } else {
            let mut b = [0u16; 2];
            tampon.extend_from_slice(ch.encode_utf16(&mut b));
        }
    }
    vider(&mut tampon, &mut sortie);
    sortie
}

/// Base64 « modifié » (`,` au lieu de `/`, sans `=`) → UTF-16 BE → texte.
fn base64_mutf7(code: &str) -> Option<String> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b',' => 63,
            _ => return None,
        } as u32)
    };
    let mut octets = Vec::new();
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in code.bytes() {
        acc = (acc << 6) | val(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            octets.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    let unites: Vec<u16> = octets.chunks_exact(2).map(|p| u16::from_be_bytes([p[0], p[1]])).collect();
    String::from_utf16(&unites).ok()
}

pub(crate) fn role(nom: &str, attributs: &[String]) -> Option<&'static str> {
    const ROLES: &[(&str, &[&str])] = &[
        ("sent", &["sent", "envoy", "élément envoy"]),
        ("drafts", &["draft", "brouillon"]),
        ("trash", &["trash", "corbeille", "deleted", "supprim"]),
        ("junk", &["junk", "spam", "indésirable"]),
        ("archive", &["archive"]),
    ];
    if nom.eq_ignore_ascii_case("INBOX") {
        return Some("inbox");
    }
    // Vues de Gmail (« Tous les messages », « Suivis », « Important ») : des
    // copies de messages rangés ailleurs, que la synchro saute.
    if attributs.iter().any(|a| a == "all" || a == "flagged" || a.contains("\\important")) {
        return Some("vue");
    }
    for (r, _) in ROLES {
        if attributs.iter().any(|a| a.contains(r)) {
            return Some(r);
        }
    }
    let dernier = nom.rsplit(['.', '/']).next().unwrap_or(nom).to_lowercase();
    ROLES.iter().find(|(_, motifs)| motifs.iter().any(|m| dernier.contains(m))).map(|(r, _)| *r)
}

/// Analyse un message brut.
pub fn analyser(uid: u32, brut: Vec<u8>) -> Result<Message> {
    let m = mail_parser::MessageParser::default()
        .parse(&brut[..])
        .ok_or_else(|| anyhow!("message {uid} illisible"))?;
    let pieces = m
        .attachments()
        .map(|p| PieceJointe {
            nom: p.attachment_name().unwrap_or("piece-jointe").to_string(),
            type_mime: p
                .content_type()
                .map(|c| match c.subtype() {
                    Some(s) => format!("{}/{}", c.ctype(), s),
                    None => c.ctype().to_string(),
                })
                .unwrap_or_else(|| "application/octet-stream".into()),
            contenu: p.contents().to_vec(),
            cid: p.content_id().map(|c| c.trim_matches(['<', '>']).to_string()),
        })
        .collect();
    let references = match m.references() {
        mail_parser::HeaderValue::Text(t) => vec![t.to_string()],
        mail_parser::HeaderValue::TextList(l) => l.iter().map(|t| t.to_string()).collect(),
        _ => Vec::new(),
    };
    let message = Message {
        uid,
        de: adresses(m.from()),
        repondre_a: adresses(m.reply_to()),
        a: adresses(m.to()),
        cc: adresses(m.cc()),
        sujet: sujet(&m).unwrap_or_else(|| "(sans objet)".into()),
        date: date_lisible(m.date()).0,
        date_iso: m.date().map(|d| d.to_rfc3339()),
        message_id: m.message_id().map(String::from),
        references,
        // Sans couleurs de terminal : un journal collé dans un mail les affichait.
        texte: m.body_text(0).map(|t| crate::html::sans_ansi(&t)),
        html: m.body_html(0).map(|h| h.into_owned()),
        pieces,
        important: prioritaire(&m),
        brut: Vec::new(),
    };
    Ok(Message { brut, ..message })
}

/// Le sujet décodé. Certains expéditeurs coupent un caractère UTF-8 entre deux
/// mots encodés (RFC 2047 l'interdit, Thunderbird le tolère) : décodés un à un,
/// ils donnent des `�`. Dans ce cas seulement, les mots sont recollés.
pub(crate) fn sujet(m: &mail_parser::Message<'_>) -> Option<String> {
    let s = m.subject()?;
    if !s.contains('\u{FFFD}') {
        return Some(s.to_string());
    }
    m.header_raw("Subject").and_then(recoller_mots).or_else(|| Some(s.to_string()))
}

/// Décode une valeur d'en-tête dont les mots encodés sont en UTF-8, en mettant
/// bout à bout les octets des mots adjacents. `None` : autre jeu de caractères.
fn recoller_mots(brut: &str) -> Option<String> {
    let mut sortie = String::new();
    let mut octets: Vec<u8> = Vec::new();
    let mut reste = brut;
    while let Some(debut) = reste.find("=?") {
        let mot = &reste[debut + 2..];
        let (jeu, mot) = mot.split_once('?')?;
        let (codage, mot) = mot.split_once('?')?;
        let (texte, suite) = mot.split_once("?=")?;
        if !jeu.eq_ignore_ascii_case("utf-8") {
            return None;
        }
        let decode = match codage {
            "B" | "b" => mail_parser::decoders::base64::base64_decode(texte.as_bytes())?,
            "Q" | "q" => q_decode(texte.as_bytes()),
            _ => return None,
        };
        // Entre deux mots encodés, les blancs ne comptent pas (RFC 2047 §6.2).
        let avant = &reste[..debut];
        if !avant.trim().is_empty() {
            sortie.push_str(&String::from_utf8_lossy(&std::mem::take(&mut octets)));
            sortie.push_str(&avant.replace(['\r', '\n'], ""));
        }
        octets.extend(decode);
        reste = suite;
    }
    sortie.push_str(&String::from_utf8_lossy(&octets));
    sortie.push_str(&reste.replace(['\r', '\n'], ""));
    Some(sortie.trim().to_string())
}

fn q_decode(texte: &[u8]) -> Vec<u8> {
    let mut sortie = Vec::with_capacity(texte.len());
    let mut i = 0;
    while i < texte.len() {
        match texte[i] {
            b'_' => sortie.push(b' '),
            b'=' if i + 2 < texte.len() => {
                match mail_parser::decoders::quoted_printable::quoted_printable_decode_char(texte[i + 1], texte[i + 2]) {
                    Some(o) => {
                        sortie.push(o);
                        i += 2;
                    }
                    None => sortie.push(b'='),
                }
            }
            o => sortie.push(o),
        }
        i += 1;
    }
    sortie
}

pub(crate) fn adresses(a: Option<&mail_parser::Address<'_>>) -> String {
    let Some(a) = a else { return String::new() };
    a.iter()
        .map(|x| match (x.name(), x.address()) {
            (Some(n), Some(e)) if !n.is_empty() => format!("{n} <{e}>"),
            (_, Some(e)) => e.to_string(),
            (Some(n), None) => n.to_string(),
            (None, None) => String::new(),
        })
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// La date d'un en-tête, ramenée à l'heure locale : un message daté en UTC
/// (`+0000`, ce que produisent beaucoup d'expéditeurs automatiques) ne doit pas
/// s'afficher deux heures dans le passé.
pub(crate) fn date_lisible(d: Option<&mail_parser::DateTime>) -> (String, i64) {
    let Some(d) = d else { return (String::new(), 0) };
    let ts = d.to_timestamp();
    let texte = chrono::DateTime::from_timestamp(ts, 0)
        .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| format!("{:04}-{:02}-{:02} {:02}:{:02}", d.year, d.month, d.day, d.hour, d.minute));
    (texte, ts)
}

/// Vérifie qu'un compte se connecte et liste ses dossiers : sert à `mathis
/// comptes --verifier` et au diagnostic.
pub async fn verifier(compte: &Compte) -> Result<usize> {
    let mut s = Session::ouvrir(compte).await?;
    let n = s.dossiers().await?.len();
    s.fermer().await;
    if n == 0 {
        bail!("{} : aucun dossier", compte.nom);
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn les_vues_de_gmail_sont_reconnues() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(role("[Gmail]/Tous les messages", &a(&["hasnochildren", "all"])), Some("vue"));
        assert_eq!(role("[Gmail]/Suivis", &a(&["hasnochildren", "flagged"])), Some("vue"));
        assert_eq!(role("[Gmail]/Important", &a(&["hasnochildren", "extension(\"\\\\important\")"])), Some("vue"));
        assert_eq!(role("[Gmail]/Messages envoyés", &a(&["hasnochildren", "sent"])), Some("sent"));
        assert_eq!(role("INBOX.Clients", &a(&["haschildren"])), None);
    }

    #[test]
    fn un_caractere_coupe_entre_deux_mots_encodes_se_recolle() {
        // En-tête réel (UID 7127 du compte Pierre) : le é (C3 A9) est coupé.
        let brut = b"Subject: =?utf-8?B?RGVtYW5kZSBkZSBtb2RpZmljYXRpb24gZGUgY29vcmRvbm7D?=\r\n =?utf-8?B?qWVzIGJhbmNhaXJlcw==?=\r\n\r\ncorps";
        let m = mail_parser::MessageParser::default().parse(&brut[..]).expect("message");
        assert_eq!(sujet(&m).as_deref(), Some("Demande de modification de coordonnées bancaires"));
        let q = b"Subject: =?UTF-8?Q?R=C3=A9union?= du lundi\r\n\r\n";
        let m = mail_parser::MessageParser::default().parse(&q[..]).expect("message");
        assert_eq!(sujet(&m).as_deref(), Some("Réunion du lundi"));
    }

    #[test]
    fn un_message_mime_se_lit() {
        let brut = b"From: =?UTF-8?Q?Andr=C3=A9?= <andre@exemple.fr>\r\n\
To: pierre@exemple.fr\r\n\
Subject: =?UTF-8?B?UsOpdW5pb24=?=\r\n\
Date: Mon, 21 Sep 2026 10:32:00 +0200\r\n\
Message-ID: <abc@exemple.fr>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"X\"\r\n\r\n\
--X\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nBonjour\r\n\
--X\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"cr.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\nJVBERg==\r\n--X--\r\n";
        let m = analyser(7, brut.to_vec()).unwrap();
        assert_eq!(m.de, "André <andre@exemple.fr>");
        assert_eq!(m.sujet, "Réunion");
        assert_eq!(m.date, "2026-09-21 10:32");
        assert_eq!(m.message_id.as_deref(), Some("abc@exemple.fr"));
        assert_eq!(m.texte.as_deref().map(str::trim), Some("Bonjour"));
        assert_eq!(m.pieces.len(), 1);
        assert_eq!(m.pieces[0].nom, "cr.pdf");
        assert_eq!(m.pieces[0].contenu, b"%PDF");
    }

    #[test]
    fn un_message_introuvable_se_reconnait_sous_son_contexte() {
        let e = anyhow::Error::new(Introuvable).context("message 4943 introuvable dans INBOX");
        assert!(e.downcast_ref::<Introuvable>().is_some());
        assert!(anyhow!("connection lost").downcast_ref::<Introuvable>().is_none());
    }

    #[test]
    fn le_role_d_un_dossier_se_devine() {
        assert_eq!(role("INBOX", &[]), Some("inbox"));
        assert_eq!(role("INBOX.Trash", &[]), Some("trash"));
        assert_eq!(role("Éléments envoyés", &[]), Some("sent"));
        assert_eq!(role("Divers", &["extension(\"\\\\sent\")".into()]), Some("sent"));
        assert_eq!(role("Clients", &[]), None);
    }

    #[test]
    fn les_noms_de_dossier_accentues_se_decodent_et_se_reencodent() {
        assert_eq!(decoder_mutf7("Sant&AOk-"), "Santé");
        assert_eq!(decoder_mutf7("R&AOk-sultats &- bilans"), "Résultats & bilans");
        assert_eq!(decoder_mutf7("&ZeVnLIqe-"), "日本語");
        assert_eq!(decoder_mutf7("sans accent"), "sans accent");
        for t in ["Santé", "Résultats & bilans", "日本語", "Élève été", "ASCII"] {
            assert_eq!(decoder_mutf7(&encoder_mutf7(t)), t);
        }
        assert_eq!(encoder_mutf7("Santé"), "Sant&AOk-");
    }

    #[test]
    fn le_libelle_d_un_dossier_est_son_dernier_segment() {
        let d = Dossier { nom: "INBOX.Clients.DUPONT".into(), delimiteur: Some(".".into()), selectionnable: true, role: None };
        assert_eq!(d.libelle(), "DUPONT");
        assert_eq!(d.profondeur(), 2);
    }
}

/// Les en-têtes de priorité posés à l'envoi : `X-Priority: 1` ou `2`
/// (Thunderbird, Outlook), `Importance: high` (Outlook), `Priority: urgent`
/// (RFC 2156), `X-MSMail-Priority: High`.
pub fn prioritaire(m: &mail_parser::Message) -> bool {
    let valeur = |nom: &str| m.header_raw(nom).map(|v| v.trim().to_lowercase()).unwrap_or_default();
    matches!(valeur("X-Priority").chars().next(), Some('1' | '2'))
        || valeur("Importance") == "high"
        || valeur("Priority") == "urgent"
        || valeur("X-MSMail-Priority") == "high"
}
