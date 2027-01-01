//! Núcleo de Coquus para escritorio, sin GTK (se prueba con `cargo test`):
//!
//! - [`model`]: lo que se usa de cada respuesta de la API (Api/openapi/v1.json).
//! - [`auth`]: entrada con OAuth 2 (PKCE y escucha local) y la sesión, con sus tokens.
//! - [`api`]: cliente HTTP de la API v1 (docs/api.md).
//! - [`store`]: la copia de todas las recetas, en SQLite, de la que lee la interfaz.
//! - [`changes`]: lo que se cambia aquí y cómo deja una receta antes de mandarlo.
//! - [`outbox`]: la cola de esos cambios, que se conserva hasta que el servidor los tiene.
//! - [`library`]: las recetas: une la API, la copia y la cola. Es lo que usa la interfaz.
//! - [`search`]: el buscador, que mira en la copia.
//! - [`scale`]: las cantidades para otras raciones.
//! - [`kitchen`]: lo que se está cocinando: los tiempos, lo ya hecho y los temporizadores.
//! - [`rings`]: las portadas dibujadas, iguales en todas las aplicaciones.

pub mod api;
pub mod auth;
pub mod changes;
pub mod error;
pub mod form;
pub mod kitchen;
pub mod library;
pub mod model;
pub mod outbox;
pub mod query;
pub mod rings;
pub mod scale;
pub mod search;
pub mod store;
#[cfg(test)]
mod testing;

pub use error::{Error, Result};
// Tipos de la red que usa la aplicación (misma versión que el núcleo)
pub use reqwest;
pub use url;
