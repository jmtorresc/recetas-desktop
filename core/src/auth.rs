//! La sesión con OAuth 2 (Authorization Code + PKCE S256) para aplicaciones nativas, según el RFC 8252
//! (Api/README.md#oauth):
//!
//! - La contraseña se escribe en una página del servidor, en el navegador del sistema. La aplicación
//!   nunca la ve.
//! - La vuelta llega a una escucha en `127.0.0.1`, en un puerto al azar, que acepta una sola respuesta
//!   (la que trae el `state` esperado) y se cierra.
//! - El cliente es público, sin secreto: el código solo se canjea con el verificador de PKCE.
//! - El token de renovación vale una sola vez y usarlo dos veces cierra la sesión: [`Session`] renueva
//!   de uno en uno y guarda el nuevo antes de usarlo.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngExt as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, OwnedMutexGuard, watch};
use url::Url;

use crate::error::{Error, Problem, Result};
use crate::model::{OAuthConfig, ServerConfig};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
    /// Cuándo caduca el de acceso, en segundos desde 1970.
    pub expires_at: i64,
}

impl std::fmt::Debug for Tokens {
    /// Que no acaben en un registro.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tokens").field("expires_at", &self.expires_at).finish_non_exhaustive()
    }
}

impl Tokens {
    /// Con un minuto de margen, para que no caduque por el camino.
    fn expires_soon(&self) -> bool {
        jiff::Timestamp::now().as_second() > self.expires_at - 60
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: String,
    expires_in: i64,
}

/// `/oauth/token` responde los errores en el formato de OAuth 2, no en el de la API.
#[derive(Default, Deserialize)]
struct TokenError {
    error: Option<String>,
    error_description: Option<String>,
}

async fn request_tokens(http: &reqwest::Client, oauth: &OAuthConfig, params: &[(&str, &str)]) -> Result<Tokens> {
    let request = http
        .post(secure(&oauth.token_url)?)
        .header(reqwest::header::ACCEPT, "application/json")
        .form(&[&[("client_id", oauth.clients.desktop.as_str())], params].concat());
    let response = request.send().await?;
    let status = response.status();
    if !status.is_success() {
        let body: TokenError = response.json().await.unwrap_or_default();
        return Err(Error::Api(Problem {
            status: status.as_u16(),
            code: body.error,
            detail: body.error_description,
            ..Problem::default()
        }));
    }
    let body: TokenResponse = response.json().await?;
    Ok(Tokens {
        access: body.access_token,
        refresh: body.refresh_token,
        expires_at: jiff::Timestamp::now().as_second() + body.expires_in,
    })
}

/// Una dirección a la que se le pueden mandar secretos: con cifrado o en el propio equipo.
fn secure(address: &str) -> Result<Url> {
    let url = Url::parse(address).map_err(|e| Error::Data(e.to_string()))?;
    if is_secure(&url) { Ok(url) } else { Err(Error::Data(format!("not an encrypted address: {address}"))) }
}

pub(crate) fn is_secure(url: &Url) -> bool {
    let local = url
        .host_str()
        .is_some_and(|host| matches!(host, "localhost" | "127.0.0.1" | "[::1]") || host.ends_with(".localhost"));
    url.scheme() == "https" || (url.scheme() == "http" && local)
}

// ---- Entrar ------------------------------------------------------------------------------------

fn random_token() -> String {
    let bytes: [u8; 32] = rand::rng().random();
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Una entrada en curso: la persona está en el navegador.
pub struct Authorization {
    verifier: String,
    state: String,
    listener: TcpListener,
    redirect_uri: String,
    /// Lo que hay que abrir en el navegador.
    pub url: Url,
}

/// Lo que se ve en el navegador al volver.
#[derive(Debug, Clone)]
pub struct CallbackPage {
    pub language: String,
    pub title: String,
    pub body: String,
}

impl Authorization {
    /// Abre la escucha y prepara la dirección. `language` es el de las páginas de acceso, y con
    /// `ask_who` piden identificarse aunque el navegador recuerde una sesión.
    pub async fn begin(oauth: &OAuthConfig, language: &str, ask_who: bool) -> Result<Authorization> {
        let failed = |e: std::io::Error| Error::Auth(e.to_string());
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(failed)?;
        let port = listener.local_addr().map_err(failed)?.port();
        let redirect_uri = format!("http://127.0.0.1:{port}/callback");
        let (verifier, state) = (random_token(), random_token());
        let mut url = secure(&oauth.authorize_url)?;
        url.query_pairs_mut()
            .append_pair("client_id", &oauth.clients.desktop)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("response_type", "code")
            .append_pair("scope", &oauth.scopes.join(" "))
            .append_pair("state", &state)
            .append_pair("code_challenge", &URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())))
            .append_pair("code_challenge_method", "S256")
            .append_pair("ui_locales", language);
        if ask_who {
            url.query_pairs_mut().append_pair("prompt", "login");
        }
        Ok(Authorization { verifier, state, listener, redirect_uri, url })
    }

    /// Espera la vuelta del navegador y canjea el código. `device` es el nombre con el que esta sesión
    /// sale en la lista de sesiones abiertas de la cuenta.
    pub async fn finish(
        self,
        http: &reqwest::Client,
        oauth: &OAuthConfig,
        device: &str,
        page: &CallbackPage,
        timeout: Duration,
    ) -> Result<Tokens> {
        let code = tokio::time::timeout(timeout, self.wait_for_code(page))
            .await
            .map_err(|_| Error::Auth("timed out".to_owned()))??;
        let params = [
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", self.redirect_uri.as_str()),
            ("code_verifier", self.verifier.as_str()),
            ("device_name", device),
        ];
        request_tokens(http, oauth, &params).await
    }

    async fn wait_for_code(&self, page: &CallbackPage) -> Result<String> {
        loop {
            let (stream, _) = self.listener.accept().await.map_err(|e| Error::Auth(e.to_string()))?;
            match answer(stream, &self.state, page).await {
                Ok(Some(result)) => return result,
                Ok(None) => {}
                Err(e) => tracing::debug!("ignoring a local connection: {e}"),
            }
        }
    }
}

/// Atiende una petición a la escucha. `None`: no era la vuelta del navegador.
async fn answer(mut stream: TcpStream, state: &str, page: &CallbackPage) -> std::io::Result<Option<Result<String>>> {
    let Some(target) = requested_path(&mut stream).await? else { return Ok(None) };
    let Ok(url) = Url::parse(&format!("http://127.0.0.1{target}")) else { return Ok(None) };
    if url.path() != "/callback" {
        stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
        return Ok(None);
    }
    let param = |name: &str| url.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned());
    // Con otro `state` no es la respuesta que se espera (otra pestaña, alguien que lo intenta): se ignora
    if param("state").as_deref() != Some(state) {
        stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
        return Ok(None);
    }
    stream.write_all(callback_response(page).as_bytes()).await?;
    stream.shutdown().await?;
    if let Some(error) = param("error") {
        return Ok(Some(Err(Error::Auth(error))));
    }
    Ok(Some(param("code").filter(|code| !code.is_empty()).ok_or_else(|| Error::Auth("missing code".to_owned()))))
}

/// La ruta que pide un `GET`. Basta la primera línea: como mucho 8 KB y 5 s por lectura.
async fn requested_path(stream: &mut TcpStream) -> std::io::Result<Option<String>> {
    let mut buffer = vec![0u8; 8192];
    let mut read = 0;
    loop {
        let count = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buffer[read..]))
            .await
            .map_err(|_| std::io::Error::other("slow client"))??;
        read += count;
        if let Some(end) = buffer[..read].iter().position(|byte| *byte == b'\n') {
            let line = String::from_utf8_lossy(&buffer[..end]);
            return Ok(line.strip_prefix("GET ").and_then(|rest| rest.split(' ').next()).map(str::to_owned));
        }
        if count == 0 || read == buffer.len() {
            return Ok(None);
        }
    }
}

fn callback_response(page: &CallbackPage) -> String {
    let escape = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;");
    let (language, title, body) = (escape(&page.language), escape(&page.title), escape(&page.body));
    // Los colores son los de las páginas de acceso (Api/public/css/acceso.css)
    let html = format!(
        "<!doctype html><html lang=\"{language}\"><head><meta charset=\"utf-8\"><title>{title}</title>\
         <meta name=\"viewport\" content=\"width=device-width\"><style>body{{font-family:system-ui,sans-serif;\
         display:grid;place-items:center;min-height:90vh;margin:0;background:#eef0f7;color:#262d47}}\
         main{{text-align:center;max-width:28em;padding:1em}}\
         @media(prefers-color-scheme:dark){{body{{background:#161a2b;color:#eceef6}}}}</style></head>\
         <body><main><h1>{title}</h1><p>{body}</p></main></body></html>"
    );
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\n\
         Referrer-Policy: no-referrer\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{html}",
        html.len()
    )
}

// ---- La sesión ---------------------------------------------------------------------------------

/// Lo que se guarda de una sesión, siempre en un sitio cifrado ([`Vault`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSession {
    pub server: Url,
    pub config: ServerConfig,
    pub tokens: Tokens,
}

pub type VaultWrite = Pin<Box<dyn Future<Output = std::result::Result<(), String>> + Send>>;

/// Dónde se guarda la sesión: en la aplicación, el llavero del sistema.
pub trait Vault: Send + Sync {
    /// Guarda la sesión o, con `None`, borra la que haya.
    fn write(&self, session: Option<&StoredSession>) -> VaultWrite;
}

pub struct Session {
    http: reqwest::Client,
    vault: Arc<dyn Vault>,
    stored: Arc<Mutex<Option<StoredSession>>>,
    ended: watch::Sender<bool>,
}

impl Session {
    pub fn new(http: reqwest::Client, vault: Arc<dyn Vault>, stored: StoredSession) -> Arc<Session> {
        let (ended, _) = watch::channel(false);
        Arc::new(Session { http, vault, stored: Arc::new(Mutex::new(Some(stored))), ended })
    }

    /// Un token que sirva. `rejected` es el que la API acaba de rechazar, para no volver a dar el mismo.
    pub async fn access_token(self: &Arc<Self>, rejected: Option<&str>) -> Result<String> {
        let stored = Arc::clone(&self.stored).lock_owned().await;
        let current = &stored.as_ref().ok_or(Error::SignedOut)?.tokens;
        if rejected != Some(current.access.as_str()) && !current.expires_soon() {
            return Ok(current.access.clone());
        }
        // Aparte, para que termine aunque ya nadie espere la respuesta: el servidor habrá gastado el
        // token de renovación y hay que guardar el nuevo
        let session = Arc::clone(self);
        tokio::spawn(async move { session.renew(stored).await })
            .await
            .unwrap_or_else(|e| Err(Error::Data(e.to_string())))
    }

    async fn renew(&self, mut stored: OwnedMutexGuard<Option<StoredSession>>) -> Result<String> {
        let current = stored.as_ref().ok_or(Error::SignedOut)?;
        let params = [("grant_type", "refresh_token"), ("refresh_token", current.tokens.refresh.as_str())];
        match request_tokens(&self.http, &current.config.oauth, &params).await {
            Ok(tokens) => {
                let access = tokens.access.clone();
                let renewed = StoredSession { tokens, ..current.clone() };
                self.keep(Some(&renewed)).await;
                *stored = Some(renewed);
                Ok(access)
            }
            Err(Error::Api(problem)) if matches!(problem.status, 400 | 401) => {
                tracing::info!("the server has ended the session: {problem}");
                self.end(&mut stored).await;
                Err(Error::SignedOut)
            }
            Err(e) => Err(e),
        }
    }

    /// La API no acepta ni un token recién renovado: la sesión ya no existe.
    pub(crate) async fn reject(&self, token: &str) {
        let mut stored = self.stored.lock().await;
        if stored.as_ref().is_some_and(|session| session.tokens.access == token) {
            self.end(&mut stored).await;
        }
    }

    async fn end(&self, stored: &mut Option<StoredSession>) {
        self.keep(None).await;
        *stored = None;
        self.ended.send_replace(true);
    }

    /// Un llavero que falla no impide seguir: solo habrá que volver a entrar la próxima vez.
    async fn keep(&self, session: Option<&StoredSession>) {
        if let Err(e) = self.vault.write(session).await {
            tracing::warn!("could not update the session in the keyring: {e}");
        }
    }

    /// Espera a que el servidor cierre la sesión.
    pub async fn ended(&self) {
        // El emisor vive en `self`: la espera no puede fallar
        let _ = self.ended.subscribe().wait_for(|ended| *ended).await;
    }

    /// La persona sale: se olvida la sesión sin avisar a [`Session::ended`].
    pub async fn forget(&self) {
        let mut stored = self.stored.lock().await;
        self.keep(None).await;
        *stored = None;
    }

    /// Al terminar la aplicación: espera a la renovación en curso, si la hay, y no empieza otra. Si el
    /// servidor no contesta en ese tiempo, no se espera más.
    pub async fn close(&self, limit: Duration) {
        if let Ok(mut stored) = tokio::time::timeout(limit, self.stored.lock()).await {
            *stored = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::OAuthClients;
    use crate::testing::{Memory, Server, config, stored};

    fn page() -> CallbackPage {
        CallbackPage { language: "es".into(), title: "Listo".into(), body: "Vuelve a <Coquus>".into() }
    }

    fn oauth() -> OAuthConfig {
        config("https://recetas.example.org").oauth
    }

    async fn get(port: u16, path: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }

    #[tokio::test]
    async fn asks_for_a_code_with_pkce() {
        let entry = Authorization::begin(&oauth(), "es", true).await.unwrap();
        let pairs: std::collections::HashMap<_, _> = entry.url.query_pairs().into_owned().collect();
        assert_eq!(entry.url.path(), "/oauth/authorize");
        assert_eq!(pairs["client_id"], "escritorio");
        assert_eq!(pairs["scope"], "recipes:read account");
        assert_eq!(pairs["prompt"], "login");
        assert_eq!(pairs["ui_locales"], "es");
        assert!(pairs["redirect_uri"].starts_with("http://127.0.0.1:") && pairs["redirect_uri"].ends_with("/callback"));
        assert_eq!(pairs["code_challenge_method"], "S256");
        assert_eq!(pairs["code_challenge"], URL_SAFE_NO_PAD.encode(Sha256::digest(entry.verifier.as_bytes())));
        assert_eq!(pairs["state"], entry.state);
        assert!(entry.verifier.len() >= 43);
    }

    #[tokio::test]
    async fn never_sends_secrets_without_encryption() {
        let oauth = OAuthConfig {
            authorize_url: "http://recetas.example.org/oauth/authorize".into(),
            clients: OAuthClients { desktop: "escritorio".into() },
            ..oauth()
        };
        assert!(matches!(Authorization::begin(&oauth, "es", false).await, Err(Error::Data(_))));
    }

    #[tokio::test]
    async fn accepts_only_the_answer_with_the_right_state() {
        let entry = Authorization::begin(&oauth(), "es", false).await.unwrap();
        let (port, state) = (entry.listener.local_addr().unwrap().port(), entry.state.clone());
        let waiting = tokio::spawn(async move { entry.wait_for_code(&page()).await });

        assert!(get(port, "/favicon.ico").await.starts_with("HTTP/1.1 404"));
        assert!(get(port, "/callback?code=robado&state=otro").await.starts_with("HTTP/1.1 400"));
        let shown = get(port, &format!("/callback?code=bueno&state={state}")).await;
        assert!(shown.starts_with("HTTP/1.1 200") && shown.contains("Vuelve a &lt;Coquus>"));
        assert_eq!(waiting.await.unwrap().unwrap(), "bueno");
    }

    #[tokio::test]
    async fn says_why_the_server_refused() {
        let entry = Authorization::begin(&oauth(), "es", false).await.unwrap();
        let (port, state) = (entry.listener.local_addr().unwrap().port(), entry.state.clone());
        let waiting = tokio::spawn(async move { entry.wait_for_code(&page()).await });
        get(port, &format!("/callback?error=access_denied&state={state}")).await;
        assert!(matches!(waiting.await.unwrap(), Err(Error::Auth(reason)) if reason == "access_denied"));
    }

    const RENEWED: &str = r#"{"access_token":"nuevo","refresh_token":"otro","expires_in":900}"#;

    #[tokio::test]
    async fn renews_once_for_everyone_who_is_waiting() {
        let server = Server::start(|_| (200, RENEWED.to_owned())).await;
        let vault = Arc::new(Memory::default());
        let session = Session::new(reqwest::Client::new(), vault.clone(), stored(&server.address, 0));
        let (a, b, c) =
            tokio::join!(session.access_token(None), session.access_token(None), session.access_token(None));
        assert_eq!([a.unwrap(), b.unwrap(), c.unwrap()], ["nuevo"; 3]);
        assert_eq!(server.requests().len(), 1);
        assert!(server.requests()[0].contains("refresh_token=renovar"));
        assert_eq!(vault.saved().unwrap().tokens.refresh, "otro");
    }

    #[tokio::test]
    async fn finishes_renewing_even_if_nobody_waits() {
        let server = Server::start(|_| (200, RENEWED.to_owned())).await;
        let vault = Arc::new(Memory::default());
        let session = Session::new(reqwest::Client::new(), vault.clone(), stored(&server.address, 0));
        // Quien lo pidió se va en cuanto la petición sale hacia el servidor
        tokio::select! {
            biased;
            () = server.received(1) => {}
            _ = session.access_token(None) => panic!("the server had not answered yet"),
        }
        assert_eq!(session.access_token(None).await.unwrap(), "nuevo");
        assert_eq!(server.requests().len(), 1);
        assert_eq!(vault.saved().unwrap().tokens.refresh, "otro");
    }

    #[tokio::test]
    async fn closing_waits_for_the_renewal_but_not_forever() {
        let server = Server::start(|_| (200, RENEWED.to_owned())).await;
        let vault = Arc::new(Memory::default());
        for (limit, saved) in [(Duration::ZERO, None), (Duration::from_secs(5), Some("otro"))] {
            let session = Session::new(reqwest::Client::new(), vault.clone(), stored(&server.address, 0));
            let before = server.requests().len();
            tokio::select! {
                biased;
                () = server.received(before + 1) => {}
                _ = session.access_token(None) => panic!("the server had not answered yet"),
            }
            session.close(limit).await;
            assert_eq!(vault.saved().map(|stored| stored.tokens.refresh).as_deref(), saved);
        }
    }

    #[tokio::test]
    async fn a_refused_renewal_ends_the_session_but_a_failure_does_not() {
        let server = Server::start(|n| if n == 1 { (503, String::new()) } else { (400, String::new()) }).await;
        let vault = Arc::new(Memory::with(stored(&server.address, 0)));
        let session = Session::new(reqwest::Client::new(), vault.clone(), stored(&server.address, 0));
        assert!(session.access_token(None).await.unwrap_err().is_passing());
        assert!(vault.saved().is_some());
        assert!(matches!(session.access_token(None).await, Err(Error::SignedOut)));
        assert!(vault.saved().is_none());
        session.ended().await;
        assert!(matches!(session.access_token(None).await, Err(Error::SignedOut)));
    }

    #[test]
    fn never_prints_the_tokens() {
        assert!(!format!("{:?}", stored("https://recetas.example.org", 0)).contains("renovar"));
    }
}
