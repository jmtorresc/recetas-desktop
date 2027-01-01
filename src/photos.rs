//! Las fotos de las recetas. Se guardan en la caché con el identificador de la foto y el tamaño: su
//! contenido no cambia nunca (docs/api.md#fotos), así que no caducan. Las usadas hace poco se quedan
//! además en memoria, para que al recorrer el listado no parpadeen. Las pequeñas se piden todas, también
//! las que aún no se han visto: sin conexión, cada receta tiene alguna que enseñar.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use recetas_core::library::Library;
use recetas_core::model::Photo;
use recetas_core::{Error, Result};

use crate::client::{Client, cache_dir};

/// Cuántas fotos se quedan en memoria: las de un par de pantallas.
const IN_MEMORY: usize = 48;

/// Lo que ocupan como mucho en el disco; al pasarse, al arrancar se borran las más antiguas, y las
/// pequeñas después de las demás.
const ON_DISK: u64 = 300 * 1024 * 1024;

thread_local! {
    /// La última usada, al final.
    static MEMORY: RefCell<Vec<(String, gdk::Texture)>> = const { RefCell::new(Vec::new()) };
    /// Se están pidiendo las que faltan.
    static FETCHING: Cell<bool> = const { Cell::new(false) };
}

fn directory() -> PathBuf {
    cache_dir().join("photos")
}

/// Los tamaños que da el servidor, del menor al mayor.
const SIZES: [&str; 3] = ["small", "medium", "large"];

/// El nombre en la caché del tamaño que llena `pixels` de ancho.
fn file_name(photo: &Photo, pixels: u32) -> String {
    let url = photo.url_for(pixels);
    let addresses = [&photo.urls.small, &photo.urls.medium];
    named(photo, SIZES[addresses.iter().position(|address| address.as_str() == url).unwrap_or(2)])
}

/// El identificador viene del servidor: lo que no sea de un UUID no llega al nombre del fichero.
fn named(photo: &Photo, size: &str) -> String {
    let id: String = photo.id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    format!("{id}-{size}.webp")
}

/// La foto, si está en memoria.
pub fn ready(photo: &Photo, pixels: u32) -> Option<gdk::Texture> {
    let name = file_name(photo, pixels);
    MEMORY.with_borrow_mut(|memory| {
        let position = memory.iter().position(|(other, _)| *other == name)?;
        let entry = memory.remove(position);
        let texture = entry.1.clone();
        memory.push(entry);
        Some(texture)
    })
}

/// La foto, de la caché o del servidor.
pub async fn load(client: &Client, photo: &Photo, pixels: u32) -> Result<gdk::Texture> {
    let (name, url) = (file_name(photo, pixels), photo.url_for(pixels).to_owned());
    let path = directory().join(&name);
    // La más grande de las guardadas, por si no se puede pedir la que hace falta
    let others: Vec<_> = SIZES.iter().rev().map(|size| directory().join(named(photo, size))).collect();
    let (texture, wanted) = client
        .request(|library| async move {
            // Una copia que no se puede leer se vuelve a pedir
            if let Ok(texture) = gdk::Texture::from_filename(&path) {
                return Ok((texture, true));
            }
            match fetch(&library, &url, &path).await {
                Ok(bytes) => gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes))
                    .map(|texture| (texture, true))
                    .map_err(|e| Error::Data(e.to_string())),
                Err(e) => {
                    let other = others.iter().find_map(|path| gdk::Texture::from_filename(path).ok());
                    other.map(|texture| (texture, false)).ok_or(e)
                }
            }
        })
        .await?;
    if !wanted {
        return Ok(texture);
    }
    MEMORY.with_borrow_mut(|memory| {
        memory.retain(|(other, _)| *other != name);
        memory.push((name, texture.clone()));
        if memory.len() > IN_MEMORY {
            memory.remove(0);
        }
    });
    Ok(texture)
}

/// Pide una foto y la guarda.
async fn fetch(library: &Library, url: &str, path: &Path) -> Result<Vec<u8>> {
    let bytes = library.photo(url).await?;
    if library.account()?.is_none() {
        // Mientras llegaba se ha salido de la cuenta: aquí ya no puede quedar nada suyo
        return Err(Error::SignedOut);
    }
    if let Err(e) = write(path, &bytes) {
        tracing::warn!("could not keep a photo in the cache: {e}");
    }
    Ok(bytes)
}

/// Pide, de una en una, las fotos pequeñas que aún no se tienen. No en una conexión que se paga por lo
/// que se usa.
pub fn fetch_missing(client: &Client) {
    if gio::NetworkMonitor::default().is_network_metered() || FETCHING.replace(true) {
        return;
    }
    let client = client.clone();
    glib::spawn_future_local(async move {
        let fetched = client.request(|library| async move {
            for photo in library.photos()? {
                let path = directory().join(named(&photo, SIZES[0]));
                if !path.exists() {
                    match fetch(&library, &photo.urls.small, &path).await {
                        // Una que ya no existe no impide pedir las demás
                        Err(e) if e.status().is_some() && !e.is_passing() => tracing::info!("a photo is missing: {e}"),
                        other => drop(other?),
                    }
                }
            }
            Ok(())
        });
        if let Err(e) = fetched.await {
            tracing::info!("could not fetch every photo: {e}");
        }
        FETCHING.set(false);
    });
}

/// Escribe el fichero entero o nada: una descarga a medias no puede quedarse con el nombre bueno.
fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory)?;
    }
    let partial = path.with_extension(format!("{}.part", NUMBER.fetch_add(1, Ordering::Relaxed)));
    std::fs::write(&partial, bytes)?;
    std::fs::rename(&partial, path)
}

/// Al arrancar: si ocupan demasiado, fuera las más antiguas, y las pequeñas al final.
pub fn prune() {
    if let Err(e) = prune_directory(&directory(), ON_DISK)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("could not prune the photos: {e}");
    }
}

fn prune_directory(directory: &Path, limit: u64) -> std::io::Result<()> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let metadata = entry.metadata()?;
        let small = entry.file_name().to_string_lossy().contains(SIZES[0]);
        files.push((small, metadata.modified()?, metadata.len(), entry.path()));
    }
    files.sort();
    let mut total: u64 = files.iter().map(|(_, _, size, _)| size).sum();
    for (_, _, size, path) in files {
        if total <= limit {
            break;
        }
        std::fs::remove_file(path)?;
        total -= size;
    }
    Ok(())
}

/// Al salir, no queda ninguna en el disco. Las de la memoria se van con las siguientes.
pub fn clear() {
    if let Err(e) = std::fs::remove_dir_all(directory())
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("could not remove the photos: {e}");
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use recetas_core::model::PhotoUrls;

    use super::*;

    #[test]
    fn names_the_files_after_the_photo_and_its_size() {
        let photo = Photo {
            id: "../0a-1".into(),
            alt: None,
            width: 3000,
            height: 2000,
            urls: PhotoUrls { small: "s".into(), medium: "m".into(), large: "l".into() },
        };
        assert_eq!(
            [600, 1200, 1300].map(|width| file_name(&photo, width)),
            ["0a-1-small.webp", "0a-1-medium.webp", "0a-1-large.webp"]
        );
    }

    #[test]
    fn removes_the_oldest_photos_first_and_the_small_ones_last() {
        let directory = std::env::temp_dir().join(format!("recetas-fotos-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        for (name, age) in [("muy-vieja-small", 400), ("vieja", 300), ("media", 200), ("nueva", 100)] {
            let path = directory.join(name);
            write(&path, &[0; 10]).unwrap();
            let time = SystemTime::now() - Duration::from_secs(age);
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
        }
        prune_directory(&directory, 20).unwrap();
        let left = ["muy-vieja-small", "vieja", "media", "nueva"].map(|name| directory.join(name).exists());
        std::fs::remove_dir_all(&directory).unwrap();
        assert_eq!(left, [true, false, false, true]);
    }
}
