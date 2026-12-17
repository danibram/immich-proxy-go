# Arquitectura del acceso público

Immich decide qué comparte el propietario. El proxy decide cómo presentar ese contenido y gestiona dos operaciones que tienen vida propia, la preparación de un ZIP y la recepción de una subida por fragmentos. En el diseño guiado por el dominio (DDD), el límite de contexto está entre la biblioteca de Immich y el acceso público. Dentro del proxy, las tres áreas comparten el significado de *enlace compartido*. [Vocabulario](../CONTEXT.md)

## Quién decide qué

```mermaid
flowchart TD
    Web["Visitante · galería SolidJS"] --> HTTP["Router HTTP del proxy"]
    subgraph Proxy["Contexto de acceso público · Rust"]
        HTTP --> Share["share · vista y permisos del enlace"]
        HTTP --> Download["download · originales y trabajos ZIP"]
        HTTP --> Upload["upload · archivo y sesión de subida"]
        Download -->|permiso de descarga| Share
        Upload -->|permiso de subida| Share
        Download --> Transfer["transfer · límites y formatos"]
        Upload --> Transfer
        Share --> Client["immich · cliente y traducción v2/v3"]
        Download -->|leer archivos| Client
        Upload -->|enviar archivo| Client
    end
    Client --> Library["Immich · biblioteca, álbumes y permisos del propietario"]
```

| Cuando cambia… | El código que decide está en… |
| --- | --- |
| Qué puede ver, subir o descargar el visitante | [AccessPolicy](../proxy-rs/src/share/policy.rs). El original y el ZIP consultan la misma regla de descarga. La subida comprueba su propio permiso. La calidad del zoom se decide por separado. |
| Qué archivos se pueden servir si se ocultan los metadatos | [PrivacyPolicy](../proxy-rs/src/share/privacy.rs) combina las preferencias del operador y del propietario. También acota la caché HTTP por la autorización y la sesión. |
| Cuántas transferencias admite cada enlace | [TransferPolicy](../proxy-rs/src/transfer.rs) cuenta las descargas por identificador de Immich y calcula las plazas de subida por fragmentos. La [validación](../proxy-rs/src/upload/validation.rs) lee la firma y consulta la misma política para las tres formas de subida. |
| Qué datos recibe la galería | La [vista pública](../proxy-rs/src/share/view.rs) aplica la política a la galería completa, cada mes y la ficha individual. El [modelo de Immich](../proxy-rs/src/immich/model.rs) descarta las coordenadas y la ruta original al leer la respuesta. |
| Cuánto dura un permiso | [LinkExpiry](../proxy-rs/src/share/expiry.rs) fija el límite del enlace para la sesión, la caché de medios, el progreso del ZIP y la subida por fragmentos. |
| Cómo enviar una operación e interpretar su respuesta | [immich](../proxy-rs/src/immich.rs). El adaptador construye las peticiones de [medios y transferencias](../proxy-rs/src/immich/transfers.rs). Entrega un álbum tanto si Immich incluye los archivos en la respuesta como si hay que reconstruirlos a partir de la cronología. [Lectura de álbumes](../proxy-rs/src/immich/timeline.rs) |
| Cómo descargar un archivo | La [descarga individual](../proxy-rs/src/download/original.rs) y el [ZIP](../proxy-rs/src/download/archive.rs) comparten el [tratamiento de nombres](../proxy-rs/src/download/names.rs) y la lectura de [Content-Disposition](../proxy-rs/src/download/disposition.rs). |
| Si un ZIP se puede entregar | [download](../proxy-rs/src/download.rs). Comprueba el enlace y la pertenencia de toda la selección. Los [trabajos](../proxy-rs/src/download/jobs.rs) conservan el estado y la referencia al archivo temporal. |
| Cómo envía la galería un archivo | [limits](../web/src/upload/limits.ts) elige una ruta que admita el tamaño. La [cola](../web/src/upload/queue.ts) decide cuándo iniciar otro intento. El [transporte](../web/src/upload/transport.ts) envía la petición y avisa cuando termina de transmitir el cuerpo. |
| Qué fragmentos pertenecen a una subida | [upload](../proxy-rs/src/upload.rs). La [gestión de sesiones](../proxy-rs/src/upload/spool.rs) controla el espacio temporal, las escrituras simultáneas y la limpieza. La subida directa envía el archivo en la misma petición. |
| Cómo responde el servidor | [response](../proxy-rs/src/server/response.rs) traduce los errores y selecciona las cabeceras de medios. [file](../proxy-rs/src/server/file.rs) sirve los rangos de bytes de estáticos y ZIP. [transport](../proxy-rs/src/server/transport.rs) controla las conexiones y los plazos. |
| Qué método o ruta admite el proxy | [server](../proxy-rs/src/server.rs). El [inventario HTTP](../e2e/contract/routes.tsv) relaciona cada ruta con su handler. |

## Qué ocurre si se revoca un enlace abierto

```mermaid
sequenceDiagram
    participant Web as Galería visible
    participant Proxy as Proxy Rust
    participant Immich
    Web->>Proxy: Abrir el enlace
    Proxy->>Immich: Obtener enlace con sus credenciales
    Immich-->>Proxy: Enlace, permisos y caducidad
    Proxy-->>Web: Vista pública
    Web->>Proxy: Pedir miniatura
    opt Autorización en memoria ausente o caducada
        Proxy->>Immich: Comprobar el enlace
    end
    Proxy->>Immich: Pedir miniatura con credenciales del enlace
    Immich-->>Proxy: Imagen
    Proxy-->>Web: Imagen
    Web->>Proxy: Revalidar en segundo plano con accessOnly=1
    Proxy->>Immich: Consultar acceso actual
    alt Sigue siendo el mismo enlace
        Proxy-->>Web: Identificador y caducidad
    else Immich pide contraseña
        Proxy-->>Web: 401
        Web->>Web: Mostrar formulario de contraseña
    else Acceso denegado, enlace caducado o sustituido
        Proxy-->>Web: Denegación o identificador diferente
        Web->>Web: Cerrar la galería
    end
```

El permiso en memoria dura por defecto 60 segundos en enlaces públicos y 15 en enlaces protegidos. El operador puede elegir entre 0 y 300 segundos. Con 0, el proxy consulta cada petición a Immich. La caducidad del enlace acorta ambos plazos. Se asocia al tipo de ruta, su valor y la contraseña. La galería visible vuelve a consultar a Immich a través del proxy cada cinco minutos o al vencer el enlace. Si la comprobación sufre un fallo transitorio, la galería sigue abierta y reintenta a los quince segundos. El proxy consulta el permiso actual antes de descargar un original, crear o entregar un ZIP e iniciar o completar una subida. [Caché de permisos](../proxy-rs/src/share/grants.rs) · [Revalidación de la galería](../web/src/api/watchShareAccess.ts)

## Cuándo se puede recoger un ZIP

```mermaid
stateDiagram-v2
    [*] --> Processing: Selección autorizada y plaza disponible
    Processing --> Ready: Archivo completo
    Processing --> Failed: Fallo al preparar la selección
    Ready --> [*]: Tras diez minutos
    Failed --> [*]: Tras diez minutos
```

Cada descarga individual, preparación de ZIP y entrega de ZIP ocupa una plaza del enlace. La clave y el slug comparten el límite cuando Immich devuelve el mismo identificador. Si falta, el proxy distingue la ruta por tipo y valor. El proxy libera la plaza al terminar la preparación, cerrar la respuesta o cancelar la operación. Un ZIP en espera de recogida sigue ocupando espacio en disco.

El estado `Ready` describe el archivo en disco. El proxy comprueba el propietario y la caducidad al consultar el progreso, sin llamar a Immich. Para recoger un ZIP protegido, el visitante debe presentar la misma sesión o la misma contraseña explícita con la que inició el trabajo. Si el trabajo empezó en público y el enlace pasó a exigir contraseña, el visitante puede autenticarse para recogerlo.

Antes de servir cualquier ZIP, el proxy vuelve a resolver el enlace y comprueba su identidad, el permiso de descarga y la visibilidad de toda la selección. Si el propietario retira una foto después de preparar el ZIP, el visitante pierde acceso al archivo completo. [Selección y entrega](../proxy-rs/src/download.rs)
