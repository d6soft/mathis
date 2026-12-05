//! Rédaction et envoi (lot 3) : nouveau message, réponse, transfert, pièces
//! jointes, et dépôt dans Envoyés ou Brouillons.
//!
//! L'envoi passe par `lettre` en SMTP sur TLS : TLS implicite sur le port 465,
//! STARTTLS sur tout autre port (587 en pratique).

use anyhow::{anyhow, Context, Result};
use lettre::message::header::{ContentType, HeaderName, HeaderValue};
use lettre::message::{Attachment, Mailbox, Mailboxes, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};

use crate::comptes::Compte;
use crate::imap::Message;

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Piece {
    pub nom: String,
    pub type_mime: String,
    pub contenu: Vec<u8>,
    /// `Content-ID` d'une image insérée dans le corps HTML (`<img src="cid:…">`) :
    /// elle part en `multipart/related`, pas en pièce jointe classique.
    #[serde(default)]
    pub cid: Option<String>,
}

/// Un message en cours de rédaction.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Brouillon {
    pub a: String,
    pub cc: String,
    pub cci: String,
    pub sujet: String,
    pub corps: String,
    pub pieces: Vec<Piece>,
    pub en_reponse_a: Option<String>,
    pub references: Vec<String>,
    /// Envoi en HTML (texte + HTML) : les balises `**`, `__`, `~~` du corps
    /// deviennent gras, souligné, barré. Sinon, texte brut tel quel.
    pub html: bool,
    /// Envoi prioritaire : `X-Priority: 1`, `Importance: high`, `Priority: urgent`.
    #[serde(default)]
    pub important: bool,
}

impl Brouillon {
    /// Réponse à `m`. `tous` ajoute en copie les autres destinataires, sauf
    /// soi-même.
    pub fn reponse(m: &Message, tous: bool, moi: &str) -> Self {
        let destinataire = if m.repondre_a.is_empty() { m.de.clone() } else { m.repondre_a.clone() };
        let cc = if tous {
            [m.a.as_str(), m.cc.as_str()]
                .iter()
                .flat_map(|l| decouper(l))
                .filter(|a| !a.to_lowercase().contains(&moi.to_lowercase()))
                .filter(|a| !destinataire.contains(adresse_seule(a)))
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            String::new()
        };
        let mut references = m.references.clone();
        if let Some(id) = &m.message_id {
            references.push(id.clone());
        }
        Self {
            a: destinataire,
            cc,
            sujet: prefixer("Re:", &m.sujet),
            corps: format!("\n\nLe {}, {} a écrit :\n{}", m.date, m.de, citer(&corps_texte(m))),
            en_reponse_a: m.message_id.clone(),
            references,
            html: m.html.is_some(),
            ..Default::default()
        }
    }

    /// Un lien `mailto:` (RFC 6068), venu d'une autre application : les
    /// destinataires du chemin, puis `to`, `cc`, `bcc`, `subject` et `body`.
    /// Un `+` reste un `+` : seul `%20` est une espace dans un mailto.
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    pub fn depuis_mailto(lien: &str) -> Self {
        let lien = lien.trim();
        let reste = match lien.get(..7) {
            Some(p) if p.eq_ignore_ascii_case("mailto:") => &lien[7..],
            _ => lien,
        };
        let (chemin, requete) = reste.split_once('?').unwrap_or((reste, ""));
        let mut b = Self::default();
        ajouter_liste(&mut b.a, &decoder_pourcent(chemin));
        for (cle, valeur) in requete.split('&').filter_map(|p| p.split_once('=')) {
            let valeur = decoder_pourcent(valeur);
            match cle.to_ascii_lowercase().as_str() {
                "to" => ajouter_liste(&mut b.a, &valeur),
                "cc" => ajouter_liste(&mut b.cc, &valeur),
                "bcc" => ajouter_liste(&mut b.cci, &valeur),
                "subject" => b.sujet = valeur,
                "body" => b.corps = valeur.replace("\r\n", "\n"),
                _ => {}
            }
        }
        b
    }

    /// Transfert de `m`, pièces jointes comprises.
    pub fn transfert(m: &Message) -> Self {
        Self {
            sujet: prefixer("Fwd:", &m.sujet),
            corps: format!(
                "\n\n---------- Message transféré ----------\nDe : {}\nDate : {}\nSujet : {}\nÀ : {}\n\n{}",
                m.de,
                m.date,
                m.sujet,
                m.a,
                corps_texte(m)
            ),
            pieces: m
                .pieces
                .iter()
                .map(|p| Piece { nom: p.nom.clone(), type_mime: p.type_mime.clone(), contenu: p.contenu.clone(), cid: None })
                .collect(),
            html: m.html.is_some(),
            ..Default::default()
        }
    }

    /// Un brouillon enregistré, rouvert pour être modifié : destinataires (Cci
    /// compris), sujet, corps, pièces et fil de réponse. Le corps HTML écrit
    /// par Mathis retrouve ses balises ; celui d'un autre client passe en texte.
    pub fn depuis_message(m: &Message) -> Self {
        let entetes = mail_parser::MessageParser::default().parse_headers(&m.brut[..]);
        let cci = entetes.as_ref().map(|e| crate::imap::adresses(e.bcc())).unwrap_or_default();
        let en_reponse_a = entetes.as_ref().and_then(|e| e.in_reply_to().as_text().map(|t| t.trim_matches(['<', '>']).to_string()));
        let corps = match &m.html {
            Some(h) if h.contains(ENVELOPPE_HTML) => depuis_html(h),
            _ => corps_texte(m),
        };
        Self {
            a: m.a.clone(),
            cc: m.cc.clone(),
            cci,
            sujet: m.sujet.clone(),
            corps,
            pieces: m.pieces.iter().filter(|p| p.cid.is_none()).map(|p| Piece { nom: p.nom.clone(), type_mime: p.type_mime.clone(), contenu: p.contenu.clone(), cid: None }).collect(),
            en_reponse_a,
            references: m.references.clone(),
            html: m.html.is_some(),
            important: m.important,
        }
    }

    /// Le message au format RFC 5322, prêt à envoyer ou à déposer. `garder_cci` :
    /// l'en-tête Bcc reste (brouillon déposé) ; jamais pour un envoi.
    pub fn construire(&self, compte: &Compte, garder_cci: bool) -> Result<lettre::Message> {
        let de: Mailbox = if compte.nom_affiche.is_empty() {
            compte.email.parse()
        } else {
            format!("{} <{}>", compte.nom_affiche, compte.email).parse()
        }
        .with_context(|| format!("adresse d'expédition invalide : {}", compte.email))?;
        // Sans Message-ID, une réponse ne peut pas se rattacher au fil (vu le
        // 23/09 : aucun envoi de Mathis n'en portait). Le domaine est celui de
        // l'expéditeur, pas le nom du poste.
        let domaine = compte.email.rsplit_once('@').map(|(_, d)| d).unwrap_or("mathis.local");
        let expediteur = de.email.clone();
        let mut m = lettre::Message::builder()
            .from(de)
            .subject(self.sujet.trim())
            .message_id(Some(format!("<{}@{domaine}>", uuid::Uuid::new_v4())));
        let a = boites(&self.a).context("À")?;
        let cc = boites(&self.cc).context("Cc")?;
        let cci = boites(&self.cci).context("Cci")?;
        if a.iter().count() + cc.iter().count() + cci.iter().count() == 0 {
            // Un brouillon peut n'avoir encore personne (enregistrement automatique,
            //) : lettre exige une enveloppe, prise sur l'expéditeur. Elle ne
            // figure pas dans le message déposé, qui ne part pas.
            if !garder_cci {
                return Err(anyhow!("aucun destinataire"));
            }
            m = m.envelope(lettre::address::Envelope::new(Some(expediteur.clone()), vec![expediteur])?);
        }
        for b in a.into_iter() {
            m = m.to(b);
        }
        for b in cc.into_iter() {
            m = m.cc(b);
        }
        for b in cci.into_iter() {
            m = m.bcc(b);
        }
        if garder_cci {
            m = m.keep_bcc();
        }
        if let Some(id) = &self.en_reponse_a {
            m = m.in_reply_to(chevrons(id));
        }
        if self.important {
            for (nom, valeur) in [("X-Priority", "1 (Highest)"), ("Importance", "high"), ("Priority", "urgent")] {
                m = m.raw_header(HeaderValue::new(HeaderName::new_from_ascii_str(nom), valeur.into()));
            }
        }
        if !self.references.is_empty() {
            m = m.references(self.references.iter().map(|r| chevrons(r)).collect::<Vec<_>>().join(" "));
        }
        let brut = if self.html { sans_balises(&self.corps) } else { self.corps.clone() };
        let texte = SinglePart::builder().header(ContentType::TEXT_PLAIN).body(brut);
        let alternative = || MultiPart::alternative().singlepart(texte.clone()).singlepart(SinglePart::html(en_html(&self.corps)));
        let type_de = |p: &Piece| ContentType::parse(&p.type_mime).unwrap_or_else(|_| ContentType::parse("application/octet-stream").expect("type par défaut"));
        // Une image à Content-ID n'est inline qu'en HTML (c'est le corps HTML
        // qui la référence) ; sinon elle redevient une pièce jointe ordinaire.
        let (inline, jointes): (Vec<&Piece>, Vec<&Piece>) = self.pieces.iter().partition(|p| self.html && p.cid.is_some());
        // Le corps : alternative texte+HTML (ou texte seul), enveloppée dans un
        // multipart/related dès qu'il porte des images insérées.
        let corps_mixte = |mixed: MultiPart| -> MultiPart {
            let mut mixed = mixed;
            for p in &jointes {
                mixed = mixed.singlepart(Attachment::new(p.nom.clone()).body(p.contenu.clone(), type_de(p)));
            }
            mixed
        };
        let message = if self.html {
            let mut corps = alternative();
            if !inline.is_empty() {
                let mut related = MultiPart::related().multipart(alternative());
                for p in &inline {
                    related = related.singlepart(Attachment::new_inline(p.cid.clone().unwrap_or_default()).body(p.contenu.clone(), type_de(p)));
                }
                corps = related;
            }
            if jointes.is_empty() {
                m.multipart(corps)
            } else {
                m.multipart(corps_mixte(MultiPart::mixed().multipart(corps)))
            }
        } else if self.pieces.is_empty() {
            m.singlepart(texte)
        } else {
            m.multipart(corps_mixte(MultiPart::mixed().singlepart(texte.clone())))
        };
        message.context("construction du message")
    }
}

/// Envoie le message par le serveur SMTP du compte.
pub async fn envoyer(compte: &Compte, message: &lettre::Message) -> Result<()> {
    let mdp = compte.mot_de_passe().await?;
    let constructeur = if compte.smtp_port == 465 {
        AsyncSmtpTransport::<Tokio1Executor>::relay(&compte.smtp_hote)
    } else {
        AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&compte.smtp_hote)
    }
    .with_context(|| format!("serveur SMTP {}", compte.smtp_hote))?;
    let transport = constructeur
        .port(compte.smtp_port)
        .credentials(Credentials::new(compte.identifiant.clone(), mdp))
        .timeout(Some(std::time::Duration::from_secs(60)))
        .build();
    transport
        .send(message.clone())
        .await
        .with_context(|| format!("{} : envoi refusé par {}:{}", compte.nom, compte.smtp_hote, compte.smtp_port))?;
    Ok(())
}

/// Envoie `b` depuis `compte` puis en dépose la copie dans Envoyés ;
/// `brouillon` le range dans Brouillons sans l'envoyer. Rend le dossier de la
/// copie, s'il y en a un. La CLI et les envois différés passent par là.
pub async fn expedier(compte: &Compte, b: &Brouillon, brouillon: bool) -> Result<Option<String>> {
    let message = b.construire(compte, brouillon)?;
    if !brouillon {
        envoyer(compte, &message).await?;
    }
    let mut s = crate::imap::Session::ouvrir(compte).await?;
    let role = if brouillon { "drafts" } else { "sent" };
    let cible = s.dossiers().await?.into_iter().find(|d| d.role == Some(role)).map(|d| d.nom);
    if let Some(d) = &cible {
        let drapeaux = if brouillon { "(\\Seen \\Draft)" } else { "(\\Seen)" };
        s.deposer(d, Some(drapeaux), &message.formatted()).await?;
    }
    s.fermer().await;
    Ok(cible)
}

// ── Envois différés ────────────────────────────────────────────────────────
//
// Une file sur le poste (`~/.mathis/differes.json`) : la fenêtre envoie les
// messages échus à chaque tour de sa boucle d'une minute. Sans fenêtre lancée,
// rien ne part ; un message en retard part au lancement suivant.

/// Un message programmé.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Differe {
    pub id: String,
    pub compte: String,
    /// Heure d'envoi, en secondes Unix.
    pub le: i64,
    pub brouillon: Brouillon,
    /// Le message auquel on répond `(dossier, uid)` : marqué répondu à l'envoi.
    #[serde(default)]
    pub origine: Option<(String, u32)>,
    /// Le dernier refus : le message n'est plus retenté, on le reprend à la main.
    #[serde(default)]
    pub erreur: Option<String>,
}

fn chemin_differes() -> std::path::PathBuf {
    crate::config::etat().join("differes.json")
}

/// La file, triée par heure d'envoi.
pub fn differes() -> Vec<Differe> {
    let mut v: Vec<Differe> = std::fs::read(chemin_differes()).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default();
    v.sort_by_key(|d| d.le);
    v
}

/// Réécrit la file, atomiquement : la fenêtre et la CLI y écrivent toutes deux.
fn ecrire_differes(v: &[Differe]) -> Result<()> {
    let c = chemin_differes();
    if let Some(d) = c.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = c.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(v)?)?;
    std::fs::rename(tmp, c)?;
    Ok(())
}

/// Programme `b` pour l'heure `le` ; rend l'entrée créée.
pub fn differer(compte: &str, b: Brouillon, le: i64, origine: Option<(String, u32)>) -> Result<Differe> {
    let d = Differe { id: uuid::Uuid::new_v4().to_string(), compte: compte.to_string(), le, brouillon: b, origine, erreur: None };
    let mut v = differes();
    v.push(d.clone());
    ecrire_differes(&v)?;
    Ok(d)
}

/// Retire une entrée de la file et la rend ; `None` si elle n'y est plus
/// (déjà partie).
pub fn retirer_differe(id: &str) -> Result<Option<Differe>> {
    let mut v = differes();
    let Some(i) = v.iter().position(|d| d.id == id) else { return Ok(None) };
    let d = v.remove(i);
    ecrire_differes(&v)?;
    Ok(Some(d))
}

/// Lit une heure d'envoi `AAAA-MM-JJ HH:MM` (heure locale) ; elle doit être à venir.
pub fn lire_heure(texte: &str) -> Result<i64> {
    use chrono::TimeZone;
    let naive = chrono::NaiveDateTime::parse_from_str(texte.trim(), "%Y-%m-%d %H:%M").map_err(|_| anyhow!("heure attendue au format AAAA-MM-JJ HH:MM : « {} »", texte.trim()))?;
    let le = chrono::Local.from_local_datetime(&naive).earliest().ok_or_else(|| anyhow!("heure inexistante (changement d'heure) : {}", texte.trim()))?.timestamp();
    if le <= chrono::Local::now().timestamp() {
        return Err(anyhow!("l'heure d'envoi est passée : {}", texte.trim()));
    }
    Ok(le)
}

/// L'heure d'envoi, lisible : `AAAA-MM-JJ HH:MM`.
pub fn heure_lisible(le: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_opt(le, 0).single().map(|d| d.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

/// Envoie les messages échus. Chacun quitte la file avant de partir : une
/// reprise depuis la fenêtre au même instant ne peut pas l'envoyer deux fois.
/// Un refus le remet en file, marqué en erreur et plus retenté. Rend les
/// `(compte, dossier)` où une copie a été déposée : la fenêtre les resynchronise,
/// sans quoi la copie n'apparaît dans Envoyés qu'au tour suivant.
pub async fn envoyer_echus() -> Vec<(String, String)> {
    let mut copies = Vec::new();
    let maintenant = chrono::Local::now().timestamp();
    let echus: Vec<String> = differes().into_iter().filter(|d| d.erreur.is_none() && d.le <= maintenant).map(|d| d.id).collect();
    if echus.is_empty() {
        return copies;
    }
    let comptes = crate::comptes::charger().unwrap_or_default();
    for id in echus {
        let Ok(Some(mut d)) = retirer_differe(&id) else { continue };
        let resultat = match comptes.iter().find(|c| c.nom == d.compte) {
            Some(c) => expedier(c, &d.brouillon, false).await.map(|copie| (c, copie)),
            None => Err(anyhow!("compte inconnu : {}", d.compte)),
        };
        match resultat {
            Ok((c, copie)) => {
                tracing::info!("[differe] {} : envoyé à {} (copie : {})", d.compte, d.brouillon.a, copie.as_deref().unwrap_or("aucune"));
                if let Some(dossier) = copie {
                    copies.push((d.compte.clone(), dossier));
                }
                if let Some((dossier, uid)) = d.origine.clone() {
                    let ordre = crate::travail::Ordre::MarquerRepondu { compte: d.compte.clone(), dossier, uid };
                    if let Ok(mut s) = crate::imap::Session::ouvrir(c).await {
                        let _ = crate::travail::executer(&mut s, c, &ordre).await;
                        s.fermer().await;
                    }
                }
            }
            Err(e) => {
                tracing::warn!("[differe] {} : {e:#}", d.compte);
                d.erreur = Some(format!("{e:#}"));
                let mut v = differes();
                v.push(d);
                let _ = ecrire_differes(&v);
            }
        }
    }
    copies
}

/// Les destinataires d'un champ, lus sans exiger la syntaxe RFC 5322 : un nom
/// repris tel quel d'un message reçu (`Durand, Paul <y@…>`, `Jean (Compta)
/// <j@…>`) faisait refuser l'envoi par le parseur de `lettre`. Seule l'adresse
/// est contrôlée ; le nom est gardé tel quel, `lettre` le met entre guillemets.
fn boites(liste: &str) -> Result<Mailboxes> {
    let mut boites = Mailboxes::new();
    for d in decouper(liste) {
        let adresse = adresse_seule(d).trim();
        let nom = match d.find('<') {
            Some(i) if adresse != d => d[..i].trim().trim_matches('"').trim(),
            _ => "",
        };
        let adresse = adresse.parse().map_err(|e| anyhow!("adresse invalide : « {d} » ({e})"))?;
        boites.push(Mailbox::new((!nom.is_empty()).then(|| nom.to_string()), adresse));
    }
    Ok(boites)
}

/// Découpe une liste de destinataires sur `,` ou `;`, hors guillemets et hors
/// `< >` : la virgule de `"Durand, Paul" <y@…>` ne sépare rien.
pub(crate) fn decouper(liste: &str) -> Vec<&str> {
    let (mut sortie, mut debut, mut guillemets, mut chevron) = (Vec::new(), 0, false, false);
    for (i, c) in liste.char_indices() {
        match c {
            '"' => guillemets = !guillemets,
            '<' if !guillemets => chevron = true,
            '>' if !guillemets => chevron = false,
            ',' | ';' if !guillemets && !chevron => {
                sortie.push(&liste[debut..i]);
                debut = i + 1;
            }
            _ => {}
        }
    }
    sortie.push(&liste[debut..]);
    // Un morceau sans `@` est un nom coupé par sa propre virgule, sans
    // guillemets (`Durand, Paul <y@…>`, tel qu'on le reçoit) : il se
    // recolle au morceau suivant.
    let mut fusion: Vec<&str> = Vec::new();
    let mut attente: Option<usize> = None;
    let mut pos = 0;
    for m in sortie {
        let (d, f) = (pos, pos + m.len());
        pos = f + 1;
        let d = attente.take().unwrap_or(d);
        if !m.contains('@') && !m.trim().is_empty() && pos <= liste.len() {
            attente = Some(d);
            continue;
        }
        fusion.push(&liste[d..f]);
    }
    if let Some(d) = attente {
        fusion.push(&liste[d..]);
    }
    fusion.into_iter().map(str::trim).filter(|d| !d.is_empty()).collect()
}

fn chevrons(id: &str) -> String {
    let id = id.trim().trim_start_matches('<').trim_end_matches('>');
    format!("<{id}>")
}

fn adresse_seule(a: &str) -> &str {
    match (a.find('<'), a.rfind('>')) {
        (Some(d), Some(f)) if d < f => &a[d + 1..f],
        _ => a,
    }
}

/// Les balises de mise en forme, dans l'ordre des boutons : gras, souligné, barré.
pub const BALISES: [&str; 3] = ["**", "__", "~~"];

/// La forme d'un morceau du corps ; `balise` : c'est une balise de mise en
/// forme (`**`, `__`, `~~`) ; `image` : une balise `<img …>` d'image collée,
/// rendue verbatim en HTML et grisée dans l'éditeur.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Forme {
    pub gras: bool,
    pub souligne: bool,
    pub barre: bool,
    pub balise: bool,
    pub image: bool,
}

/// Les balises `<img …>` du corps (images collées) : chacune un segment à part.
pub fn images(texte: &str) -> Vec<std::ops::Range<usize>> {
    let bas = texte.to_ascii_lowercase();
    let (mut trouves, mut i) = (Vec::new(), 0);
    while let Some(p) = bas[i..].find("<img").map(|p| p + i) {
        // `<img` doit être suivi d'un séparateur, pour écarter « <imgx ».
        if !matches!(bas.as_bytes().get(p + 4), Some(b' ' | b'\t' | b'>' | b'/')) {
            i = p + 4;
            continue;
        }
        match texte[p..].find('>') {
            Some(f) => {
                trouves.push(p..p + f + 1);
                i = p + f + 1;
            }
            None => break,
        }
    }
    trouves
}

/// Découpe `texte` en morceaux de même forme, balises comprises. Une balise
/// sans fermante (la dernière d'un nombre impair) reste du texte.
pub fn segments(texte: &str) -> Vec<(std::ops::Range<usize>, Forme)> {
    // Balises en ASCII : un octet de suite UTF-8 ne peut pas y ressembler.
    let octets = texte.as_bytes();
    let mut marques: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i + 1 < octets.len() {
        match BALISES.iter().position(|b| octets[i..].starts_with(b.as_bytes())) {
            Some(k) => {
                marques.push((i, k));
                i += 2;
            }
            None => i += 1,
        }
    }
    // Un `__` dans une adresse web, ou dans une balise <img>, en fait partie :
    // ce n'est pas une balise de mise en forme.
    let adresses = liens(texte);
    let imgs = images(texte);
    marques.retain(|(pos, _)| !adresses.iter().any(|l| l.contains(pos)) && !imgs.iter().any(|r| r.contains(pos)));
    // Comme en Markdown : une ouvrante colle au texte qui la suit, une
    // fermante à celui qui la précède ; « 2 ** 3 » reste du texte. Une
    // ouvrante sans fermante aussi.
    let mut retenues: Vec<(usize, usize)> = Vec::new();
    let mut ouvertes: [Option<usize>; 3] = [None; 3];
    for (pos, k) in marques {
        let colle_avant = texte[..pos].chars().next_back().is_some_and(|c| !c.is_whitespace());
        let colle_apres = texte[pos + 2..].chars().next().is_some_and(|c| !c.is_whitespace());
        match ouvertes[k] {
            Some(_) if colle_avant => ouvertes[k] = None,
            None if colle_apres => ouvertes[k] = Some(retenues.len()),
            _ => continue,
        }
        retenues.push((pos, k));
    }
    let mut orphelines: Vec<usize> = ouvertes.iter().flatten().copied().collect();
    orphelines.sort_unstable_by(|a, b| b.cmp(a));
    for i in orphelines {
        retenues.remove(i);
    }
    let marques = retenues;
    let forme = |e: [bool; 3], balise| Forme { gras: e[0], souligne: e[1], barre: e[2], balise, image: false };
    let (mut morceaux, mut etat, mut debut) = (Vec::new(), [false; 3], 0);
    for (pos, k) in marques {
        if pos > debut {
            morceaux.push((debut..pos, forme(etat, false)));
        }
        morceaux.push((pos..pos + 2, forme(etat, true)));
        etat[k] = !etat[k];
        debut = pos + 2;
    }
    if debut < texte.len() {
        morceaux.push((debut..texte.len(), forme(etat, false)));
    }
    // Découpe les balises <img …> en segments dédiés (image : true). Les
    // marques internes ayant été écartées, une image tient dans un morceau.
    if imgs.is_empty() {
        return morceaux;
    }
    let mut avec = Vec::new();
    for (r, f) in morceaux {
        let mut debut = r.start;
        for img in imgs.iter().filter(|im| im.start < r.end && im.end > r.start) {
            let (a, z) = (img.start.max(r.start), img.end.min(r.end));
            if a > debut {
                avec.push((debut..a, f));
            }
            avec.push((a..z, Forme { image: true, ..Default::default() }));
            debut = z;
        }
        if debut < r.end {
            avec.push((debut..r.end, f));
        }
    }
    avec
}

/// Les adresses web du corps (`http://`, `https://`), jusqu'à l'espace, sans
/// la ponctuation ni les balises qui les suivent ; une `)` reste si elle
/// ferme une `(` de l'adresse.
pub fn liens(texte: &str) -> Vec<std::ops::Range<usize>> {
    // Minuscules ASCII : mêmes positions d'octets que `texte`.
    let bas = texte.to_ascii_lowercase();
    let (mut trouves, mut i) = (Vec::new(), 0);
    while let Some(p) = bas[i..].find("http").map(|p| p + i) {
        let schema = ["https://", "http://"].iter().find(|s| bas[p..].starts_with(*s)).map_or(0, |s| s.len());
        let detache = texte[..p].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        if schema == 0 || !detache {
            i = p + 4;
            continue;
        }
        let mut fin = texte[p..].find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"')).map_or(texte.len(), |f| p + f);
        while fin > p + schema {
            let c = texte.as_bytes()[fin - 1];
            let ouvre_plus = texte[p..fin].matches('(').count() >= texte[p..fin].matches(')').count();
            if !b".,;:!?)]}'*~_".contains(&c) || (c == b')' && ouvre_plus) {
                break;
            }
            fin -= 1;
        }
        if fin > p + schema {
            trouves.push(p..fin);
        }
        i = fin.max(p + schema);
    }
    trouves
}

/// Coupe `plage` aux bords des `liens` : chaque morceau avec le lien qui le contient.
pub fn par_liens(plage: std::ops::Range<usize>, liens: &[std::ops::Range<usize>]) -> Vec<(std::ops::Range<usize>, Option<std::ops::Range<usize>>)> {
    let mut morceaux = Vec::new();
    let mut debut = plage.start;
    for l in liens.iter().filter(|l| l.start < plage.end && l.end > plage.start) {
        if l.start > debut {
            morceaux.push((debut..l.start, None));
        }
        let fin = l.end.min(plage.end);
        morceaux.push((debut.max(l.start)..fin, Some(l.clone())));
        debut = fin;
    }
    if debut < plage.end {
        morceaux.push((debut..plage.end, None));
    }
    morceaux
}

/// Le corps sans ses balises : la partie texte d'un envoi HTML.
pub fn sans_balises(texte: &str) -> String {
    segments(texte).into_iter().filter(|(_, f)| !f.balise && !f.image).map(|(r, _)| &texte[r]).collect()
}

/// Le début du corps HTML écrit par Mathis : il le reconnaît en rouvrant un brouillon.
const ENVELOPPE_HTML: &str = "<div style=\"font-family:sans-serif\">";

/// L'inverse d'`en_html` : `<b>`, `<u>`, `<s>` redeviennent balises, chaque
/// `<br>` une fin de ligne, et les `<blockquote>` des lignes citées (`> `).
fn depuis_html(html: &str) -> String {
    let debut = html.find(ENVELOPPE_HTML).map(|i| i + ENVELOPPE_HTML.len()).unwrap_or(0);
    let mut sortie = String::new();
    let (mut profondeur, mut debut_ligne, mut reste) = (0usize, true, &html[debut..]);
    while let Some(c) = reste.chars().next() {
        if c == '<' {
            let Some(fin) = reste.find('>') else {
                sortie.push_str(reste);
                break;
            };
            let balise = reste[1..fin].split_whitespace().next().unwrap_or("").to_lowercase();
            match balise.as_str() {
                "b" | "/b" => sortie.push_str(BALISES[0]),
                "u" | "/u" => sortie.push_str(BALISES[1]),
                "s" | "/s" => sortie.push_str(BALISES[2]),
                "blockquote" => profondeur += 1,
                "/blockquote" => profondeur = profondeur.saturating_sub(1),
                "br" => {
                    if debut_ligne && profondeur > 0 {
                        sortie.push_str(&"> ".repeat(profondeur));
                    }
                    sortie.push('\n');
                    debut_ligne = true;
                }
                "/div" => break,
                _ => {}
            }
            reste = &reste[fin + 1..];
            continue;
        }
        // Les fins de ligne du source HTML (`\r\n` après MIME) ne comptent pas : seuls les `<br>`.
        if c != '\n' && c != '\r' {
            if debut_ligne && profondeur > 0 {
                sortie.push_str(&"> ".repeat(profondeur));
            }
            debut_ligne = false;
            sortie.push(c);
        }
        reste = &reste[c.len_utf8()..];
    }
    // Chaque ligne se termine par `<br>`, la dernière comprise.
    if sortie.ends_with('\n') {
        sortie.pop();
    }
    html_escape::decode_html_entities(&sortie).into_owned()
}

/// Le corps en HTML : balises en `<b>`, `<u>`, `<s>`, lignes citées (`>`)
/// en `<blockquote>`, imbriquées selon leur profondeur, adresses web en `<a>`.
pub fn en_html(texte: &str) -> String {
    const CITATION: &str = "<blockquote style=\"margin:0 0 0 .8ex;border-left:2px solid #ccc;padding-left:1ex\">";
    let morceaux = segments(texte);
    let adresses = liens(texte);
    let mut html = format!("<html><body>{ENVELOPPE_HTML}\n");
    let (mut profondeur, mut debut) = (0, 0);
    for ligne in texte.split('\n') {
        let fin = debut + ligne.len();
        let o = ligne.as_bytes();
        let (mut niveau, mut prefixe) = (0, 0);
        while prefixe < o.len() && o[prefixe] == b'>' {
            niveau += 1;
            prefixe += 1;
            if o.get(prefixe) == Some(&b' ') {
                prefixe += 1;
            }
        }
        for _ in profondeur..niveau {
            html.push_str(CITATION);
        }
        for _ in niveau..profondeur {
            html.push_str("</blockquote>");
        }
        profondeur = niveau;
        for (r, f) in morceaux.iter().filter(|(_, f)| !f.balise) {
            let (a, z) = (r.start.max(debut + prefixe), r.end.min(fin));
            if a >= z {
                continue;
            }
            // Une balise <img> part telle quelle : c'est elle qui affiche
            // l'image inline (cid) chez le destinataire..
            if f.image {
                html.push_str(&texte[a..z]);
                continue;
            }
            let t: String = par_liens(a..z, &adresses)
                .into_iter()
                .map(|(r, lien)| {
                    let t = html_escape::encode_text(&texte[r]);
                    match lien {
                        Some(l) => format!("<a href=\"{}\">{t}</a>", html_escape::encode_double_quoted_attribute(&texte[l])),
                        None => t.into_owned(),
                    }
                })
                .collect();
            let ouvre: String = [(f.gras, "<b>"), (f.souligne, "<u>"), (f.barre, "<s>")].iter().filter(|x| x.0).map(|x| x.1).collect();
            let ferme: String = [(f.barre, "</s>"), (f.souligne, "</u>"), (f.gras, "</b>")].iter().filter(|x| x.0).map(|x| x.1).collect();
            html.push_str(&format!("{ouvre}{t}{ferme}"));
        }
        html.push_str("<br>\n");
        debut = fin + 1;
    }
    for _ in 0..profondeur {
        html.push_str("</blockquote>");
    }
    html.push_str("</div></body></html>\n");
    html
}

/// Ajoute à une liste d'adresses (`a, b`) les adresses de `ajout`.
fn ajouter_liste(liste: &mut String, ajout: &str) {
    for adresse in decouper(ajout) {
        if !liste.is_empty() {
            liste.push_str(", ");
        }
        liste.push_str(adresse);
    }
}

/// `%C3%A9` → `é` ; un `%` mal formé reste tel quel.
fn decoder_pourcent(s: &str) -> String {
    let o = s.as_bytes();
    let mut sortie = Vec::with_capacity(o.len());
    let mut i = 0;
    while i < o.len() {
        let hex = o.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match (o[i], hex) {
            (b'%', Some(octet)) => {
                sortie.push(octet);
                i += 3;
            }
            (c, _) => {
                sortie.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&sortie).into_owned()
}

fn prefixer(prefixe: &str, sujet: &str) -> String {
    let s = sujet.trim();
    if s.to_lowercase().starts_with(&prefixe.to_lowercase()) {
        s.to_string()
    } else {
        format!("{prefixe} {s}")
    }
}

fn citer(texte: &str) -> String {
    texte.lines().map(|l| if l.is_empty() { ">".to_string() } else { format!("> {l}") }).collect::<Vec<_>>().join("\n")
}

fn corps_texte(m: &Message) -> String {
    match (&m.texte, &m.html) {
        (Some(t), _) if !t.trim().is_empty() => t.trim_end().to_string(),
        (_, Some(h)) => crate::html::en_texte(h),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lien_mailto() {
        let b = Brouillon::depuis_mailto(
            "MAILTO:a@x.fr,b@x.fr?CC=c@x.fr&bcc=d@x.fr&to=e@x.fr&subject=Caf%C3%A9%20+%20th%C3%A9&body=L1%0D%0AL2&x=1",
        );
        assert_eq!(b.a, "a@x.fr, b@x.fr, e@x.fr");
        assert_eq!((b.cc.as_str(), b.cci.as_str()), ("c@x.fr", "d@x.fr"));
        assert_eq!(b.sujet, "Café + thé");
        assert_eq!(b.corps, "L1\nL2");
        assert_eq!(Brouillon::depuis_mailto("mailto:").a, "");
        assert_eq!(Brouillon::depuis_mailto("mailto:?subject=%ZZ").sujet, "%ZZ");
    }

    #[test]
    fn heure_d_envoi() {
        let demain = (chrono::Local::now() + chrono::Duration::days(1)).format("%Y-%m-%d 08:00").to_string();
        let le = lire_heure(&demain).expect("heure à venir");
        assert_eq!(heure_lisible(le), demain);
        assert!(lire_heure("2020-01-01 08:00").is_err(), "heure passée");
        assert!(lire_heure("demain 8h").is_err(), "format");
    }

    #[test]
    fn le_corps_html_de_mathis_retrouve_ses_balises() {
        let corps = "Bonjour **Jean**,\nvoir __ceci__ & ~~cela~~ <ok>\n\n> cité **gras**\n> > plus loin\nfin";
        assert_eq!(depuis_html(&en_html(corps)), corps);
    }

    #[test]
    fn un_brouillon_se_rouvre_avec_sa_copie_cachee_et_son_fil() {
        let b = Brouillon {
            a: "a@x.fr".into(),
            cc: "b@y.fr".into(),
            cci: "secret@z.fr".into(),
            sujet: "Re: devis".into(),
            corps: "Texte **gras**".into(),
            en_reponse_a: Some("abc@exemple.fr".into()),
            references: vec!["abc@exemple.fr".into()],
            html: true,
            pieces: vec![Piece { nom: "n.txt".into(), type_mime: "text/plain".into(), contenu: b"x".to_vec(), cid: None }],
            important: true,
        };
        let depose = b.construire(&compte(), true).unwrap().formatted();
        let m = crate::imap::analyser(7, depose).unwrap();
        // Les en-têtes de priorité partent avec le message et se relisent.
        assert!(m.important);
        let r = Brouillon::depuis_message(&m);
        assert!(r.important);
        assert!(r.a.contains("a@x.fr") && r.cc.contains("b@y.fr") && r.cci.contains("secret@z.fr"), "{r:?}");
        assert_eq!((r.sujet.as_str(), r.corps.as_str(), r.en_reponse_a.as_deref()), ("Re: devis", "Texte **gras**", Some("abc@exemple.fr")));
        assert_eq!((r.pieces.len(), r.html), (1, true));
        // À l'envoi, la copie cachée ne figure jamais dans les en-têtes.
        let envoi = String::from_utf8(b.construire(&compte(), false).unwrap().formatted()).unwrap();
        assert!(!envoi.contains("secret@z.fr"));
    }

    fn compte() -> Compte {
        Compte {
            nom: "moi".into(),
            email: "pierre@exemple.fr".into(),
            nom_affiche: "Pierre".into(),
            imap_hote: "mail.exemple.fr".into(),
            imap_port: 993,
            smtp_hote: "mail.exemple.fr".into(),
            smtp_port: 465,
            identifiant: "pierre@exemple.fr".into(),
            commande_mdp: "true".into(),
            corbeille: None,
            defaut: true,
            couleur: None,
            vider_corbeille: true,
        }
    }

    #[test]
    fn les_balises_deviennent_du_html_et_disparaissent_du_texte() {
        let corps = "**Bonjour** __Luc__, ~~non~~ 2 ** 3 <x>\n> cité **gras**\n>> plus loin";
        assert_eq!(sans_balises(corps), "Bonjour Luc, non 2 ** 3 <x>\n> cité gras\n>> plus loin");
        let h = en_html(corps);
        assert!(h.contains("<b>Bonjour</b> <u>Luc</u>, <s>non</s> 2 ** 3 &lt;x&gt;<br>"), "{h}");
        assert!(h.contains("\">cité <b>gras</b><br>"), "{h}");
        assert_eq!(h.matches("<blockquote").count(), 2, "{h}");
        assert_eq!(h.matches("</blockquote>").count(), 2, "{h}");
    }

    #[test]
    fn les_adresses_web_deviennent_des_liens() {
        let corps = "Voir https://x.fr/a__b__c, et **http://y.fr/p?q=1&r=2**.\n(cf. https://fr.wikipedia.org/wiki/Rust_(langage)) puis xhttps://non.fr";
        let l: Vec<&str> = liens(corps).into_iter().map(|r| &corps[r]).collect();
        assert_eq!(l, ["https://x.fr/a__b__c", "http://y.fr/p?q=1&r=2", "https://fr.wikipedia.org/wiki/Rust_(langage)"]);
        let h = en_html(corps);
        assert!(h.contains("Voir <a href=\"https://x.fr/a__b__c\">https://x.fr/a__b__c</a>, et "), "{h}");
        assert!(h.contains("<b><a href=\"http://y.fr/p?q=1&amp;r=2\">http://y.fr/p?q=1&amp;r=2</a></b>."), "{h}");
        assert!(h.contains("Rust_(langage)</a>) puis xhttps://non.fr<br>"), "{h}");
        // Le brouillon rouvert garde l'adresse en texte.
        assert_eq!(depuis_html(&h), corps);
        assert_eq!(sans_balises(corps).lines().next(), Some("Voir https://x.fr/a__b__c, et http://y.fr/p?q=1&r=2."));
    }

    #[test]
    fn un_envoi_html_porte_texte_et_html() {
        let b = Brouillon { a: "luc@exemple.fr".into(), sujet: "x".into(), corps: "**y**".into(), html: true, ..Default::default() };
        let brut = String::from_utf8(b.construire(&compte(), false).unwrap().formatted()).unwrap();
        assert!(brut.contains("multipart/alternative"), "{brut}");
        assert!(brut.contains("<b>y</b>"), "{brut}");
    }

    #[test]
    fn une_image_inline_part_en_related_avec_content_id() {
        let b = Brouillon {
            a: "luc@exemple.fr".into(),
            sujet: "x".into(),
            corps: "voir <img src=\"cid:img-1\">".into(),
            html: true,
            pieces: vec![Piece { nom: "img-1.png".into(), type_mime: "image/png".into(), contenu: b"PNG".to_vec(), cid: Some("img-1".into()) }],
            ..Default::default()
        };
        let brut = String::from_utf8(b.construire(&compte(), false).unwrap().formatted()).unwrap();
        assert!(brut.contains("multipart/related"), "{brut}");
        assert!(brut.to_lowercase().contains("content-id: <img-1>"), "{brut}");
        // Pas de pièce jointe classique : l'image est inline, pas en mixed.
        assert!(!brut.contains("multipart/mixed"), "{brut}");
    }

    #[test]
    fn une_image_collee_sort_en_balise_html_non_echappee() {
        let html = en_html("voir <img src=\"cid:img-1\">");
        assert!(html.contains("<img src=\"cid:img-1\">"), "{html}");
        assert!(!html.contains("&lt;img"), "{html}");
    }

    #[test]
    fn le_mode_texte_retire_la_balise_image() {
        assert!(!sans_balises("voir <img src=\"cid:x\"> fin").contains("img"));
    }

    #[test]
    fn un_envoi_porte_un_message_id_du_domaine_de_l_expediteur() {
        let b = Brouillon { a: "luc@exemple.fr".into(), sujet: "x".into(), corps: "y".into(), ..Default::default() };
        let brut = String::from_utf8(b.construire(&compte(), false).unwrap().formatted()).unwrap();
        let ligne = brut.lines().find(|l| l.to_lowercase().starts_with("message-id:")).expect("Message-ID présent");
        assert!(ligne.ends_with("@exemple.fr>"), "{ligne}");
    }

    fn recu() -> Message {
        Message {
            uid: 1,
            de: "André <andre@exemple.fr>".into(),
            repondre_a: String::new(),
            a: "Pierre <pierre@exemple.fr>, Luc <luc@exemple.fr>".into(),
            cc: "Marie <marie@exemple.fr>".into(),
            sujet: "Réunion".into(),
            date: "2026-09-21 10:32".into(),
            date_iso: None,
            message_id: Some("abc@exemple.fr".into()),
            references: vec!["zzz@exemple.fr".into()],
            texte: Some("Bonjour\n\nÀ lundi".into()),
            html: None,
            pieces: Vec::new(),
            important: false,
            brut: Vec::new(),
        }
    }

    #[test]
    fn repondre_a_tous_ne_se_met_pas_en_copie() {
        let b = Brouillon::reponse(&recu(), true, "pierre@exemple.fr");
        assert_eq!(b.a, "André <andre@exemple.fr>");
        assert_eq!(b.cc, "Luc <luc@exemple.fr>, Marie <marie@exemple.fr>");
        assert_eq!(b.sujet, "Re: Réunion");
        assert_eq!(b.en_reponse_a.as_deref(), Some("abc@exemple.fr"));
        assert_eq!(b.references, vec!["zzz@exemple.fr", "abc@exemple.fr"]);
        assert!(b.corps.contains("> Bonjour\n>\n> À lundi"));
    }

    #[test]
    fn le_sujet_ne_prend_pas_deux_prefixes() {
        let mut m = recu();
        m.sujet = "RE: Réunion".into();
        assert_eq!(Brouillon::reponse(&m, false, "x").sujet, "RE: Réunion");
        assert_eq!(Brouillon::transfert(&m).sujet, "Fwd: RE: Réunion");
    }

    #[test]
    fn le_message_construit_porte_le_fil_et_les_pieces() {
        let mut b = Brouillon::reponse(&recu(), false, "pierre@exemple.fr");
        b.pieces.push(Piece { nom: "cr.pdf".into(), type_mime: "application/pdf".into(), contenu: b"%PDF".to_vec(), cid: None });
        let brut = String::from_utf8(b.construire(&compte(), false).unwrap().formatted()).unwrap();
        assert!(brut.contains("From: Pierre <pierre@exemple.fr>"), "{brut}");
        assert!(brut.contains("To: =?utf-8?b?QW5kcsOp?= <andre@exemple.fr>") || brut.contains("To: André <andre@exemple.fr>"), "{brut}");
        assert!(brut.contains("In-Reply-To: <abc@exemple.fr>"), "{brut}");
        assert!(brut.contains("References: <zzz@exemple.fr> <abc@exemple.fr>"), "{brut}");
        assert!(brut.contains("filename=\"cr.pdf\""), "{brut}");
    }

    #[test]
    fn un_nom_hors_syntaxe_ne_bloque_pas_l_envoi() {
        let b = boites("Durand, Paul <p@exemple.com>; Jean (Compta) <j@x.fr>, \"Dupont, Luc\" <l@x.fr>, marie@x.fr,").unwrap();
        let v: Vec<_> = b.into_iter().map(|m| (m.name, m.email.to_string())).collect();
        assert_eq!(
            v,
            vec![
                (Some("Durand, Paul".into()), "p@exemple.com".into()),
                (Some("Jean (Compta)".into()), "j@x.fr".into()),
                (Some("Dupont, Luc".into()), "l@x.fr".into()),
                (None, "marie@x.fr".into()),
            ]
        );
        assert!(boites("Yann <pas-une-adresse>").is_err());
    }

    #[test]
    fn repondre_a_tous_garde_un_nom_a_virgule_entier() {
        let mut m = recu();
        m.cc = "Durand, Paul <y@x.fr>".into();
        assert_eq!(Brouillon::reponse(&m, true, "pierre@exemple.fr").cc, "Luc <luc@exemple.fr>, Durand, Paul <y@x.fr>");
    }

    #[test]
    fn sans_destinataire_rien_ne_part() {
        let b = Brouillon { sujet: "x".into(), ..Default::default() };
        assert!(b.construire(&compte(), false).is_err());
    }

    #[test]
    fn un_brouillon_sans_destinataire_se_depose() {
        let b = Brouillon { sujet: "x".into(), corps: "début".into(), ..Default::default() };
        let brut = String::from_utf8(b.construire(&compte(), true).expect("brouillon").formatted()).unwrap();
        assert!(brut.contains("Subject: x"));
        assert!(!brut.contains("\nTo:"));
    }
}
