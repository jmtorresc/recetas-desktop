# Coquus para GNOME

Aplicación de escritorio de Coquus: Rust, GTK 4 y libadwaita, empaquetada en Flatpak. Sigue las [guías de interfaz de GNOME](https://developer.gnome.org/hig/).

Coquus es un recetario para una casa: las recetas con sus ingredientes, pasos y fotos, para consultarlas y cocinar con ellas. Tiene tres aplicaciones, las tres software libre: [Android](https://github.com/jmtorresc/recetas-android), [GNOME](https://github.com/jmtorresc/recetas-desktop) y [web](https://github.com/jmtorresc/recetas-web). Todas se conectan a un servidor de Coquus, cuyo código no es público.

Este es uno de los cuatro repositorios de Coquus: el del servidor (`recetas-server`: API, despliegue y documentación, no público) y uno por aplicación. Para desarrollar, este se clona dentro del repositorio del servidor con el nombre `Desktop`, junto a `Web` y `Android`. Las rutas `docs/…`, `Api/…`, `marca/…` y `./comprobar` que aparecen en este documento y en los comentarios del código se refieren a esa disposición: son del servidor. Los cambios de esta aplicación se confirman, se etiquetan (`desktop-vX.Y.Z`) y se suben aquí.

Hace esto:

- **Recorrer** las recetas por categoría, por etiqueta o solo las favoritas, ordenadas por título, por las últimas añadidas o por las mejor valoradas.
- **Buscar** por plato, por ingrediente o por cualquier palabra de la receta: basta con empezar a escribir.
- **Buscar desde GNOME**: al escribir en la vista de actividades salen las recetas que casan, aunque la aplicación esté cerrada.
- **Leer** cada receta, con los ingredientes al lado de los pasos, y marcarla como favorita.
- **Apuntar** lo que cada cuenta opina de una receta: su valoración, de una a cinco estrellas, sus notas, que solo ve ella, y los días que la cocina. Las tarjetas y la ficha enseñan la media de todas las cuentas.
- **Escribir** recetas nuevas y cambiar, duplicar o eliminar las que hay. Eliminar se puede deshacer, también con Ctrl + Z.
- **Gestionar** las categorías y las etiquetas, si la cuenta administra: añadirlas, cambiarles el nombre o el icono, ordenarlas y eliminarlas.
- **Ver las fotos** de cada receta, enteras y una a una, acercarlas para ver un detalle, y desde el editor añadirlas, ordenarlas, describirlas y quitarlas.
- **Cambiar las raciones** y tener las cantidades recalculadas, y marcar los ingredientes y los pasos ya hechos.
- **Imprimir** una receta, **exportarla en PDF** como una ficha maquetada, que compone el servidor, y **copiar** su lista de ingredientes, con las raciones elegidas.
- **Cocinar** paso a paso, en letra grande y sin que se apague la pantalla, con temporizadores que suenan y avisan aunque se esté en otra aplicación.
- **Usarla sin conexión**: el recetario entero está en el equipo, y lo que se cambia se envía después.

## Organización

| Carpeta | Contenido |
|---|---|
| `core/` | sin nada de GTK: los modelos de la API (`model.rs`), los filtros del listado (`query.rs`), las peticiones (`api.rs`), el inicio de sesión y la renovación del token (`auth.rs`), la copia local en SQLite (`store.rs`), el buscador de la copia (`search.rs`), lo que se ha hecho y falta por mandar (`changes.rs` y `outbox.rs`), lo que une la API con la copia (`library.rs`), el cálculo de las cantidades (`scale.rs`), lo que se edita de una receta y cómo se envía (`form.rs`), lo ya hecho de cada receta y los temporizadores (`kitchen.rs`) y las portadas dibujadas, las mismas que en la web (`rings.rs`) |
| `src/` | la aplicación. `client.rs` une el núcleo con la interfaz y sincroniza, `runtime.rs` lleva las peticiones a otro hilo, `keyring.rs` guarda la sesión en el llavero, `photos.rs`, las fotos en la caché, `kitchen.rs` cuenta el tiempo, avisa y hace sonar los temporizadores, `print.rs` reparte una receta en hojas de papel y `search_provider.rs` contesta a la búsqueda de GNOME |
| `src/widgets/` | las vistas: `browser.rs` (el armazón), `sidebar.rs`, `recipe_list.rs`, `recipe_page.rs` con sus ingredientes (`ingredient_list.rs`), sus pasos (`step_list.rs`) y lo que la cuenta tiene apuntado (`personal_panel.rs`), `photo_viewer.rs` (el visor de fotos) con las suyas (`zoom_picture.rs`, que se acercan), `cook_page.rs` (el modo cocina), `timer_bar.rs`, `editor_page.rs` (el editor) con sus listas de filas (`editor_rows.rs`), `catalogs_dialog.rs` (la gestión de categorías y etiquetas), `unsaved.rs` (qué hacer con lo que no se ha podido guardar), `login_page.rs` y `preferences.rs` |
| `data/` | la entrada del menú, los metadatos, las preferencias (GSettings), los iconos, los estilos y el sonido de los temporizadores |
| `po/` | las traducciones. En el código los textos van en inglés |
| `build-aux/` | los guiones de comprobación, de empaquetado, de iconos y del sonido |

Las vistas leen siempre la copia local, que tiene todas las recetas, y la vuelven a leer cuando cambia. Lo que se hace se aplica en ella al momento y se manda después: así va igual con conexión que sin ella.

La interfaz está escrita en código, sin Blueprint. Solo el diálogo de atajos es un fichero `.ui`, porque libadwaita lo abre desde ahí.

## Con el teclado

| Atajo | Qué hace |
|---|---|
| escribir, o Ctrl + F | busca en la sección abierta |
| Ctrl + N | empieza una receta nueva |
| Ctrl + E | cambia la receta abierta |
| Ctrl + D | marca la receta abierta como favorita, o la quita |
| Ctrl + Intro | cocina la receta abierta |
| Ctrl + P | imprime la receta abierta, o la guarda en PDF |
| Ctrl + Mayús + C | copia los ingredientes de la receta abierta |
| Alt + ← | vuelve al listado |
| Ctrl + R o F5 | actualiza |
| Ctrl + Z | deshace lo que ofrezca deshacer el aviso que se ve: eliminar una receta o quitarla de favoritas |
| Ctrl + , | abre las preferencias |
| Ctrl + ? | enseña esta lista |
| F10 | abre el menú |
| F11 | pone la ventana a pantalla completa, o la quita |
| Ctrl + W y Ctrl + Q | cierran la ventana y la aplicación |

En el modo cocina, → y ← (o Av Pág y Re Pág) pasan de paso, ↑ y ↓ desplazan uno que no quepa, F9 enseña o esconde los ingredientes y Escape sale.

En el visor de fotos, ← y → (o Re Pág y Av Pág) pasan de una a otra, y Ctrl + +, Ctrl + − y Ctrl + 0 la acercan, la alejan y la vuelven a enseñar entera. Con la foto acercada, las flechas la recorren. Con el ratón, la rueda la acerca donde esté el puntero, dos pulsaciones seguidas la acercan o la enseñan entera, y se arrastra.

Los campos, los interruptores y los botones con texto tienen tecla de acceso: al mantener pulsada Alt se subraya la letra de cada uno.

En el listado, el tabulador entra en las recetas y sale de ellas; de una a otra se va con las flechas. Al abrir una receta, las flechas la desplazan y el tabulador entra en lo que tiene.

## Accesibilidad

Todo se puede hacer con el teclado y con un lector de pantalla, y se respeta lo que el sistema diga de las animaciones.

- Al abrir una receta, el lector de pantalla dice lo que se sabe de ella: la descripción, el tiempo, las raciones, la categoría…
- Cada paso se lee al pasar por su botón de «hecho». En el modo cocina se dice el paso al entrar y al cambiar de paso.
- Los temporizadores se anuncian al ponerlos y al terminar, y el visor de fotos dice qué foto se ve.
- Al llegar a las estrellas se oye la valoración que tiene la receta, y con «Cocinada hoy», las veces que se ha cocinado.
- Con las animaciones desactivadas nada se desliza. Con «reducir el movimiento» (Configuración → Accesibilidad), las páginas y los pasos del modo cocina se funden en lugar de deslizarse, y las fotos del visor cambian sin transición.

Está probado con Orca 51 en una sesión aislada, leyendo en su registro lo que dice; no con altavoces ni con una línea braille.

## Las guías de GNOME

La interfaz está repasada contra las [guías de GNOME](https://developer.gnome.org/hig/) (diciembre de 2026). En esto se aparta de ellas a propósito:

- Eliminar una receta pregunta antes **y** se puede deshacer. El recetario es de todas las cuentas, y el aviso con «Deshacer» dura diez segundos.
- «Cocinada hoy» lleva una marca además del texto cuando está pulsado: así no se sabe solo por el color.
- El modo cocina usa tamaños de letra propios, para leerlo desde lejos. Siguen al tamaño de letra del sistema.
- No hay página de ayuda en el menú, porque todavía no hay documentación para quien la usa.

## El editor

Los ingredientes y los pasos se escriben uno por fila, como en la web y en Android:

- Intro pasa a la fila siguiente, y Retroceso en una vacía la quita.
- Una fila como «Para la masa:» abre un grupo de ingredientes: cada línea es del último grupo que tiene encima.
- Las filas se ordenan arrastrándolas por su asa, con Alt + ↑ y Alt + ↓ o desde su menú.
- Una lista pegada entera se reparte en filas. La de ingredientes la entiende la API, que le quita las viñetas y reconoce sus grupos.
- Al guardar, la API lee de cada línea nueva la cantidad, la unidad y el ingrediente, que es lo que permite recalcular las raciones.

Las fotos se añaden eligiéndolas con el selector de ficheros del sistema, soltándolas en cualquier parte del editor o pegándolas (ficheros copiados o una imagen, como una captura). Se suben al momento, y la primera es la portada. Admite JPEG, PNG y WebP de 25 MB como mucho, y 20 fotos por receta. Duplicar una receta no copia sus fotos.

Ctrl + S guarda y Escape sale. Sin título, o con fotos aún subiendo, «Guardar» no se puede pulsar, y Ctrl + S dice por qué. Si hay cambios, salir, cerrar la ventana o cerrar la sesión preguntan antes. Si otra persona ha cambiado la receta mientras tanto, se pregunta antes de guardar encima. Sin conexión se guarda en el equipo y se envía después; solo las fotos la necesitan para añadirse.

## Desde la vista de actividades

GNOME enseña las recetas que casan con lo que se escribe en la vista de actividades (`src/search_provider.rs`), con el mismo buscador que la aplicación. Elegir una abre la ventana en su ficha, y «Recetas» en la lista de resultados, el buscador con ese texto.

- Si la ventana ya estaba abierta detrás de otra aplicación, GNOME no la trae delante: avisa con «Coquus está lista», y al pulsar el aviso se ve la receta. En Wayland hace falta un permiso para ponerse delante, y la búsqueda de GNOME no se lo pasa a la aplicación.
- Con el editor o el modo cocina abiertos no se cambia de receta: se avisa y se deja todo como está.
- Si la aplicación está cerrada, GNOME la arranca sin ventana; usa la sesión guardada y termina sola a los 30 segundos de la última búsqueda. Sin sesión no da resultados.
- Busca en la copia local, así que contesta al momento y también sin conexión. Si hace más de 5 minutos que no se sincroniza, lo hace por detrás.
- Se activa y se quita en Configuración → Buscar, como en cualquier otra aplicación. Instalada con Flatpak viene desactivada: Flatpak lo deja así con todas, y hay que activarla ahí la primera vez.

## Sin conexión

La primera vez que se entra se descarga el recetario entero, con las fotos en pequeño. Desde entonces se puede leer, buscar, cocinar, valorar, crear, cambiar y eliminar sin conexión.

- El listado avisa de que no la hay y de cuántos cambios esperan, y la ficha, de que los suyos se enviarán después. Al volver la conexión salen solos, aunque se haya cerrado la aplicación entre tanto.
- Si otra persona ha cambiado o borrado lo mismo, se pregunta qué hacer: quedarse con la suya, con la propia o con las dos. Hasta que se decide, el aviso sigue ahí y no se pierde nada.
- Al cerrar la sesión se avisa de los cambios que se perderían. Si la cierra el servidor, se envían al volver a entrar con la misma cuenta.
- Hace falta conexión para añadir fotos o una fuente y para gestionar las categorías y las etiquetas.

El protocolo y las reglas están en Sincronización (`docs/sincronizacion.md`, en el servidor).

## En papel

«Exportar en PDF…» pide la ficha al servidor (`GET /recipes/{id}/pdf`), que es la misma en la web y en Android, y pregunta dónde guardarla; hace falta conexión. Imprimir no la necesita: la receta se imprime con el diálogo del sistema, que también la guarda en PDF («Imprimir a un archivo»), con las cantidades de las raciones que se estén viendo. Los ingredientes van a un lado y los pasos al otro, como en la web; en un papel estrecho, uno debajo del otro. Con más de una hoja, cada una dice de qué receta es y cuál es.

## Los temporizadores

Al acabar uno, la aplicación suena durante diez minutos como mucho y el escritorio enseña un aviso, con botones para añadir un minuto o pararlo. Mientras haya alguno en marcha, el equipo no se suspende solo.

Cerrada, la aplicación no puede sonar: por eso pregunta antes de cerrarse. Los temporizadores siguen contando y, al volver a abrirla, los que han acabado se ven, pero ya no suenan.

## Desarrollo

Hacen falta Rust ≥ 1.92, GTK ≥ 4.22 y libadwaita ≥ 1.9 con sus cabeceras, Meson, `gettext`, `desktop-file-utils`, `appstream`, y la API en marcha (`docker compose up -d` en el repositorio del servidor). Para el paquete, `flatpak-builder` con `org.gnome.Sdk//51` y la extensión `rust-stable`.

```bash
cargo run
```

Compilada para depurar, propone la API local (`http://localhost:8001`); la versión publicada, https://recetas.jamonete.com. La dirección se cambia en la pantalla de entrada. Sin cifrar solo se admite este equipo.

`cargo run` no instala las traducciones, así que sale en inglés. En español, con Meson:

```bash
meson setup _build --prefix="$HOME/.local"
```

```bash
meson install -C _build
```

Para GNOME Builder está el manifiesto `com.jamonete.Recetas.json`; todavía no se ha probado a compilarla desde él.

### Textos e iconos

Al añadir o cambiar un texto hay que actualizar la plantilla y la traducción:

```bash
meson compile -C _build recetas-pot recetas-update-po
```

Los iconos de las categorías son los de la web y el de la aplicación sale de `marca/`. Se generan (hacen falta los `node_modules` de `Web/`):

```bash
python3 build-aux/icons.py
```

El sonido de los temporizadores, `data/resources/timer.wav`, lo genera `build-aux/sound.py`.

## Pruebas y calidad

`./comprobar desktop`, en el repositorio del servidor, pasa todo lo que tiene que pasar un cambio. Es lo mismo que `build-aux/check.sh`:

- el formato y Clippy sin admitir avisos, con las versiones mínimas de GTK y libadwaita y con las del runtime de GNOME;
- las pruebas: los modelos se comparan con el contrato de la API (`Api/openapi/v1.json`), y la sesión y la copia local van contra un servidor simulado;
- que no falte ninguna traducción, que los metadatos sean válidos y que `cargo-sources.json` esté al día.

Con `--quick` se salta las pruebas.

## Paquete

```bash
build-aux/build-flatpak.sh
```

Deja `dist/recetas-VERSIÓN.flatpak`, que se instala en cualquier equipo. Con `--run`, además la instala para el usuario y la abre. Compila sin red, como Flathub: cada dependencia de `Cargo.lock` tiene que estar en `cargo-sources.json`, y el guion lo actualiza.

Con `--devel` construye la de desarrollo: se instala junto a la publicada, con su propia sesión, el icono con franjas y la API local como servidor propuesto.

Para publicar una versión, escribe sus notas en `data/com.jamonete.Recetas.metainfo.xml.in` y cambia el número en todas partes con:

```bash
build-aux/bump-version.sh X.Y.Z
```

Después, las traducciones (`meson compile -C _build recetas-pot recetas-update-po` y revisar `po/es.po`), `build-aux/check.sh`, y commit, etiqueta y subida en este repositorio:

```bash
git commit -am "Coquus para GNOME X.Y.Z: …"
git tag -a desktop-vX.Y.Z -m "Coquus para GNOME X.Y.Z"
git push origin main desktop-vX.Y.Z
build-aux/build-flatpak.sh
```

La versión se distribuye desde un repositorio Flatpak propio, no desde Flathub. `build-and-publish.sh` la compila, la firma y la sube; quien tiene el repositorio añadido la recibe con `flatpak update` o desde GNOME Software. Necesita el proyecto del repositorio en `~/Proyectos/flatpak.jamonete.com` (o donde diga `FLATPAK_REPO_DIR`), que es quien tiene la clave de firma:

```bash
./build-and-publish.sh              # compila, firma y sube
./build-and-publish.sh --no-deploy  # compila y firma, sin subir
```

Para que se reciba como actualización de la misma aplicación no pueden cambiar ni el identificador del manifiesto (`com.jamonete.Recetas`) ni la rama.

Si la versión usa algo nuevo de la API, el servidor se sube y se despliega antes (`docs/despliegue.md`).

## Seguridad

- **Inicio de sesión** con OAuth 2 (Authorization Code + PKCE S256) en el navegador: la aplicación nunca ve la contraseña. La respuesta llega a `http://127.0.0.1`, a un puerto que solo está abierto mientras se espera.
- **Sesión** en el llavero del sistema o, en Flatpak, cifrada con la clave que da el portal de secretos. El token se renueva de uno en uno, porque el servidor cierra la sesión si ve dos veces el mismo token de renovación.
- **Al salir** se cierra la sesión en el servidor y se borran la copia local y las fotos, también sin conexión, y con ellas lo que quedara por enviar. La siguiente vez, el navegador pregunta con qué cuenta entrar.
- **Permisos de Flatpak:** la red, la ventana y el sonido. No ve los ficheros de la persona.
