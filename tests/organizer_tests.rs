use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use tempfile::tempdir;

use personal_organizer::config::{Config, KeywordRule};
use personal_organizer::organizer::{FileAction, Organizer};
use personal_organizer::rules::{Classification, IgnoreReason, MatchReason, RuleEngine};
use personal_organizer::watcher::{handle_debounced_result, start_watcher};

#[test]
fn organizes_all_categories_and_prioritizes_keywords() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let files = [
        (
            "Factura_Enero_2026.pdf",
            "Documentos/Finanzas/Factura_Enero_2026.pdf",
        ),
        (
            "BOLETA-supermercado.JPG",
            "Documentos/Finanzas/BOLETA-supermercado.JPG",
        ),
        ("recibo_agua.png", "Documentos/Finanzas/recibo_agua.png"),
        ("manual.pdf", "Documentos/manual.pdf"),
        ("foto.webp", "Imagenes/foto.webp"),
        ("pelicula.mkv", "Videos/pelicula.mkv"),
        ("cancion.flac", "Audio/cancion.flac"),
        ("backup.tar.gz", "Comprimidos/backup.tar.gz"),
        ("instalador.AppImage", "Instaladores/instalador.AppImage"),
        ("script.rs", "Codigo/script.rs"),
        ("desconocido.qwert", "Otros/desconocido.qwert"),
    ];

    for (name, _) in &files {
        fs::write(root.join(name), format!("datos de {name}")).unwrap();
    }

    // Subcarpeta existente no debe moverse ni modificarse.
    let existing_subdir = root.join("MiCarpetaExistente");
    fs::create_dir(&existing_subdir).unwrap();
    fs::write(existing_subdir.join("interno.pdf"), b"no tocar").unwrap();

    let organizer = Organizer::new(root.to_path_buf(), &Config::default(), false);
    let summary = organizer.organize_once().unwrap();

    assert_eq!(summary.moved, files.len());
    assert_eq!(summary.errors, 0);
    assert_eq!(summary.skipped, 1); // MiCarpetaExistente

    for (name, expected_rel) in &files {
        assert!(!root.join(name).exists(), "{name} debió moverse");
        let dest = root.join(expected_rel);
        assert!(dest.exists(), "debió existir {}", dest.display());
        assert_eq!(
            fs::read_to_string(&dest).unwrap(),
            format!("datos de {name}")
        );
    }

    assert!(existing_subdir.join("interno.pdf").exists());
}

#[test]
fn handles_multiple_name_collisions_without_overwriting() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let docs = root.join("Documentos");
    fs::create_dir_all(&docs).unwrap();

    // Ya existen `archivo.pdf` y `archivo (1).pdf` en destino.
    fs::write(docs.join("archivo.pdf"), b"version original").unwrap();
    fs::write(docs.join("archivo (1).pdf"), b"version uno").unwrap();

    // Llega un nuevo `archivo.pdf` a Descargas.
    let incoming = root.join("archivo.pdf");
    fs::write(&incoming, b"version dos").unwrap();

    let organizer = Organizer::new(root.to_path_buf(), &Config::default(), false);
    let action = organizer.organize_file(&incoming);

    assert!(matches!(
        action,
        FileAction::Moved { ref to, .. } if to == &docs.join("archivo (2).pdf")
    ));

    // Confirmar cero sobrescrituras.
    assert!(!incoming.exists());
    assert_eq!(
        fs::read(docs.join("archivo.pdf")).unwrap(),
        b"version original"
    );
    assert_eq!(
        fs::read(docs.join("archivo (1).pdf")).unwrap(),
        b"version uno"
    );
    assert_eq!(
        fs::read(docs.join("archivo (2).pdf")).unwrap(),
        b"version dos"
    );
}

#[test]
fn ignores_temporary_downloads_hidden_files_and_custom_ignore_list() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let ignored_files = [
        "descarga.iso.crdownload",
        "pelicula.mp4.part",
        "temporal.tmp",
        "safari_file.download",
        "opera_file.opdownload",
        ".archivo_oculto.pdf",
        "desktop.ini",
        "Thumbs.db",
        "mi_secreto_no_mover.txt",
    ];

    for name in &ignored_files {
        fs::write(root.join(name), b"temporal").unwrap();
    }

    let mut cfg = Config::default();
    cfg.ignore_patterns.push("*no_mover*".to_string());

    let organizer = Organizer::new(root.to_path_buf(), &cfg, false);
    let summary = organizer.organize_once().unwrap();

    assert_eq!(summary.moved, 0);
    assert_eq!(summary.errors, 0);
    assert_eq!(summary.ignored, ignored_files.len());

    for name in &ignored_files {
        assert!(
            root.join(name).exists(),
            "{name} debió permanecer intacto en la carpeta raíz"
        );
    }
}

#[test]
fn custom_keyword_rule_priority_order_is_respected() {
    let cfg = Config {
        keyword_rules: vec![
            KeywordRule {
                destination: "PrioridadAlta".to_string(),
                keywords: vec!["urgente".to_string()],
            },
            KeywordRule {
                destination: "PrioridadBaja".to_string(),
                keywords: vec!["factura".to_string()],
            },
        ],
        ..Config::default()
    };

    let engine = RuleEngine::from_config(&cfg);
    assert_eq!(
        engine.classify(std::path::Path::new("URGENTE_factura_01.pdf")),
        Classification::Move {
            destination: PathBuf::from("PrioridadAlta"),
            reason: MatchReason::Keyword("urgente".to_string()),
        }
    );
}

#[test]
fn watcher_moves_newly_created_file_and_ignores_temp_file() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();

    let cfg = Config {
        debounce_ms: 150,
        retry_delay_ms: 50,
        ..Config::default()
    };

    let organizer = Organizer::new(root.clone(), &cfg, false);
    let (_debouncer, rx) = start_watcher(&organizer, Duration::from_millis(cfg.debounce_ms))
        .expect("el watcher nativo debe iniciar correctamente");

    // Crear un archivo temporal (debe ignorarse) y un archivo válido (debe moverse).
    let temp_download = root.join("video.mp4.crdownload");
    let invoice_file = root.join("Factura_Test_Watcher.pdf");
    fs::write(&temp_download, b"en progreso").unwrap();
    fs::write(&invoice_file, b"pdf listo").unwrap();

    let expected_dest = root.join("Documentos/Finanzas/Factura_Test_Watcher.pdf");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);

    while !expected_dest.exists() && std::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if let Ok(event) = rx.recv_timeout(remaining) {
            handle_debounced_result(&organizer, event);
        }
    }

    assert!(
        expected_dest.exists(),
        "el watcher debió mover la factura a {}",
        expected_dest.display()
    );
    assert!(!invoice_file.exists());
    assert!(
        temp_download.exists(),
        "el archivo .crdownload debe permanecer sin moverse"
    );
}

#[test]
fn cli_once_and_dry_run_creates_default_config_and_log() {
    let dir = tempdir().unwrap();
    let watch_dir = dir.path().join("descargas");
    fs::create_dir_all(&watch_dir).unwrap();

    let config_path = dir.path().join("custom_config.toml");
    let sample = watch_dir.join("imagen_prueba.png");
    fs::write(&sample, b"png").unwrap();

    let bin = env!("CARGO_BIN_EXE_personal-organizer");

    // 1. Primera ejecución en dry-run: debe crear config.toml pero NO mover el archivo.
    let dry_output = std::process::Command::new(bin)
        .args([
            "--once",
            "--dry-run",
            "--config",
            config_path.to_str().unwrap(),
            "--dir",
            watch_dir.to_str().unwrap(),
        ])
        .output()
        .expect("falló al ejecutar el binario");

    assert!(
        dry_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&dry_output.stderr)
    );
    assert!(
        config_path.exists(),
        "debió generar config.toml automáticamente"
    );
    assert!(sample.exists(), "--dry-run no debe mover archivos");

    // 2. Ejecución real con --once: debe mover el archivo a Imagenes/.
    let real_output = std::process::Command::new(bin)
        .args([
            "--once",
            "--config",
            config_path.to_str().unwrap(),
            "--dir",
            watch_dir.to_str().unwrap(),
        ])
        .output()
        .expect("falló al ejecutar el binario");

    assert!(
        real_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&real_output.stderr)
    );
    assert!(!sample.exists());
    assert!(watch_dir.join("Imagenes/imagen_prueba.png").exists());
}

#[test]
fn ignore_reason_distinguishes_builtin_temp_even_if_removed_from_config() {
    let mut cfg = Config::default();
    cfg.ignore_patterns.clear();
    let engine = RuleEngine::from_config(&cfg);

    assert_eq!(
        engine.classify(std::path::Path::new("archivo.crdownload")),
        Classification::Ignore(IgnoreReason::TemporaryDownload("crdownload".to_string()))
    );
}

#[test]
fn ignores_zero_byte_browser_placeholder_and_moves_only_once_when_complete() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let organizer = Organizer::new(root.to_path_buf(), &Config::default(), false);

    // Simula Firefox/navegador: primero crea el marcador de 0 bytes y el archivo `.part`.
    let installer = root.join("blender-5.3.1-windows-x64.msi");
    let part_file = root.join("blender-5.3.1-windows-x64.msi.part");
    fs::write(&installer, b"").unwrap();
    fs::write(&part_file, b"descargando...").unwrap();

    // Mientras exista el `.part`, el archivo destino NO debe moverse.
    assert_eq!(
        organizer.organize_file(&installer),
        FileAction::Ignored(IgnoreReason::ActiveDownloadCompanion("part".to_string()))
    );
    assert!(installer.exists());
    assert!(!root.join("Instaladores").exists());

    // Incluso sin `.part` con el mismo nombre, un marcador de 0 bytes NO debe moverse.
    fs::remove_file(&part_file).unwrap();
    assert_eq!(
        organizer.organize_file(&installer),
        FileAction::Ignored(IgnoreReason::EmptyFile)
    );
    assert!(installer.exists());
    assert!(!root.join("Instaladores").exists());

    // Cuando termina la descarga y el archivo recibe su contenido real, se mueve UNA sola vez
    // con su nombre original (sin duplicado `(1)`).
    fs::write(&installer, b"contenido real del instalador msi").unwrap();
    let action = organizer.organize_file(&installer);
    assert!(matches!(
        action,
        FileAction::Moved { ref to, .. }
            if to == &root.join("Instaladores/blender-5.3.1-windows-x64.msi")
    ));
    assert!(!root
        .join("Instaladores/blender-5.3.1-windows-x64 (1).msi")
        .exists());
}

#[test]
fn ignores_non_empty_file_while_companion_part_file_exists() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let organizer = Organizer::new(root.to_path_buf(), &Config::default(), false);

    let video = root.join("clip_largo.mp4");
    let part = root.join("clip_largo.mp4.part");
    fs::write(&video, b"cabecera parcial").unwrap();
    fs::write(&part, b"bloques descargando").unwrap();

    assert_eq!(
        organizer.organize_file(&video),
        FileAction::Ignored(IgnoreReason::ActiveDownloadCompanion("part".to_string()))
    );
    assert!(video.exists());

    // Al finalizar la descarga y borrarse el `.part`, el video se mueve limpio.
    fs::remove_file(&part).unwrap();
    let action = organizer.organize_file(&video);
    assert!(matches!(
        action,
        FileAction::Moved { ref to, .. } if to == &root.join("Videos/clip_largo.mp4")
    ));
}
