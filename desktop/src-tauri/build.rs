fn main() {
    // editor Authenticode exigido pelo atualizador (vazio = sem exigência); ver updater.rs
    println!("cargo:rerun-if-env-changed=BEZRA_AUTHENTICODE_PUBLISHER");
    tauri_build::build()
}
