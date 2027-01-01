//! Por qué no ha salido bien algo.

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// No se ha podido llegar al servidor.
    #[error("network error: {0}")]
    Network(String),
    /// El certificado del servidor no se puede verificar (caducado, de otro nombre, sin la cadena completa…).
    #[error("the server certificate could not be verified: {0}")]
    Certificate(String),
    /// El servidor ha contestado con un error.
    #[error("{0}")]
    Api(Problem),
    /// Ya no hay sesión: hay que volver a entrar.
    #[error("signed out")]
    SignedOut,
    /// La entrada no se ha completado: cancelada, caducada o rechazada por el servidor.
    #[error("sign-in failed: {0}")]
    Auth(String),
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
    /// Ha llegado algo que no se entiende: la página de una wifi con registro, por ejemplo.
    #[error("invalid data: {0}")]
    Data(String),
}

/// Un error de la API (RFC 9457, docs/api.md). `detail` ya viene en el idioma de la aplicación.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Problem {
    #[serde(skip)]
    pub status: u16,
    pub code: Option<String>,
    pub detail: Option<String>,
    /// En los de validación, lo que falla en cada campo, por su ruta (`ingredients.0.text`).
    #[serde(default)]
    pub errors: BTreeMap<String, Vec<String>>,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.detail {
            Some(detail) => f.write_str(detail),
            None => write!(f, "HTTP {}", self.status),
        }
    }
}

impl Error {
    /// No es culpa de lo que se ha enviado: más tarde puede salir bien.
    pub fn is_passing(&self) -> bool {
        match self {
            Error::Network(_) | Error::Certificate(_) => true,
            Error::Api(problem) => problem.status >= 500 || matches!(problem.status, 408 | 429),
            _ => false,
        }
    }

    /// Alguien ha cambiado lo mismo mientras tanto, o ya existía.
    pub fn is_conflict(&self) -> bool {
        self.status() == Some(409)
    }

    /// Lo que la API no acepta de cada campo; vacío si el error es otro.
    pub fn field_errors(&self) -> &BTreeMap<String, Vec<String>> {
        static NONE: BTreeMap<String, Vec<String>> = BTreeMap::new();
        match self {
            Error::Api(problem) => &problem.errors,
            _ => &NONE,
        }
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            Error::Api(problem) => Some(problem.status),
            _ => None,
        }
    }
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        // El mensaje de reqwest lleva la dirección, y las de las fotos van firmadas
        let error = error.without_url();
        if error.is_decode() {
            Error::Data(error.to_string())
        } else if let Some(reason) = certificate_problem(&error) {
            Error::Certificate(reason)
        } else {
            Error::Network(error.to_string())
        }
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Error::Data(error.to_string())
    }
}

/// Si el error viene de verificar el certificado del servidor, su motivo. reqwest no lo dice por sí
/// mismo: se busca en la cadena de causas el mensaje de OpenSSL.
fn certificate_problem(error: &(dyn std::error::Error + 'static)) -> Option<String> {
    let mut source = Some(error);
    while let Some(current) = source {
        let message = current.to_string();
        if message.contains("certificate verify failed") {
            return Some(message);
        }
        source = current.source();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Error con causa, como los que envuelven reqwest e hyper.
    #[derive(Debug)]
    struct Wrapped(&'static str, Option<Box<Wrapped>>);

    impl fmt::Display for Wrapped {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.0)
        }
    }

    impl std::error::Error for Wrapped {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.1.as_deref().map(|e| e as _)
        }
    }

    #[test]
    fn finds_the_certificate_problem_among_the_causes() {
        let openssl = "error:0A000086:SSL routines:certificate verify failed (unable to get local issuer certificate)";
        let chain = Wrapped("error sending request", Some(Box::new(Wrapped(openssl, None))));
        assert_eq!(certificate_problem(&chain).as_deref(), Some(openssl));
        let refused = Wrapped("error sending request", Some(Box::new(Wrapped("Connection refused", None))));
        assert_eq!(certificate_problem(&refused), None);
    }

    #[test]
    fn only_some_answers_are_worth_repeating() {
        let api = |status| Error::Api(Problem { status, ..Default::default() });
        assert!(api(503).is_passing() && api(429).is_passing() && Error::Network(String::new()).is_passing());
        assert!(!api(422).is_passing() && !Error::SignedOut.is_passing());
    }
}
