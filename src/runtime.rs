//! El runtime de Tokio, para la red. GTK es dueño del hilo principal: las peticiones se lanzan aquí y su
//! resultado se espera desde el bucle de GLib.

use std::sync::OnceLock;

use recetas_core::{Error, Result};

pub fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("recetas-net")
            .enable_all()
            .build()
            .expect("the Tokio runtime starts")
    })
}

/// Ejecuta `future` en Tokio y devuelve su resultado al hilo de la interfaz.
pub async fn run<T: Send + 'static>(future: impl Future<Output = Result<T>> + Send + 'static) -> Result<T> {
    runtime().spawn(future).await.unwrap_or_else(|e| Err(Error::Data(format!("background task failed: {e}"))))
}
