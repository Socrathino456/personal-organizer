use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_mini::{new_debouncer, DebounceEventResult, DebouncedEventBatch, Debouncer};
use tracing::{error, info, warn};

use crate::organizer::Organizer;

/// Errores al iniciar o ejecutar el monitor de eventos nativo del sistema operativo.
#[derive(Debug)]
pub enum WatcherError {
    Notify(notify::Error),
}

impl fmt::Display for WatcherError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WatcherError::Notify(err) => {
                write!(f, "error en el monitor de archivos del sistema: {err}")
            }
        }
    }
}

impl std::error::Error for WatcherError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            WatcherError::Notify(err) => Some(err),
        }
    }
}

impl From<notify::Error> for WatcherError {
    fn from(value: notify::Error) -> Self {
        WatcherError::Notify(value)
    }
}

/// Crea e inicializa el debouncer nativo sobre la carpeta configurada en modo no recursivo.
///
/// Usar [`RecursiveMode::NonRecursive`] evita monitorear las subcarpetas de destino
/// (`Documentos/`, `Imagenes/`, etc.), minimizando el consumo de memoria y evitando
/// eventos redundantes al mover archivos.
pub fn start_watcher(
    organizer: &Organizer,
    debounce: Duration,
) -> Result<(Debouncer<RecommendedWatcher>, Receiver<DebounceEventResult>), WatcherError> {
    let (tx, rx) = mpsc::channel();
    let mut debouncer = new_debouncer(debounce, tx)?;
    debouncer
        .watcher()
        .watch(organizer.watch_dir(), RecursiveMode::NonRecursive)?;
    Ok((debouncer, rx))
}

/// Inicia el monitoreo en segundo plano bloqueando pasivamente en los eventos del SO (~0% CPU en reposo).
pub fn run_watcher(organizer: &Organizer, debounce: Duration) -> Result<(), WatcherError> {
    let (_debouncer, rx) = start_watcher(organizer, debounce)?;

    info!(
        dir = %organizer.watch_dir().display(),
        debounce_ms = debounce.as_millis(),
        dry_run = organizer.is_dry_run(),
        "Monitoreo activo mediante eventos nativos del sistema operativo"
    );

    // Bloquea el hilo principal hasta recibir un evento del kernel (sin bucles con polling).
    for result in rx {
        handle_debounced_result(organizer, result);
    }

    Ok(())
}

/// Procesa un lote de eventos ya agrupados por `notify-debouncer-mini`.
pub fn handle_debounced_result(organizer: &Organizer, result: DebounceEventResult) {
    match result {
        Ok(DebouncedEventBatch::Events(events)) => {
            let mut seen = HashSet::with_capacity(events.len());
            for event in events {
                let path: PathBuf = event.path;
                if seen.insert(path.clone()) {
                    organizer.organize_file(&path);
                }
            }
        }
        Ok(DebouncedEventBatch::Rescan) => {
            warn!(
                "El sistema de archivos reportó eventos omitidos; ejecutando rescan de la carpeta"
            );
            if let Err(err) = organizer.organize_once() {
                error!("Error durante el rescan de recuperación: {err}");
            }
        }
        Ok(_) => {}
        Err(err) => {
            error!("Error recibido del watcher del sistema operativo: {err}");
        }
    }
}
