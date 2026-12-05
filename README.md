# Mathis

*[English version](README.en.md)*

Mathis est le client mail de bureau de [D6SOFT](https://d6soft.fr). C'est un binaire Rust unique, avec une interface [egui](https://github.com/emilk/egui), pour Linux, Windows et macOS. Il lit, trie, protège et envoie le courrier de toutes vos boîtes, sans compte à créer ni serveur intermédiaire.

**Télécharger** (AppImage, installeur Windows .exe, dmg notarisé) et **voir les nouveautés** : [mathis.d6soft.fr](https://mathis.d6soft.fr). Historique détaillé : [CHANGELOG.md](CHANGELOG.md).

![Mathis](docs/fenetre.png)

## Fonctions

- **Toutes vos boîtes dans une seule fenêtre** : comptes groupés par domaine, non-lus et quota d'un coup d'œil. IMAP et SMTP sont natifs, avec IDLE pour le temps réel.
- **Sécurité à la lecture** : les liens sont contrôlés avant ouverture, les traceurs bloqués, les images affichées à la demande, et la provenance est analysée (SPF, DKIM, DMARC).
- **Sécurité à l'envoi** : alerte sur les pièces dangereuses, les liens qui pistent le clic et une réponse détournée par un Reply-To. Confirmation avant d'écrire à plusieurs destinataires visibles.
- **Tri et spam** : règles de tri locales, import des filtres Thunderbird, liste de spammeurs, désabonnement en un clic, signalement aux contacts abuse.
- **Rédaction** : HTML ou texte, images collées dans le corps, envoi différé, brouillons enregistrés automatiquement.
- **Lora**, l'assistante IA : elle nettoie, propose des règles, résume, repère les mails qui attendent une réponse. Elle tourne avec **votre** moteur (une clé API au format OpenAI ou Claude Code installé sur le poste), et rien ne s'applique sans votre accord.
- **Ligne de commande** complète, avec une sortie JSON pour les scripts.
- **Autonome** : comptes, règles, spam et cache restent sur le poste. Les mots de passe sont lus au trousseau du système et ne sont jamais écrits dans un fichier.

![Règles de tri](docs/regles.png)

## Prérequis

| Système | À l'exécution | Pour compiler |
|---|---|---|
| Linux | `secret-tool` (paquet libsecret) et un trousseau Secret Service (GNOME Keyring, KWallet) ; `xdg-desktop-portal` pour la fenêtre « Enregistrer sous » ; OpenGL | Rust stable, un compilateur C (pour `ring`) |
| Windows | Gestionnaire d'identification Windows | Rust stable (MSVC), ou `cargo xwin` depuis Linux ou macOS |
| macOS 11+ | Trousseau macOS | Rust stable, Xcode Command Line Tools |

## Compiler

```bash
cargo build --release        # binaire : target/release/mathis
cargo test
```

- **Windows depuis Linux ou macOS** : `cargo xwin build --release --target x86_64-pc-windows-msvc` ([cargo-xwin](https://github.com/rust-cross/cargo-xwin)).
- **macOS universel** : compiler `aarch64-apple-darwin` et `x86_64-apple-darwin`, puis les assembler par `lipo`.

Les versions mobiles allégées (Android, iOS) partagent ce code (`src/mobile.rs`, `android/`), mais leur empaquetage n'est pas publié ici.

## Utiliser

`mathis` ouvre la fenêtre : les comptes s'ajoutent dans **Paramètres › Comptes**, et les serveurs d'un domaine sont détectés automatiquement.

La ligne de commande fonctionne sans fenêtre (`mathis --help`). `--json` donne une sortie pour les applications. Codes de sortie : `0` fait, `1` erreur serveur ou réseau, `2` usage, `3` introuvable.

| Commande | Rôle |
|---|---|
| `mathis comptes [--verifier]` | Comptes, et contrôle de la commande du mot de passe de chacun |
| `mathis liste <compte> [--dossier X] [-n N]` | Derniers messages, sans rien marquer lu |
| `mathis lire <compte> <uid> [--brut]` | Un message en texte, ou le `.eml` |
| `mathis envoyer <compte> --a … --sujet … --corps …` | Envoi SMTP et copie dans Envoyés |
| `mathis chercher "<mots>"` | Recherche plein texte dans le cache, tous dossiers |
| `mathis regles liste \| ajouter \| importer` | Règles de tri, import Thunderbird |
| `mathis spam liste \| decider` | Liste de spammeurs |
| `mathis abus <compte> <uid>… [--envoyer]` | Contacts abuse d'une arnaque |

Fichiers : `~/.config/mathis/` (`mathis.toml`, `comptes.toml`, `regles.json`), cache Maildir dans `~/.local/share/mathis/`.

Le compte D6SOFT (coffre partagé entre postes, score de spam communautaire) est facultatif. Il n'est actif que si l'API est fournie au build (`MATHIS_API_D6SOFT`) ou réglée dans `[coffre] api`.

## Licence

GNU GPL v3 ou ultérieure, voir [LICENSE](LICENSE). © D6SOFT.
