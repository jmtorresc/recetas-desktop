//! La sesión se guarda en el llavero del sistema con `oo7`: el Secret Service o, en Flatpak, un fichero
//! cifrado con la clave que da el portal de secretos. Nunca en un fichero sin cifrar ni en GSettings.

use recetas_core::auth::{StoredSession, Vault, VaultWrite};

use crate::config::APP_ID;

const ATTRIBUTES: [(&str, &str); 2] = [("application", APP_ID), ("kind", "session")];

pub struct Keyring;

/// La sesión guardada, si la hay. Una que no se entienda (la guardó otra versión) es como no tenerla.
pub async fn load() -> Result<Option<StoredSession>, String> {
    let keyring = open().await?;
    let items = keyring.search_items(&ATTRIBUTES).await.map_err(|e| e.to_string())?;
    let Some(item) = items.first() else { return Ok(None) };
    let secret = item.secret().await.map_err(|e| e.to_string())?;
    Ok(serde_json::from_slice(&secret).ok())
}

impl Vault for Keyring {
    fn write(&self, session: Option<&StoredSession>) -> VaultWrite {
        let secret = session.map(serde_json::to_vec).transpose();
        Box::pin(async move {
            let secret = secret.map_err(|e| e.to_string())?;
            let keyring = open().await?;
            match secret {
                Some(secret) => keyring.create_item("Coquus", &ATTRIBUTES, secret, true).await,
                None => keyring.delete(&ATTRIBUTES).await,
            }
            .map_err(|e| e.to_string())
        })
    }
}

async fn open() -> Result<oo7::Keyring, String> {
    let keyring = oo7::Keyring::new().await.map_err(|e| e.to_string())?;
    keyring.unlock().await.map_err(|e| e.to_string())?;
    Ok(keyring)
}
