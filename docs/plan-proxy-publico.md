# Plan para exponer el proxy Rust con Immich privado

Este documento recoge el plan original. Consulta los [límites actuales](specs/config.md#capacity-and-storage) y el [contrato HTTP](specs/api.md) para configurar la versión actual. Las mediciones locales no determinan la capacidad de la CX23.

## Prueba local sobre la base v1.23.0

El 12 de diciembre de 2026 probé la imagen de Docker con Immich v3.4.2 y limité el proxy a dos CPU y 1 GiB de memoria. Un intermediario local contó peticiones activas y envíos a Immich. Cada visita HTTP pidió los datos del álbum por meses hasta reunir ocho fotos y cargó sus ocho miniaturas con un máximo de cuatro peticiones simultáneas. Medí desde la primera petición hasta recibir la última miniatura, sin contar el renderizado del navegador.

En cada fila ejecuté 20 visitas en grupos de uno o cuatro lectores, con un máximo conjunto de ocho visitas por segundo. Las 100 visitas terminaron sin errores. Las ocho miniaturas sumaban entre 6,5 y 8,8 kB según el álbum.

| Archivos | Lectores | p50 | p95 | Pico de peticiones simultáneas a Immich |
| --- | --- | --- | --- | --- |
| 26 | 1 | 35 ms | 52 ms | 4 |
| 26 | 4 | 59 ms | 73 ms | 16 |
| 520 | 1 | 24 ms | 60 ms | 4 |
| 520 | 4 | 41 ms | 46 ms | 16 |
| 520, preparando un ZIP | 4 | 36 ms | 64 ms | 20 |

El álbum de 26 archivos necesitó 18 llamadas a Immich por visita porque las fotos estaban repartidas en varios meses. El de 520 necesitó 12. Preparar y entregar el ZIP añadió 550 llamadas, incluidas las comprobaciones de permisos y pertenencia al álbum. El ZIP de 891.417 bytes pasó la comprobación de integridad de sus 520 entradas en 3,42 segundos desde que se solicitó. El proceso alcanzó 6.796 KiB de memoria residente y consumió 0,53 segundos de CPU en toda la prueba.

Al encadenar visitas sin pausas en otra ejecución, el proxy rechazó cuatro miniaturas y una consulta de galería con HTTP 503 al agotar el presupuesto de peticiones. El límite se mantuvo en 256 envíos por segundo con una ráfaga inicial de 256. Para ajustar la CX23 quedan por medir la latencia hacia el Immich privado, los tamaños de archivo reales y la concurrencia habitual.

## Contexto del plan original

La configuración de producción ya aísla Immich, según el operador. El trabajo del proyecto empieza en el proceso Rust de la CX23. El objetivo es que cualquier combinación de operaciones públicas respete un techo medible de trabajo hacia Immich, incluso con varios visitantes y enlaces válidos.

## Plan para la API pública

1. Poner un máximo a las peticiones que el proxy envía a Immich por segundo y a las que mantiene abiertas a la vez. Reservar parte de esa capacidad para navegar por las galerías mientras se preparan descargas o se suben archivos.
2. Aprovechar el límite por IP que ya existe. Cubrir las miniaturas con un margen que permita cargar una pantalla de fotos de golpe. Mantener el límite específico para los intentos de contraseña. El exceso se rechaza antes de consultar a Immich.
3. Comprobar los permisos del enlace tanto desde la web como llamando directamente a la API. Incluir el caso de un ZIP ya preparado cuando el propietario retira una foto o desactiva las descargas.
4. Probarlo en Docker con un álbum de prueba. Abrir la galería mientras otros visitantes descargan, contar las peticiones que recibe Immich y medir cuánto tardan en aparecer las fotos. Usar esos resultados para elegir los límites de la CX23 y repetir los recorridos habituales de la web.

## Permisos y caché de la galería

Al cargar el álbum, Rust guarda durante cinco minutos la validación del enlace para miniaturas y vídeo. Cada petición de medios sigue usando las credenciales de ese enlace en Immich. Leer una miniatura no prolonga el plazo. Si el enlace caduca antes, la autorización vence con él. La caché vive en el proceso, admite hasta 1.024 entradas y distingue clave, slug y contraseña. Al llenarse, las peticiones sin entrada vuelven a verificar sus credenciales en Immich.

La web comprueba el acceso en segundo plano cada cinco minutos, o antes si conoce la caducidad. Si la comprobación quedó pendiente mientras la pestaña estaba oculta, la hace al volver. Rust consulta el enlace en Immich y devuelve su identificador y caducidad sin pedir los meses del álbum. Durante la espera, el visitante puede seguir viendo fotos. Ante un fallo de red o del servidor, la web conserva la galería y reintenta a los 15 segundos. Si el enlace cambia de propietario lógico al reasignar un slug, caduca, desaparece o exige otra contraseña, la web retira el álbum y el visor. Cuando se requiere una contraseña, muestra el formulario.

Las descargas de originales, las subidas y el acceso al estado o al archivo de un ZIP comprueban los permisos al solicitarse. El ZIP conserva los identificadores de las fotos seleccionadas y del enlace que lo creó. Si falta una de esas fotos, Rust deniega la entrega. Los trabajos listos y fallidos caducan diez minutos después de terminar.

Los archivos estáticos de la web ya aprovechan la caché del navegador. En la CX23 dejaría a cero los plazos de caché HTTP para fotos públicas y protegidas, de modo que las nuevas peticiones pasen por el proxy. Esto también cubre la portada en Rust. Un plazo HTTP positivo elegido por el operador permite que una copia siga disponible durante ese plazo. Las fotos que el visitante ya ha recibido están en su dispositivo.

Si las visitas repetidas justifican otra optimización, probaría primero la revalidación privada de miniaturas en el navegador. El proxy enviaría el identificador de versión de la miniatura a Immich con las credenciales actuales. Solo una respuesta autorizada de Immich permitiría reutilizar los bytes anteriores. Habría que comprobar ese comportamiento en v2 y v3, incluido retirar una foto entre visitas. La medida relevante serían los bytes y las llamadas a Immich que se ahorra una segunda visita. [Peticiones condicionales HTTP](https://www.rfc-editor.org/rfc/rfc9110.html#section-13.2.1)

## Qué justifica el cambio

- El router limita peticiones por IP y exceptúa las miniaturas. Una petición admitida puede originar una lectura por mes del álbum, varias comprobaciones de duplicados o varias descargas con reintentos para preparar un ZIP. Los clientes HTTP reutilizan conexiones, pero el número de conexiones ociosas no limita el trabajo activo. [Router](../proxy-rs/src/server.rs) · [Álbumes](../proxy-rs/src/immich/timeline.rs) · [Comprobación de subidas](../proxy-rs/src/upload/checks.rs) · [ZIP](../proxy-rs/src/download/archive.rs) · [Cliente HTTP](../proxy-rs/src/immich/mod.rs)
- Las lecturas pueden seguir redirecciones a otros orígenes. Rust comprueba el permiso de descarga y la selección antes de servir un ZIP preparado. [Upstream](../proxy-rs/src/immich/mod.rs) · [Entrega del ZIP](../proxy-rs/src/download.rs) · [Propiedad del trabajo](../proxy-rs/src/download/jobs.rs)
- Los cuerpos de contraseña y selección de ZIP se leen sin un máximo explícito de bytes. El límite de trabajos ZIP cuenta los que se están preparando. Los archivos ya preparados y el espacio usado durante su construcción necesitan un presupuesto de disco conjunto con los fragmentos. El registro de acceso guarda la ruta, que puede contener la clave del enlace. [Contraseña](../proxy-rs/src/share/read.rs) · [Trabajos](../proxy-rs/src/download/jobs.rs) · [Registro](../proxy-rs/src/request_log.rs)

## 1. Limitar cada envío HTTP a Immich

El primer cambio afecta a `immich/mod.rs`, `config.rs` y sus pruebas. Reutilizar el cliente existente. Introducir un único punto de admisión por instancia para los envíos de API, medios y subidas, incluidos los que hace el propio cliente para autenticar o seguir una redirección. Conservar los clientes de transporte y sus plazos específicos. Propagar la saturación hasta el handler para que el visitante reciba la respuesta prevista.

El router conserva sus límites por visitante. El cliente aplica, antes de cada envío, un límite global de frecuencia con ráfaga acotada y un límite global de operaciones simultáneas. Incluye login, miniaturas, cada mes del álbum, cada intento de un ZIP, comprobaciones de duplicados y redirecciones autorizadas. El permiso de concurrencia dura hasta que termina o se cancela el cuerpo de la respuesta, incluido un vídeo lento.

Separar dentro del presupuesto global el trabajo interactivo y el de fondo. Un ZIP o una subida no deben ocupar todas las plazas de navegación. Si se agota el cupo de un visitante, devolver 429. Si se agota la capacidad global, rechazar pronto con 503 y Retry-After. Las colas, si se justifican, tendrán capacidad y espera máximas. Una saturación local no debe disparar reintentos al origen.

**Aceptación.** Un origen simulado contabiliza cada envío y cada cuerpo abierto. Con el límite de prueba fijado en dos, el contador nunca llega a tres, incluso con distintos enlaces, IP y rutas. La cancelación libera la plaza. Un trabajo en segundo plano deja capacidad a una lectura interactiva. La prueba de frecuencia comprueba la ráfaga y la recuperación con reloj controlado. Los valores para producción se eligen con mediciones de CPU, p95 y ancho de banda de la CX23. El límite se aplica a una instancia del proxy, por lo que añadir réplicas exige repartirlo o coordinarlo.

## 2. Hacer explícita la autorización y el destino

Representar el enlace autorizado con sus credenciales efectivas, caducidad y permisos. Exigir la operación correspondiente antes de leer un original, aceptar una subida, consultar un trabajo o servir un ZIP. Para entregar un ZIP preparado, comprobar que el enlace permite descargar y aún contiene todos los elementos. Mantener separados clave y slug. Definir qué ocurre al cambiar la contraseña, eliminar una foto o revocar una descarga. Las nuevas peticiones protegidas deben fallar cerradas si no se puede validar el permiso. Un archivo ya entregado al navegador queda bajo control del destinatario.

Permitir únicamente rutas, métodos y parámetros conocidos. Fijar el origen de destino en configuración del operador. Por defecto, rechazar los cambios de origen. Cuando una instalación requiera almacenamiento externo, admitir únicamente orígenes HTTPS exactos y declarados, validar cada salto y enviar exclusivamente las cabeceras necesarias. Evitar claves de administrador. Mantener los identificadores de enlaces, contraseñas, cookies y URLs firmadas fuera de los logs y métricas que emite Rust.

**Aceptación.** Probar enlaces abiertos y protegidos, rotación de contraseña, caducidad, cambios de permisos y retirada de un elemento después de preparar un ZIP. Un destino de prueba fuera de la lista recibe cero peticiones. El almacenamiento autorizado conserva el rango de vídeo y no recibe secretos del enlace. Una búsqueda de valores centinela en logs no encuentra credenciales.

## 3. Acotar memoria, disco y tiempo

Limitar los cuerpos pequeños antes de deserializarlos, incluso sin Content-Length, y fijar máximos de elementos por operación. Cobrar los bytes de los fragmentos, archivos intermedios y ZIP finales antes de escribirlos. Mantener la reserva mientras se sirve el archivo y liberarla en éxito, error, caducidad o cancelación. Acotar el número de trabajos terminados y el tamaño de las tablas de visitantes, sesiones y cachés. Evitar que el volumen de temporales compita con los originales o con Postgres. Mantener una reserva de disco para el sistema.

**Aceptación.** Usar cuotas diminutas en pruebas de componentes para verificar los límites sin llenar el disco. Comprobar cancelación, reinicio, lectura lenta y archivos todavía abiertos al caducar. Contrastar el máximo real de archivos y bytes con el contador interno. Una petición rechazada por tamaño no inicia trabajo en Immich.

## 4. Optimizar dentro de esos límites

Conservar la transmisión por partes de las fotos y los vídeos. Medir llamadas al origen, bytes transferidos, CPU del proxy y de Immich por visita con uno y cuatro lectores. Probar primero la eliminación de lecturas redundantes dentro de la misma petición. Sólo evaluar compartir trabajo entre visitas si hay solapamiento medido y se puede demostrar el aislamiento de credenciales, permisos y contenido revocado. La comparación debe usar los mismos límites de seguridad en ambos candidatos. Más visitas por segundo gracias a más trabajo en Immich no satisfacen el objetivo.

**Aceptación.** Repetir las galerías de 25 y 520 elementos, vídeo parcial, ZIP y subidas. Registrar p50, p95, errores, CPU, RSS, disco temporal y solicitudes reales a Immich por visita. Elegir los valores por defecto en amd64 con tráfico representativo y margen de CPU, RAM y disco para los servicios que compartan la máquina.

## 5. Validar el backend y su imagen

Cada cambio se entrega y revisa por separado. Ejecutar las suites Rust, la suite de contrato HTTP sobre fixtures de Immich v2 y v3 y los recorridos Playwright con Caddy y Traefik. Mantener los contratos de las operaciones autorizadas. Documentar y probar por separado las diferencias intencionadas al revocar permisos, restringir destinos o agotar recursos. Las pruebas de capacidad usarán fixtures privados y una base desechable.

La comparación se ejecutará contra la imagen construida con el Dockerfile del proyecto. Para cada escenario registrar llamadas reales al origen, máximo simultáneo, rechazos y latencia. Mantener los valores de la CX23 como provisionales hasta medirlos en amd64. [Referencia de rendimiento](rust-performance/optimization.md) · [Matriz de compatibilidad](rust-parity/README.md)
