use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::config::Config;

/// Extensiones temporales de navegadores y gestores de descargas que siempre se ignoran.
pub const BUILTIN_TEMP_EXTENSIONS: &[&str] = &[
    "crdownload",
    "part",
    "tmp",
    "download",
    "opdownload",
    "fdmdownload",
    "aria2",
    "ytdl",
];

/// Sufijos temporales que un navegador o gestor puede mantener junto al archivo final
/// mientras una descarga sigue en curso (ej. `archivo.msi` + `archivo.msi.part`).
pub const COMPANION_TEMP_EXTENSIONS: &[&str] = &[
    "part",
    "crdownload",
    "tmp",
    "download",
    "opdownload",
    "!qB",
    "aria2",
    "fdmdownload",
    "ytdl",
];

/// Resultado de clasificar un archivo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Classification {
    /// El archivo debe moverse a `destination` (ruta relativa dentro de Descargas).
    Move {
        destination: PathBuf,
        reason: MatchReason,
    },
    /// El archivo debe ignorarse por seguridad o por configuración.
    Ignore(IgnoreReason),
}

/// Motivo por el cual un archivo fue asignado a una carpeta destino.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchReason {
    Keyword(String),
    Extension(String),
    DefaultCategory,
}

impl fmt::Display for MatchReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MatchReason::Keyword(kw) => write!(f, "palabra clave \"{kw}\""),
            MatchReason::Extension(ext) => write!(f, "extensión \".{ext}\""),
            MatchReason::DefaultCategory => write!(f, "categoría por defecto"),
        }
    }
}

/// Motivo por el cual un archivo fue ignorado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IgnoreReason {
    HiddenFile,
    EmptyFile,
    ActiveDownloadCompanion(String),
    TemporaryDownload(String),
    IgnorePattern(String),
    InvalidFileName,
}

impl fmt::Display for IgnoreReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IgnoreReason::HiddenFile => write!(f, "archivo oculto"),
            IgnoreReason::EmptyFile => {
                write!(f, "archivo vacío de 0 bytes (posible marcador de descarga)")
            }
            IgnoreReason::ActiveDownloadCompanion(ext) => {
                write!(f, "descarga activa detectada (existe archivo .{ext})")
            }
            IgnoreReason::TemporaryDownload(ext) => {
                write!(f, "descarga en progreso (.{ext})")
            }
            IgnoreReason::IgnorePattern(pat) => write!(f, "patrón ignorado \"{pat}\""),
            IgnoreReason::InvalidFileName => write!(f, "nombre de archivo inválido"),
        }
    }
}

#[derive(Debug, Clone)]
struct CompiledKeywordRule {
    destination: PathBuf,
    keywords: Vec<String>,
}

/// Motor de clasificación compilado a partir de [`Config`].
#[derive(Debug, Clone)]
pub struct RuleEngine {
    ignore_hidden: bool,
    ignore_empty_files: bool,
    ignore_patterns: Vec<(String, Vec<char>)>,
    keyword_rules: Vec<CompiledKeywordRule>,
    extension_map: HashMap<String, PathBuf>,
    default_category: PathBuf,
}

impl RuleEngine {
    /// Construye el motor de reglas pre-normalizando palabras clave, extensiones y patrones.
    pub fn from_config(config: &Config) -> Self {
        let ignore_patterns = config
            .ignore_patterns
            .iter()
            .filter(|p| !p.trim().is_empty())
            .map(|p| {
                let normalized: Vec<char> = p.to_lowercase().chars().collect();
                (p.clone(), normalized)
            })
            .collect();

        let keyword_rules = config
            .keyword_rules
            .iter()
            .map(|rule| CompiledKeywordRule {
                destination: PathBuf::from(&rule.destination),
                keywords: rule
                    .keywords
                    .iter()
                    .map(|k| k.trim().to_lowercase())
                    .filter(|k| !k.is_empty())
                    .collect(),
            })
            .collect();

        let mut extension_map = HashMap::new();
        for (category, extensions) in &config.categories {
            let dest = PathBuf::from(category);
            for ext in extensions {
                let normalized = ext.trim().trim_start_matches('.').to_lowercase();
                if !normalized.is_empty() {
                    extension_map
                        .entry(normalized)
                        .or_insert_with(|| dest.clone());
                }
            }
        }

        Self {
            ignore_hidden: config.ignore_hidden,
            ignore_empty_files: config.ignore_empty_files,
            ignore_patterns,
            keyword_rules,
            extension_map,
            default_category: PathBuf::from(&config.default_category),
        }
    }

    /// Indica si la configuración solicita ignorar archivos ocultos.
    pub fn ignore_hidden(&self) -> bool {
        self.ignore_hidden
    }

    /// Indica si la configuración solicita ignorar archivos vacíos (0 bytes).
    pub fn ignore_empty_files(&self) -> bool {
        self.ignore_empty_files
    }

    /// Clasifica una ruta de archivo según reglas de ignorado, palabras clave y extensiones.
    pub fn classify(&self, path: &Path) -> Classification {
        let Some(file_name_os) = path.file_name() else {
            return Classification::Ignore(IgnoreReason::InvalidFileName);
        };

        let file_name = file_name_os.to_string_lossy();
        if file_name.is_empty() {
            return Classification::Ignore(IgnoreReason::InvalidFileName);
        }

        // 1. Archivos ocultos (dotfiles en Unix/Windows).
        if self.ignore_hidden && file_name.starts_with('.') {
            return Classification::Ignore(IgnoreReason::HiddenFile);
        }

        let lower_name = file_name.to_lowercase();
        let lower_ext = path.extension().map(|e| e.to_string_lossy().to_lowercase());

        // 2. Extensiones temporales de descarga siempre ignoradas por seguridad.
        if let Some(ref ext) = lower_ext {
            if BUILTIN_TEMP_EXTENSIONS.contains(&ext.as_str()) {
                return Classification::Ignore(IgnoreReason::TemporaryDownload(ext.clone()));
            }
        }

        // 3. Patrones personalizados de ignorado.
        let lower_name_chars: Vec<char> = lower_name.chars().collect();
        for (raw_pattern, pattern_chars) in &self.ignore_patterns {
            if wildcard_match_chars(pattern_chars, &lower_name_chars) {
                return Classification::Ignore(IgnoreReason::IgnorePattern(raw_pattern.clone()));
            }
        }

        // 4. Reglas prioritarias por palabras clave en el nombre del archivo.
        for rule in &self.keyword_rules {
            for kw in &rule.keywords {
                if lower_name.contains(kw.as_str()) {
                    return Classification::Move {
                        destination: rule.destination.clone(),
                        reason: MatchReason::Keyword(kw.clone()),
                    };
                }
            }
        }

        // 5. Reglas por extensión.
        if let Some(ext) = lower_ext {
            if let Some(dest) = self.extension_map.get(&ext) {
                return Classification::Move {
                    destination: dest.clone(),
                    reason: MatchReason::Extension(ext),
                };
            }
        }

        // 6. Categoría por defecto (`Otros`).
        Classification::Move {
            destination: self.default_category.clone(),
            reason: MatchReason::DefaultCategory,
        }
    }
}

/// Comprueba coincidencia de patrón wildcard (`*` y `?`) sin distinguir mayúsculas/minúsculas.
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    wildcard_match_chars(&p, &t)
}

fn wildcard_match_chars(pattern: &[char], text: &[char]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < text.len() {
        if pi < pattern.len() && (pattern[pi] == '?' || pattern[pi] == text[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pattern.len() && pattern[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }

    pi == pattern.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_engine() -> RuleEngine {
        RuleEngine::from_config(&Config::default())
    }

    #[test]
    fn keyword_rules_take_priority_over_extensions_case_insensitively() {
        let engine = default_engine();

        assert_eq!(
            engine.classify(Path::new("FACTURA_Luz_2026.PDF")),
            Classification::Move {
                destination: PathBuf::from("Documentos/Finanzas"),
                reason: MatchReason::Keyword("factura".to_string()),
            }
        );

        assert_eq!(
            engine.classify(Path::new("Boleta-Compra.png")),
            Classification::Move {
                destination: PathBuf::from("Documentos/Finanzas"),
                reason: MatchReason::Keyword("boleta".to_string()),
            }
        );

        assert_eq!(
            engine.classify(Path::new("Recibo_Internet.jpg")),
            Classification::Move {
                destination: PathBuf::from("Documentos/Finanzas"),
                reason: MatchReason::Keyword("recibo".to_string()),
            }
        );
    }

    #[test]
    fn extension_rules_classify_known_formats() {
        let engine = default_engine();

        assert_eq!(
            engine.classify(Path::new("vacaciones.JPG")),
            Classification::Move {
                destination: PathBuf::from("Imagenes"),
                reason: MatchReason::Extension("jpg".to_string()),
            }
        );

        assert_eq!(
            engine.classify(Path::new("proyecto.rs")),
            Classification::Move {
                destination: PathBuf::from("Codigo"),
                reason: MatchReason::Extension("rs".to_string()),
            }
        );

        assert_eq!(
            engine.classify(Path::new("setup_app.msi")),
            Classification::Move {
                destination: PathBuf::from("Instaladores"),
                reason: MatchReason::Extension("msi".to_string()),
            }
        );
    }

    #[test]
    fn unknown_extension_goes_to_default_category() {
        let engine = default_engine();

        assert_eq!(
            engine.classify(Path::new("archivo_raro.xyz123")),
            Classification::Move {
                destination: PathBuf::from("Otros"),
                reason: MatchReason::DefaultCategory,
            }
        );

        assert_eq!(
            engine.classify(Path::new("SIN_EXTENSION")),
            Classification::Move {
                destination: PathBuf::from("Otros"),
                reason: MatchReason::DefaultCategory,
            }
        );
    }

    #[test]
    fn ignores_temporary_downloads_hidden_files_and_custom_patterns() {
        let engine = default_engine();

        for temp in [
            "video.mp4.crdownload",
            "archivo.zip.part",
            "descarga.tmp",
            "installer.download",
            "opera_file.OPDOWNLOAD",
        ] {
            assert!(
                matches!(
                    engine.classify(Path::new(temp)),
                    Classification::Ignore(IgnoreReason::TemporaryDownload(_))
                ),
                "{temp} debió ignorarse como descarga temporal"
            );
        }

        assert_eq!(
            engine.classify(Path::new(".oculto.pdf")),
            Classification::Ignore(IgnoreReason::HiddenFile)
        );

        assert!(matches!(
            engine.classify(Path::new("desktop.ini")),
            Classification::Ignore(IgnoreReason::IgnorePattern(_))
        ));

        assert!(matches!(
            engine.classify(Path::new("torrent_file.!qB")),
            Classification::Ignore(IgnoreReason::IgnorePattern(_))
        ));
    }

    #[test]
    fn wildcard_matching_handles_stars_and_question_marks() {
        assert!(wildcard_match("*.tmp", "ARCHIVO.TMP"));
        assert!(wildcard_match("temp_??.txt", "temp_01.txt"));
        assert!(!wildcard_match("temp_??.txt", "temp_001.txt"));
        assert!(wildcard_match(
            "*factura*2026*",
            "mi_factura_enero_2026.pdf"
        ));
    }
}
