#![cfg_attr(
    all(not(debug_assertions), feature = "silent"),
    windows_subsystem = "windows"
)]

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::time::Duration;

use clap::Parser;
use tracing::{error, info, warn};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{fmt, EnvFilter};

use personal_organizer::config::{default_config_path, Config};
use personal_organizer::organizer::Organizer;
use personal_organizer::watcher;

/// Organizador automático e inteligente de la carpeta de Descargas.
#[derive(Debug, Parser)]
#[command(name = "personal-organizer", version, about)]
struct Cli {
    /// Organiza los archivos existentes en la carpeta una sola vez y termina.
    #[arg(long)]
    once: bool,

    /// Simula los movimientos sin modificar ningún archivo en disco.
    #[arg(long)]
    dry_run: bool,

    /// Ruta a un archivo de configuración TOML personalizado.
    #[arg(short, long, value_name = "RUTA")]
    config: Option<PathBuf>,

    /// Sobrescribe temporalmente la carpeta a monitorear/organizar.
    #[arg(short, long, value_name = "RUTA")]
    dir: Option<PathBuf>,

    /// Activa registros detallados (nivel debug), incluyendo archivos ignorados.
    #[arg(short, long)]
    verbose: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    let config_path = match cli.config {
        Some(path) => path,
        None => match default_config_path() {
            Ok(path) => path,
            Err(err) => {
                eprintln!("Error: {err}. Usa --config <ruta> para especificar un archivo.");
                return ExitCode::FAILURE;
            }
        },
    };

    let (config, created_config) = match Config::load_or_create(&config_path) {
        Ok(res) => res,
        Err(err) => {
            eprintln!("Error al cargar la configuración: {err}");
            return ExitCode::FAILURE;
        }
    };

    let log_path = config.resolve_log_file();
    let log_file_error = init_logging(&log_path, cli.verbose);

    if let Some(err) = log_file_error {
        warn!(
            path = %log_path.display(),
            error = %err,
            "No se pudo abrir el archivo de log; se registrará solo en consola"
        );
    }

    if created_config {
        info!(
            path = %config_path.display(),
            "Archivo de configuración creado automáticamente con valores predeterminados"
        );
    } else {
        info!(path = %config_path.display(), "Configuración cargada");
    }

    let watch_dir = match cli.dir {
        Some(dir) => dir,
        None => match config.resolve_watch_dir() {
            Ok(dir) => dir,
            Err(err) => {
                error!("{err}. Especifica `watch_dir` en config.toml o usa --dir <ruta>.");
                return ExitCode::FAILURE;
            }
        },
    };

    if !watch_dir.is_dir() {
        error!(
            path = %watch_dir.display(),
            "La carpeta objetivo no existe o no es un directorio válido"
        );
        return ExitCode::FAILURE;
    }

    let organizer = Organizer::new(watch_dir, &config, cli.dry_run);

    if cli.once {
        info!(
            dir = %organizer.watch_dir().display(),
            dry_run = cli.dry_run,
            "Ejecutando organización única (--once)"
        );
        match organizer.organize_once() {
            Ok(summary) => {
                info!(
                    moved = summary.moved,
                    simulated = summary.simulated,
                    ignored = summary.ignored,
                    skipped = summary.skipped,
                    errors = summary.errors,
                    "Organización finalizada"
                );
                if summary.errors > 0 {
                    ExitCode::FAILURE
                } else {
                    ExitCode::SUCCESS
                }
            }
            Err(err) => {
                error!("Error al leer la carpeta objetivo: {err}");
                ExitCode::FAILURE
            }
        }
    } else {
        let debounce = Duration::from_millis(config.debounce_ms);
        if let Err(err) = watcher::run_watcher(&organizer, debounce) {
            error!("Error fatal en el watcher: {err}");
            return ExitCode::FAILURE;
        }
        ExitCode::SUCCESS
    }
}

/// Configura `tracing` para escribir simultáneamente en consola y en el archivo local de auditoría.
fn init_logging(log_path: &Path, verbose: bool) -> Option<String> {
    let default_level = if verbose { "debug" } else { "info" };
    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));

    let console_layer = fmt::layer()
        .with_target(false)
        .with_ansi(!cfg!(windows))
        .with_writer(std::io::stderr);

    let file_result = open_log_file(log_path);
    match file_result {
        Ok(file) => {
            let file_layer = fmt::layer()
                .with_target(false)
                .with_ansi(false)
                .with_writer(Mutex::new(file));

            tracing_subscriber::registry()
                .with(env_filter)
                .with(console_layer)
                .with(file_layer)
                .init();
            None
        }
        Err(err) => {
            tracing_subscriber::registry()
                .with(env_filter)
                .with(console_layer)
                .init();
            Some(err.to_string())
        }
    }
}

fn open_log_file(log_path: &Path) -> std::io::Result<fs::File> {
    if let Some(parent) = log_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    OpenOptions::new().create(true).append(true).open(log_path)
}
