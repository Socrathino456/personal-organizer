use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use tracing::{debug, error, info, warn};

use crate::config::Config;
use crate::rules::{
    Classification, IgnoreReason, MatchReason, RuleEngine, COMPANION_TEMP_EXTENSIONS,
};

/// Resumen de una ejecución por lotes (`--once` o rescan).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BatchSummary {
    pub moved: usize,
    pub simulated: usize,
    pub ignored: usize,
    pub skipped: usize,
    pub errors: usize,
}

/// Resultado de procesar un archivo individual.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileAction {
    Moved {
        from: PathBuf,
        to: PathBuf,
        reason: MatchReason,
    },
    Simulated {
        from: PathBuf,
        to: PathBuf,
        reason: MatchReason,
    },
    Ignored(IgnoreReason),
    Skipped,
    Error(String),
}

/// Ejecuta la clasificación y el movimiento seguro de archivos dentro de la carpeta vigilada.
#[derive(Debug, Clone)]
pub struct Organizer {
    watch_dir: PathBuf,
    engine: RuleEngine,
    dry_run: bool,
    retry_attempts: u32,
    retry_delay: Duration,
}

impl Organizer {
    /// Crea un nuevo organizador a partir de la carpeta objetivo y la configuración.
    pub fn new(watch_dir: PathBuf, config: &Config, dry_run: bool) -> Self {
        Self {
            watch_dir,
            engine: RuleEngine::from_config(config),
            dry_run,
            retry_attempts: config.retry_attempts.max(1),
            retry_delay: Duration::from_millis(config.retry_delay_ms),
        }
    }

    /// Carpeta vigilada/organizada.
    pub fn watch_dir(&self) -> &Path {
        &self.watch_dir
    }

    /// Indica si está activo el modo de simulación (`--dry-run`).
    pub fn is_dry_run(&self) -> bool {
        self.dry_run
    }

    /// Organiza todos los archivos regulares presentes directamente en `watch_dir` una sola vez.
    pub fn organize_once(&self) -> io::Result<BatchSummary> {
        let mut entries: Vec<PathBuf> = fs::read_dir(&self.watch_dir)?
            .filter_map(|entry| match entry {
                Ok(e) => Some(e.path()),
                Err(err) => {
                    warn!("No se pudo leer una entrada del directorio: {err}");
                    None
                }
            })
            .collect();

        entries.sort();

        let mut summary = BatchSummary::default();
        for path in entries {
            match self.organize_file(&path) {
                FileAction::Moved { .. } => summary.moved += 1,
                FileAction::Simulated { .. } => summary.simulated += 1,
                FileAction::Ignored(_) => summary.ignored += 1,
                FileAction::Skipped => summary.skipped += 1,
                FileAction::Error(_) => summary.errors += 1,
            }
        }

        Ok(summary)
    }

    /// Clasifica y mueve (o simula mover) un único archivo si pertenece directamente a `watch_dir`.
    pub fn organize_file(&self, path: &Path) -> FileAction {
        if !self.is_direct_child(path) {
            debug!(
                path = %path.display(),
                "Omitido porque no está directamente en la raíz de la carpeta vigilada"
            );
            return FileAction::Skipped;
        }

        let metadata = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                debug!(
                    path = %path.display(),
                    "Archivo ya no existe antes de procesarse; omitido"
                );
                return FileAction::Skipped;
            }
            Err(err) => {
                let msg = format!("no se pudo leer metadatos de '{}': {err}", path.display());
                error!("{msg}");
                return FileAction::Error(msg);
            }
        };

        // Solo mover archivos regulares (ignorar subcarpetas y enlaces simbólicos).
        if !metadata.is_file() {
            debug!(path = %path.display(), "Entrada no es archivo regular; omitida");
            return FileAction::Skipped;
        }

        if self.engine.ignore_hidden() && is_platform_hidden(&metadata) {
            debug!(
                path = %path.display(),
                "Archivo ignorado (atributo oculto del sistema)"
            );
            return FileAction::Ignored(IgnoreReason::HiddenFile);
        }

        // Evita mover marcadores de descarga en progreso (ej. Firefox crea un archivo de 0 bytes
        // junto a `<nombre>.part` y luego reemplaza ese marcador al finalizar la descarga).
        if let Some(companion_ext) = find_active_download_companion(path) {
            debug!(
                path = %path.display(),
                companion = %companion_ext,
                "Archivo ignorado porque existe una descarga temporal activa asociada"
            );
            return FileAction::Ignored(IgnoreReason::ActiveDownloadCompanion(companion_ext));
        }

        if self.engine.ignore_empty_files() && metadata.len() == 0 {
            debug!(
                path = %path.display(),
                "Archivo vacío (0 bytes) ignorado para evitar mover marcadores de descarga"
            );
            return FileAction::Ignored(IgnoreReason::EmptyFile);
        }

        match self.engine.classify(path) {
            Classification::Ignore(reason) => {
                debug!(
                    path = %path.display(),
                    reason = %reason,
                    "Archivo ignorado"
                );
                FileAction::Ignored(reason)
            }
            Classification::Move {
                destination,
                reason,
            } => self.execute_move(path, &destination, reason),
        }
    }

    fn execute_move(&self, src: &Path, relative_dest: &Path, reason: MatchReason) -> FileAction {
        let Some(file_name) = src.file_name() else {
            return FileAction::Skipped;
        };

        let dest_dir = self.watch_dir.join(relative_dest);

        if self.dry_run {
            let target = resolve_unique_destination(&dest_dir, file_name);
            let display_target = target
                .strip_prefix(&self.watch_dir)
                .unwrap_or(&target)
                .display();
            info!(
                "[DRY-RUN] Movería '{}' -> '{}' ({})",
                file_name.to_string_lossy(),
                display_target,
                reason
            );
            return FileAction::Simulated {
                from: src.to_path_buf(),
                to: target,
                reason,
            };
        }

        if let Err(err) = fs::create_dir_all(&dest_dir) {
            let msg = format!(
                "no se pudo crear la carpeta destino '{}': {err}",
                dest_dir.display()
            );
            error!("{msg}");
            return FileAction::Error(msg);
        }

        match move_with_retry(
            src,
            &dest_dir,
            file_name,
            self.retry_attempts,
            self.retry_delay,
        ) {
            Ok(Some(final_target)) => {
                let display_target = final_target
                    .strip_prefix(&self.watch_dir)
                    .unwrap_or(&final_target)
                    .display();
                info!(
                    "Movido '{}' -> '{}' ({})",
                    file_name.to_string_lossy(),
                    display_target,
                    reason
                );
                FileAction::Moved {
                    from: src.to_path_buf(),
                    to: final_target,
                    reason,
                }
            }
            Ok(None) => {
                debug!(
                    path = %src.display(),
                    "Archivo desapareció durante el intento de movimiento; omitido"
                );
                FileAction::Skipped
            }
            Err(err) => {
                let msg = format!(
                    "error al mover '{}' hacia '{}': {err}",
                    src.display(),
                    dest_dir.display()
                );
                error!("{msg}");
                FileAction::Error(msg)
            }
        }
    }

    fn is_direct_child(&self, path: &Path) -> bool {
        let Some(parent) = path.parent() else {
            return false;
        };
        if parent == self.watch_dir {
            return true;
        }
        match (fs::canonicalize(parent), fs::canonicalize(&self.watch_dir)) {
            (Ok(canon_parent), Ok(canon_watch)) => canon_parent == canon_watch,
            _ => false,
        }
    }
}

/// Resuelve una ruta destino única sin sobrescribir archivos existentes.
/// Si `archivo.pdf` ya existe, prueba `archivo (1).pdf`, `archivo (2).pdf`, etc.
pub fn resolve_unique_destination(dest_dir: &Path, file_name: &OsStr) -> PathBuf {
    let initial = dest_dir.join(file_name);
    if !initial.exists() {
        return initial;
    }

    let (stem, extension) = split_stem_and_extension(file_name);
    let mut counter: u64 = 1;
    loop {
        let mut candidate_name = OsString::with_capacity(file_name.len() + 16);
        candidate_name.push(&stem);
        candidate_name.push(format!(" ({counter})"));
        if let Some(ref ext) = extension {
            candidate_name.push(".");
            candidate_name.push(ext);
        }

        let candidate = dest_dir.join(&candidate_name);
        if !candidate.exists() {
            return candidate;
        }
        counter += 1;
    }
}

fn split_stem_and_extension(file_name: &OsStr) -> (OsString, Option<OsString>) {
    let path = Path::new(file_name);
    match (path.file_stem(), path.extension()) {
        (Some(stem), Some(ext)) => (stem.to_os_string(), Some(ext.to_os_string())),
        _ => (file_name.to_os_string(), None),
    }
}

/// Intenta mover `src` hacia `dest_dir/file_name` con reintentos y backoff exponencial
/// cuando el archivo está bloqueado por otro proceso (ej. navegador).
/// Devuelve `Ok(None)` si el archivo origen dejó de existir antes de moverse.
fn move_with_retry(
    src: &Path,
    dest_dir: &Path,
    file_name: &OsStr,
    retry_attempts: u32,
    base_delay: Duration,
) -> io::Result<Option<PathBuf>> {
    const MAX_COLLISION_RETRIES: u32 = 16;

    let mut lock_attempt: u32 = 0;
    let mut collision_retries: u32 = 0;

    loop {
        let target = resolve_unique_destination(dest_dir, file_name);
        match move_file_no_overwrite(src, &target) {
            Ok(()) => return Ok(Some(target)),
            Err(err) if err.kind() == io::ErrorKind::NotFound && !src.exists() => {
                return Ok(None);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                collision_retries += 1;
                if collision_retries >= MAX_COLLISION_RETRIES {
                    return Err(err);
                }
                continue;
            }
            Err(err) if is_retryable_lock_error(&err) => {
                lock_attempt += 1;
                if lock_attempt >= retry_attempts {
                    return Err(err);
                }
                let multiplier = 1u32.checked_shl(lock_attempt - 1).unwrap_or(u32::MAX);
                let backoff = base_delay.saturating_mul(multiplier);
                warn!(
                    path = %src.display(),
                    attempt = lock_attempt,
                    max_attempts = retry_attempts,
                    wait_ms = backoff.as_millis(),
                    error = %err,
                    "Archivo en uso o bloqueado; reintentando tras backoff"
                );
                thread::sleep(backoff);
            }
            Err(err) => return Err(err),
        }
    }
}

/// Mueve un archivo sin sobrescribir jamás `dst`, con fallback seguro entre particiones.
pub fn move_file_no_overwrite(src: &Path, dst: &Path) -> io::Result<()> {
    if dst.exists() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("el destino '{}' ya existe", dst.display()),
        ));
    }

    #[cfg(unix)]
    {
        // En Unix, hard_link falla de forma atómica con AlreadyExists si `dst` aparece en paralelo.
        match fs::hard_link(src, dst) {
            Ok(()) => {
                if let Err(err) = fs::remove_file(src) {
                    let _ = fs::remove_file(dst);
                    return Err(err);
                }
                return Ok(());
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => return Err(err),
            Err(err) if is_cross_device_error(&err) => {
                return copy_and_remove_no_overwrite(src, dst);
            }
            Err(_) => {
                // Algunos sistemas de archivos (FAT32, exFAT, FUSE) no soportan hard links:
                // continuamos con `fs::rename` + fallback entre particiones.
            }
        }
    }

    if dst.exists() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("el destino '{}' ya existe", dst.display()),
        ));
    }

    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(err) if is_cross_device_error(&err) => copy_and_remove_no_overwrite(src, dst),
        Err(err) => Err(err),
    }
}

/// Fallback seguro para mover archivos entre discos o volúmenes distintos:
/// crea el destino de forma exclusiva (`create_new`), copia los datos, sincroniza
/// y elimina el origen. Si falla en medio, limpia el archivo parcial.
pub fn copy_and_remove_no_overwrite(src: &Path, dst: &Path) -> io::Result<()> {
    let mut reader = File::open(src)?;
    let mut writer = OpenOptions::new().write(true).create_new(true).open(dst)?;

    let copy_result = io::copy(&mut reader, &mut writer).and_then(|_| writer.sync_all());
    drop(writer);
    drop(reader);

    if let Err(err) = copy_result {
        let _ = fs::remove_file(dst);
        return Err(err);
    }

    if let Err(err) = fs::remove_file(src) {
        let _ = fs::remove_file(dst);
        return Err(err);
    }

    Ok(())
}

fn is_cross_device_error(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::CrossesDevices {
        return true;
    }
    #[cfg(unix)]
    if err.raw_os_error() == Some(18) {
        // EXDEV
        return true;
    }
    #[cfg(windows)]
    if err.raw_os_error() == Some(17) {
        // ERROR_NOT_SAME_DEVICE
        return true;
    }
    false
}

fn is_retryable_lock_error(err: &io::Error) -> bool {
    if matches!(
        err.kind(),
        io::ErrorKind::PermissionDenied
            | io::ErrorKind::WouldBlock
            | io::ErrorKind::Interrupted
            | io::ErrorKind::ResourceBusy
    ) {
        return true;
    }
    #[cfg(unix)]
    if matches!(err.raw_os_error(), Some(16)) {
        // EBUSY
        return true;
    }
    #[cfg(windows)]
    if matches!(err.raw_os_error(), Some(5 | 32 | 33)) {
        // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION
        return true;
    }
    false
}

/// Comprueba si junto a `path` existe un archivo temporal asociado de descarga activa
/// (por ejemplo `blender.msi` junto a `blender.msi.part`).
fn find_active_download_companion(path: &Path) -> Option<String> {
    for ext in COMPANION_TEMP_EXTENSIONS {
        let mut candidate = path.as_os_str().to_os_string();
        candidate.push(".");
        candidate.push(ext);
        if Path::new(&candidate).exists() {
            return Some((*ext).to_string());
        }
    }
    None
}

#[cfg(windows)]
fn is_platform_hidden(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    (metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN) != 0
}

#[cfg(not(windows))]
fn is_platform_hidden(_metadata: &fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn resolves_collisions_with_numbered_suffixes() {
        let dir = tempdir().unwrap();
        let dest = dir.path();

        let first = resolve_unique_destination(dest, OsStr::new("archivo.pdf"));
        assert_eq!(first, dest.join("archivo.pdf"));
        fs::write(&first, b"v0").unwrap();

        let second = resolve_unique_destination(dest, OsStr::new("archivo.pdf"));
        assert_eq!(second, dest.join("archivo (1).pdf"));
        fs::write(&second, b"v1").unwrap();

        let third = resolve_unique_destination(dest, OsStr::new("archivo.pdf"));
        assert_eq!(third, dest.join("archivo (2).pdf"));
    }

    #[test]
    fn resolves_collisions_without_extension() {
        let dir = tempdir().unwrap();
        let dest = dir.path();

        let first = dest.join("README");
        fs::write(&first, b"v0").unwrap();

        let second = resolve_unique_destination(dest, OsStr::new("README"));
        assert_eq!(second, dest.join("README (1)"));
    }

    #[test]
    fn copy_and_remove_fallback_preserves_content_and_prevents_overwrite() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("origen.txt");
        let dst = dir.path().join("destino.txt");
        fs::write(&src, b"contenido importante").unwrap();

        copy_and_remove_no_overwrite(&src, &dst).unwrap();
        assert!(!src.exists());
        assert_eq!(fs::read(&dst).unwrap(), b"contenido importante");

        // No debe sobrescribir un archivo existente.
        let src2 = dir.path().join("origen2.txt");
        fs::write(&src2, b"nuevo").unwrap();
        let err = copy_and_remove_no_overwrite(&src2, &dst).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert!(src2.exists());
        assert_eq!(fs::read(&dst).unwrap(), b"contenido importante");
    }

    #[test]
    fn dry_run_does_not_modify_filesystem() {
        let dir = tempdir().unwrap();
        let sample = dir.path().join("factura_enero.pdf");
        fs::write(&sample, b"pdf").unwrap();

        let organizer = Organizer::new(dir.path().to_path_buf(), &Config::default(), true);
        let summary = organizer.organize_once().unwrap();

        assert_eq!(summary.simulated, 1);
        assert_eq!(summary.moved, 0);
        assert!(sample.exists());
        assert!(!dir.path().join("Documentos").exists());
    }
}
