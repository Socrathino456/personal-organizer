use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use directories::{ProjectDirs, UserDirs};
use serde::{Deserialize, Serialize};

/// Nombre de la aplicación usado para construir las rutas estándar del sistema.
pub const APP_NAME: &str = "personal-organizer";

/// Plantilla comentada que se genera automáticamente cuando no existe `config.toml`.
pub const DEFAULT_CONFIG_TOML: &str = r#"# Configuración de personal-organizer
#
# Si `watch_dir` no se especifica (o está comentado), se detecta automáticamente
# la carpeta de Descargas del usuario en Windows y Linux.
# watch_dir = "/ruta/personalizada/Descargas"
#
# Ruta opcional para el archivo de registro de actividad.
# Si no se especifica, se guarda en el directorio de datos de la aplicación.
# log_file = "/ruta/personalizada/personal-organizer.log"

# Tiempo de espera (ms) para agrupar eventos repetidos del sistema de archivos.
debounce_ms = 1500

# Número de reintentos y retraso base (ms) con backoff exponencial si un archivo está bloqueado.
retry_attempts = 3
retry_delay_ms = 500

# Categoría de destino para archivos que no coincidan con ninguna regla.
default_category = "Otros"

# Ignorar archivos ocultos (que comienzan con '.' o atributo oculto en Windows).
ignore_hidden = true

# Ignorar archivos vacíos (0 bytes), típicos marcadores temporales que crean navegadores
# como Firefox o gestores de descarga antes de terminar de escribir el archivo real.
ignore_empty_files = true

# Patrones de archivos a ignorar (insensible a mayúsculas, soporta '*' y '?').
# Nota: Las extensiones temporales (.crdownload, .part, .tmp, .download, .opdownload)
# siempre se ignoran automáticamente por seguridad.
ignore_patterns = [
    "*.crdownload",
    "*.part",
    "*.tmp",
    "*.download",
    "*.opdownload",
    "*.!qB",
    "*.aria2",
    "*.fdmdownload",
    "*.ytdl",
    "desktop.ini",
    "Thumbs.db",
    ".DS_Store",
]

# Reglas prioritarias por palabras clave en el nombre del archivo (insensible a mayúsculas).
# Se evalúan en orden y tienen prioridad sobre las reglas por extensión.
[[keyword_rules]]
destination = "Documentos/Finanzas"
keywords = ["factura", "boleta", "recibo", "comprobante", "invoice", "receipt"]

[[keyword_rules]]
destination = "Documentos/Trabajo"
keywords = ["curriculum", "contrato", "informe", "reporte"]

[[keyword_rules]]
destination = "Imagenes/Capturas"
keywords = ["screenshot", "captura", "screen shot"]

# Categorías por extensión de archivo (sin punto inicial, insensible a mayúsculas).
[categories]
Documentos = ["pdf", "doc", "docx", "docm", "xls", "xlsx", "xlsm", "ppt", "pptx", "pptm", "odt", "ods", "odp", "txt", "rtf", "csv", "md", "epub"]
Imagenes = ["jpg", "jpeg", "png", "gif", "webp", "svg", "bmp", "ico", "tiff", "tif", "heic", "avif", "raw", "psd"]
Videos = ["mp4", "mkv", "avi", "mov", "wmv", "flv", "webm", "m4v", "mpeg", "mpg", "3gp"]
Audio = ["mp3", "wav", "flac", "aac", "ogg", "m4a", "wma", "opus", "mid", "midi"]
Comprimidos = ["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "zst", "tgz", "tbz2"]
Instaladores = ["exe", "msi", "deb", "rpm", "appimage", "dmg", "pkg", "apk", "iso", "flatpak", "snap"]
Codigo = ["rs", "py", "js", "ts", "jsx", "tsx", "html", "htm", "css", "scss", "json", "yaml", "yml", "toml", "xml", "sql", "sh", "bash", "ps1", "bat", "c", "cpp", "h", "hpp", "java", "go", "rb", "php", "cs", "kt", "swift"]
Otros = []
"#;

/// Errores relacionados con la carga, creación o validación de la configuración.
#[derive(Debug)]
pub enum ConfigError {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    Validation(String),
    MissingSystemDir(&'static str),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Io { path, source } => {
                write!(f, "error de E/S en '{}': {}", path.display(), source)
            }
            ConfigError::Parse { path, source } => {
                write!(
                    f,
                    "error al analizar TOML en '{}': {}",
                    path.display(),
                    source
                )
            }
            ConfigError::Validation(msg) => write!(f, "configuración inválida: {msg}"),
            ConfigError::MissingSystemDir(kind) => {
                write!(f, "no se pudo detectar el directorio del sistema ({kind})")
            }
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConfigError::Io { source, .. } => Some(source),
            ConfigError::Parse { source, .. } => Some(source),
            ConfigError::Validation(_) | ConfigError::MissingSystemDir(_) => None,
        }
    }
}

/// Regla de clasificación prioritaria basada en palabras clave del nombre de archivo.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeywordRule {
    /// Subcarpeta destino relativa a la carpeta vigilada (ej. `"Documentos/Finanzas"`).
    pub destination: String,
    /// Palabras clave a buscar (insensible a mayúsculas/minúsculas).
    pub keywords: Vec<String>,
}

/// Configuración principal de `personal-organizer`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Config {
    /// Carpeta a organizar. Si es `None`, se detecta la carpeta de Descargas del sistema.
    pub watch_dir: Option<PathBuf>,
    /// Ruta del archivo de log. Si es `None`, se usa la ruta por defecto de la aplicación.
    pub log_file: Option<PathBuf>,
    /// Tiempo de debounce en milisegundos para agrupar eventos del sistema de archivos.
    pub debounce_ms: u64,
    /// Cantidad máxima de intentos al mover un archivo bloqueado.
    pub retry_attempts: u32,
    /// Espera base en milisegundos para el backoff exponencial entre reintentos.
    pub retry_delay_ms: u64,
    /// Subcarpeta destino cuando no coincide ninguna palabra clave ni extensión.
    pub default_category: String,
    /// Si es `true`, ignora archivos ocultos.
    pub ignore_hidden: bool,
    /// Si es `true`, ignora archivos vacíos (0 bytes) para evitar mover marcadores de descarga.
    pub ignore_empty_files: bool,
    /// Patrones de nombres de archivo a ignorar (soporta `*` y `?`).
    pub ignore_patterns: Vec<String>,
    /// Reglas prioritarias por palabra clave en el nombre del archivo.
    pub keyword_rules: Vec<KeywordRule>,
    /// Mapa de categoría destino -> lista de extensiones (sin punto).
    pub categories: BTreeMap<String, Vec<String>>,
}

impl Default for Config {
    fn default() -> Self {
        let mut categories = BTreeMap::new();
        categories.insert(
            "Documentos".to_string(),
            vec![
                "pdf", "doc", "docx", "docm", "xls", "xlsx", "xlsm", "ppt", "pptx", "pptm", "odt",
                "ods", "odp", "txt", "rtf", "csv", "md", "epub",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        );
        categories.insert(
            "Imagenes".to_string(),
            vec![
                "jpg", "jpeg", "png", "gif", "webp", "svg", "bmp", "ico", "tiff", "tif", "heic",
                "avif", "raw", "psd",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        );
        categories.insert(
            "Videos".to_string(),
            vec![
                "mp4", "mkv", "avi", "mov", "wmv", "flv", "webm", "m4v", "mpeg", "mpg", "3gp",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        );
        categories.insert(
            "Audio".to_string(),
            vec![
                "mp3", "wav", "flac", "aac", "ogg", "m4a", "wma", "opus", "mid", "midi",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        );
        categories.insert(
            "Comprimidos".to_string(),
            vec![
                "zip", "rar", "7z", "tar", "gz", "bz2", "xz", "zst", "tgz", "tbz2",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        );
        categories.insert(
            "Instaladores".to_string(),
            vec![
                "exe", "msi", "deb", "rpm", "appimage", "dmg", "pkg", "apk", "iso", "flatpak",
                "snap",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        );
        categories.insert(
            "Codigo".to_string(),
            vec![
                "rs", "py", "js", "ts", "jsx", "tsx", "html", "htm", "css", "scss", "json", "yaml",
                "yml", "toml", "xml", "sql", "sh", "bash", "ps1", "bat", "c", "cpp", "h", "hpp",
                "java", "go", "rb", "php", "cs", "kt", "swift",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        );
        categories.insert("Otros".to_string(), Vec::new());

        Self {
            watch_dir: None,
            log_file: None,
            debounce_ms: 1500,
            retry_attempts: 3,
            retry_delay_ms: 500,
            default_category: "Otros".to_string(),
            ignore_hidden: true,
            ignore_empty_files: true,
            ignore_patterns: vec![
                "*.crdownload",
                "*.part",
                "*.tmp",
                "*.download",
                "*.opdownload",
                "*.!qB",
                "*.aria2",
                "*.fdmdownload",
                "*.ytdl",
                "desktop.ini",
                "Thumbs.db",
                ".DS_Store",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            keyword_rules: vec![
                KeywordRule {
                    destination: "Documentos/Finanzas".to_string(),
                    keywords: vec![
                        "factura",
                        "boleta",
                        "recibo",
                        "comprobante",
                        "invoice",
                        "receipt",
                    ]
                    .into_iter()
                    .map(String::from)
                    .collect(),
                },
                KeywordRule {
                    destination: "Documentos/Trabajo".to_string(),
                    keywords: vec!["curriculum", "contrato", "informe", "reporte"]
                        .into_iter()
                        .map(String::from)
                        .collect(),
                },
                KeywordRule {
                    destination: "Imagenes/Capturas".to_string(),
                    keywords: vec!["screenshot", "captura", "screen shot"]
                        .into_iter()
                        .map(String::from)
                        .collect(),
                },
            ],
            categories,
        }
    }
}

impl Config {
    /// Carga la configuración desde `path`. Si el archivo no existe, lo crea con la
    /// configuración predeterminada y devuelve `(config, true)`.
    pub fn load_or_create(path: &Path) -> Result<(Self, bool), ConfigError> {
        let mut created = false;

        if !path.exists() {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|source| ConfigError::Io {
                        path: parent.to_path_buf(),
                        source,
                    })?;
                }
            }
            fs::write(path, DEFAULT_CONFIG_TOML).map_err(|source| ConfigError::Io {
                path: path.to_path_buf(),
                source,
            })?;
            created = true;
        }

        let content = fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;

        let config: Config = toml::from_str(&content).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })?;

        config.validate()?;
        Ok((config, created))
    }

    /// Valida los parámetros y rutas relativas de destino para evitar configuraciones inseguras.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.debounce_ms == 0 {
            return Err(ConfigError::Validation(
                "`debounce_ms` debe ser mayor que 0".to_string(),
            ));
        }
        if self.retry_attempts == 0 {
            return Err(ConfigError::Validation(
                "`retry_attempts` debe ser al menos 1".to_string(),
            ));
        }
        if !is_safe_relative_destination(&self.default_category) {
            return Err(ConfigError::Validation(format!(
                "`default_category` debe ser una ruta relativa segura: '{}'",
                self.default_category
            )));
        }

        for (index, rule) in self.keyword_rules.iter().enumerate() {
            if !is_safe_relative_destination(&rule.destination) {
                return Err(ConfigError::Validation(format!(
                    "`keyword_rules[{index}].destination` debe ser una ruta relativa segura: '{}'",
                    rule.destination
                )));
            }
            if rule.keywords.is_empty() {
                return Err(ConfigError::Validation(format!(
                    "`keyword_rules[{index}].keywords` no puede estar vacío"
                )));
            }
            if rule.keywords.iter().any(|k| k.trim().is_empty()) {
                return Err(ConfigError::Validation(format!(
                    "`keyword_rules[{index}].keywords` contiene una palabra clave vacía"
                )));
            }
        }

        for category in self.categories.keys() {
            if !is_safe_relative_destination(category) {
                return Err(ConfigError::Validation(format!(
                    "la categoría '{category}' debe ser una ruta relativa segura"
                )));
            }
        }

        Ok(())
    }

    /// Devuelve la carpeta a organizar: usa `watch_dir` si está configurada o detecta
    /// automáticamente la carpeta de Descargas del usuario.
    pub fn resolve_watch_dir(&self) -> Result<PathBuf, ConfigError> {
        if let Some(dir) = &self.watch_dir {
            return Ok(dir.clone());
        }
        default_downloads_dir()
    }

    /// Devuelve la ruta del archivo de log configurada o la predeterminada del sistema.
    pub fn resolve_log_file(&self) -> PathBuf {
        if let Some(path) = &self.log_file {
            return path.clone();
        }
        default_log_path()
    }
}

/// Comprueba que una subcarpeta destino sea relativa y no intente escapar de la carpeta vigilada.
pub fn is_safe_relative_destination(dest: &str) -> bool {
    let trimmed = dest.trim();
    if trimmed.is_empty() {
        return false;
    }

    let path = Path::new(trimmed);
    if path.is_absolute() {
        return false;
    }

    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_)
            | Component::CurDir => return false,
        }
    }
    has_normal
}

/// Detecta la ruta predeterminada de `config.toml` según el sistema operativo.
pub fn default_config_path() -> Result<PathBuf, ConfigError> {
    let proj_dirs = ProjectDirs::from("", "", APP_NAME)
        .ok_or(ConfigError::MissingSystemDir("configuración de usuario"))?;
    Ok(proj_dirs.config_dir().join("config.toml"))
}

/// Detecta la carpeta de Descargas del usuario en Windows y Linux.
pub fn default_downloads_dir() -> Result<PathBuf, ConfigError> {
    let user_dirs = UserDirs::new().ok_or(ConfigError::MissingSystemDir("usuario"))?;
    user_dirs
        .download_dir()
        .map(Path::to_path_buf)
        .ok_or(ConfigError::MissingSystemDir("Descargas"))
}

/// Devuelve la ruta predeterminada para el archivo de auditoría de movimientos.
pub fn default_log_path() -> PathBuf {
    if let Some(proj_dirs) = ProjectDirs::from("", "", APP_NAME) {
        return proj_dirs.data_local_dir().join("personal-organizer.log");
    }
    PathBuf::from("personal-organizer.log")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn default_template_parses_and_validates() {
        let from_template: Config = toml::from_str(DEFAULT_CONFIG_TOML).unwrap();
        let cfg = Config::default();
        assert_eq!(from_template, cfg);
        assert!(cfg.validate().is_ok());
        assert_eq!(cfg.default_category, "Otros");
        for expected in [
            "Documentos",
            "Imagenes",
            "Videos",
            "Audio",
            "Comprimidos",
            "Instaladores",
            "Codigo",
            "Otros",
        ] {
            assert!(
                cfg.categories.contains_key(expected),
                "falta categoría predeterminada: {expected}"
            );
        }
    }

    #[test]
    fn load_or_create_generates_file_when_missing() {
        let dir = tempdir().unwrap();
        let config_path = dir.path().join("nested").join("config.toml");

        let (cfg, created) = Config::load_or_create(&config_path).unwrap();
        assert!(created);
        assert!(config_path.exists());
        assert_eq!(cfg.default_category, "Otros");

        let (cfg_again, created_again) = Config::load_or_create(&config_path).unwrap();
        assert!(!created_again);
        assert_eq!(cfg, cfg_again);
    }

    #[test]
    fn validation_rejects_path_traversal_and_empty_keywords() {
        let cfg = Config {
            default_category: "../escape".to_string(),
            ..Config::default()
        };
        assert!(cfg.validate().is_err());

        let mut cfg2 = Config::default();
        cfg2.keyword_rules.push(KeywordRule {
            destination: "Documentos/Test".to_string(),
            keywords: vec!["   ".to_string()],
        });
        assert!(cfg2.validate().is_err());

        let mut cfg3 = Config::default();
        cfg3.categories
            .insert("/abs/path".to_string(), vec!["txt".to_string()]);
        assert!(cfg3.validate().is_err());
    }
}
