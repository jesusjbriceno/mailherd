use std::{fs, path::Path};

/// The only operations the window may request.
const COMMANDS: &[&str] = &[
    "overview",
    "detail",
    "simulate_rules",
    "setup_sample",
    "remove_samples",
    "add_gmail",
    "add_imap",
    "add_outlook",
    "cancel_gmail",
    "open_page",
    "start",
    "pause",
    "resume",
    "disconnect",
    "delete_data",
    "quit",
];

fn main() {
    // Shared brand and panel styles keep a single source in the repository.
    let brand = Path::new("ui/brand");
    fs::create_dir_all(brand).expect("brand directory");
    for source in [
        "../../assets/brand/mailherd.css",
        "../../assets/brand/mailherd.svg",
        "../../assets/brand/mailherd-dark.svg",
        "../../assets/brand/argos.svg",
        "../../docs/09-interface/panel.css",
    ] {
        let source = Path::new(source);
        println!("cargo:rerun-if-changed={}", source.display());
        fs::copy(source, brand.join(source.file_name().expect("file name"))).expect("copy asset");
    }
    println!("cargo:rerun-if-changed=ui");
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .expect("tauri build");
}
