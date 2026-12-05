//! Mathis pour Android : la bibliothèque que charge l'APK.
//!
//! Sur le bureau, ce fichier est vide : seul le binaire (`main.rs`) compte.
//! Sur Android, il reprend les modules du binaire : `android.rs` porte l'entrée
//! de l'application, `mobile.rs` l'interface du téléphone (commune avec iOS,
//! qui passe, lui, par le binaire).
#![cfg(target_os = "android")]
// Le téléphone n'utilise qu'une partie du client : le reste compile, sans servir.
#![allow(dead_code, unused_imports, unreachable_code)]

pub const VERSION: &str = include_str!("../VERSION").trim_ascii_end();

mod android;
mod mobile;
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
