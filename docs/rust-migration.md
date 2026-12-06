# Migración del proxy a Rust

Registro histórico de la migración. Los comandos y las rutas de este informe corresponden al [checkout v1.20.0](https://github.com/danibram/immich-proxy-go/tree/v1.20.0/). La arquitectura actual se describe en [ADR-013](adrs/013-rust-backend.md).

El backend Rust debe poder sustituir al binario Go con la misma web, los mismos enlaces de Immich y la misma configuración. Go seguirá disponible como referencia para las pruebas de contrato y para la comparación de rendimiento en Docker.

## Referencia

El punto de partida es el árbol de trabajo sobre `bc26405`. Incluye cambios locales en los trabajos ZIP, el progreso de las descargas, las subidas y las pruebas de la web. El coordinador registrará la revisión y las huellas de los archivos usados para las pruebas. Ambas imágenes deben incluir la misma compilación de la web.

## Reparto

El coordinador, Sol, mantiene el inventario de rutas, acuerda las interfaces entre módulos, integra las entregas y ejecuta la verificación final. Cada Luna trabaja en archivos asignados y devuelve a Sol los cambios, las pruebas ejecutadas y las diferencias pendientes.

| Responsable | Entrega |
| --- | --- |
| Sol | Binario Rust en `proxy-rs/`, contratos internos, integración, imagen Docker y ejecución de las pruebas sobre ambos binarios. |
| Luna de servidor | Configuración YAML, variables y alias, CLI, enrutado, middleware y cabeceras, límites de peticiones, archivos estáticos, configuración de la web y healthcheck. |
| Luna de lectura | Cliente Immich v2/v3, clave y slug, contraseñas y cookies compatibles, permisos, álbumes, timeline, EXIF, miniaturas, originales, vídeo con Range, raw y OpenGraph. |
| Luna de transferencias | Descargas ZIP con progreso, errores y limpieza. Subida directa, detección de duplicados, sesiones por fragmentos, cuotas, envío final y cancelación. Sol puede repartir ZIP y subidas entre dos personas. |
| Luna de verificación | Inventario independiente a partir del router Go, comparación HTTP, correspondencia con los tests Go y ejecución de los recorridos existentes. |

## Criterio de aceptación

1. Enumerar cada método y ruta desde `proxy/cmd/server/main.go`, incluidos ambos prefijos públicos, redirecciones, rutas comodín y comportamientos implícitos de HEAD y OPTIONS. Vincular cada fila a su implementación Rust y a una prueba ejecutada.
2. Comparar ambos servidores contra datos idénticos. Comprobar códigos, redirecciones, cabeceras relevantes, cuerpos JSON y bytes entregados. Para valores generados, comprobar su significado. Por ejemplo, usar el identificador de un trabajo para consultar su progreso y verificar los nombres y el contenido de su ZIP.
3. Cubrir permisos, caducidad, aislamiento entre enlaces, caché pública y privada, errores de Immich y cookies intercambiadas en ambos sentidos con el mismo secreto. Probar los casos v2 y v3, las peticiones parciales de vídeo, los reintentos, la concurrencia y la recuperación del espacio temporal.
4. Ejecutar las suites Go y Rust y la matriz E2E del repositorio contra ambos backends. Cubrir Caddy, Traefik, Playwright y el límite de cuerpo de Caddy para subidas por fragmentos. Registrar datos de prueba, versiones, comandos, resultados y omisiones. Usar proyectos y volúmenes Docker de prueba aislados.
5. Sol revisa la matriz completa y repite las pruebas sobre el código integrado. Una ruta pendiente, un fallo sin explicar o un caso obligatorio omitido mantienen abierta la migración. El informe distinguirá las pruebas con Immich real de las que usan respuestas controladas.

## Rendimiento

Tras verificar la paridad, el hilo principal preparará el ensayo Docker Go frente a Rust para una CX23 con 2 vCPU, 4 GB de RAM y 40 GB de disco total. El álbum público autorizado permite una comprobación de lectura. Las pruebas de carga, escrituras, errores y permisos usarán los datos del entorno E2E.
