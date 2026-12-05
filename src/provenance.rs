//! Provenance d'un message : ce que le serveur de réception a vérifié
//! (DKIM, SPF, DMARC dans `Authentication-Results`), le domaine qui a signé,
//! et le chemin suivi (`Received`).
//!
//! Mathis ne revérifie pas les signatures lui-même : il lit le verdict du
//! serveur qui a reçu le message (décision de Pierre, 2026-09-21). Ce qu'il
//! ajoute, c'est l'alerte qu'un client mail ne montre pas : un expéditeur
//! affiché qui ne correspond à aucun domaine signataire.
//!
//! **Limite constatée le 21/09** : un hébergeur mutualisé (Exim) ne pose pas
//! d'`Authentication-Results`. Sur ces boîtes, « signé par » dit seulement
//! qu'une signature DKIM est PRÉSENTE, pas qu'elle est valide ; seul le score
//! `X-Spam-Status` du serveur reste disponible.

/// Verdict d'un mécanisme : `pass`, `fail`, `softfail`, `none`, `neutral`…
pub type Verdict = Option<String>;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Provenance {
    pub dkim: Verdict,
    pub spf: Verdict,
    pub dmarc: Verdict,
    /// Domaines des signatures DKIM (`d=`).
    pub signataires: Vec<String>,
    /// Domaine de l'adresse `From`.
    pub domaine_expediteur: Option<String>,
    /// Relais, du plus récent au plus ancien : `de → par`.
    pub relais: Vec<String>,
    /// Déposé par un client authentifié et remis sur place par ce même
    /// serveur, sans MX externe : un tel mail n'est jamais signé (un hébergeur mutualisé ne
    /// signe qu'à la sortie), l'absence de DKIM n'y est pas suspecte.
    pub remise_locale: bool,
    /// Le serveur a-t-il posé un `Authentication-Results` ? un hébergeur mutualisé (Exim)
    /// n'en pose pas : DKIM, SPF et DMARC restent alors inconnus, sans que ce
    /// soit une anomalie du message.
    pub verdict_serveur: bool,
    /// Mathis a vérifié lui-même DKIM, SPF et DMARC (requêtes DNS).
    pub verifie: bool,
    /// `X-Spam-Status` / `X-Spam-Score` du serveur, s'il y en a.
    pub antispam: Option<String>,
    pub alertes: Vec<String>,
}

impl Provenance {
    /// Le résumé d'une ligne, et s'il faut s'en inquiéter.
    /// Le verdict en trois niveaux, pour la couleur du badge : tout passe,
    /// quelque chose cloche, ou ni l'un ni l'autre (verdict absent ou neutre,
    /// signature seulement présente comme sur un hébergeur mutualisé).
    pub fn niveau(&self) -> Niveau {
        if self.resume().1 {
            Niveau::Probleme
        } else if [&self.dkim, &self.spf, &self.dmarc].iter().all(|x| x.as_deref() == Some("pass")) {
            Niveau::Bon
        } else {
            Niveau::Partiel
        }
    }

    pub fn resume(&self) -> (String, bool) {
        let v = |x: &Verdict| x.clone().unwrap_or_else(|| "—".into());
        let inquietant = !self.alertes.is_empty()
            || [&self.dkim, &self.spf, &self.dmarc].iter().any(|x| x.as_deref().is_some_and(|s| s == "fail" || s == "softfail" || s == "permerror"));
        let local = if self.remise_locale && self.signataires.is_empty() { " · remis en local par le serveur" } else { "" };
        let base = if self.verdict_serveur || self.verifie {
            format!(
                "DKIM {} · SPF {} · DMARC {}{}",
                v(&self.dkim),
                v(&self.spf),
                v(&self.dmarc),
                if self.verifie && !self.verdict_serveur { " (vérifié par Mathis)" } else { "" }
            )
        } else if self.signataires.is_empty() {
            "non signé".to_string()
        } else {
            format!("signé par {}", self.signataires.join(", "))
        };
        let antispam = self.antispam.as_ref().map(|a| format!(" · antispam {a}")).unwrap_or_default();
        (format!("{base}{local}{antispam}"), inquietant)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Niveau {
    Bon,
    Partiel,
    Probleme,
}

/// Les en-têtes d'un message brut, dépliés (RFC 5322 §2.2.3), dans l'ordre.
pub(crate) fn entetes(brut: &[u8]) -> Vec<(String, String)> {
    let texte = String::from_utf8_lossy(brut);
    let fin = texte.find("\r\n\r\n").or_else(|| texte.find("\n\n")).unwrap_or(texte.len());
    let mut sortie: Vec<(String, String)> = Vec::new();
    for ligne in texte[..fin].lines() {
        if ligne.starts_with([' ', '\t']) {
            if let Some((_, v)) = sortie.last_mut() {
                v.push(' ');
                v.push_str(ligne.trim());
            }
        } else if let Some((k, v)) = ligne.split_once(':') {
            sortie.push((k.trim().to_lowercase(), v.trim().to_string()));
        }
    }
    sortie
}

/// `dkim=pass` → `pass`, dans le premier `Authentication-Results` qui en parle.
fn verdict(resultats: &[String], mecanisme: &str) -> Verdict {
    let motif = format!("{mecanisme}=");
    resultats.iter().find_map(|r| {
        r.split([';', ' ', '\t'])
            .find_map(|p| p.trim().to_lowercase().strip_prefix(&motif).map(|v| v.trim_matches(|c: char| !c.is_alphanumeric()).to_string()))
    })
}

fn domaine(adresse: &str) -> Option<String> {
    let a = match (adresse.rfind('<'), adresse.rfind('>')) {
        (Some(d), Some(f)) if d < f => &adresse[d + 1..f],
        _ => adresse,
    };
    a.rsplit_once('@').map(|(_, d)| d.trim().trim_end_matches('>').to_lowercase())
}

/// Vrai si `sous` est `racine` ou un de ses sous-domaines.
fn aligne(sous: &str, racine: &str) -> bool {
    sous == racine || sous.ends_with(&format!(".{racine}")) || racine.ends_with(&format!(".{sous}"))
}

pub fn analyser(brut: &[u8]) -> Provenance {
    let h = entetes(brut);
    let valeurs = |nom: &str| h.iter().filter(|(k, _)| k == nom).map(|(_, v)| v.clone()).collect::<Vec<_>>();
    let resultats = valeurs("authentication-results");
    let signataires: Vec<String> = valeurs("dkim-signature")
        .iter()
        .filter_map(|s| {
            s.split(';').find_map(|p| p.trim().strip_prefix("d=").map(|d| d.trim().to_lowercase()))
        })
        .collect();
    let domaine_expediteur = valeurs("from").first().and_then(|f| domaine(f));
    let relais = valeurs("received")
        .iter()
        .map(|r| {
            let apres = |mot: &str| {
                r.split_whitespace()
                    .skip_while(|x| !x.eq_ignore_ascii_case(mot))
                    .nth(1)
                    .map(String::from)
            };
            match (apres("from"), apres("by")) {
                (Some(de), Some(par)) => format!("{de} → {par}"),
                (None, Some(par)) => format!("→ {par}"),
                _ => r.chars().take(80).collect(),
            }
        })
        .collect();

    let antispam = valeurs("x-spam-status")
        .first()
        .map(|s| s.split(['\t', '\n']).next().unwrap_or("").chars().take(60).collect::<String>())
        .or_else(|| valeurs("x-spam-score").first().map(|s| format!("score {s}")));
    let mut p = Provenance {
        dkim: verdict(&resultats, "dkim"),
        spf: verdict(&resultats, "spf"),
        dmarc: verdict(&resultats, "dmarc"),
        signataires,
        domaine_expediteur,
        relais,
        verdict_serveur: !resultats.is_empty(),
        remise_locale: remise_locale(brut),
        verifie: false,
        antispam,
        alertes: Vec::new(),
    };
    // Réponse détournée, nom affiché trompeur : usurpation probable.
    let de = valeurs("from").first().cloned().unwrap_or_default();
    let repondre_a = valeurs("reply-to").first().cloned().unwrap_or_default();
    p.alertes.extend(crate::securite::usurpation(&de, &repondre_a));
    if let Some(d) = &p.domaine_expediteur {
        if p.signataires.is_empty() {
            if !p.remise_locale {
                p.alertes.push(format!("message non signé, expéditeur affiché : {d}"));
            }
        } else if !p.signataires.iter().any(|s| aligne(s, d)) {
            p.alertes.push(format!("expéditeur affiché {d}, mais signé par {}", p.signataires.join(", ")));
        }
    }
    p
}

// ── Vérification par Mathis ────────────────────────────────────────────────

/// L'IP, le nom annoncé (HELO) et l'expéditeur d'enveloppe du dernier saut,
/// tels que le serveur de réception les a notés dans le `Received` qu'il a posé
/// en tête : c'est l'identité que SPF doit juger.
/// Verdict SPF d'un message déposé par un client authentifié.
const SPF_AUTH: &str = "n/a (soumission authentifiée)";

/// Le premier `Received` porteur d'une IP dit-il un dépôt authentifié
/// (`with esmtpsa`, `esmtpa`, `(authenticated …)`) ?
/// Une IP routable sur Internet : les IP privées, locales, de lien ou
/// partagées (CGNAT) sont celles des sauts internes d'un fournisseur.
pub(crate) fn publique(ip: &std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v) => {
            let o = v.octets();
            !(v.is_private() || v.is_loopback() || v.is_link_local() || v.is_unspecified() || v.is_broadcast() || (o[0] == 100 && (o[1] & 0xc0) == 64))
        }
        std::net::IpAddr::V6(v) => {
            let s0 = v.segments()[0];
            !(v.is_loopback() || v.is_unspecified() || (s0 & 0xfe00) == 0xfc00 || (s0 & 0xffc0) == 0xfe80)
        }
    }
}

/// Le premier `Received` (en partant du haut) qui porte une IP publique, entre
/// crochets ou entre parenthèses : le saut par lequel le mail est entré chez le
/// serveur de réception. Les sauts internes au-dessus (LMTP chez un hébergeur mutualisé,
/// 10.x et 192.168.x chez OVH) ne comptent pas. `(rang, en-tête, IP)`.
fn premier_saut(brut: &[u8]) -> Option<(usize, String, std::net::IpAddr)> {
    let ip_de = |r: &str| {
        r.split(['[', ']', '(', ')', ' ', '\t'])
            .filter_map(|x| x.trim().trim_start_matches("IPv6:").parse::<std::net::IpAddr>().ok())
            .find(publique)
    };
    entetes(brut).into_iter().filter(|(k, _)| k == "received").enumerate().find_map(|(i, (_, v))| ip_de(&v).map(|ip| (i, v, ip)))
}

fn soumission_authentifiee(brut: &[u8]) -> bool {
    premier_saut(brut)
        .map(|(_, v, _)| v)
        .is_some_and(|v| {
            let v = v.to_lowercase();
            v.contains(" with esmtpsa") || v.contains(" with esmtpa") || v.contains("(authenticated")
        })
}

/// Le serveur d'un `Received` (`… by mail.hebergeur.net with …`).
fn par(recu: &str) -> Option<String> {
    let mut mots = recu.split_whitespace();
    mots.find(|m| m.eq_ignore_ascii_case("by"))?;
    mots.next().map(|m| m.trim_end_matches(';').to_lowercase())
}

/// Le mail n'a-t-il jamais quitté le serveur de réception ? Le premier
/// `Received` porteur d'une IP est un dépôt authentifié, et tous ceux au-dessus
/// (les sauts internes, LMTP) sont posés par ce même serveur : aucun MX
/// externe entre le dépôt et la boîte.
fn remise_locale(brut: &[u8]) -> bool {
    let recus: Vec<String> = entetes(brut).into_iter().filter(|(k, _)| k == "received").map(|(_, v)| v).collect();
    let Some((i, _, _)) = premier_saut(brut) else { return false };
    if !soumission_authentifiee(brut) {
        return false;
    }
    let Some(serveur) = par(&recus[i]) else { return false };
    recus[..i].iter().all(|v| par(v).as_deref() == Some(serveur.as_str()))
}

fn dernier_saut(brut: &[u8]) -> Option<(std::net::IpAddr, String, String)> {
    let h = entetes(brut);
    let (_, recu, ip) = premier_saut(brut)?;
    let helo = recu.split_whitespace().skip_while(|x| !x.eq_ignore_ascii_case("from")).nth(1)?.to_string();
    let chemin_retour = h
        .iter()
        .find(|(k, _)| k == "return-path")
        .map(|(_, v)| v.trim().trim_start_matches('<').trim_end_matches('>').to_string())
        .unwrap_or_default();
    Some((ip, helo, chemin_retour))
}

/// Le vérificateur, sur le résolveur DNS du système (celui du poste), à défaut
/// sur Cloudflare en DNS-over-TLS.
pub fn verificateur() -> Option<mail_auth::MessageAuthenticator> {
    mail_auth::MessageAuthenticator::new_system_conf()
        .or_else(|_| mail_auth::MessageAuthenticator::new_cloudflare_tls())
        .map_err(|e| tracing::warn!("[provenance] résolveur DNS indisponible ({e})"))
        .ok()
}

/// Vérifie DKIM, SPF et DMARC par des requêtes DNS, et range le résultat dans
/// `p`. À appeler hors du fil de la fenêtre : jusqu'à quelques secondes.
pub async fn verifier(auth: &mail_auth::MessageAuthenticator, brut: &[u8], p: &mut Provenance) {
    use mail_auth::{AuthenticatedMessage, DmarcResult, DkimResult, SpfResult};
    use mail_auth::dmarc::verify::DmarcParameters;
    use mail_auth::spf::verify::SpfParameters;

    let Some(m) = AuthenticatedMessage::parse(brut) else { return };
    let dkim = auth.verify_dkim(&m).await;
    p.dkim = Some(if dkim.is_empty() {
        "none".into()
    } else if dkim.iter().any(|d| d.result() == &DkimResult::Pass) {
        "pass".into()
    } else {
        match dkim[0].result() {
            DkimResult::Fail(_) => "fail".into(),
            DkimResult::Neutral(_) => "neutral".into(),
            DkimResult::TempError(_) => "temperror".into(),
            DkimResult::PermError(_) => "permerror".into(),
            _ => "none".into(),
        }
    });
    // Déposé par un client authentifié (webmail, box, script qui passe par le
    // SMTP du fournisseur) : l'IP du premier saut est celle du client, que le
    // SPF n'a pas à couvrir. La tester donnait des « softfail » à tort (mail
    // domotique du 19/09, parti d'une box via le SMTP de l'hébergeur).
    if soumission_authentifiee(brut) {
        p.spf = Some(SPF_AUTH.into());
        p.dmarc = None;
        p.verifie = true;
        return;
    }
    let Some((ip, helo, chemin_retour)) = dernier_saut(brut) else {
        p.spf = None;
        p.dmarc = None;
        return;
    };
    let domaine_retour = chemin_retour.rsplit_once('@').map(|(_, d)| d.to_string()).unwrap_or_else(|| helo.clone());
    let spf = auth
        .verify_spf(SpfParameters::verify_mail_from(ip, &helo, "mathis.local", &chemin_retour))
        .await;
    p.spf = Some(
        match spf.result() {
            SpfResult::Pass => "pass",
            SpfResult::Fail => "fail",
            SpfResult::SoftFail => "softfail",
            SpfResult::Neutral => "neutral",
            SpfResult::TempError => "temperror",
            SpfResult::PermError => "permerror",
            SpfResult::None => "none",
        }
        .into(),
    );
    let dmarc = auth
        .verify_dmarc(
            DmarcParameters::new(&m, &dkim, &domaine_retour, &spf)
                .with_domain_suffix_fn(|d| psl::domain_str(d).unwrap_or(d)),
        )
        .await;
    let passe = |r: &DmarcResult| matches!(r, DmarcResult::Pass);
    p.dmarc = Some(
        if passe(dmarc.dkim_result()) || passe(dmarc.spf_result()) {
            "pass"
        } else if matches!(dmarc.dkim_result(), DmarcResult::None) && matches!(dmarc.spf_result(), DmarcResult::None) {
            "none"
        } else if [dmarc.dkim_result(), dmarc.spf_result()].iter().any(|r| matches!(r, DmarcResult::TempError(_)))
            || (p.dkim.as_deref() == Some("temperror") && p.spf.as_deref() == Some("temperror"))
        {
            // DNS injoignable (hors ligne) : on ne sait pas, ce n'est pas un échec.
            "temperror"
        } else {
            "fail"
        }
        .into(),
    );
    p.verifie = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_badge_a_trois_niveaux() {
        let v = |x: &str| Some(x.to_string());
        let tout = Provenance { dkim: v("pass"), spf: v("pass"), dmarc: v("pass"), verdict_serveur: true, ..Default::default() };
        assert_eq!(tout.niveau(), Niveau::Bon);
        assert_eq!(Provenance { dmarc: None, ..tout.clone() }.niveau(), Niveau::Partiel);
        assert_eq!(Provenance::default().niveau(), Niveau::Partiel, "hébergeur mutualisé : aucun verdict");
        assert_eq!(Provenance { spf: v("softfail"), ..tout.clone() }.niveau(), Niveau::Probleme);
        assert_eq!(Provenance { alertes: vec!["non aligné".into()], ..tout }.niveau(), Niveau::Probleme);
    }

    const LEGITIME: &[u8] = b"Received: from mail.exemple.fr (mail.exemple.fr [1.2.3.4])\r\n\tby mx.d6soft.fr with ESMTPS\r\n\
Authentication-Results: mx.d6soft.fr;\r\n\tdkim=pass header.d=exemple.fr;\r\n\tspf=pass smtp.mailfrom=exemple.fr;\r\n\tdmarc=pass\r\n\
DKIM-Signature: v=1; a=rsa-sha256; d=exemple.fr; s=sel;\r\n\
From: Andre <andre@exemple.fr>\r\nSubject: x\r\n\r\ncorps";

    #[test]
    fn les_sauts_internes_d_ovh_sont_ignores() {
        // Mail reçu chez OVH le 28/09 : les sauts du haut portent des
        // IP privées, entre parenthèses ou entre crochets.
        let soumission = b"Return-Path: <noreply@exemple.com>\r\n\
Received: from localhost (HELO queue) (127.0.0.1) by localhost with SMTP; 28 Sep 2026 15:18:58 +0200\r\n\
Received: from unknown (HELO output34.mail.ovh.net) (192.168.13.174) by 192.168.9.9 with AES256-GCM-SHA384 encrypted SMTP\r\n\
Received: from vr1.mail.ovh.net (unknown [10.101.8.1]) by out34.mail.ovh.net (Postfix) with ESMTP id 4hthhy60r3z3Kw7D\r\n\
Received: from in16.mail.ovh.net (unknown [10.101.4.16]) by vr1.mail.ovh.net (Postfix) with ESMTP id 4hthhy57Xvz6sl1t\r\n\
Received: from 9.mo583.mail-out.ovh.net (9.mo583.mail-out.ovh.net [178.32.96.204]) by in16.mail.ovh.net (Postfix) with ESMTPS id 4hthhy3RkVz3lffM\r\n\
Received: from exemple.com ([192.0.2.97]) by ghost-submission-c7b579475-q8wxm with ESMTPSA id OtXoM0FpumqvkBAAFHG6rw\r\n\
From: Exemple <noreply@exemple.com>\r\n\r\ncorps";
        let (ip, helo, retour) = dernier_saut(soumission).unwrap();
        assert_eq!(ip.to_string(), "178.32.96.204");
        assert_eq!(helo, "9.mo583.mail-out.ovh.net");
        assert_eq!(retour, "noreply@exemple.com");
        assert!(!soumission_authentifiee(soumission), "relais OVH entre serveurs : SPF testé");
        assert!(!remise_locale(soumission));
    }

    #[test]
    fn un_depot_authentifie_n_est_pas_soumis_au_spf() {
        // Forme relevée sur le mail domotique du 19/09 (box → SMTP de l'hébergeur).
        let domotique = b"Return-Path: <support@exemple.fr>\r\nReceived: from mail.hebergeur.net\r\n\tby mail.hebergeur.net with LMTP\r\n\
Received: from box.fai.exemple ([203.0.113.14]:51014 helo=maison.local)\r\n\tby mail.hebergeur.net with esmtpsa  (TLS1.3)\r\n\
From: Domotique <support@exemple.fr>\r\n\r\ncorps";
        assert!(soumission_authentifiee(domotique));
        assert!(!soumission_authentifiee(LEGITIME), "relais entre serveurs : SPF testé");
    }

    #[test]
    fn un_mail_remis_en_local_n_est_pas_signale_non_signe() {
        // srv.exemple.fr → mail (esmtpsa) → mail (LMTP).
        let local = b"Return-Path: <noreply@exemple.fr>\r\nReceived: from mail.hebergeur.net\r\n\tby mail.hebergeur.net with LMTP\r\n\
Received: from srv.exemple.fr ([198.51.100.2]:40112)\r\n\tby mail.hebergeur.net with esmtpsa  (TLS1.3)\r\n\
From: Rapport <noreply@d6soft.fr>\r\n\r\ncorps";
        let p = analyser(local);
        assert!(p.remise_locale);
        assert!(p.alertes.is_empty(), "{:?}", p.alertes);
        assert!(p.resume().0.contains("remis en local"), "{}", p.resume().0);
        assert_eq!(p.niveau(), Niveau::Partiel);
        // Même dépôt, mais passé ensuite par un autre serveur (MX externe) : alerte gardée.
        let externe = b"Received: from mx.ailleurs.fr\r\n\tby mail.destinataire.fr with ESMTPS\r\n\
Received: from srv.exemple.fr ([198.51.100.2]:40112)\r\n\tby mail.hebergeur.net with esmtpsa  (TLS1.3)\r\n\
From: Rapport <noreply@d6soft.fr>\r\n\r\ncorps";
        let p = analyser(externe);
        assert!(!p.remise_locale);
        assert_eq!(p.alertes.len(), 1);
        // Arrivé d'un MX externe, sans dépôt authentifié ni signature : alerte gardée.
        let mx = b"Received: from server866764.nazwa.pl ([1.2.3.4])\r\n\tby mail.hebergeur.net with esmtps\r\nFrom: Banque <x@banque.fr>\r\n\r\n";
        assert!(!analyser(mx).remise_locale);
        assert_eq!(analyser(mx).alertes.len(), 1);
    }

    const USURPE: &[u8] = b"Authentication-Results: mx.d6soft.fr; dkim=pass header.d=mailer.biz; spf=softfail; dmarc=fail\r\n\
DKIM-Signature: v=1; d=mailer.biz; s=x;\r\nFrom: Banque <securite@mabanque.fr>\r\n\r\n";

    #[test]
    fn un_message_legitime_passe() {
        let p = analyser(LEGITIME);
        assert_eq!(p.dkim.as_deref(), Some("pass"));
        assert_eq!(p.spf.as_deref(), Some("pass"));
        assert_eq!(p.dmarc.as_deref(), Some("pass"));
        assert_eq!(p.signataires, vec!["exemple.fr"]);
        assert_eq!(p.relais, vec!["mail.exemple.fr → mx.d6soft.fr"]);
        assert!(p.alertes.is_empty(), "{:?}", p.alertes);
        assert!(!p.resume().1);
        assert!(p.resume().0.starts_with("DKIM pass"));
    }

    #[test]
    fn un_expediteur_usurpe_se_signale() {
        let p = analyser(USURPE);
        assert_eq!(p.dmarc.as_deref(), Some("fail"));
        assert_eq!(p.alertes, vec!["expéditeur affiché mabanque.fr, mais signé par mailer.biz"]);
        assert!(p.resume().1);
    }

    #[test]
    fn sans_verdict_serveur_on_dit_qui_a_signe_sans_alerter() {
        let brut = b"DKIM-Signature: v=1; a=rsa-sha256;\r\n c=relaxed/relaxed; d=email.openai.com;\r\n\
X-Spam-Status: No, score=0.1\r\nFrom: ChatGPT <noreply@email.openai.com>\r\n\r\n";
        let p = analyser(brut);
        assert!(!p.verdict_serveur);
        assert_eq!(p.resume(), ("signé par email.openai.com · antispam No, score=0.1".to_string(), false));
    }

    #[test]
    fn un_sous_domaine_signataire_est_aligne() {
        assert!(aligne("mail.exemple.fr", "exemple.fr"));
        assert!(!aligne("exemple.fr.biz", "exemple.fr"));
    }
}
