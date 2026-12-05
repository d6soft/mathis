//! Mathis — client mail de bureau D6SOFT.

// Sous Windows, la fenêtre s'ouvre sans console noire derrière elle ; la CLI
// se rattache à la console qui l'a lancée (`console_parente`).
#![cfg_attr(windows, windows_subsystem = "windows")]
// iOS : seule l'interface du téléphone sert, le reste compile sans servir.
#![cfg_attr(target_os = "ios", allow(dead_code, unused_imports, unreachable_code))]

mod abus;
mod cache;
mod coffre;
mod compte;
mod comptes;
mod config;
mod filtres;
mod html;
mod imap;
mod lora;
mod maj;
// iOS : le binaire ouvre l'interface du téléphone, sans CLI.
#[cfg(target_os = "ios")]
mod mobile;
mod provenance;
mod securite;
mod smtp;
mod spam;
mod surveillance;
mod synchro;
mod systeme;
mod titan;
mod travail;
mod ui;
mod verrou;

use anyhow::Result;
use clap::{Parser, Subcommand};

pub const VERSION: &str = include_str!("../VERSION").trim_ascii_end();

#[derive(Parser)]
#[command(name = "mathis", version = VERSION, about = "Client mail de bureau D6SOFT")]
struct Cli {
    #[command(subcommand)]
    commande: Option<Commande>,
    /// Sortie JSON, pour les applications (Titan, Claude Code, scripts).
    /// Codes de sortie : 0 fait, 1 erreur (serveur, réseau), 2 usage, 3 introuvable.
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Subcommand)]
enum Commande {
    /// Pose ou change le verrou de la fenêtre (mot de passe local, sans Joris)
    Login,
    /// Retire le verrou de la fenêtre
    Logout,
    /// Verrou de la fenêtre, et Titan sur ce poste
    Status,
    /// Liste les comptes mail (repris d'himalaya au premier lancement)
    Comptes {
        /// Exécute aussi la commande du mot de passe de chaque compte, sans
        /// jamais l'afficher, pour vérifier qu'elle répond
        #[arg(long)]
        verifier: bool,
    },
    /// Derniers messages d'un dossier, en lecture seule (rien n'est marqué lu)
    Liste {
        /// Nom du compte (`mathis comptes`)
        compte: String,
        #[arg(long, default_value = "INBOX")]
        dossier: String,
        #[arg(short = 'n', long, default_value_t = 10)]
        nombre: u32,
    },
    /// Dossiers d'un compte
    Dossiers { compte: String },
    /// Crée ou supprime un dossier (suppression refusée s'il n'est pas vide)
    Dossier {
        compte: String,
        #[arg(value_parser = ["creer", "supprimer"])]
        action: String,
        /// Nom complet, séparateur compris (`INBOX.Clients.nouveau`)
        nom: String,
    },
    /// Arnaque ou hameçonnage : trouve les fournisseurs réels (réseau
    /// d'émission, hébergeur et registrar des liens) et leur contact abuse ;
    /// `--envoyer` leur renvoie le message en pièce jointe, depuis ce compte
    Abus {
        compte: String,
        #[arg(required = true)]
        uids: Vec<u32>,
        #[arg(long, default_value = "INBOX")]
        dossier: String,
        /// Envoie le signalement aux cibles retenues (✓) ; sans, liste seulement
        #[arg(long)]
        envoyer: bool,
    },
    /// Expéditeurs des derniers messages d'un dossier (diagnostic du spam)
    Expediteurs {
        compte: String,
        #[arg(long, default_value = "INBOX")]
        dossier: String,
        #[arg(short = 'n', long, default_value_t = 10)]
        nombre: u32,
    },
    /// Envoie un message, et en dépose une copie dans Envoyés ; `--repondre`
    /// répond à un message (fil, citation), `--brouillon` le range sans l'envoyer
    Envoyer {
        compte: String,
        /// Destinataires ; déduits du message avec `--repondre`
        #[arg(long, default_value = "")]
        a: String,
        #[arg(long, default_value = "")]
        cc: String,
        /// Sujet ; « Re: … » avec `--repondre`
        #[arg(long, default_value = "")]
        sujet: String,
        /// UID du message auquel répondre (dans `--dossier`)
        #[arg(long)]
        repondre: Option<u32>,
        /// Avec `--repondre` : répondre à tous
        #[arg(long)]
        tous: bool,
        /// Dossier du message auquel on répond
        #[arg(long, default_value = "INBOX")]
        dossier: String,
        /// Range le message dans Brouillons au lieu de l'envoyer
        #[arg(long)]
        brouillon: bool,
        /// Envoi différé, « AAAA-MM-JJ HH:MM » : la fenêtre l'envoie à l'heure dite
        #[arg(long, conflicts_with = "brouillon")]
        le: Option<String>,
        /// Envoi prioritaire (X-Priority 1, Importance high)
        #[arg(long)]
        important: bool,
        /// Corps du message ; `-` le lit sur l'entrée standard
        #[arg(long)]
        corps: String,
        /// Fichier à joindre (répétable)
        #[arg(long = "piece")]
        pieces: Vec<std::path::PathBuf>,
    },
    /// Déplace des messages vers un autre dossier
    Deplacer {
        compte: String,
        #[arg(required = true)]
        uids: Vec<u32>,
        #[arg(long, default_value = "INBOX")]
        dossier: String,
        #[arg(long)]
        vers: String,
    },
    /// Met des messages à la corbeille du compte (réversible, rien n'est effacé)
    Corbeille {
        compte: String,
        #[arg(required = true)]
        uids: Vec<u32>,
        #[arg(long, default_value = "INBOX")]
        dossier: String,
    },
    /// Met des messages à la corbeille du compte, ou les efface (`--definitif`)
    Supprimer {
        compte: String,
        #[arg(required = true)]
        uids: Vec<u32>,
        #[arg(long, default_value = "INBOX")]
        dossier: String,
        /// Efface sans passer par la corbeille : irréversible
        #[arg(long)]
        definitif: bool,
    },
    /// Marque des messages : lu, non-lu, suivi, non-suivi
    Marquer {
        compte: String,
        #[arg(value_parser = ["lu", "non-lu", "suivi", "non-suivi"])]
        etat: String,
        #[arg(required = true)]
        uids: Vec<u32>,
        #[arg(long, default_value = "INBOX")]
        dossier: String,
    },
    /// Un passage de surveillance des dossiers des projets
    Surveiller {
        /// À blanc : affiche ce qui serait signalé à Titan, sans rien lui
        /// envoyer ni toucher au curseur
        #[arg(long)]
        essai: bool,
    },
    /// Liste de spammeurs : consulter, décider, ou faire un passage
    Spam {
        #[command(subcommand)]
        action: ActionSpam,
    },
    /// Dossiers surveillés déclarés dans Lortask, avec leurs consignes
    Surveilles,
    /// Règles de tri automatiques (locales au poste)
    #[command(alias = "filtres")]
    Regles {
        #[command(subcommand)]
        action: ActionFiltres,
    },
    /// Recherche plein texte dans le cache (tous les dossiers)
    Chercher {
        texte: String,
        /// Comptes, séparés par des virgules ; tous par défaut
        #[arg(long)]
        comptes: Option<String>,
        /// Champs parmi de,a,sujet,corps ; tous par défaut
        #[arg(long)]
        champs: Option<String>,
    },
    /// Lora : propositions de nettoyage d'un dossier (rien n'est appliqué)
    Nettoyer {
        compte: String,
        #[arg(long, default_value = "INBOX")]
        dossier: String,
    },
    /// Messages signalés d'un dossier surveillé : relais de `titan mail --folder`
    Mail {
        #[arg(long)]
        folder: i64,
    },
    /// Compte d6soft et son coffre : comptes, règles, spam, réglages, Lora
    Coffre {
        #[command(subcommand)]
        action: ActionCoffre,
    },
    /// Affiche un message en texte, sans le marquer lu
    Lire {
        compte: String,
        uid: u32,
        #[arg(long, default_value = "INBOX")]
        dossier: String,
        /// Affiche les en-têtes bruts (diagnostic de provenance)
        #[arg(long)]
        entetes: bool,
        /// Écrit le message tel que reçu (.eml) sur la sortie standard
        #[arg(long)]
        brut: bool,
        /// Enregistre les pièces jointes dans ce dossier
        #[arg(long)]
        pieces: Option<std::path::PathBuf>,
    },
}

#[derive(Subcommand)]
enum ActionSpam {
    /// La liste, avec la décision et l'état de blocage de chaque valeur
    Liste,
    /// Pose une décision : bloquee, autorisee ou auto
    Decider { valeur: String, decision: String },
    /// Un passage (collecte, signalement, quarantaine)
    Passage {
        /// À blanc : dit ce qui serait fait, sans rien écrire ni déplacer
        #[arg(long)]
        essai: bool,
    },
    /// Teste le compte Signal Spam, sans rien signaler (bouton de Paramètres › Spam)
    Tester,
}

#[derive(Subcommand)]
enum ActionCoffre {
    /// Connecte le compte d6soft : mot de passe sur stdin (1re ligne), code
    /// TOTP en 2e ligne si le compte a la double authentification
    Connexion {
        #[arg(long)]
        email: String,
        /// Racine de l'API Joris (défaut : production)
        #[arg(long)]
        api: Option<String>,
    },
    /// Oublie le compte d6soft : Mathis repasse en local
    Deconnexion,
    /// Score communautaire d'adresses ou de domaines (seuls ceux au seuil reviennent)
    Score { cibles: Vec<String> },
    /// Comptes de messagerie de chaque membre de l'entité (owner seulement)
    Entite,
    /// Synchronise : tire du coffre puis pousse ce que le poste a en plus
    Sync,
    /// État local (compte, dernière synchro) — sans réseau
    Etat,
}

#[derive(Subcommand)]
enum ActionFiltres {
    /// Les règles de l'entité
    Liste,
    /// Reprend les filtres Thunderbird du poste (lecture seule du profil),
    /// ajoutés ÉTEINTS
    Importer {
        /// Affiche seulement ce qui serait importé
        #[arg(long)]
        essai: bool,
    },
    /// Rejoue une règle (par son n°) sur toute l'INBOX des comptes visés,
    /// même éteinte ; une copie déjà faite n'est pas refaite
    Executer { id: i64 },
    /// Crée une règle, active, en dernière position ; rien n'est créé si la
    /// même règle existe déjà (même compte, conditions, action et cible)
    #[command(group(clap::ArgGroup::new("conditions").required(true).multiple(true).args(["de", "a", "sujet"])))]
    Ajouter {
        /// Nom ou adresse du compte, `@domaine` pour tous ses comptes, ou `tous`
        compte: String,
        /// Expéditeur contient (répétable)
        #[arg(long)]
        de: Vec<String>,
        /// Destinataire contient (répétable)
        #[arg(long)]
        a: Vec<String>,
        /// Sujet contient (répétable)
        #[arg(long)]
        sujet: Vec<String>,
        /// Toutes les conditions exigées (une seule suffit par défaut)
        #[arg(long)]
        toutes: bool,
        #[arg(long, default_value = "move", value_parser = ["move", "copy", "read", "trash", "forward"])]
        action: String,
        /// Dossier cible (nom complet, ex. INBOX.PROJET.studio-exemple) : move, copy
        #[arg(long, required_if_eq_any([("action", "move"), ("action", "copy")]))]
        vers: Option<String>,
        /// Adresses où transférer, séparées par des virgules : forward
        #[arg(long, required_if_eq("action", "forward"))]
        transferer: Option<String>,
        /// Nom de la règle ; par défaut, la première valeur cherchée
        #[arg(long)]
        nom: Option<String>,
        /// Marque aussi le message lu
        #[arg(long)]
        lu: bool,
        /// Laisse les règles suivantes s'appliquer (sinon « Arrêter ici »)
        #[arg(long)]
        continuer: bool,
    },
}

fn afficher_regle(r: &filtres::Regle) {
    let conds: Vec<String> = r.conditions.iter().map(|c| format!("{} {} « {} »", c.field, c.op, c.value)).collect();
    println!(
        "{:>4} {} {:<22} [{}] {} {} → {}{}{}",
        r.id.map(|i| i.to_string()).unwrap_or_else(|| "-".into()),
        if r.enabled { "●" } else { "○" },
        r.name,
        r.account.as_deref().unwrap_or("tous"),
        if r.match_mode == "all" { "TOUTES" } else { "UNE" },
        conds.join(" ; "),
        r.action,
        r.folder.as_deref().map(|d| format!(" {}", imap::decoder_mutf7(d))).unwrap_or_default(),
        if r.mark_read { " + lu" } else { "" }
    );
}

fn journal() {
    use tracing_subscriber::EnvFilter;
    let filtre = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filtre).with_writer(std::io::stderr).init();
}

/// Une commande lancée depuis cmd ou PowerShell écrit dans leur console : le
/// sous-système « windows » n'en ouvre aucune, sans quoi `mathis liste` serait muet.
#[cfg(windows)]
fn console_parente() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(processus: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    if std::env::args_os().len() > 1 {
        // SAFETY : appel Win32 sans pointeur ; un échec (pas de console parente) est sans effet.
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
}

/// Ouvert depuis le Dock, le Finder ou Spotlight, Mathis.app reçoit le PATH
/// minimal de macOS (`/usr/bin:/bin:/usr/sbin:/sbin`) : `commande_mdp`
/// (`secret-tool`, dans `~/.local/bin`) échouait en 127. Appelé avant
/// tout fil d'exécution.
#[cfg(target_os = "macos")]
fn completer_path() {
    let actuel = std::env::var_os("PATH").unwrap_or_default();
    let mut chemins: Vec<std::path::PathBuf> = std::env::split_paths(&actuel).collect();
    for d in [config::home().join(".local/bin"), "/opt/homebrew/bin".into(), "/usr/local/bin".into()] {
        if !chemins.contains(&d) {
            chemins.insert(0, d);
        }
    }
    if let Ok(p) = std::env::join_paths(chemins) {
        std::env::set_var("PATH", p);
    }
}

fn main() -> Result<()> {
    #[cfg(target_os = "ios")]
    return mobile::lancer();
    #[cfg(target_os = "macos")]
    completer_path();
    #[cfg(windows)]
    console_parente();
    journal();
    config::migrer();
    let cli = Cli::parse();
    let config = config::Config::charger()?;
    let json = cli.json;
    let Some(c) = cli.commande else {
        // Une seule fenêtre par session : deux fenêtres doubleraient synchro,
        // tri, spam et surveillance. La CLI, elle, reste libre.
        let Some(_verrou) = verrou_instance()? else {
            eprintln!("Mathis est déjà ouvert.");
            #[cfg(target_os = "linux")]
            let _ = std::process::Command::new("notify-send").args(["-a", "Mathis", "Mathis", "Mathis est déjà ouvert."]).status();
            return Ok(());
        };
        return ui::lancer(config);
    };
    if let Err(e) = tokio::runtime::Runtime::new()?.block_on(commande(c, &config, json)) {
        // Codes stables : 3 = compte, dossier ou message introuvable ; 1 = le reste.
        let introuvable = e.downcast_ref::<imap::Introuvable>().is_some() || e.downcast_ref::<Inconnu>().is_some();
        if json {
            println!("{}", serde_json::json!({ "ok": false, "erreur": format!("{e:#}") }));
        } else {
            eprintln!("❌ {e:#}");
        }
        std::process::exit(if introuvable { 3 } else { 1 });
    }
    Ok(())
}

/// Le verrou d'instance de la fenêtre, dans `$XDG_RUNTIME_DIR` (tmpfs propre à
/// l'utilisateur, vidé à la fin de la session), comme celui de Titan. `flock`
/// plutôt qu'un fichier de PID : le noyau le libère à la mort du processus,
/// plantage compris. `None` : une fenêtre tourne déjà. Le `File` rendu doit
/// vivre tant que la fenêtre est ouverte.
fn verrou_instance() -> Result<Option<std::fs::File>> {
    let chemin = match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(d) => std::path::PathBuf::from(d).join("mathis.lock"),
        #[cfg(unix)]
        None => {
            use std::os::unix::fs::MetadataExt;
            let uid = std::fs::metadata(config::home()).map(|m| m.uid()).unwrap_or(0);
            std::env::temp_dir().join(format!("mathis-{uid}.lock"))
        }
        // Le dossier temporaire de Windows est propre à l'utilisateur.
        #[cfg(not(unix))]
        None => std::env::temp_dir().join("mathis.lock"),
    };
    poser_verrou(&chemin)
}

fn poser_verrou(chemin: &std::path::Path) -> Result<Option<std::fs::File>> {
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(chemin)?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// Compte ou dossier inconnu : code de sortie 3, comme un message introuvable.
#[derive(Debug)]
struct Inconnu;

impl std::fmt::Display for Inconnu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("introuvable")
    }
}

impl std::error::Error for Inconnu {}

/// Un ordre d'écriture, comme la fenêtre le passe : au serveur puis au cache
/// (ou au cache seul pour les dossiers locaux). Rend ce qui a été fait.
async fn ordre(compte: &str, o: travail::Ordre) -> Result<travail::Nouvelle> {
    let n = if compte == cache::LOCAL {
        travail::local_ordre(o)
    } else {
        let c = trouver(compte)?;
        let mut s = imap::Session::ouvrir(&c).await?;
        let n = travail::executer(&mut s, &c, &o).await;
        s.fermer().await;
        n?
    };
    match n {
        travail::Nouvelle::Erreur { motif, .. } => anyhow::bail!(motif),
        n => Ok(n),
    }
}

/// Le message `uid` d'un dossier : au serveur, ou dans le cache pour Local.
async fn message(compte: &str, dossier: &str, uid: u32) -> Result<imap::Message> {
    if compte == cache::LOCAL {
        return cache::dossier(cache::LOCAL, dossier)
            .and_then(|d| d.message(uid))
            .ok_or_else(|| anyhow::Error::new(imap::Introuvable).context(format!("message {uid} introuvable dans Local/{dossier}")));
    }
    let c = trouver(compte)?;
    let mut s = imap::Session::ouvrir(&c).await?;
    let m = s.message(dossier, uid).await;
    s.fermer().await;
    m
}

/// Une enveloppe en JSON : le format commun de `liste` et `chercher`.
fn enveloppe_json(e: &imap::Enveloppe) -> serde_json::Value {
    serde_json::json!({
        "uid": e.uid,
        "compte": e.compte,
        "dossier": e.dossier,
        "date": e.date,
        "horodatage": e.horodatage,
        "de": e.de,
        "sujet": e.sujet,
        "lu": e.lu,
        "suivi": e.marque,
        "repondu": e.repondu,
        "taille": e.taille,
        "pieces": e.pieces,
    })
}

async fn commande(c: Commande, config: &config::Config, json: bool) -> Result<()> {
    match c {
        Commande::Login => {
            let mdp = rpassword::prompt_password("Mot de passe du verrou : ")?;
            let encore = rpassword::prompt_password("Encore une fois : ")?;
            anyhow::ensure!(mdp == encore, "les deux saisies diffèrent");
            verrou::poser(&mdp)?;
            println!("✓ Verrou posé : la fenêtre le demandera à son ouverture (la CLI reste libre)");
        }
        Commande::Logout => {
            verrou::retirer()?;
            println!("✓ Verrou retiré");
        }
        Commande::Status => {
            let pose = verrou::pose();
            let titan = titan::etat().await;
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "version": VERSION, "verrou": pose,
                        "titan": titan.as_ref().map(|e| serde_json::json!({ "version": e.version, "authentifie": e.authentifie, "email": e.email })),
                    })
                );
                return Ok(());
            }
            println!("Mathis {VERSION} — verrou de la fenêtre : {}", if pose { "posé" } else { "aucun" });
            match titan {
                Some(e) if e.authentifie => println!("Titan {} — connecté à Lortask ({})", e.version, e.email.unwrap_or_default()),
                Some(e) => println!("Titan {} — présent, pas connecté à Joris (`titan login`)", e.version),
                None => println!("Titan absent : pas de surveillance des dossiers des projets"),
            }
        }
        Commande::Comptes { verifier } => {
            let comptes = comptes::charger()?;
            if json {
                let mut v = Vec::new();
                for c in &comptes {
                    let imap = if verifier { Some(imap::verifier(c).await.map_err(|e| format!("{e:#}"))) } else { None };
                    v.push(serde_json::json!({
                        "nom": c.nom, "email": c.email, "libelle": c.libelle(), "defaut": c.defaut,
                        "imap": imap.map(|r| match r { Ok(n) => serde_json::json!({ "ok": true, "dossiers": n }), Err(e) => serde_json::json!({ "ok": false, "erreur": e }) }),
                    }));
                }
                v.push(serde_json::json!({ "nom": cache::LOCAL, "email": null, "libelle": "Dossiers locaux", "defaut": false, "imap": null }));
                println!("{}", serde_json::Value::Array(v));
                return Ok(());
            }
            println!("{} compte(s) — {}", comptes.len(), comptes::chemin().display());
            for c in &comptes {
                let etat = if verifier {
                    match imap::verifier(c).await {
                        Ok(n) => format!("  IMAP : ✓ {n} dossiers"),
                        Err(e) => format!("  IMAP : ❌ {e:#}"),
                    }
                } else {
                    String::new()
                };
                println!(
                    "{}{} {} <{}> — IMAP {}:{} SMTP {}:{}{}",
                    if c.defaut { "*" } else { " " },
                    c.nom,
                    c.libelle(),
                    c.email,
                    c.imap_hote,
                    c.imap_port,
                    c.smtp_hote,
                    c.smtp_port,
                    etat
                );
            }
            println!("  {} — dossiers locaux, sur ce poste", cache::LOCAL);
        }
        Commande::Liste { compte, dossier, nombre } => {
            let page = if compte == cache::LOCAL {
                cache::dossier(cache::LOCAL, &dossier)
                    .ok_or_else(|| anyhow::Error::new(Inconnu).context(format!("dossier local inconnu : {dossier}")))?
                    .page(0, nombre.max(1), false)
            } else {
                let c = trouver(&compte)?;
                let mut s = imap::Session::ouvrir(&c).await?;
                let page = s.enveloppes(&dossier, 0, nombre.max(1), false).await;
                s.fermer().await;
                let mut page = page?;
                // Les en-têtes IMAP ne disent rien des pièces : le cache, lui, les connaît.
                if let Some(d) = cache::dossier(&compte, &dossier) {
                    for e in &mut page.enveloppes {
                        if let Some(p) = d.index.messages.get(&e.uid).and_then(|x| x.pieces.clone()) {
                            e.pieces = p;
                        }
                    }
                }
                page
            };
            if json {
                let v: Vec<serde_json::Value> = page.enveloppes.iter().map(enveloppe_json).collect();
                println!("{}", serde_json::json!({ "compte": compte, "dossier": dossier, "total": page.total, "messages": v }));
                return Ok(());
            }
            println!("{} — {} : {} message(s)", compte, dossier, page.total);
            for e in &page.enveloppes {
                println!(
                    "{:>7} {} {} {:<32} {}",
                    e.uid,
                    if e.lu { " " } else { "●" },
                    e.date,
                    e.de.chars().take(32).collect::<String>(),
                    e.sujet
                );
            }
        }
        Commande::Lire { compte, uid, dossier, entetes, brut, pieces } => {
            let m = message(&compte, &dossier, uid).await?;
            if brut {
                use std::io::Write;
                std::io::stdout().write_all(&m.brut)?;
                return Ok(());
            }
            // Les pièces jointes, enregistrées sans écraser un fichier existant.
            let mut enregistrees = Vec::new();
            if let Some(dir) = &pieces {
                std::fs::create_dir_all(dir)?;
                for p in &m.pieces {
                    let nom = p.nom.replace(['/', '\\'], "_");
                    let mut chemin = dir.join(&nom);
                    let mut n = 1;
                    while chemin.exists() {
                        chemin = dir.join(format!("{n}-{nom}"));
                        n += 1;
                    }
                    std::fs::write(&chemin, &p.contenu)?;
                    enregistrees.push(chemin);
                }
            }
            if entetes {
                let t = String::from_utf8_lossy(&m.brut);
                let fin = t.find("\r\n\r\n").or_else(|| t.find("\n\n")).unwrap_or(t.len());
                println!("{}", &t[..fin]);
                return Ok(());
            }
            let mut p = provenance::analyser(&m.brut);
            if let Some(auth) = provenance::verificateur() {
                provenance::verifier(&auth, &m.brut, &mut p).await;
            }
            let corps = match (&m.texte, &m.html) {
                (Some(t), _) if !t.trim().is_empty() => t.clone(),
                (_, Some(h)) => html::en_texte(h),
                _ => String::new(),
            };
            if json {
                let pj: Vec<serde_json::Value> = m
                    .pieces
                    .iter()
                    .enumerate()
                    .map(|(i, p)| serde_json::json!({ "nom": p.nom, "type": p.type_mime, "taille": p.contenu.len(), "chemin": enregistrees.get(i) }))
                    .collect();
                println!(
                    "{}",
                    serde_json::json!({
                        "compte": compte, "dossier": dossier, "uid": m.uid,
                        "de": m.de, "repondre_a": m.repondre_a, "a": m.a, "cc": m.cc,
                        "date": m.date, "date_iso": m.date_iso, "sujet": m.sujet,
                        "message_id": m.message_id, "references": m.references,
                        "texte": corps.trim(), "html": m.html.is_some(),
                        "origine": { "resume": p.resume().0, "alerte": p.resume().1, "alertes": p.alertes },
                        "pieces": pj,
                    })
                );
                return Ok(());
            }
            println!("De      : {}\nÀ       : {}", m.de, m.a);
            if !m.cc.is_empty() {
                println!("Cc      : {}", m.cc);
            }
            println!("Date    : {}\nSujet   : {}", m.date, m.sujet);
            println!("Origine : {}{}", p.resume().0, if p.resume().1 { "  ⚠" } else { "" });
            for a in &p.alertes {
                println!("          ⚠ {a}");
            }
            for (i, p) in m.pieces.iter().enumerate() {
                let ou = enregistrees.get(i).map(|c| format!(" → {}", c.display())).unwrap_or_default();
                println!("Pièce   : {} ({}, {} octets){ou}", p.nom, p.type_mime, p.contenu.len());
            }
            println!();
            println!("{}", corps.trim());
        }
        Commande::Envoyer { compte, a, cc, sujet, corps, pieces, repondre, tous, dossier, brouillon, le, important } => {
            let c = trouver(&compte)?;
            let corps = if corps == "-" {
                let mut s = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut s)?;
                s
            } else {
                corps
            };
            // Une réponse part du message d'origine : destinataires, « Re: », fil
            // (In-Reply-To, References) et citation ; le texte donné vient au-dessus.
            let mut b = match repondre {
                Some(uid) => {
                    let m = message(&compte, &dossier, uid).await?;
                    let mut b = smtp::Brouillon::reponse(&m, tous, &c.email);
                    b.corps = format!("{corps}{}", b.corps);
                    // La CLI envoie du texte brut, même en réponse à un HTML.
                    b.html = false;
                    b
                }
                None => smtp::Brouillon { corps, ..Default::default() },
            };
            if !a.is_empty() {
                b.a = a;
            }
            if !cc.is_empty() {
                b.cc = cc;
            }
            if !sujet.is_empty() {
                b.sujet = sujet;
            }
            b.important |= important;
            anyhow::ensure!(brouillon || !b.a.trim().is_empty(), "aucun destinataire : --a, ou --repondre <uid>");
            for p in pieces {
                let nom = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "fichier".into());
                b.pieces.push(smtp::Piece { contenu: std::fs::read(&p)?, type_mime: "application/octet-stream".into(), nom, cid: None });
            }
            // Différé : le message est vérifié (destinataires, pièces) puis mis
            // en file ; la fenêtre l'enverra.
            if let Some(le) = le {
                let le = smtp::lire_heure(&le)?;
                b.construire(&c, false)?;
                let d = smtp::differer(&compte, b, le, repondre.map(|uid| (dossier.clone(), uid)))?;
                if json {
                    println!("{}", serde_json::json!({ "ok": true, "differe": d.id, "le": smtp::heure_lisible(d.le), "a": d.brouillon.a, "sujet": d.brouillon.sujet }));
                } else {
                    println!("✓ Envoi à {} programmé le {} (par la fenêtre de Mathis)", d.brouillon.a, smtp::heure_lisible(d.le));
                }
                return Ok(());
            }
            let cible = smtp::expedier(&c, &b, brouillon).await?;
            anyhow::ensure!(!brouillon || cible.is_some(), "aucun dossier Brouillons sur {compte}");
            // L'original porte « répondu », comme depuis la fenêtre.
            if let (Some(uid), false) = (repondre, brouillon) {
                ordre(&compte, travail::Ordre::MarquerRepondu { compte: compte.clone(), dossier: dossier.clone(), uid }).await?;
            }
            if json {
                println!("{}", serde_json::json!({ "ok": true, "envoye": !brouillon, "copie": cible, "a": b.a, "sujet": b.sujet }));
            } else if brouillon {
                println!("✓ Brouillon rangé dans {}", cible.unwrap_or_default());
            } else {
                match cible {
                    Some(d) => println!("✓ Envoyé à {}, copie dans {d}", b.a),
                    None => println!("✓ Envoyé à {} (aucun dossier Envoyés pour la copie)", b.a),
                }
            }
        }
        Commande::Abus { compte, uids, dossier, envoyer } => {
            let c = trouver(&compte)?;
            let mut sortie = Vec::new();
            for uid in uids {
                let m = message(&compte, &dossier, uid).await?;
                let cibles = abus::trouver(&m, &c.imap_hote).await;
                let envois = if envoyer { abus::envoyer(&m, &cibles, &c).await } else { Vec::new() };
                if json {
                    let e: Vec<_> = envois.iter().map(|(a, r)| serde_json::json!({ "a": a, "ok": r.is_ok(), "erreur": r.as_ref().err() })).collect();
                    sortie.push(serde_json::json!({ "uid": uid, "de": m.de, "sujet": m.sujet, "cibles": cibles, "envois": e }));
                    continue;
                }
                println!("── {uid} : {} — {}", m.de, m.sujet);
                if cibles.is_empty() {
                    println!("   aucun fournisseur trouvé");
                }
                for x in &cibles {
                    let a = x.adresse.as_deref().unwrap_or("(pas de contact abuse publié)");
                    println!("{} {} <{a}>{}", if x.choisie { "✓" } else { "·" }, x.fournisseur, if x.formulaire_seul { " — formulaire seulement" } else { "" });
                    if let Some(f) = &x.formulaire {
                        println!("     formulaire : {f}");
                    }
                    for mo in &x.motifs {
                        println!("     {mo}");
                    }
                }
                for (a, r) in &envois {
                    match r {
                        Ok(()) => println!("   ✓ envoyé à {a}"),
                        Err(e) => println!("   ❌ {a} : {e}"),
                    }
                }
            }
            if json {
                println!("{}", serde_json::Value::Array(sortie));
            } else if !envoyer {
                println!("\n(✓ = retenu ; --envoyer pour leur renvoyer le message depuis {})", c.email);
            }
        }
        Commande::Deplacer { compte, uids, dossier, vers } => {
            ordre(&compte, travail::Ordre::DeplacerLot { compte: compte.clone(), dossier: dossier.clone(), uids: uids.clone(), vers: vers.clone() }).await?;
            fait(json, &uids, &format!("{dossier} → {vers}"));
        }
        Commande::Corbeille { compte, uids, dossier } => {
            let corbeille = corbeille(&compte).await?;
            anyhow::ensure!(corbeille != dossier, "déjà dans la corbeille");
            ordre(&compte, travail::Ordre::DeplacerLot { compte: compte.clone(), dossier: dossier.clone(), uids: uids.clone(), vers: corbeille.clone() }).await?;
            fait(json, &uids, &format!("{dossier} → {corbeille}"));
        }
        Commande::Supprimer { compte, uids, dossier, definitif } => {
            if definitif {
                ordre(&compte, travail::Ordre::EffacerLot { compte: compte.clone(), dossier: dossier.clone(), uids: uids.clone() }).await?;
                fait(json, &uids, &format!("{dossier} : effacé(s) définitivement"));
            } else {
                let corbeille = corbeille(&compte).await?;
                anyhow::ensure!(corbeille != dossier, "déjà dans la corbeille : --definitif pour effacer");
                ordre(&compte, travail::Ordre::DeplacerLot { compte: compte.clone(), dossier: dossier.clone(), uids: uids.clone(), vers: corbeille.clone() }).await?;
                fait(json, &uids, &format!("{dossier} → {corbeille}"));
            }
        }
        Commande::Marquer { compte, etat, uids, dossier } => {
            for &uid in &uids {
                let o = match etat.as_str() {
                    "lu" | "non-lu" => travail::Ordre::MarquerLu { compte: compte.clone(), dossier: dossier.clone(), uid, lu: etat == "lu" },
                    _ => travail::Ordre::Suivi { compte: compte.clone(), dossier: dossier.clone(), uid, suivi: etat == "suivi" },
                };
                ordre(&compte, o).await?;
            }
            fait(json, &uids, &format!("{dossier} : {etat}"));
        }
        Commande::Surveiller { essai } => {
            if !essai && !config.surveillance.actif {
                anyhow::bail!(
                    "surveillance inactive dans {} (onglet Titan des Paramètres) — `--essai` pour un passage à blanc",
                    config::dossier().join("mathis.toml").display()
                );
            }
            let mut s = surveillance::Surveillant::new(comptes::charger()?);
            if essai {
                s = s.a_blanc();
            }
            let releve = s.passage().await?;
            println!("Passage : {}", releve.join(" "));
        }
        Commande::Spam { action } => match action {
            ActionSpam::Tester => {
                let r = spam::tester(&config.spam).await;
                if json {
                    println!("{}", serde_json::json!({ "ok": r.is_ok(), "resultat": r.as_ref().ok(), "erreur": r.as_ref().err().map(|e| format!("{e:#}")) }));
                }
                match r {
                    Ok(t) if !json => println!("{t}"),
                    Ok(_) => {}
                    Err(e) => anyhow::bail!("{e:#}"),
                }
            }
            ActionSpam::Liste => {
                let (lignes, _) = spam::lignes();
                for l in &lignes {
                    println!(
                        "{:<8} {:<45} {:>4}  {:<10} {:<9} {}",
                        l.genre,
                        l.valeur,
                        l.occurrences,
                        l.decision.libelle(),
                        if l.bloque { "bloquée" } else { "-" },
                        l.signale.map(|c| c.to_string()).unwrap_or_else(|| "-".into())
                    );
                }
                println!("{} ligne(s)", lignes.len());
            }
            ActionSpam::Decider { valeur, decision } => {
                let d = match decision.as_str() {
                    "bloquee" | "bloquée" => spam::Decision::Bloquee,
                    "autorisee" | "autorisée" => spam::Decision::Autorisee,
                    "auto" => spam::Decision::Auto,
                    x => anyhow::bail!("décision inconnue : {x} (bloquee, autorisee, auto)"),
                };
                spam::decider(&valeur, d)?;
                println!("✓ {valeur} : {}", d.libelle());
            }
            ActionSpam::Passage { essai } => {
                if !essai && !config.spam.actif {
                    anyhow::bail!("spam inactif dans mathis.toml (actif = false tant que Titan collecte) — `--essai` pour un passage à blanc");
                }
                println!("{}", spam::passage(&config.spam, &comptes::charger()?, essai).await?);
            }
        },
        Commande::Surveilles => {
            for d in surveillance::dossiers().await? {
                println!(
                    "{:>4} {:<12} {:<28} {:<30} réveil:{} corriger:{} réponse:{}",
                    d.id,
                    d.projet,
                    d.compte,
                    d.dossier,
                    d.reveil as u8,
                    d.corriger as u8,
                    d.preparer_reponse as u8
                );
            }
        }
        Commande::Regles { action } => match action {
            ActionFiltres::Liste => {
                let r = filtres::lister()?;
                for x in &r {
                    afficher_regle(x);
                }
                println!("{} règle(s)", r.len());
            }
            ActionFiltres::Importer { essai: true } => {
                let (r, ecarts) = filtres::importer_thunderbird();
                for x in &r {
                    afficher_regle(x);
                }
                for e in &ecarts {
                    println!("  écart : {e}");
                }
                println!("{} règle(s) importable(s), {} écart(s)", r.len(), ecarts.len());
            }
            ActionFiltres::Importer { essai: false } => {
                let (n, ecarts) = filtres::importer()?;
                for e in &ecarts {
                    println!("  écart : {e}");
                }
                println!("✓ {n} règle(s) ajoutée(s), éteintes — à relire puis activer");
            }
            ActionFiltres::Executer { id } => {
                let r = filtres::lister()?.into_iter().find(|r| r.id == Some(id)).ok_or_else(|| anyhow::anyhow!("règle {id} introuvable"))?;
                let bilan = filtres::executer(&r, std::sync::Arc::new(|_| {})).await;
                println!("{bilan}");
            }
            ActionFiltres::Ajouter { compte, de, a, sujet, toutes, action, vers, transferer, nom, lu, continuer } => {
                let account = match compte.as_str() {
                    "tous" => None,
                    d if d.starts_with('@') => Some(d.to_lowercase()),
                    e if e.contains('@') => Some(
                        comptes::charger()?
                            .into_iter()
                            .find(|c| c.email.eq_ignore_ascii_case(e))
                            .ok_or_else(|| anyhow::Error::new(Inconnu).context(format!("compte inconnu : {e} (voir `mathis comptes`)")))?
                            .email,
                    ),
                    n => Some(trouver(n)?.email),
                };
                let cond = |field: &str, v: &String| filtres::Condition { field: field.into(), op: "contains".into(), value: v.clone() };
                let conditions: Vec<filtres::Condition> =
                    de.iter().map(|v| cond("from", v)).chain(a.iter().map(|v| cond("to", v))).chain(sujet.iter().map(|v| cond("subject", v))).collect();
                // Les règles gardent le nom IMAP (UTF-7 modifié) ; un dossier local, son nom tel quel.
                let folder = vers.filter(|_| matches!(action.as_str(), "move" | "copy")).map(|d| {
                    if d.starts_with(filtres::PREFIXE_LOCAL) { d } else { imap::encoder_mutf7(&d) }
                });
                let r = filtres::Regle {
                    name: nom.unwrap_or_else(|| conditions[0].value.clone()),
                    account,
                    match_mode: if toutes { "all" } else { "any" }.into(),
                    conditions,
                    forward_to: transferer.filter(|_| action == "forward"),
                    action,
                    folder,
                    stop: !continuer,
                    mark_read: lu,
                    ..filtres::Regle::default()
                };
                let (id, cree) = filtres::ajouter(r)?;
                if json {
                    println!("{}", serde_json::json!({ "ok": true, "id": id, "cree": cree }));
                } else {
                    if let Some(x) = filtres::lister()?.iter().find(|x| x.id == Some(id)) {
                        afficher_regle(x);
                    }
                    println!("{}", if cree { format!("✓ règle {id} créée") } else { format!("= règle {id} déjà présente, rien n'est créé") });
                }
            }
        },
        Commande::Chercher { texte, comptes, champs } => {
            let noms: Vec<String> = match comptes {
                Some(c) => c.split(',').map(|x| x.trim().to_string()).collect(),
                None => comptes::charger()?.into_iter().map(|c| c.nom).collect(),
            };
            let ch = match champs {
                None => cache::Champs::default(),
                Some(c) => cache::Champs {
                    de: c.contains("de"),
                    a: c.split(',').any(|x| x.trim() == "a"),
                    sujet: c.contains("sujet"),
                    corps: c.contains("corps"),
                },
            };
            let debut = std::time::Instant::now();
            let mut r: Vec<imap::Enveloppe> = noms.iter().flat_map(|n| cache::chercher_partout(n, &texte, ch, 500)).collect();
            r.sort_by(|a, b| b.horodatage.cmp(&a.horodatage));
            if json {
                let v: Vec<serde_json::Value> = r.iter().map(enveloppe_json).collect();
                println!("{}", serde_json::json!({ "texte": texte, "total": r.len(), "messages": v }));
                return Ok(());
            }
            for e in r.iter().take(15) {
                println!(
                    "{:<12} {:<22} {} {:<30} {}",
                    e.compte.as_deref().unwrap_or(""),
                    imap::decoder_mutf7(e.dossier.as_deref().unwrap_or("")).chars().take(22).collect::<String>(),
                    e.date,
                    e.de.chars().take(30).collect::<String>(),
                    e.sujet.chars().take(50).collect::<String>()
                );
            }
            println!("{} résultat(s) en {:.2} s", r.len(), debut.elapsed().as_secs_f32());
        }
        Commande::Nettoyer { compte, dossier } => {
            let debut = std::time::Instant::now();
            let demande = lora::Demande {
                tache: lora::Tache::Nettoyer,
                consigne: lora::Tache::Nettoyer.consigne_retenue(&config.lora).to_string(),
                portee: lora::Portee { comptes: vec![compte.clone()], dossier: Some(dossier.clone()), regle: String::new() },
                perimetre: lora::Perimetre::Derniers,
                max: lora::EXAMINES,
                recherche: String::new(),
                regles: Vec::new(),
                essai: false,
            };
            let lora::Resultat::Nettoyage(p) = lora::lancer(&config.lora, &demande).await? else { unreachable!("nettoyage demandé") };
            for x in &p {
                println!(
                    "{:>6} {:<14} {:<30} {:<45} {}{}",
                    x.candidat.uid,
                    x.action.libelle(),
                    x.dossier.as_deref().map(imap::decoder_mutf7).unwrap_or_default(),
                    x.candidat.sujet.chars().take(45).collect::<String>(),
                    x.raison,
                    if x.apprise { " [appris]" } else { "" }
                );
            }
            println!("{} proposition(s) sur {} message(s) examiné(s), en {:.0} s", p.len(), lora::EXAMINES, debut.elapsed().as_secs_f32());
        }
        Commande::Mail { folder } => {
            // L'historique des signalements appartient à Titan.
            let mut cmd = std::process::Command::new("titan");
            cmd.args(["mail", "--folder", &folder.to_string()]);
            if json {
                cmd.arg("--json");
            }
            let st = cmd.status().map_err(|e| anyhow::anyhow!("`titan` introuvable ({e}) : l'historique est tenu par Titan"))?;
            if !st.success() {
                std::process::exit(st.code().unwrap_or(1));
            }
        }
        Commande::Coffre { action } => match action {
            ActionCoffre::Connexion { email, api } => {
                let mut c = config.clone();
                if let Some(a) = api {
                    c.coffre.api = a;
                }
                let mut lignes = std::io::stdin().lines();
                let mdp = lignes.next().transpose()?.unwrap_or_default();
                let fait = match compte::connecter(&mut c, &email, &mdp).await? {
                    compte::Connexion::Faite => true,
                    compte::Connexion::Mfa(t) => {
                        let code = lignes.next().transpose()?.ok_or_else(|| anyhow::anyhow!("double authentification : code TOTP attendu en 2e ligne"))?;
                        compte::valider_mfa(&mut c, &email, &t, &code).await?;
                        true
                    }
                };
                if json {
                    println!("{}", serde_json::json!({ "ok": fait, "email": c.coffre.email, "api": c.coffre.api }));
                } else {
                    println!("✓ connecté : {} ({})", c.coffre.email, c.coffre.api);
                }
            }
            ActionCoffre::Deconnexion => {
                let mut c = config.clone();
                compte::deconnecter(&mut c)?;
                if json {
                    println!("{}", serde_json::json!({ "ok": true }));
                } else {
                    println!("Compte d6soft oublié : Mathis est en mode local");
                }
            }
            ActionCoffre::Score { cibles } => {
                let s = compte::scores(config, &cibles).await?;
                if json {
                    let o: serde_json::Map<String, serde_json::Value> =
                        s.iter().map(|(c, b, a)| (c.clone(), serde_json::json!({ "bloquee": b, "autorisee": a }))).collect();
                    println!("{}", serde_json::Value::Object(o));
                } else if s.is_empty() {
                    println!("Aucune cible signalée par assez d'utilisateurs");
                } else {
                    for (c, b, a) in &s {
                        println!("🚫 {c} : bloquée par {b}, autorisée par {a}");
                    }
                }
            }
            ActionCoffre::Entite => {
                let membres = compte::entite(config).await?;
                if json {
                    let v: Vec<serde_json::Value> =
                        membres.iter().map(|m| serde_json::json!({ "nom": m.nom, "email": m.email, "comptes": m.comptes })).collect();
                    println!("{}", serde_json::Value::Array(v));
                } else {
                    for m in &membres {
                        println!("{} — {} : {} compte(s)", m.nom, m.email, m.comptes.len());
                        for c in &m.comptes {
                            println!("    {c}");
                        }
                    }
                }
            }
            ActionCoffre::Sync => {
                let lignes = coffre::synchro(config).await?;
                if json {
                    println!("{}", serde_json::json!({ "ok": true, "rapport": lignes }));
                } else {
                    println!("Coffre de {} :", config.coffre.email);
                    for l in &lignes {
                        println!("  {l}");
                    }
                }
            }
            ActionCoffre::Etat => {
                let e = coffre::etat(config);
                if json {
                    println!("{e}");
                } else {
                    if compte::connecte(config) {
                        println!("Compte d6soft : {} ({}), {} vote(s) remis", config.coffre.email, config.coffre.api, e["votes"]);
                    } else {
                        println!("Mode local : aucun compte d6soft connecté");
                    }
                    if let Some(o) = e.get("types").and_then(|v| v.as_object()) {
                        for (t, x) in o {
                            println!("  {t} : dernière synchro {}", x.get("maj_lisible").and_then(|v| v.as_str()).unwrap_or("-"));
                        }
                    }
                }
            }
        },
        Commande::Expediteurs { compte, dossier, nombre } => {
            let c = trouver(&compte)?;
            let mut s = imap::Session::ouvrir(&c).await?;
            for (uid, de) in s.expediteurs(&dossier, nombre).await? {
                println!("{uid:>7} {de}");
            }
            s.fermer().await;
        }
        Commande::Dossier { compte, action, nom } => {
            if compte == cache::LOCAL {
                let o = if action == "creer" {
                    travail::Ordre::CreerDossier { compte: compte.clone(), nom: imap::encoder_mutf7(&nom) }
                } else {
                    travail::Ordre::SupprimerDossier { compte: compte.clone(), dossier: imap::encoder_mutf7(&nom), delimiteur: Some("/".into()) }
                };
                ordre(&compte, o).await?;
            } else {
                let c = trouver(&compte)?;
                let mut s = imap::Session::ouvrir(&c).await?;
                let delim = s.dossiers().await?.into_iter().find_map(|d| d.delimiteur);
                if action == "creer" {
                    s.creer_dossier(&nom).await?;
                } else if let Some(refus) = s.supprimer_dossier(&nom, delim.as_deref()).await? {
                    anyhow::bail!(refus);
                }
                s.fermer().await;
            }
            let quoi = if action == "creer" { "créé" } else { "supprimé" };
            if json {
                println!("{}", serde_json::json!({ "ok": true, "dossier": nom, "action": action }));
            } else {
                println!("✓ {nom} {quoi}");
            }
        }
        Commande::Dossiers { compte } => {
            let ds = if compte == cache::LOCAL {
                cache::dossiers_locaux()
            } else {
                let c = trouver(&compte)?;
                let mut s = imap::Session::ouvrir(&c).await?;
                let ds = s.dossiers().await;
                s.fermer().await;
                ds?
            };
            if json {
                let v: Vec<serde_json::Value> = ds
                    .iter()
                    .map(|d| serde_json::json!({ "nom": d.nom, "libelle": imap::decoder_mutf7(&d.nom), "role": d.role, "selectionnable": d.selectionnable }))
                    .collect();
                println!("{}", serde_json::json!({ "compte": compte, "dossiers": v }));
                return Ok(());
            }
            for d in ds {
                println!("{}{} {}", "  ".repeat(d.profondeur()), imap::decoder_mutf7(&d.nom), d.role.unwrap_or(""));
            }
        }
    }
    Ok(())
}

/// Compte rendu d'une écriture sur des messages.
fn fait(json: bool, uids: &[u32], quoi: &str) {
    if json {
        println!("{}", serde_json::json!({ "ok": true, "uids": uids, "fait": quoi }));
    } else {
        println!("✓ {} message(s) — {quoi}", uids.len());
    }
}

/// La corbeille d'un compte (`comptes::corbeille`), sur l'arborescence du serveur.
async fn corbeille(compte: &str) -> Result<String> {
    if compte == cache::LOCAL {
        return Ok(cache::CORBEILLE_LOCALE.into());
    }
    let c = trouver(compte)?;
    let mut s = imap::Session::ouvrir(&c).await?;
    let ds = s.dossiers().await?;
    s.fermer().await;
    let t = comptes::corbeille(&c, Some(&ds));
    t.ok_or_else(|| anyhow::anyhow!("aucune corbeille connue sur {compte} : --definitif pour effacer"))
}

fn trouver(nom: &str) -> Result<comptes::Compte> {
    comptes::charger()?
        .into_iter()
        .find(|c| c.nom == nom)
        .ok_or_else(|| anyhow::Error::new(Inconnu).context(format!("compte inconnu : {nom} (voir `mathis comptes`)")))
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn une_seconde_fenetre_trouve_le_verrou_pris() {
        let chemin = std::env::temp_dir().join(format!("mathis-test-verrou-{}.lock", std::process::id()));
        let premier = poser_verrou(&chemin).unwrap();
        assert!(premier.is_some());
        assert!(poser_verrou(&chemin).unwrap().is_none(), "la seconde instance est refusée");
        drop(premier);
        assert!(poser_verrou(&chemin).unwrap().is_some(), "libéré à la fermeture");
        let _ = std::fs::remove_file(chemin);
    }
}
