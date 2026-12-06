# Contratos del backend Rust

El binario acepta `-config` y `-web-dir`, también con doble guion. Lee la configuración y sirve los archivos compilados de la galería SolidJS. El único servicio al que delega operaciones del álbum es Immich.

[Diagrama del dominio y flujos de autorización](../docs/architecture.md)

| Módulo | Responsabilidad |
| --- | --- |
| `server`, `middleware`, `request_log` | Seleccionan el método y la ruta, aplican límites, compresión y cabeceras, y registran la petición. |
| `config`, `static_files` | Cargan YAML y variables de entorno. Sirven los archivos y preparan el HTML con la configuración del operador. |
| `share`, `share::credentials` | Verifican las credenciales de la petición, aplican la política de transferencias y construyen la vista pública. |
| `immich` | Envía las peticiones con credenciales del enlace, gestiona el token v3, decodifica las respuestas y reconstruye los álbumes. |
| `share::read`, `share::media`, `og` | Sirven datos del enlace, miniaturas, originales, vídeo y raw. El HTML de cada enlace recibe las etiquetas OpenGraph que permiten sus credenciales. |
| `download` | Valida la selección, prepara los archivos, publica el progreso y entrega el ZIP. |
| `upload` | Comprueba duplicados, transmite subidas y administra el espacio, las cuotas y la cancelación de sesiones por fragmentos. |

Los handlers comparten un `Arc<AppState>`. Cada petición recibe sus propias `Credentials`. El indicador `slug` distingue los dos prefijos incluso cuando el identificador tiene el mismo texto. `CheckedShare` conserva el resultado de Immich, las credenciales efectivas y la comprobación que autorizó el acceso. El handler usa las credenciales devueltas para las consultas posteriores.

`AppState` aplica las decisiones de acceso de Immich a las sesiones y a los permisos de medios en caché. Crear una sesión requiere que la comprobación siga vigente. Una comprobación revocada no puede repoblar la caché. Un error transitorio conserva la sesión y una denegación de un recurso multimedia queda limitada a esa respuesta.

Las peticiones de JSON tienen un plazo de 30 segundos. Las de medios limitan la espera de cabeceras y los periodos sin lectura. El envío del archivo reensamblado concede a Immich cinco minutos para contestar una vez consumido el cuerpo.

La suite HTTP ejecuta cada método y ruta con los dos formatos de enlace. [Inventario](../e2e/contract/routes.tsv)
