//! Cliente de la API v1 (docs/api.md), con el token de la [`Session`].

use std::sync::Arc;
use std::time::Duration;

use reqwest::{Method, RequestBuilder, Response, StatusCode, header};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use url::Url;

use crate::auth::{Session, is_secure};
use crate::error::{Error, Problem, Result};
use crate::form::RecipeBody;
use crate::model::{Envelope, IngredientList, PersonalChange, RecipeChanges, ServerConfig};

const USER_AGENT: &str = concat!("Coquus/", env!("CARGO_PKG_VERSION"), " (GNOME)");

/// Lo que puede tardar en subir una foto por una conexión lenta.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(300);

/// Una foto grande pesa mucho menos; más sería que ha llegado otra cosa.
const MAX_PHOTO: usize = 20 * 1024 * 1024;

/// El cliente HTTP, que comparten todas las peticiones. `language`: el de los mensajes de la API.
pub fn http_client(language: &str) -> Result<reqwest::Client> {
    let mut headers = header::HeaderMap::new();
    if let Ok(language) = header::HeaderValue::from_str(language) {
        headers.insert(header::ACCEPT_LANGUAGE, language);
    }
    Ok(reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .default_headers(headers)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

/// Por qué no vale la dirección de un servidor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressProblem {
    NotAnAddress,
    NotEncrypted,
}

/// La dirección que escribe la persona: `recetas.example.org` es `https://recetas.example.org/`.
pub fn server_address(input: &str) -> std::result::Result<Url, AddressProblem> {
    let input = input.trim().trim_end_matches('/');
    let address = if input.contains("://") { format!("{input}/") } else { format!("https://{input}/") };
    let mut url = Url::parse(&address).map_err(|_| AddressProblem::NotAnAddress)?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(AddressProblem::NotAnAddress);
    }
    if !is_secure(&url) {
        return Err(AddressProblem::NotEncrypted);
    }
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

/// `GET /config`: cómo se entra en este servidor. No pide sesión.
pub async fn server_config(http: &reqwest::Client, server: &Url) -> Result<ServerConfig> {
    let response = check(http.get(endpoint(server, &["config"])?).send().await?).await?;
    Ok(response.json::<Envelope<ServerConfig>>().await?.data)
}

/// Una dirección de la API. Cada parte de la ruta se escapa: un identificador que venga de fuera no
/// puede llevar la petición, con su token, a otro sitio.
fn endpoint(server: &Url, path: &[&str]) -> Result<Url> {
    let mut url = server.join("api/v1").map_err(|e| Error::Data(e.to_string()))?;
    if path.iter().any(|part| matches!(*part, "" | "." | "..")) {
        return Err(Error::Data(format!("not an API path: {path:?}")));
    }
    url.path_segments_mut().map_err(|()| Error::Data(format!("not a server: {server}")))?.extend(path);
    Ok(url)
}

async fn check(response: Response) -> Result<Response> {
    let status = response.status();
    if status.is_success() || status == StatusCode::NOT_MODIFIED {
        return Ok(response);
    }
    // Un error que no viene de la API (el proxy, una página de mantenimiento) no trae explicación
    let problem: Problem = response.json().await.unwrap_or_default();
    Err(Error::Api(Problem { status: status.as_u16(), ..problem }))
}

/// Lo que ha contestado la API, con el `ETag` para no volver a pedirlo si no cambia.
#[derive(Debug, Clone)]
pub struct Fresh {
    pub body: Value,
    pub etag: Option<String>,
}

pub struct Api {
    http: reqwest::Client,
    server: Url,
    session: Arc<Session>,
}

impl Api {
    pub fn new(http: reqwest::Client, server: Url, session: Arc<Session>) -> Api {
        Api { http, server, session }
    }

    /// Manda la petición y, si la API no acepta el token, lo intenta una vez más con uno nuevo.
    async fn send(&self, request: RequestBuilder) -> Result<Response> {
        let mut token = self.session.access_token(None).await?;
        let request = request.header(header::ACCEPT, "application/json");
        let again = request.try_clone();
        let mut result = check(request.bearer_auth(&token).send().await?).await;
        if let Some(again) = again.filter(|_| is_unauthorized(&result)) {
            token = self.session.access_token(Some(&token)).await?;
            result = check(again.bearer_auth(&token).send().await?).await;
        }
        if is_unauthorized(&result) {
            self.session.reject(&token).await;
            return Err(Error::SignedOut);
        }
        result
    }

    /// Como [`Api::send`], para una petición que no se puede copiar: se construye otra vez para el segundo
    /// intento.
    async fn send_built(&self, build: impl Fn() -> Result<RequestBuilder>) -> Result<Response> {
        let mut token = self.session.access_token(None).await?;
        let request =
            |token: &str| Ok::<_, Error>(build()?.header(header::ACCEPT, "application/json").bearer_auth(token));
        let mut result = check(request(&token)?.send().await?).await;
        if is_unauthorized(&result) {
            token = self.session.access_token(Some(&token)).await?;
            result = check(request(&token)?.send().await?).await;
        }
        if is_unauthorized(&result) {
            self.session.reject(&token).await;
            return Err(Error::SignedOut);
        }
        result
    }

    /// Un `GET`. Con el `ETag` de lo que ya se tiene, `None` si sigue valiendo.
    async fn get(&self, path: &[&str], etag: Option<&str>) -> Result<Option<Fresh>> {
        let mut request = self.http.get(endpoint(&self.server, path)?);
        if let Some(etag) = etag {
            request = request.header(header::IF_NONE_MATCH, etag);
        }
        let response = self.send(request).await?;
        if response.status() == StatusCode::NOT_MODIFIED {
            return Ok(None);
        }
        let etag = response.headers().get(header::ETAG).and_then(|value| value.to_str().ok()).map(str::to_owned);
        Ok(Some(Fresh { body: response.json().await?, etag }))
    }

    /// Las recetas que han cambiado desde `cursor`, o todas si falta. Un 410 es que ya no vale.
    pub async fn changes(&self, cursor: Option<&str>) -> Result<RecipeChanges> {
        let query: Vec<_> = cursor.map(|cursor| ("cursor", cursor)).into_iter().collect();
        self.read(&["sync"], &query).await
    }

    pub async fn recipe(&self, id: &str) -> Result<Value> {
        self.read(&["recipes", id], &[]).await
    }

    /// Lo que la API contesta en `data` a un `GET`.
    async fn read<T: DeserializeOwned>(&self, path: &[&str], query: &[(&str, &str)]) -> Result<T> {
        let request = self.http.get(endpoint(&self.server, path)?).query(query);
        Ok(self.send(request).await?.json::<Envelope<T>>().await?.data)
    }

    /// Una lista que se devuelve entera: `categories`, `tags`, `sources` o `units`.
    pub async fn catalog(&self, name: &str, etag: Option<&str>) -> Result<Option<Fresh>> {
        self.get(&[name], etag).await
    }

    pub async fn account(&self) -> Result<Value> {
        self.read(&["me"], &[]).await
    }

    /// Manda un cuerpo y devuelve lo que la API contesta en `data`.
    async fn write<T: DeserializeOwned>(&self, method: Method, path: &[&str], body: &impl Serialize) -> Result<T> {
        let request = self.http.request(method, endpoint(&self.server, path)?).json(body);
        Ok(self.send(request).await?.json::<Envelope<T>>().await?.data)
    }

    /// Apunta algo de la cuenta en una receta y la devuelve como sale en los listados, con la media ya
    /// recalculada. Se puede repetir sin que cambie el resultado.
    pub async fn annotate(&self, id: &str, change: &PersonalChange) -> Result<Value> {
        let body = match change {
            PersonalChange::Favorite(favorite) => json!({ "is_favorite": favorite }),
            PersonalChange::Rating(rating) => json!({ "rating": rating }),
            PersonalChange::Notes(notes) => json!({ "notes": notes }),
            PersonalChange::Cooked { day, cooked: true } => {
                return self.write(Method::POST, &["recipes", id, "cooked"], &json!({ "date": day })).await;
            }
            PersonalChange::Cooked { day, cooked: false } => {
                let request = self.http.delete(endpoint(&self.server, &["recipes", id, "cooked", day])?);
                return Ok(self.send(request).await?.json::<Envelope<Value>>().await?.data);
            }
        };
        self.write(Method::PATCH, &["recipes", id, "personal"], &body).await
    }

    /// Crea una receta, con el identificador que lleve, y la devuelve entera.
    pub async fn create_recipe(&self, body: &RecipeBody) -> Result<Value> {
        self.write(Method::POST, &["recipes"], body).await
    }

    /// Cambia una receta y la devuelve entera. Con `version`, solo si nadie la ha cambiado después.
    pub async fn update_recipe(&self, id: &str, body: &RecipeBody) -> Result<Value> {
        self.write(Method::PATCH, &["recipes", id], body).await
    }

    pub async fn delete_recipe(&self, id: &str) -> Result<()> {
        self.send(self.http.delete(endpoint(&self.server, &["recipes", id])?)).await.map(drop)
    }

    /// Recupera una receta borrada y la devuelve entera.
    pub async fn restore_recipe(&self, id: &str) -> Result<Value> {
        let request = self.http.post(endpoint(&self.server, &["recipes", id, "restore"])?);
        Ok(self.send(request).await?.json::<Envelope<Value>>().await?.data)
    }

    /// Sube una foto (JPEG, PNG o WebP) y devuelve la que queda en el servidor, con sus direcciones.
    /// Todavía no es de ninguna receta: hay que ponerla en sus `images` al guardarla. El identificador lo
    /// elige la aplicación.
    pub async fn upload_image(&self, id: &str, name: &str, mime: &str, bytes: &[u8]) -> Result<Value> {
        let url = endpoint(&self.server, &["images"])?;
        let response = self
            .send_built(|| {
                let file = reqwest::multipart::Part::bytes(bytes.to_vec())
                    .file_name(name.to_owned())
                    .mime_str(mime)
                    .map_err(|e| Error::Data(e.to_string()))?;
                let form = reqwest::multipart::Form::new().text("id", id.to_owned()).part("file", file);
                Ok(self.http.post(url.clone()).timeout(UPLOAD_TIMEOUT).multipart(form))
            })
            .await?;
        Ok(response.json::<Envelope<Value>>().await?.data)
    }

    /// Lo que la API entiende de una lista de ingredientes escrita a mano. No guarda nada.
    pub async fn read_ingredients(&self, text: &str) -> Result<IngredientList> {
        self.write(Method::POST, &["ingredients", "parse"], &json!({ "text": text })).await
    }

    /// Añade una entrada a un catálogo (`categories`, `tags` o `sources`) y la devuelve.
    pub async fn create_entry(&self, catalog: &str, body: &impl Serialize) -> Result<Value> {
        self.write(Method::POST, &[catalog], body).await
    }

    /// Cambia una entrada de un catálogo. Solo lo que lleve el cuerpo.
    pub async fn update_entry(&self, catalog: &str, id: &str, body: &impl Serialize) -> Result<Value> {
        self.write(Method::PATCH, &[catalog, id], body).await
    }

    /// Borra una entrada de un catálogo. Las recetas que la usaban se quedan sin ese dato.
    pub async fn delete_entry(&self, catalog: &str, id: &str) -> Result<()> {
        self.send(self.http.delete(endpoint(&self.server, &[catalog, id])?)).await.map(drop)
    }

    /// Cierra esta sesión en el servidor.
    pub async fn sign_out(&self) -> Result<()> {
        self.send(self.http.delete(endpoint(&self.server, &["me", "devices", "current"])?)).await.map(drop)
    }

    /// La ficha de una receta en PDF, con las cantidades por `factor`. La compone el servidor.
    pub async fn sheet(&self, id: &str, factor: f64) -> Result<Vec<u8>> {
        let mut request = self.http.get(endpoint(&self.server, &["recipes", id, "pdf"])?);
        if !crate::scale::is_one(factor) {
            request = request.query(&[("factor", factor.to_string())]);
        }
        let mut response = self.send(request).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() > MAX_PHOTO {
                return Err(Error::Data("the sheet is too big".to_owned()));
            }
        }
        Ok(bytes)
    }

    /// Una foto: su dirección ya va firmada, así que no lleva el token.
    pub async fn photo(&self, url: &str) -> Result<Vec<u8>> {
        let mut response = check(self.http.get(url).send().await?).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() > MAX_PHOTO {
                return Err(Error::Data("the photo is too big".to_owned()));
            }
        }
        Ok(bytes)
    }
}

fn is_unauthorized<T>(result: &Result<T>) -> bool {
    matches!(result, Err(e) if e.status() == Some(401))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Memory, Server, stored};

    fn api(server: &Server) -> Api {
        let stored = stored(&server.address, 900);
        let session = Session::new(reqwest::Client::new(), Arc::new(Memory::default()), stored.clone());
        Api::new(http_client("es").unwrap(), stored.server, session)
    }

    #[test]
    fn completes_the_server_address() {
        let address = |input| server_address(input).map(|url| url.to_string());
        assert_eq!(address(" recetas.example.org/ ").unwrap(), "https://recetas.example.org/");
        assert_eq!(address("https://example.org/recetas").unwrap(), "https://example.org/recetas/");
        assert_eq!(address("http://localhost:8001").unwrap(), "http://localhost:8001/");
        assert_eq!(address("http://recetas.example.org"), Err(AddressProblem::NotEncrypted));
        for wrong in ["", "ftp://example.org", "esto no es"] {
            assert_eq!(address(wrong), Err(AddressProblem::NotAnAddress), "{wrong}");
        }
    }

    #[test]
    fn an_identifier_cannot_change_the_path() {
        let server = Url::parse("https://example.org/recetas/").unwrap();
        let path = |parts: &[&str]| endpoint(&server, parts).map(|url| url.to_string());
        assert_eq!(path(&["recipes", "a/b?c"]).unwrap(), "https://example.org/recetas/api/v1/recipes/a%2Fb%3Fc");
        assert!(path(&["recipes", ".."]).is_err());
    }

    #[tokio::test]
    async fn asks_for_the_sheet_with_the_amounts_on_screen() {
        let server = Server::start(|_| (200, "%PDF-1.7".to_owned())).await;
        let api = api(&server);
        assert_eq!(api.sheet("r1", 1.0).await.unwrap(), b"%PDF-1.7");
        assert_eq!(api.sheet("r1", 1.5).await.unwrap(), b"%PDF-1.7");
        let requests = server.requests();
        assert!(requests[0].starts_with("GET /api/v1/recipes/r1/pdf HTTP"), "{}", requests[0]);
        assert!(requests[1].starts_with("GET /api/v1/recipes/r1/pdf?factor=1.5 HTTP"), "{}", requests[1]);
    }

    #[tokio::test]
    async fn repeats_once_with_a_new_token() {
        let server = Server::start(|n| match n {
            1 => (401, String::new()),
            2 => (200, r#"{"access_token":"nuevo","refresh_token":"otro","expires_in":900}"#.to_owned()),
            _ => (200, r#"{"data":{"name":"Ana","email":"ana@example.org"}}"#.to_owned()),
        })
        .await;
        assert_eq!(api(&server).account().await.unwrap()["name"], "Ana");
        let requests = server.requests();
        assert!(requests[0].contains("Bearer acceso") && requests[0].contains("accept-language: es"));
        assert!(requests[1].starts_with("POST /oauth/token") && requests[2].contains("Bearer nuevo"));
    }

    #[tokio::test]
    async fn signs_out_if_the_new_token_does_not_work_either() {
        let server = Server::start(|n| match n {
            2 => (200, r#"{"access_token":"nuevo","refresh_token":"otro","expires_in":900}"#.to_owned()),
            _ => (401, String::new()),
        })
        .await;
        let api = api(&server);
        assert!(matches!(api.account().await, Err(Error::SignedOut)));
        api.session.ended().await;
        assert_eq!(server.requests().len(), 3);
    }

    #[tokio::test]
    async fn keeps_what_it_has_if_nothing_changed() {
        let server = Server::start(|_| (304, String::new())).await;
        assert!(api(&server).catalog("tags", Some("\"a\"")).await.unwrap().is_none());
        assert!(server.requests()[0].contains("if-none-match: \"a\""));
    }

    #[tokio::test]
    async fn explains_the_errors_of_the_api() {
        let body = r#"{"status":404,"code":"not_found","detail":"No existe."}"#;
        let server = Server::start(move |n| if n == 1 { (404, body.into()) } else { (502, "<html>".into()) }).await;
        let api = api(&server);
        let error = api.recipe("a").await.unwrap_err();
        assert_eq!((error.status(), error.to_string().as_str()), (Some(404), "No existe."));
        let error = api.recipe("a").await.unwrap_err();
        assert!(error.is_passing() && error.to_string() == "HTTP 502");
    }
}
