//! Mathis light pour Android : ce qui est propre à Android. L'interface
//! du téléphone, commune avec iOS, est dans `mobile.rs`.
//!
//! Le mot de passe est chiffré par une clé AES du Keystore Android, qui ne
//! quitte jamais le matériel ; le fichier `~/.config/mathis/coffre/<compte>`
//! n'en garde que le chiffré.

use std::sync::{Mutex, OnceLock};

use anyhow::{anyhow, Context, Result};
use jni::objects::{JByteArray, JClass, JObject, JObjectArray, JString, JValue};
use jni::sys::jlong;
use jni::{JNIEnv, JavaVM};
use winit::platform::android::activity::AndroidApp;

/// Alias de la clé AES dans le Keystore.
const ALIAS: &str = "mathis";

#[no_mangle]
fn android_main(app: AndroidApp) {
    // Configuration, cache et journal vivent dans le dossier interne de l'app.
    if let Some(p) = app.internal_data_path() {
        std::env::set_var("HOME", &p);
    }
    crate::mobile::journal();
    // Référence globale, gardée à vie : le service peut survivre à l'activité
    // et une notification doit encore trouver un objet Java valide.
    let activite = app.activity_as_ptr() as usize;
    match keystore(|env| {
        let local = unsafe { JObject::from_raw(activite as jni::sys::jobject) };
        let globale = env.new_global_ref(&local)?;
        let brut = globale.as_obj().as_raw() as usize;
        std::mem::forget(globale);
        Ok(brut)
    }) {
        Ok(g) => {
            let _ = ACTIVITE.set(g);
        }
        Err(e) => tracing::error!("[android] activité : {e:#}"),
    }
    let options = eframe::NativeOptions { android_app: Some(app.clone()), ..Default::default() };
    if let Err(e) = eframe::run_native("Mathis", options, Box::new(|cc| Ok(Box::new(crate::mobile::Mobile::new(cc))))) {
        tracing::error!("[android] fenêtre : {e}");
    }
}

// ---------------------------------------------------------------- Keystore

fn coffre(nom: &str) -> std::path::PathBuf {
    crate::config::dossier().join("coffre").join(nom)
}

/// Le mot de passe du compte, déchiffré par le Keystore.
pub fn mot_de_passe(nom: &str) -> Result<String> {
    let octets = std::fs::read(coffre(nom)).with_context(|| format!("{nom} : aucun mot de passe enregistré"))?;
    anyhow::ensure!(octets.len() > 12, "{nom} : coffre illisible");
    let (iv, chiffre) = octets.split_at(12);
    let clair = keystore(|env| dechiffrer(env, iv, chiffre))?;
    String::from_utf8(clair).map_err(|_| anyhow!("{nom} : mot de passe non UTF-8"))
}

/// Chiffre le mot de passe et le range : IV (12 octets) puis chiffré.
pub fn enregistrer_mdp(nom: &str, mdp: &str) -> Result<()> {
    let (iv, chiffre) = keystore(|env| chiffrer(env, mdp.as_bytes()))?;
    let chemin = coffre(nom);
    std::fs::create_dir_all(chemin.parent().expect("parent"))?;
    std::fs::write(chemin, [iv, chiffre].concat())?;
    Ok(())
}

/// Retire le secret rangé sous `nom` (absent : rien à faire).
pub fn effacer_mdp(nom: &str) -> Result<()> {
    match std::fs::remove_file(coffre(nom)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Exécute `f` dans la JVM de l'app ; une exception Java devient une erreur.
fn keystore<T>(f: impl FnOnce(&mut JNIEnv) -> jni::errors::Result<T>) -> Result<T> {
    let ctx = ndk_context::android_context();
    let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) }?;
    let mut env = vm.attach_current_thread()?;
    match f(&mut env) {
        Ok(v) => Ok(v),
        Err(e) => {
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_describe();
                let _ = env.exception_clear();
            }
            Err(anyhow!("Keystore : {e}"))
        }
    }
}

/// La clé AES/GCM de Mathis, créée au premier appel.
fn cle<'a>(env: &mut JNIEnv<'a>) -> jni::errors::Result<JObject<'a>> {
    let fournisseur = env.new_string("AndroidKeyStore")?;
    let ks = env
        .call_static_method("java/security/KeyStore", "getInstance", "(Ljava/lang/String;)Ljava/security/KeyStore;", &[JValue::Object(&fournisseur)])?
        .l()?;
    env.call_method(&ks, "load", "(Ljava/security/KeyStore$LoadStoreParameter;)V", &[JValue::Object(&JObject::null())])?;
    let alias = env.new_string(ALIAS)?;
    if !env.call_method(&ks, "containsAlias", "(Ljava/lang/String;)Z", &[JValue::Object(&alias)])?.z()? {
        let aes = env.new_string("AES")?;
        let kg = env
            .call_static_method(
                "javax/crypto/KeyGenerator",
                "getInstance",
                "(Ljava/lang/String;Ljava/lang/String;)Ljavax/crypto/KeyGenerator;",
                &[JValue::Object(&aes), JValue::Object(&fournisseur)],
            )?
            .l()?;
        // PURPOSE_ENCRYPT | PURPOSE_DECRYPT
        let b = env.new_object("android/security/keystore/KeyGenParameterSpec$Builder", "(Ljava/lang/String;I)V", &[JValue::Object(&alias), JValue::Int(3)])?;
        let gcm = env.new_string("GCM")?;
        let modes = env.new_object_array(1, "java/lang/String", &gcm)?;
        let sans = env.new_string("NoPadding")?;
        let bourrages = env.new_object_array(1, "java/lang/String", &sans)?;
        let builder = "Landroid/security/keystore/KeyGenParameterSpec$Builder;";
        env.call_method(&b, "setBlockModes", format!("([Ljava/lang/String;){builder}"), &[JValue::Object(&modes)])?;
        env.call_method(&b, "setEncryptionPaddings", format!("([Ljava/lang/String;){builder}"), &[JValue::Object(&bourrages)])?;
        let spec = env.call_method(&b, "build", "()Landroid/security/keystore/KeyGenParameterSpec;", &[])?.l()?;
        env.call_method(&kg, "init", "(Ljava/security/spec/AlgorithmParameterSpec;)V", &[JValue::Object(&spec)])?;
        env.call_method(&kg, "generateKey", "()Ljavax/crypto/SecretKey;", &[])?;
    }
    env.call_method(&ks, "getKey", "(Ljava/lang/String;[C)Ljava/security/Key;", &[JValue::Object(&alias), JValue::Object(&JObject::null())])?.l()
}

fn chiffreur<'a>(env: &mut JNIEnv<'a>) -> jni::errors::Result<JObject<'a>> {
    let t = env.new_string("AES/GCM/NoPadding")?;
    env.call_static_method("javax/crypto/Cipher", "getInstance", "(Ljava/lang/String;)Ljavax/crypto/Cipher;", &[JValue::Object(&t)])?.l()
}

fn chiffrer(env: &mut JNIEnv, clair: &[u8]) -> jni::errors::Result<(Vec<u8>, Vec<u8>)> {
    let cle = cle(env)?;
    let c = chiffreur(env)?;
    env.call_method(&c, "init", "(ILjava/security/Key;)V", &[JValue::Int(1), JValue::Object(&cle)])?;
    let iv = JByteArray::from(env.call_method(&c, "getIV", "()[B", &[])?.l()?);
    let iv = env.convert_byte_array(&iv)?;
    let entree = env.byte_array_from_slice(clair)?;
    let sortie = JByteArray::from(env.call_method(&c, "doFinal", "([B)[B", &[JValue::Object(&entree)])?.l()?);
    Ok((iv, env.convert_byte_array(&sortie)?))
}

fn dechiffrer(env: &mut JNIEnv, iv: &[u8], chiffre: &[u8]) -> jni::errors::Result<Vec<u8>> {
    let cle = cle(env)?;
    let c = chiffreur(env)?;
    let iv = env.byte_array_from_slice(iv)?;
    let spec = env.new_object("javax/crypto/spec/GCMParameterSpec", "(I[B)V", &[JValue::Int(128), JValue::Object(&iv)])?;
    env.call_method(
        &c,
        "init",
        "(ILjava/security/Key;Ljava/security/spec/AlgorithmParameterSpec;)V",
        &[JValue::Int(2), JValue::Object(&cle), JValue::Object(&spec)],
    )?;
    let entree = env.byte_array_from_slice(chiffre)?;
    let sortie = JByteArray::from(env.call_method(&c, "doFinal", "([B)[B", &[JValue::Object(&entree)])?.l()?);
    env.convert_byte_array(&sortie)
}

// ---------------------------------------------------------------- Saisie

/// Le texte rendu par la boîte de saisie Java : `(champ, texte)`.
static SAISIE: Mutex<Option<(usize, String)>> = Mutex::new(None);
/// L'objet Java de `MathisActivity` (ndk-context ne donne que l'Application).
static ACTIVITE: OnceLock<usize> = OnceLock::new();

/// Appelée par `MathisActivity` (thread UI Java) quand on valide la boîte.
#[no_mangle]
extern "system" fn Java_fr_d6soft_mathis_MathisActivity_texteSaisi(mut env: JNIEnv, _classe: JClass, jeton: jlong, texte: JString) {
    let Ok(texte) = env.get_string(&texte) else { return };
    *SAISIE.lock().expect("saisie") = Some((jeton as usize, texte.into()));
    if let Some(ctx) = crate::mobile::CTX.get() {
        ctx.request_repaint();
    }
}

/// Appelée par `MathisActivity` quand une autre app ouvre un `mailto:` ou
/// partage vers Mathis. `pieces` : des `type\tchemin`, fichiers copiés
/// par Java dans le cache, lus puis effacés ici.
#[no_mangle]
extern "system" fn Java_fr_d6soft_mathis_MathisActivity_aRediger(mut env: JNIEnv, _classe: JClass, lien: JString, pieces: JObjectArray) {
    let Ok(lien) = env.get_string(&lien) else { return };
    let mut b = crate::smtp::Brouillon::depuis_mailto(&String::from(lien));
    let n = env.get_array_length(&pieces).unwrap_or(0);
    for i in 0..n {
        let Ok(o) = env.get_object_array_element(&pieces, i) else { continue };
        let o = JString::from(o);
        let Ok(texte) = env.get_string(&o).map(String::from) else { continue };
        let Some((type_mime, chemin)) = texte.split_once('\t') else { continue };
        let chemin = std::path::Path::new(chemin);
        match std::fs::read(chemin) {
            Ok(contenu) => {
                let nom = chemin.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "piece".into());
                b.pieces.push(crate::smtp::Piece { nom, type_mime: type_mime.into(), contenu, cid: None });
            }
            Err(e) => tracing::warn!("[android] pièce partagée {} : {e}", chemin.display()),
        }
        let _ = std::fs::remove_file(chemin);
    }
    tracing::info!("[android] à rédiger : {} destinataire(s), {} pièce(s)", crate::smtp::decouper(&b.a).len(), b.pieces.len());
    crate::mobile::rediger_depuis(b);
}

/// Ouvre la boîte de saisie native pour le champ `jeton`.
/// `genre` : 0 texte, 1 secret, 2 multiligne.
pub fn demander_texte(jeton: usize, titre: &str, initial: &str, genre: i32) -> Result<()> {
    let activite = *ACTIVITE.get().ok_or_else(|| anyhow!("activité inconnue"))?;
    keystore(|env| {
        let activite = unsafe { JObject::from_raw(activite as jni::sys::jobject) };
        let titre = env.new_string(titre)?;
        let initial = env.new_string(initial)?;
        env.call_method(
            &activite,
            "demanderTexte",
            "(JLjava/lang/String;Ljava/lang/String;I)V",
            &[JValue::Long(jeton as jlong), JValue::Object(&titre), JValue::Object(&initial), JValue::Int(genre)],
        )?;
        Ok(())
    })
}

/// Ouvre `url` dans le navigateur, par un `ACTION_VIEW` côté Java.
pub fn ouvrir_lien(url: &str) -> Result<()> {
    let activite = *ACTIVITE.get().ok_or_else(|| anyhow!("activité inconnue"))?;
    keystore(|env| {
        let activite = unsafe { JObject::from_raw(activite as jni::sys::jobject) };
        let url = env.new_string(url)?;
        env.call_method(&activite, "ouvrirLien", "(Ljava/lang/String;)V", &[JValue::Object(&url)])?;
        Ok(())
    })
}

/// Une notification par message, ou une seule au-delà de trois.
pub fn notifier_arrivees(messages: &[(String, String)]) {
    let notes: Vec<(String, String)> = if messages.len() > 3 {
        vec![(format!("{} nouveaux messages", messages.len()), messages.iter().map(|(de, _)| crate::mobile::nom_seul(de)).collect::<Vec<_>>().join(", "))]
    } else {
        messages.iter().map(|(de, sujet)| (crate::mobile::nom_seul(de).to_string(), sujet.clone())).collect()
    };
    for (titre, texte) in notes {
        if let Err(e) = notifier(&titre, &texte) {
            tracing::warn!("[android] notification : {e:#}");
        }
    }
}

/// Le nombre de non-lus sur la notification de veille, que le lanceur
/// reprend en pastille s'il le gère.
pub fn pastille(n: u32) {
    let Some(&activite) = ACTIVITE.get() else { return };
    let fait = keystore(|env| {
        let activite = unsafe { JObject::from_raw(activite as jni::sys::jobject) };
        env.call_method(&activite, "pastille", "(I)V", &[JValue::Int(n as i32)])?;
        Ok(())
    });
    if let Err(e) = fait {
        tracing::warn!("[android] pastille : {e:#}");
    }
}

fn notifier(titre: &str, texte: &str) -> Result<()> {
    let activite = *ACTIVITE.get().ok_or_else(|| anyhow!("activité inconnue"))?;
    keystore(|env| {
        let activite = unsafe { JObject::from_raw(activite as jni::sys::jobject) };
        let titre = env.new_string(titre)?;
        let texte = env.new_string(texte)?;
        env.call_method(&activite, "notifier", "(Ljava/lang/String;Ljava/lang/String;)V", &[JValue::Object(&titre), JValue::Object(&texte)])?;
        Ok(())
    })
}

/// Le texte rendu par la boîte de saisie, s'il y en a un : `(champ, texte)`.
pub fn prendre_saisie() -> Option<(usize, String)> {
    SAISIE.lock().expect("saisie").take()
}
