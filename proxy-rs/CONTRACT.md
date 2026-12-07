# Contratos del backend Rust

El binario acepta `-config` y `-web-dir`, también con doble guion. Lee la configuración y sirve los archivos compilados de la galería SolidJS. El único servicio al que delega operaciones del álbum es Immich.

[Diagrama del dominio y flujos de autorización](../docs/architecture.md)

| Módulo | Responsabilidad |
| --- | --- |
| `server`, `middleware`, `request_log` | Seleccionan el método y la ruta, aplican límites, compresión y cabeceras, y registran la petición. |
| `config`, `static_files` | Cargan YAML y variables de entorno. Sirven los archivos y preparan el HTML con la configuración del operador. |
| `share`, `share::credentials` | Verifican las credenciales de la petición, aplican la política de acceso por operación y construyen la vista pública. |
| `immich` | Envía las peticiones con credenciales del enlace, gestiona el token v3, decodifica las respuestas y reconstruye los álbumes. |
| `share::read`, `share::media`, `og` | Sirven datos del enlace, miniaturas, originales, vídeo y raw. El HTML de cada enlace recibe las etiquetas OpenGraph que permiten sus credenciales. |
| `download` | Valida la selección, prepara los archivos, publica el progreso y entrega el ZIP. |
| `upload` | Transmite archivos a Immich y administra el espacio, las cuotas y la cancelación de sesiones por fragmentos. |

Los handlers comparten un `Arc<AppState>`. `ShareRef` distingue una clave de un slug aunque tengan el mismo texto. `Credentials` conserva la procedencia de la sesión local. Immich recibe `UpstreamAccess`, que lleva la referencia, la contraseña y el estado del token v3. Si Immich devuelve los datos del enlace y el token al iniciar sesión, el proxy usa esa respuesta para validar la contraseña. Las peticiones que llevan el token omiten la contraseña.

`share` aplica los permisos y la caducidad según la operación. Las vistas de tamaño completo, la descarga y la subida tienen reglas propias. La vista pública usa la misma política para anunciar qué se puede hacer y ocultar los metadatos cuando corresponda. Los handlers de medios y transferencias llaman a operaciones de Immich con nombre. El adaptador elige rutas, cabeceras, plazos y compatibilidad v2/v3.

Cada petición registra un nombre de ruta fijo, el estado, el método, la dirección remota, la duración en segundos y los bytes de respuesta. El registro omite la URL y las cabeceras.

`ShareAccess` conserva las sesiones y los permisos de medios en caché. Los ordena según el inicio de cada comprobación y aplica a ambos las decisiones de Immich. Crear una sesión requiere que la comprobación siga vigente. Una comprobación revocada no puede repoblar la caché. Un error transitorio conserva la sesión y una denegación de un recurso multimedia queda limitada a esa respuesta.

Las peticiones de JSON tienen un plazo de 30 segundos. Las de medios limitan la espera de cabeceras y los periodos sin lectura. El envío del archivo reensamblado concede a Immich cinco minutos para contestar una vez consumido el cuerpo.

La suite HTTP ejecuta cada método y ruta con los dos formatos de enlace. [Inventario](../e2e/contract/routes.tsv)
