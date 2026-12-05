// Ressource Windows : l'icône embarquée dans mathis.exe. Sans elle,
// le raccourci du menu Démarrer et l'exe n'ont pas de logo (retour du 05/12).
// En compilation croisée, embed-resource passe par llvm-rc (llvm de Homebrew).
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=mathis.rc");
        println!("cargo:rerun-if-changed=assets/mathis.ico");
        embed_resource::compile("mathis.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("ressource Windows (icône) non compilée");
    }
}
