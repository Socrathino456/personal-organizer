# personal-organizer

Organizador automático e inteligente de la carpeta de **Descargas** escrito en **Rust**. Se ejecuta en segundo plano escuchando eventos nativos del sistema operativo (`inotify` en Linux y `ReadDirectoryChangesW` en Windows) sin bucles de *polling*, logrando un consumo de CPU cercano al **0% en reposo** y menos de **15 MB de RAM**.

---

## Características principales

- **Eventos nativos del sistema operativo**: usa `notify` + `notify-debouncer-mini` en modo no recursivo (cero *polling*, respuesta instantánea).
- **Configuración externa en `config.toml`**: si no existe al arrancar, se genera automáticamente con categorías predeterminadas (`Documentos`, `Imagenes`, `Videos`, `Audio`, `Comprimidos`, `Instaladores`, `Codigo`, `Otros`).
- **Reglas prioritarias por palabras clave**: clasifica antes que las extensiones e ignora mayúsculas/minúsculas (ej. archivos que contienen `"factura"`, `"boleta"` o `"recibo"` van a `Documentos/Finanzas`).
- **Descargas en progreso protegidas**: ignora automáticamente archivos temporales (`.crdownload`, `.part`, `.tmp`, `.download`, `.opdownload`), archivos ocultos y patrones configurables (`*` y `?`).
- **Seguridad ante colisiones y bloqueos**:
  - **Cero sobrescrituras**: renombra automáticamente colisiones como `archivo (1).pdf`, `archivo (2).pdf`, etc.
  - **Reintentos con backoff exponencial**: si el navegador todavía tiene bloqueado un archivo recién descargado, reintenta sin detener el servicio.
  - **Cruce de particiones**: si `rename` falla entre distintos discos o volúmenes, aplica *fallback* seguro de copiar + sincronizar + eliminar.
- **Auditoría local**: registra todos los movimientos y simulaciones en consola y en un archivo de log local.
- **Modo silencioso en Windows**: compila opcionalmente sin ventana de consola con `--features silent`.

---

## Compilación

Requisitos: [Rust estable](https://rustup.rs/) (`cargo` y `rustc`).

### Compilación estándar (Linux y Windows)

```bash
cargo build --release
```

El binario optimizado quedará en:
- **Linux**: `target/release/personal-organizer`
- **Windows**: `target\release\personal-organizer.exe`

### Compilación silenciosa en Windows (sin ventana de consola)

```powershell
cargo build --release --features silent
```

---

## Uso y flags CLI

```text
personal-organizer [OPCIONES]

Opciones:
      --once              Organiza los archivos existentes una sola vez y termina
      --dry-run           Simula los movimientos sin modificar ningún archivo en disco
  -c, --config <RUTA>     Usa un archivo de configuración TOML personalizado
  -d, --dir <RUTA>        Sobrescribe temporalmente la carpeta a organizar
  -v, --verbose           Muestra registros detallados (debug), incluyendo archivos ignorados
  -h, --help              Muestra la ayuda
  -V, --version           Muestra la versión
```

### Ejemplos prácticos

```bash
# 1. Probar qué haría con los archivos actuales sin mover nada
personal-organizer --once --dry-run

# 2. Organizar todos los archivos actuales de Descargas una sola vez
personal-organizer --once

# 3. Iniciar el watcher continuo en segundo plano (modo por defecto)
personal-organizer

# 4. Usar una configuración personalizada
personal-organizer --config /ruta/mi-config.toml
```

---

## Ubicación de archivos generados

Si no pasas `--config`, el programa detecta las rutas estándar del sistema operativo automáticamente:

| Sistema | Archivo `config.toml` | Archivo de auditoría (`.log`) |
| --- | --- | --- |
| **Linux** | `~/.config/personal-organizer/config.toml` | `~/.local/share/personal-organizer/personal-organizer.log` |
| **Windows** | `%APPDATA%\personal-organizer\config\config.toml` | `%LOCALAPPDATA%\personal-organizer\data\personal-organizer.log` |

---

## Ejemplo de `config.toml`

Al iniciar por primera vez se crea automáticamente el siguiente archivo (totalmente personalizable):

```toml
# Si `watch_dir` no se especifica, se detecta automáticamente la carpeta de Descargas.
# watch_dir = "/ruta/personalizada/Descargas"
# log_file = "/ruta/personalizada/personal-organizer.log"

debounce_ms = 1500
retry_attempts = 3
retry_delay_ms = 500
default_category = "Otros"
ignore_hidden = true
ignore_empty_files = true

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

# Reglas prioritarias por palabras clave en el nombre (insensible a mayúsculas)
[[keyword_rules]]
destination = "Documentos/Finanzas"
keywords = ["factura", "boleta", "recibo", "comprobante", "invoice", "receipt"]

[[keyword_rules]]
destination = "Documentos/Trabajo"
keywords = ["curriculum", "contrato", "informe", "reporte"]

[[keyword_rules]]
destination = "Imagenes/Capturas"
keywords = ["screenshot", "captura", "screen shot"]

# Reglas por extensión (sin punto inicial, insensible a mayúsculas)
[categories]
Documentos = ["pdf", "doc", "docx", "docm", "xls", "xlsx", "xlsm", "ppt", "pptx", "pptm", "odt", "ods", "odp", "txt", "rtf", "csv", "md", "epub"]
Imagenes = ["jpg", "jpeg", "png", "gif", "webp", "svg", "bmp", "ico", "tiff", "tif", "heic", "avif", "raw", "psd"]
Videos = ["mp4", "mkv", "avi", "mov", "wmv", "flv", "webm", "m4v", "mpeg", "mpg", "3gp"]
Audio = ["mp3", "wav", "flac", "aac", "ogg", "m4a", "wma", "opus", "mid", "midi"]
Comprimidos = ["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "zst", "tgz", "tbz2"]
Instaladores = ["exe", "msi", "deb", "rpm", "appimage", "dmg", "pkg", "apk", "iso", "flatpak", "snap"]
Codigo = ["rs", "py", "js", "ts", "jsx", "tsx", "html", "htm", "css", "scss", "json", "yaml", "yml", "toml", "xml", "sql", "sh", "bash", "ps1", "bat", "c", "cpp", "h", "hpp", "java", "go", "rb", "php", "cs", "kt", "swift"]
Otros = []
```

---

## Ejecución automática al iniciar sesión

### Linux (`systemd --user`)

1. Compila e instala el binario en `~/.local/bin`:
   ```bash
   cargo build --release
   mkdir -p ~/.local/bin
   cp target/release/personal-organizer ~/.local/bin/
   ```

2. Crea la unidad de servicio de usuario en `~/.config/systemd/user/personal-organizer.service`:
   ```bash
   mkdir -p ~/.config/systemd/user
   cat <<'EOF' > ~/.config/systemd/user/personal-organizer.service
   [Unit]
   Description=Personal Organizer - Organizador automático de Descargas
   After=graphical-session.target

   [Service]
   Type=simple
   ExecStart=%h/.local/bin/personal-organizer
   Restart=on-failure
   RestartSec=5
   Nice=10

   [Install]
   WantedBy=default.target
   EOF
   ```

3. Recarga `systemd`, habilita e inicia el servicio:
   ```bash
   systemctl --user daemon-reload
   systemctl --user enable --now personal-organizer.service
   ```

4. Verifica el estado y los registros:
   ```bash
   systemctl --user status personal-organizer.service
   journalctl --user -u personal-organizer.service -f
   ```

---

### Windows (Inicio automático sin ventana de consola)

1. Compila en modo silencioso:
   ```powershell
   cargo build --release --features silent
   ```

2. Copia el ejecutable a una carpeta permanente (por ejemplo, `%LOCALAPPDATA%\personal-organizer\`):
   ```powershell
   New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\personal-organizer"
   Copy-Item "target\release\personal-organizer.exe" "$env:LOCALAPPDATA\personal-organizer\personal-organizer.exe"
   ```

3. **Opción A — Carpeta de Inicio (más sencilla):**
   - Presiona `Win + R`, escribe `shell:startup` y pulsa **Enter**.
   - Crea un acceso directo apuntando a `%LOCALAPPDATA%\personal-organizer\personal-organizer.exe`.
   - En el próximo inicio de sesión se ejecutará silenciosamente en segundo plano.

4. **Opción B — Programador de tareas (PowerShell):**
   ```powershell
   $exe = "$env:LOCALAPPDATA\personal-organizer\personal-organizer.exe"
   $action = New-ScheduledTaskAction -Execute $exe
   $trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
   $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero)
   Register-ScheduledTask -TaskName "PersonalOrganizer" -Action $action -Trigger $trigger -Settings $settings -Description "Organizador automático de Descargas"
   ```

---

## Estructura del proyecto

```text
personal-organizer/
├── .github/workflows/ci.yml   # CI multiplataforma (Linux + Windows)
├── Cargo.toml                 # Manifiesto del paquete y feature `silent`
├── LICENSE                    # Licencia MIT
├── README.md                  # Documentación completa
├── src/
│   ├── lib.rs                 # Exportación de módulos internos
│   ├── main.rs                # CLI (clap), logging y punto de entrada
│   ├── config.rs              # Carga, validación y creación de config.toml
│   ├── rules.rs               # Reglas por palabras clave, extensiones e ignorados
│   ├── organizer.rs           # Movimiento seguro, colisiones, reintentos y cruce de particiones
│   └── watcher.rs             # Escucha de eventos nativos del SO con debounce
└── tests/
    └── organizer_tests.rs     # Tests de integración (reglas, colisiones, temporales, watcher, CLI)
```

---

## Desarrollo y pruebas

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-targets
```

## Licencia

Distribuido bajo la licencia [MIT](LICENSE).
