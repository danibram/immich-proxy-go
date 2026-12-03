# Contratos del backend Rust

El binario acepta `-config` y `-web-dir`, también con doble guion. Lee la configuración y sirve los archivos de la misma compilación web que Go. El único servicio al que delega operaciones del álbum es Immich.

| Módulo | Responsabilidad |
| --- | --- |
| `server`, `middleware`, `request_log` | Seleccionan el método y la ruta, aplican límites, compresión y cabeceras, y registran la petición. |
| `config`, `static_files` | Cargan YAML y variables de entorno. Sirven los archivos y preparan el HTML con la configuración del operador. |
| `auth`, `upstream` | Verifican las cookies del proxy y envían a Immich la clave o el slug con sus credenciales. Gestionan el token de Immich v3. |
| `model`, `read`, `timeline` | Decodifican los campos del modelo Go, reconstruyen álbumes v3 y preparan las respuestas públicas con los permisos del enlace. |
| `media`, `og` | Sirven miniaturas, originales, vídeo y raw. El HTML de cada enlace recibe las etiquetas OpenGraph que permiten sus credenciales. |
| `download` | Valida la selección, prepara los archivos, publica el progreso y entrega el ZIP. |
| `upload` | Comprueba duplicados, transmite subidas y administra el espacio, las cuotas y la cancelación de sesiones por fragmentos. |

Los handlers comparten un `Arc<AppState>`. Cada petición recibe sus propias `Credentials`. El indicador `slug` distingue los dos prefijos incluso cuando el identificador tiene el mismo texto. `Upstream::load` devuelve el enlace, las credenciales que lo abrieron y si Immich identificó una contraseña obsoleta. El handler usa las credenciales devueltas para las consultas posteriores.

Las peticiones de JSON tienen un plazo de 30 segundos. Las de medios limitan la espera de cabeceras y los periodos sin lectura. El envío del archivo reensamblado concede a Immich cinco minutos para contestar una vez consumido el cuerpo.

El inventario HTTP identifica el handler de cada ruta y su correspondencia en Go. [Inventario](../e2e/parity/routes.tsv)
