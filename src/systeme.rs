//! Ce qui change d'un système à l'autre : le trousseau, l'interpréteur
//! des commandes de mot de passe et l'ouverture d'un lien.
//!
//! Le trousseau range ses secrets sous le service `mathis`, une entrée par
//! clé (nom du compte, `verrou`, `signal-spam`, `lora`) : `secret-tool` sous
//! Linux, comme avant ; le gestionnaire d'identifiants de Windows et le
//! trousseau de macOS ailleurs. Là, `commande_mdp` vaut `trousseau:<clé>` et
//! Mathis lit l'entrée lui-même, sans interpréteur.

use anyhow::{bail, Context, Result};

/// Préfixe d'une `commande_mdp` lue directement au trousseau.
const PREFIXE_TROUSSEAU: &str = "trousseau:";

/// Range `valeur` au trousseau sous `cle`.
pub fn ranger(cle: &str, libelle: &str, valeur: &str) -> Result<()> {
    #[cfg(target_os = "android")]
    {
        let _ = libelle;
        crate::android::enregistrer_mdp(cle, valeur)
    }
    #[cfg(any(windows, target_os = "macos", target_os = "ios"))]
    {
        let _ = libelle;
        keyring::Entry::new("mathis", cle)?.set_password(valeur).context("trousseau : enregistrement refusé")
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "ios", target_os = "android")))]
    {
        use std::io::Write;
        let mut enfant = std::process::Command::new("secret-tool")
            .args(["store", &format!("--label={libelle}"), "service", "mathis", "compte", cle])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .context("secret-tool introuvable")?;
        enfant.stdin.take().context("stdin de secret-tool")?.write_all(valeur.as_bytes())?;
        let st = enfant.wait()?;
        if !st.success() {
            bail!("secret-tool a refusé ({st})");
        }
        Ok(())
    }
}

/// La valeur rangée sous `cle`, s'il y en a une.
pub fn lire(cle: &str) -> Option<String> {
    #[cfg(target_os = "android")]
    let v = crate::android::mot_de_passe(cle).ok()?;
    #[cfg(any(windows, target_os = "macos", target_os = "ios"))]
    let v = keyring::Entry::new("mathis", cle).ok()?.get_password().ok()?;
    #[cfg(not(any(windows, target_os = "macos", target_os = "ios", target_os = "android")))]
    let v = {
        let sortie = std::process::Command::new("secret-tool")
            .args(["lookup", "service", "mathis", "compte", cle])
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        if !sortie.status.success() {
            return None;
        }
        String::from_utf8(sortie.stdout).ok()?
    };
    let v = v.trim_end_matches(['\n', '\r']).to_string();
    (!v.is_empty()).then_some(v)
}

/// Retire l'entrée `cle` du trousseau.
pub fn effacer(cle: &str) -> Result<()> {
    #[cfg(target_os = "android")]
    return crate::android::effacer_mdp(cle);
    #[cfg(any(windows, target_os = "macos", target_os = "ios"))]
    match keyring::Entry::new("mathis", cle)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.into()),
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "ios", target_os = "android")))]
    {
        std::process::Command::new("secret-tool").args(["clear", "service", "mathis", "compte", cle]).status().context("secret-tool introuvable")?;
        Ok(())
    }
}

/// La `commande_mdp` qui relit l'entrée `cle`.
pub fn commande_trousseau(cle: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) {
        format!("{PREFIXE_TROUSSEAU}{cle}")
    } else {
        format!("secret-tool lookup service mathis compte {cle}")
    }
}

/// Exécute une commande de mot de passe (ou lit `trousseau:<clé>`) et rend sa
/// sortie, sans le saut de ligne final. Le secret n'est jamais journalisé.
pub async fn secret(commande: &str) -> Result<String> {
    if let Some(cle) = commande.trim().strip_prefix(PREFIXE_TROUSSEAU) {
        return lire(cle).with_context(|| format!("aucune entrée « {cle} » au trousseau"));
    }
    let sortie = interpreteur(commande).output().await.context("commande impossible à lancer")?;
    if !sortie.status.success() {
        bail!("la commande a échoué ({})", sortie.status);
    }
    let v = String::from_utf8(sortie.stdout).context("sortie non UTF-8")?.trim_end_matches(['\n', '\r']).to_string();
    if v.is_empty() {
        bail!("la commande n'a rien rendu");
    }
    Ok(v)
}

/// `sh -c` ; `cmd /C` sous Windows, sans fenêtre de console.
fn interpreteur(commande: &str) -> tokio::process::Command {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut c = tokio::process::Command::new("cmd");
        c.arg("/C").raw_arg(commande).creation_flags(CREATE_NO_WINDOW);
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = tokio::process::Command::new("sh");
        c.arg("-c").arg(commande);
        c
    }
}

/// Ouvre un lien dans le navigateur par défaut.
pub fn ouvrir(lien: &str) -> Result<()> {
    // Pas `cmd /C start` : `&` dans une URL y sépare deux commandes.
    #[cfg(windows)]
    let mut c = {
        let mut c = std::process::Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", lien]);
        c
    };
    #[cfg(target_os = "macos")]
    let mut c = {
        let mut c = std::process::Command::new("open");
        c.arg(lien);
        c
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut c = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(lien);
        c
    };
    c.spawn().context("ouverture du lien impossible")?;
    Ok(())
}

/// Annonce l'arrivée de mails sur le bureau : notification et son deux tons.
/// Appelée depuis la tâche de synchronisation (hors de la boucle de rendu
/// egui) : fenêtre masquée, le compositeur Wayland suspend le rendu, et une
/// notification émise dans un frame s'accumulerait pour sortir en salve au
/// réveil de la surface (survol de l'icône). La notification est fermée au
/// bout d'une minute, car KDE ignore la durée demandée (`-t`). Sur Android,
/// c'est `android.rs` qui notifie.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn annoncer(compte: &str, messages: &[(String, String)]) {
    let titre = match messages.len() {
        1 => format!("{compte} — nouveau mail"),
        n => format!("{compte} — {n} nouveaux mails"),
    };
    // Nom affiché seul, sans l'adresse entre chevrons.
    let nom_seul = |de: &str| de.split(" <").next().unwrap_or(de).to_string();
    let mut corps: Vec<String> = messages.iter().take(3).map(|(de, sujet)| format!("{} — {sujet}", nom_seul(de))).collect();
    if messages.len() > 3 {
        corps.push(format!("… et {} autre(s)", messages.len() - 3));
    }
    let corps = corps.join("\n");
    std::thread::spawn(move || {
        if let Some(son) = son_nouveau_mail() {
            let _ = std::process::Command::new("pw-play").arg(son).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
        }
        let sortie = std::process::Command::new("notify-send")
            .args(["-a", "Mathis", "-i", "mail-unread", "--print-id", &titre, &corps])
            .output();
        let Some(id) = sortie.ok().and_then(|o| String::from_utf8(o.stdout).ok()).map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) else { return };
        std::thread::sleep(std::time::Duration::from_secs(60));
        let _ = std::process::Command::new("gdbus")
            .args(["call", "--session", "--dest", "org.freedesktop.Notifications", "--object-path", "/org/freedesktop/Notifications", "--method", "org.freedesktop.Notifications.CloseNotification", &id])
            .stdout(std::process::Stdio::null())
            .status();
    });
}

/// Le son « nouveau mail » : deux notes montantes (mi 5, la 5), écrites en WAV
/// au premier usage dans le dossier de données de Mathis.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn son_nouveau_mail() -> Option<std::path::PathBuf> {
    let chemin = crate::cache::racine().join("nouveau-mail.wav");
    if chemin.exists() {
        return Some(chemin);
    }
    const TAUX: u32 = 44_100;
    let mut echantillons: Vec<i16> = Vec::new();
    for (frequence, duree) in [(659.25_f32, 0.14_f32), (880.0, 0.26)] {
        let n = (TAUX as f32 * duree) as usize;
        for i in 0..n {
            let t = i as f32 / TAUX as f32;
            // Attaque de 5 ms, puis décroissance : un tintement, pas un bip.
            let enveloppe = (t / 0.005).min(1.0) * (-t * 9.0).exp();
            let v = (2.0 * std::f32::consts::PI * frequence * t).sin() * enveloppe * 0.45;
            echantillons.push((v * i16::MAX as f32) as i16);
        }
    }
    let donnees: Vec<u8> = echantillons.iter().flat_map(|e| e.to_le_bytes()).collect();
    let mut wav = Vec::with_capacity(44 + donnees.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + donnees.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&TAUX.to_le_bytes());
    wav.extend_from_slice(&(TAUX * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(donnees.len() as u32).to_le_bytes());
    wav.extend_from_slice(&donnees);
    std::fs::create_dir_all(chemin.parent()?).ok()?;
    std::fs::write(&chemin, wav).ok()?;
    Some(chemin)
}

/// Décode par le système une image que la crate `image` ne lit pas, les photos
/// HEIC d'iPhone d'abord. La rotation lue par ImageIO est appliquée
/// (pour un HEIC, celle du conteneur, pas l'EXIF), et le plus grand côté ramené
/// à `cote_max`. Sortie : largeur, hauteur, RGBA non
/// prémultiplié. Sur macOS, c'est ImageIO ; ailleurs, rien pour l'instant.
#[cfg(target_os = "macos")]
pub fn decoder_image(octets: &[u8], cote_max: u32) -> Option<(u32, u32, Vec<u8>)> {
    use objc2_core_foundation::{CFBoolean, CFData, CFDictionary, CFNumber, CFString, CFType, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo};
    use objc2_image_io::{kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceThumbnailMaxPixelSize, CGImageSource};

    let donnees = CFData::from_bytes(octets);
    // SAFETY : options absentes, données CF valides le temps de l'appel.
    let source = unsafe { CGImageSource::with_data(&donnees, None) }?;
    let oui = CFBoolean::new(true);
    let cote = CFNumber::new_i64(i64::from(cote_max));
    // SAFETY : clés statiques d'ImageIO, toujours définies sur macOS 10.4+.
    let cles: [&CFString; 3] = unsafe { [kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceThumbnailMaxPixelSize] };
    let valeurs: [&CFType; 3] = [oui.as_ref(), oui.as_ref(), cote.as_ref()];
    let options = CFDictionary::<CFString, CFType>::from_slices(&cles, &valeurs);
    // SAFETY : dictionnaire CFString → CFType, comme l'attend ImageIO.
    let img = unsafe { source.thumbnail_at_index(0, Some(options.as_opaque())) }?;
    let (l, h) = (CGImage::width(Some(&img)), CGImage::height(Some(&img)));
    if l == 0 || h == 0 {
        return None;
    }
    let mut rgba = vec![0u8; l * h * 4];
    let espace = CGColorSpace::new_device_rgb()?;
    // SAFETY : `rgba` couvre l × h × 4 octets et survit au contexte.
    let ctx = unsafe { CGBitmapContextCreate(rgba.as_mut_ptr().cast(), l, h, 8, l * 4, Some(&espace), CGImageAlphaInfo::PremultipliedLast.0) }?;
    let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(l as f64, h as f64));
    CGContext::draw_image(Some(&ctx), rect, Some(&img));
    drop(ctx);
    for p in rgba.chunks_exact_mut(4) {
        let a = u16::from(p[3]);
        if a > 0 && a < 255 {
            for c in &mut p[..3] {
                *c = (u16::from(*c) * 255 / a).min(255) as u8;
            }
        }
    }
    Some((l as u32, h as u32, rgba))
}

#[cfg(not(target_os = "macos"))]
pub fn decoder_image(_octets: &[u8], _cote_max: u32) -> Option<(u32, u32, Vec<u8>)> {
    None
}

/// Pastille du nombre de non-lus sur l'icône de Mathis ; `0` l'efface.
/// macOS : Dock. Linux : `com.canonical.Unity.LauncherEntry`, que lisent les
/// gestionnaires de tâches de KDE et d'Ubuntu. iOS : `setBadgeCount`, après
/// l'autorisation « pastilles ». Android : chiffre de la notification de veille,
/// que le lanceur reprend s'il sait le faire. Windows : rien encore.
pub fn pastille(n: u32) {
    // Appelée à chaque mise à jour de l'INBOX, depuis n'importe quel fil :
    // seul un chiffre qui change part au système.
    static DERNIERE: std::sync::Mutex<Option<u32>> = std::sync::Mutex::new(None);
    if std::mem::replace(&mut *DERNIERE.lock().expect("pastille"), Some(n)) == Some(n) {
        return;
    }
    tracing::info!("[systeme] pastille : {n} non-lu(s)");
    // AppKit n'accepte le Dock que sur le fil principal : par la file de libdispatch.
    #[cfg(target_os = "macos")]
    {
        use std::ffi::c_void;
        extern "C" {
            static _dispatch_main_q: u8;
            fn dispatch_async_f(file: *const u8, ctx: *mut c_void, f: extern "C" fn(*mut c_void));
        }
        extern "C" fn poser(ctx: *mut c_void) {
            use objc2::rc::Retained;
            use objc2::runtime::AnyObject;
            use objc2::{class, msg_send};
            let n = ctx as usize;
            let texte = objc2_foundation::NSString::from_str(&if n == 0 { String::new() } else { n.to_string() });
            let app: Option<Retained<AnyObject>> = unsafe { msg_send![class!(NSApplication), sharedApplication] };
            let tuile: Option<Retained<AnyObject>> = app.and_then(|a| unsafe { msg_send![&*a, dockTile] });
            if let Some(t) = tuile {
                let _: () = unsafe { msg_send![&*t, setBadgeLabel: &*texte] };
            }
        }
        unsafe { dispatch_async_f(&raw const _dispatch_main_q, n as usize as *mut c_void, poser) };
    }
    #[cfg(all(unix, not(any(target_os = "macos", target_os = "android", target_os = "ios"))))]
    {
        let proprietes = format!("{{'count': <int64 {n}>, 'count-visible': <{}>}}", n > 0);
        let _ = std::process::Command::new("gdbus")
            .args(["emit", "--session", "--object-path", "/fr/d6soft/mathis", "--signal", "com.canonical.Unity.LauncherEntry.Update", "application://mathis.desktop", &proprietes])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(target_os = "android")]
    crate::android::pastille(n);
    #[cfg(target_os = "ios")]
    crate::mobile::pastille(n);
    #[cfg(windows)]
    let _ = n;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn une_commande_rend_sa_sortie_sans_saut_de_ligne() {
        assert_eq!(secret("echo abc").await.unwrap(), "abc");
        assert!(secret("true").await.is_err(), "sortie vide refusée");
    }

    /// Un HEIC produit par `sips` depuis l'icône de Mathis se relit, à la
    /// bonne taille et ramené au côté demandé.
    #[cfg(target_os = "macos")]
    #[test]
    fn une_photo_heic_se_decode_par_imageio() {
        let dir = std::env::temp_dir().join(format!("mathis-heic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (png, heic) = (dir.join("a.png"), dir.join("a.heic"));
        std::fs::write(&png, include_bytes!("../assets/mathis.png")).unwrap();
        let ok = std::process::Command::new("sips").args(["-s", "format", "heic"]).arg(&png).arg("--out").arg(&heic).output().unwrap().status.success();
        assert!(ok, "sips n'a pas produit le HEIC");
        let octets = std::fs::read(&heic).unwrap();
        assert!(image::load_from_memory(&octets).is_err(), "la crate image ne lit pas le HEIC");
        let (l, h, rgba) = decoder_image(&octets, 64).expect("HEIC décodé");
        assert_eq!(l.max(h), 64);
        assert_eq!(rgba.len(), (l * h * 4) as usize);
        assert!(rgba.chunks_exact(4).any(|p| p[3] > 0), "image non vide");
        assert!(decoder_image(b"pas une image", 64).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }
}
