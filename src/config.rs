//! Configuración de compilación.

/// Meson pasa el de la versión de desarrollo (`-Dprofile=development`).
pub const APP_ID: &str = match option_env!("RECETAS_APP_ID") {
    Some(id) => id,
    None => SCHEMA_ID,
};
pub const SCHEMA_ID: &str = "com.jamonete.Recetas";
/// Compilada para depurar o con el perfil de desarrollo.
pub const DEVEL: bool = cfg!(debug_assertions) || option_env!("RECETAS_APP_ID").is_some();
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GETTEXT_PACKAGE: &str = "recetas";
pub const RESOURCE_BASE: &str = "/com/jamonete/Recetas";

/// El servidor que se propone la primera vez: en las versiones de desarrollo, el de este equipo.
pub const DEFAULT_SERVER: &str = if DEVEL { "http://localhost:8001" } else { "https://recetas.jamonete.com" };

/// El esquema de GSettings que compila `build.rs`, para ejecutar sin instalar.
pub const DEV_SCHEMA_DIR: &str = env!("RECETAS_SCHEMA_DIR");

/// Dónde están las traducciones. Meson pasa el sitio al compilar, y con la misma variable al ejecutar
/// se prueban sin instalar.
pub fn locale_dir() -> std::path::PathBuf {
    std::env::var_os("RECETAS_LOCALEDIR")
        .map_or_else(|| option_env!("RECETAS_LOCALEDIR").unwrap_or("/usr/share/locale").into(), Into::into)
}
