//! Abus : pour un message d'arnaque ou de hameçonnage, retrouver les
//! fournisseurs réels qui le portent, et leur renvoyer le message.
//!
//! Trois pistes, toutes par RDAP (rdap.org aiguille vers le bon registre) :
//! - le réseau de chaque IP publique des `Received` (le relais qui a émis, et
//!   la machine qui a déposé le message chez lui) ;
//! - l'hébergeur de chaque lien cliquable, hors domaines de marques connues
//!   (ce sont ceux que l'arnaque imite, pas ceux qui la servent) ;
//! - le bureau d'enregistrement du domaine de ces liens.
//!
//! Certains fournisseurs n'instruisent que leur formulaire : la cible le dit,
//! et rien ne leur part par mail.

use crate::comptes::Compte;
use crate::imap::Message;
use crate::smtp::{Brouillon, Piece};
use serde::Serialize;
use serde_json::Value;
use std::net::IpAddr;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Cible {
    /// Nom du fournisseur selon le registre (réseau, hébergeur, registrar).
    pub fournisseur: String,
    /// Contact abuse publié au registre.
    pub adresse: Option<String>,
    /// Formulaire à utiliser à la place (ou en plus) du mail.
    pub formulaire: Option<String>,
    /// Le fournisseur n'instruit que son formulaire : aucun mail ne lui part.
    #[serde(default)]
    pub formulaire_seul: bool,
    /// Pourquoi ce fournisseur est concerné : une ligne par élément du message.
    pub motifs: Vec<String>,
    /// Retenue d'office pour l'envoi.
    pub choisie: bool,
}

/// Formulaire d'abus par domaine du contact. `true` : le formulaire seul est
/// instruit, aucun mail ne part. Relevé le 29/11 : les deux ont
/// répondu à un signalement par mail « adresse non suivie, utilisez le
/// formulaire ».
const FORMULAIRES: &[(&str, &str, bool)] = &[
    ("cloudflare.com", "https://www.cloudflare.com/abuse/", true),
    ("google.com", "https://support.google.com/mail/contact/abuse", true),
];

/// Domaines que les arnaques imitent ou utilisent comme décor (logos,
/// gabarits) : leurs liens ne disent rien de l'arnaqueur.
const DOMAINES_CONNUS: &[&str] = &[
    "openai.com", "chatgpt.com", "stripe.com", "paypal.com", "paypal.fr", "google.com", "google.fr", "gstatic.com",
    "googleapis.com", "youtube.com", "apple.com", "icloud.com", "microsoft.com", "office.com", "live.com", "outlook.com",
    "amazon.com", "amazon.fr", "amazonaws.com", "cloudfront.net", "facebook.com", "instagram.com", "linkedin.com",
    "twitter.com", "x.com", "netflix.com", "w3.org", "laposte.fr", "ameli.fr", "impots.gouv.fr", "service-public.fr",
    "gouv.fr", "orange.fr", "free.fr", "sfr.fr", "bouyguestelecom.fr", "dhl.com", "ups.com", "fedex.com", "chronopost.fr",
];

/// Domaine enregistrable, approché : deux derniers labels, trois sous un
/// second niveau générique (`co.uk`, `gouv.fr`, `com.au`…).
pub fn racine(domaine: &str) -> String {
    let d = domaine.trim().trim_end_matches('.').to_lowercase();
    let l: Vec<&str> = d.split('.').collect();
    let n = if l.len() >= 3 && l[l.len() - 1].len() == 2 && ["co", "com", "gouv", "gov", "org", "ac", "net"].contains(&l[l.len() - 2]) { 3 } else { 2 };
    l[l.len().saturating_sub(n)..].join(".")
}

fn domaine_de(adresse: &str) -> String {
    adresse.rsplit_once('@').map(|(_, d)| racine(d)).unwrap_or_default()
}

fn connu(domaine: &str) -> bool {
    let r = racine(domaine);
    DOMAINES_CONNUS.iter().any(|c| r == *c || domaine.ends_with(&format!(".{c}")) || domaine == *c)
}

/// Les IP publiques des `Received`, dans l'ordre (la plus récente d'abord).
pub fn ip_des_relais(brut: &[u8]) -> Vec<IpAddr> {
    let mut v = Vec::new();
    for (k, r) in crate::provenance::entetes(brut) {
        if k != "received" {
            continue;
        }
        // La partie `from …` seulement : c'est elle qui nomme l'émetteur.
        let de = r.split(" by ").next().unwrap_or(&r);
        for morceau in de.split(['[', ']', '(', ')', ' ']) {
            let m = morceau.trim().trim_start_matches("IPv6:");
            // `209.85.128.53:56670` : le port n'est pas de l'IP.
            let m = if m.matches(':').count() == 1 { m.split(':').next().unwrap_or(m) } else { m };
            if let Ok(ip) = m.parse::<IpAddr>() {
                if crate::provenance::publique(&ip) && !v.contains(&ip) {
                    v.push(ip);
                }
            }
        }
    }
    v
}

/// Les domaines des liens cliquables : `href` du HTML, URL du texte et de
/// `List-Unsubscribe` ; les images (`src`) n'en sont pas.
pub fn domaines_des_liens(html: Option<&str>, texte: Option<&str>, brut: &[u8]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let mut ajouter = |url: &str| {
        let reste = url.split_once("://").map(|(_, r)| r).unwrap_or("");
        let hote = reste.split(['/', '?', '#', '"', '\'', '>', '<', ' ']).next().unwrap_or("");
        let hote = hote.rsplit('@').next().unwrap_or(hote).split(':').next().unwrap_or("").to_lowercase();
        if hote.contains('.') && !v.contains(&hote) {
            v.push(hote);
        }
    };
    if let Some(h) = html {
        let bas = h.to_lowercase();
        let mut i = 0;
        while let Some(p) = bas[i..].find("href=") {
            let debut = i + p + 5;
            let s = h[debut..].trim_start_matches(['"', '\'']);
            if s.starts_with("http") {
                ajouter(s);
            }
            i = debut;
        }
    }
    let mut texte = texte.unwrap_or_default().to_string();
    for (k, val) in crate::provenance::entetes(brut) {
        if k == "list-unsubscribe" {
            texte.push(' ');
            texte.push_str(&val.replace(['<', '>', ','], " "));
        }
    }
    for mot in texte.split_whitespace() {
        if let Some(p) = mot.find("http") {
            if mot[p..].starts_with("http://") || mot[p..].starts_with("https://") {
                ajouter(&mot[p..]);
            }
        }
    }
    v
}

// ── RDAP ───────────────────────────────────────────────────────────────────

async fn rdap(client: &reqwest::Client, chemin: &str) -> Option<Value> {
    let r = client.get(format!("https://rdap.org/{chemin}")).header("Accept", "application/rdap+json").send().await.ok()?;
    if !r.status().is_success() {
        tracing::info!("[abus] RDAP {chemin} : {}", r.status());
        return None;
    }
    r.json().await.ok()
}

fn vcard(e: &Value, champ: &str) -> Option<String> {
    e.pointer("/vcardArray/1")?.as_array()?.iter().find(|x| x.get(0).and_then(|v| v.as_str()) == Some(champ))?.get(3)?.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn a_le_role(e: &Value, role: &str) -> bool {
    e.get("roles").and_then(|r| r.as_array()).is_some_and(|r| r.iter().any(|x| x.as_str() == Some(role)))
}

/// Le premier contact `abuse` de l'objet, en profondeur.
fn contact_abuse(v: &Value) -> Option<String> {
    for e in v.get("entities").and_then(|e| e.as_array()).into_iter().flatten() {
        if a_le_role(e, "abuse") {
            if let Some(m) = vcard(e, "email") {
                return Some(m.to_lowercase());
            }
        }
        if let Some(m) = contact_abuse(e) {
            return Some(m);
        }
    }
    None
}

/// Le nom de l'entité de rôle `role`, sinon le nom du bloc.
fn nom(v: &Value, role: &str) -> Option<String> {
    v.get("entities")
        .and_then(|e| e.as_array())
        .into_iter()
        .flatten()
        .find(|e| a_le_role(e, role))
        .and_then(|e| vcard(e, "fn"))
        .or_else(|| v.get("name").and_then(|n| n.as_str()).map(str::to_string))
}

async fn reseau(client: &reqwest::Client, ip: IpAddr) -> Option<(String, Option<String>)> {
    let v = rdap(client, &format!("ip/{ip}")).await?;
    // Un identifiant de registre (`AS8560-MNT`) ne parle pas : le nom du bloc
    // (`fr-nbz-ionos-cloud-nbz-v6`) dit mieux qui l'exploite.
    let f = nom(&v, "registrant").filter(|n| n.contains(' ')).or_else(|| v.get("name").and_then(|n| n.as_str()).map(str::to_string));
    Some((f.unwrap_or_else(|| ip.to_string()), contact_abuse(&v)))
}

// ── Recherche ──────────────────────────────────────────────────────────────

/// Les fournisseurs à prévenir pour `m`. `exclure` : le domaine du serveur
/// qui a reçu le message (le sien n'a rien à apprendre).
pub async fn trouver(m: &Message, exclure: &str) -> Vec<Cible> {
    let client = match reqwest::Client::builder().timeout(Duration::from_secs(12)).user_agent(concat!("Mathis/", env!("CARGO_PKG_VERSION"))).build() {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    let exclure = racine(exclure);
    let mut cibles: Vec<Cible> = Vec::new();
    let mut ajouter = |fournisseur: String, adresse: Option<String>, motif: String| {
        if adresse.as_deref().is_some_and(|a| domaine_de(a) == exclure) {
            return;
        }
        let i = cibles.iter().position(|c| match (&c.adresse, &adresse) {
            (Some(a), Some(b)) => a == b,
            _ => c.fournisseur == fournisseur,
        });
        let c = match i {
            Some(i) => &mut cibles[i],
            None => {
                let f = adresse.as_deref().and_then(|a| FORMULAIRES.iter().find(|(d, _, _)| domaine_de(a) == *d));
                cibles.push(Cible {
                    choisie: adresse.is_some() && !f.is_some_and(|f| f.2),
                    formulaire: f.map(|f| f.1.to_string()),
                    formulaire_seul: f.is_some_and(|f| f.2),
                    fournisseur,
                    adresse,
                    motifs: Vec::new(),
                });
                cibles.last_mut().expect("poussée")
            }
        };
        if !c.motifs.contains(&motif) {
            c.motifs.push(motif);
        }
    };

    let expediteur = crate::spam::normaliser(adresse_seule(&m.de));
    let ips = ip_des_relais(&m.brut);
    let n = ips.len();
    for (i, ip) in ips.into_iter().enumerate() {
        if let Some((f, a)) = reseau(&client, ip).await {
            // La plus ancienne est la machine qui a déposé le message.
            let role = if i + 1 == n && n > 1 { "machine d'origine qui a déposé le message" } else { "relais d'émission" };
            ajouter(f, a, format!("{ip} : {role} (en-têtes Received)"));
        }
    }
    for d in domaines_des_liens(m.html.as_deref(), m.texte.as_deref(), &m.brut) {
        if connu(&d) {
            continue;
        }
        let ip = tokio::net::lookup_host((d.as_str(), 443)).await.ok().and_then(|mut i| i.next()).map(|s| s.ip());
        if let Some(ip) = ip {
            if let Some((f, a)) = reseau(&client, ip).await {
                ajouter(f, a, format!("{d} ({ip}) : héberge le lien de l'arnaque"));
            }
        }
        let r = racine(&d);
        if let Some(v) = rdap(&client, &format!("domain/{r}")).await {
            let registrar = v.get("entities").and_then(|e| e.as_array()).into_iter().flatten().find(|e| a_le_role(e, "registrar")).cloned();
            if let Some(e) = registrar {
                let f = vcard(&e, "fn").unwrap_or_else(|| "bureau d'enregistrement".into());
                ajouter(f, contact_abuse(&e), format!("{r} : domaine de l'arnaque, enregistré chez lui"));
            }
        }
    }
    // L'adresse d'expédition chez un fournisseur de messagerie : son formulaire.
    if ["gmail.com", "googlemail.com"].contains(&domaine_de(&expediteur).as_str()) {
        if let Some(c) = cibles.iter_mut().find(|c| c.adresse.as_deref().is_some_and(|a| domaine_de(a) == "google.com")) {
            c.motifs.push(format!("{expediteur} : compte Gmail expéditeur"));
        }
    }
    cibles
}

fn adresse_seule(de: &str) -> &str {
    match (de.rfind('<'), de.rfind('>')) {
        (Some(a), Some(b)) if a < b => &de[a + 1..b],
        _ => de.trim(),
    }
}

// ── Rapport ────────────────────────────────────────────────────────────────

/// Le signalement à `cible` : en anglais (les services abuse sont
/// internationaux), le message d'origine joint tel quel en `message/rfc822`,
/// nommé `.txt` : l'hébergeur refuse en 550 toute pièce `.eml` (relevé le 29/11).
pub fn rapport(m: &Message, cible: &Cible, compte: &Compte) -> Brouillon {
    let motifs: String = cible.motifs.iter().map(|x| format!("- {x}\n")).collect();
    let corps = format!(
        "Hello,\n\n\
         The attached message (original, unmodified .eml) was received by {moi} on {date}.\n\
         It is a phishing / fraud attempt: it impersonates a third party to obtain a payment or credentials.\n\n\
         Sender: {de}\nSubject: {sujet}\n\n\
         Why this report is sent to {f}:\n{motifs}\n\
         Please take the appropriate action (account, service or content involved).\n\n\
         Regards,\n{moi}\n",
        moi = compte.email,
        date = m.date,
        de = m.de,
        sujet = m.sujet,
        f = cible.fournisseur,
    );
    Brouillon {
        a: cible.adresse.clone().unwrap_or_default(),
        sujet: format!("Abuse report (phishing): {}", m.sujet),
        corps,
        pieces: vec![Piece { nom: "message-original.txt".into(), type_mime: "message/rfc822".into(), contenu: m.brut.clone(), cid: None }],
        ..Default::default()
    }
}

/// Envoie un signalement à chaque cible retenue qui a une adresse ; copie
/// dans les Envoyés du compte. Rend, par adresse, le résultat.
pub async fn envoyer(m: &Message, cibles: &[Cible], compte: &Compte) -> Vec<(String, Result<(), String>)> {
    let mut v = Vec::new();
    for c in cibles.iter().filter(|c| c.choisie && !c.formulaire_seul) {
        let Some(a) = c.adresse.clone() else { continue };
        let r = crate::smtp::expedier(compte, &rapport(m, c, compte), false).await.map(|_| ()).map_err(|e| format!("{e:#}"));
        match &r {
            Ok(()) => tracing::info!("[abus] signalement envoyé à {a} ({})", c.fournisseur),
            Err(e) => tracing::warn!("[abus] signalement à {a} impossible : {e}"),
        }
        v.push((a, r));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rapport_joint_l_original_en_rfc822() {
        let brut = b"From: OpenAI Billing <x@gmail.com>\r\nSubject: Pay\r\n\r\nhello".to_vec();
        let m = Message {
            uid: 1, de: "OpenAI Billing <x@gmail.com>".into(), repondre_a: String::new(), a: String::new(), cc: String::new(),
            sujet: "Pay".into(), date: "28/11/2026".into(), date_iso: None, message_id: None, references: Vec::new(),
            texte: None, html: None, pieces: Vec::new(), important: false, brut: brut.clone(),
        };
        let c = Cible { fournisseur: "IONOS".into(), adresse: Some("abuse@ionos.com".into()), formulaire: None, formulaire_seul: false, motifs: vec!["2a02::1 : origine".into()], choisie: true };
        let compte = Compte {
            nom: "t".into(), email: "contact@d6soft.fr".into(), nom_affiche: String::new(), imap_hote: "mail.hebergeur.net".into(), imap_port: 993,
            smtp_hote: "mail.hebergeur.net".into(), smtp_port: 465, identifiant: String::new(), commande_mdp: "true".into(),
            corbeille: None, defaut: true, couleur: None, vider_corbeille: true,
        };
        let b = rapport(&m, &c, &compte);
        assert_eq!(b.a, "abuse@ionos.com");
        assert!(b.sujet.starts_with("Abuse report (phishing): Pay"));
        assert!(b.corps.contains("2a02::1 : origine") && b.corps.contains("contact@d6soft.fr"));
        let e = String::from_utf8(b.construire(&compte, false).expect("construit").formatted()).expect("utf8");
        assert!(e.contains("Content-Type: message/rfc822"), "{e}");
    }

    #[test]
    fn racine_garde_le_domaine_enregistrable() {
        assert_eq!(racine("www.chatgptai4.de"), "chatgptai4.de");
        assert_eq!(racine("smtp.example.co.uk"), "example.co.uk");
        assert_eq!(racine("impots.gouv.fr"), "impots.gouv.fr");
    }

    #[test]
    fn relais_lit_les_ip_de_la_partie_from() {
        let brut = b"Received: from mail-wm1-f53.google.com ([209.85.128.53]:56670)\r\n\tby mail.hebergeur.net with esmtps ([1.2.3.4])\r\nReceived: from gmail.com ([2a02:2479:c8:d900::1])\r\n        by smtp.gmail.com\r\nReceived: from localhost ([127.0.0.1])\r\n by x\r\n\r\ncorps";
        let ips: Vec<String> = ip_des_relais(brut).iter().map(|i| i.to_string()).collect();
        assert_eq!(ips, ["209.85.128.53", "2a02:2479:c8:d900::1"]);
    }

    #[test]
    fn liens_sans_images_ni_marques() {
        let html = r#"<a href="https://www.chatgptai4.de/pay">x</a><a href='https://chatgpt.com/'>y</a><img src="https://assets.streamlinehq.com/i.png">"#;
        let brut = b"List-Unsubscribe: <mailto:a@b.c>, <https://unsub.example.net/x>\r\n\r\n";
        let d = domaines_des_liens(Some(html), None, brut);
        assert_eq!(d, ["www.chatgptai4.de", "chatgpt.com", "unsub.example.net"]);
        assert!(connu("chatgpt.com") && connu("help.openai.com") && !connu("www.chatgptai4.de"));
    }
}
