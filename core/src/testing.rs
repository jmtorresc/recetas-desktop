//! Lo que comparten las pruebas: un servidor de mentira y un llavero en memoria.

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;
use url::Url;

use crate::auth::{StoredSession, Tokens, Vault, VaultWrite};
use crate::model::{OAuthClients, OAuthConfig, ServerConfig};

/// Contesta a cada petición lo que diga la función, que recibe por qué número va.
pub struct Server {
    pub address: String,
    requests: Arc<Mutex<Vec<String>>>,
    count: watch::Receiver<usize>,
}

impl Server {
    pub async fn start(answer: impl Fn(usize) -> (u16, String) + Send + Sync + 'static) -> Server {
        Server::with_etag(move |n| (answer(n), None)).await
    }

    pub async fn with_etag(
        answer: impl Fn(usize) -> ((u16, String), Option<&'static str>) + Send + Sync + 'static,
    ) -> Server {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (seen, count) = watch::channel(0);
        let log = Arc::clone(&requests);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                while !complete(&request) {
                    match stream.read(&mut buffer).await {
                        Ok(count) if count > 0 => request.extend_from_slice(&buffer[..count]),
                        _ => break,
                    }
                }
                let number = {
                    let mut log = log.lock().unwrap();
                    log.push(String::from_utf8_lossy(&request).into_owned());
                    log.len()
                };
                seen.send_replace(number);
                // Deja sitio a que quien preguntó haga otra cosa antes de contestarle
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                let ((status, body), etag) = answer(number);
                let etag = etag.map(|etag| format!("ETag: {etag}\r\n")).unwrap_or_default();
                let head = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{etag}Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(format!("{head}{body}").as_bytes()).await;
            }
        });
        Server { address, requests, count }
    }

    /// Lo que ha recibido, tal como llegó.
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    /// Espera a que lleguen `count` peticiones.
    pub async fn received(&self, count: usize) {
        self.count.clone().wait_for(|seen| *seen >= count).await.unwrap();
    }
}

/// Si ya han llegado las cabeceras y todo el cuerpo.
fn complete(request: &[u8]) -> bool {
    let text = String::from_utf8_lossy(request);
    let Some((head, body)) = text.split_once("\r\n\r\n") else { return false };
    let length = head
        .lines()
        .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length: ").and_then(|n| n.parse().ok()))
        .unwrap_or(0);
    body.len() >= length
}

#[derive(Default)]
pub struct Memory(Mutex<Option<StoredSession>>);

impl Memory {
    pub fn with(session: StoredSession) -> Memory {
        Memory(Mutex::new(Some(session)))
    }

    pub fn saved(&self) -> Option<StoredSession> {
        self.0.lock().unwrap().clone()
    }
}

impl Vault for Memory {
    fn write(&self, session: Option<&StoredSession>) -> VaultWrite {
        *self.0.lock().unwrap() = session.cloned();
        Box::pin(async { Ok(()) })
    }
}

pub fn config(server: &str) -> ServerConfig {
    ServerConfig {
        oauth: OAuthConfig {
            authorize_url: format!("{server}/oauth/authorize"),
            token_url: format!("{server}/oauth/token"),
            scopes: vec!["recipes:read".into(), "account".into()],
            clients: OAuthClients { desktop: "escritorio".into() },
        },
        account_url: format!("{server}/cuenta"),
    }
}

/// Una sesión cuyo token de acceso caduca dentro de `seconds`.
pub fn stored(server: &str, seconds: i64) -> StoredSession {
    StoredSession {
        server: Url::parse(server).unwrap(),
        config: config(server),
        tokens: Tokens {
            access: "acceso".into(),
            refresh: "renovar".into(),
            expires_at: jiff::Timestamp::now().as_second() + seconds,
        },
    }
}
