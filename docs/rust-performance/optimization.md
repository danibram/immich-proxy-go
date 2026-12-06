# Cuánto añade el proxy a Immich

Registro histórico de la migración. Los comandos y las rutas de este informe corresponden al [checkout v1.20.0](https://github.com/danibram/immich-proxy-go/tree/v1.20.0/). La arquitectura actual se describe en [ADR-013](../adrs/013-rust-backend.md).

## Lecturas individuales

| Mediana de latencia p50, ms | Immich directo | Rust anterior | Rust optimizado |
| --- | ---: | ---: | ---: |
| Miniatura de 730 bytes | 1,629 | 1,808 | 1,778 |
| Vídeo, primeros 16 KiB | 1,633 | 1,872 | 1,794 |
| Listado de 520 fotos | 25,268 | 32,681 | 29,897 |

El salto por el proxy añadió 0,15 ms a la miniatura y 0,16 ms al rango de vídeo. Para listar 520 fotos, el recorrido directo leyó 124.650 bytes de Immich. El proxy entregó 250.371 bytes de JSON público. Frente al Rust anterior, la CPU por listado bajó de 6,000 a 3,125 ms y el p95 de 38,16 a 34,92 ms. En la tanda más lenta el p95 del nuevo listado alcanzó 101,96 ms. Estos valores resumen seis tandas con conexión y cachés calientes. [Resultados por recorrido y tanda](overhead-optimized.tsv)

## Visita completa con cuatro lectores

Cada backend atendió 2.880 visitas. Rust redujo su CPU por visita en las seis parejas. La mediana cayó un 19 % respecto a Rust anterior y un 34 % respecto a Go. La variación entre tandas fue mayor que la diferencia entre backends en visitas/s. El Rust optimizado ganó dos de las seis parejas de velocidad frente al anterior. En una muestra durante la galería, Immich usó el 121 % de un núcleo y el proxy alrededor del 10 %. [Todas las tandas](gallery-optimized.tsv)

| Mediana de seis tandas | Go | Rust anterior | Rust optimizado |
| --- | ---: | ---: | ---: |
| CPU del proxy por visita, ms | 2,833 | 2,302 | 1,865 |
| Pico RSS del proxy, MiB | 15,47 | 5,58 | 5,34 |
| Visitas/s | 39,58 | 39,59 | 41,68 |
| Latencia p95 por visita, ms | 117,19 | 121,18 | 118,80 |

## Qué cambió

Immich v3 entrega las fotos del álbum en columnas. Rust ahora construye cada foto directamente en el tipo que usa la API pública, elimina los campos privados sobre ese tipo y serializa el álbum una vez. Antes construía objetos JSON intermedios por foto. El servidor usa Tokio y reutiliza conexiones con Immich. Las miniaturas y los vídeos se transmiten según llegan los bytes. [Conversión de las columnas](https://github.com/danibram/immich-proxy-go/blob/v1.20.0/proxy-rs/src/model/bucket.rs) · [Filtrado de metadatos](https://github.com/danibram/immich-proxy-go/blob/v1.20.0/proxy-rs/src/model.rs) · [Respuesta del álbum](https://github.com/danibram/immich-proxy-go/blob/v1.20.0/proxy-rs/src/read.rs)

El registro de acceso toma prestados los campos de la petición, serializa el JSON en memoria y entrega la línea completa a stderr. En 500 peticiones de salud, el contador Linux de escrituras del proceso pasó de 41.502 a 1.002, incluidas las escrituras HTTP. Compose configura el driver local de Docker con tres archivos de 10 MB por contenedor. Los registros siguen disponibles mediante `docker logs`. [Registro en Rust](../../proxy-rs/src/request_log.rs) · [Serialización con Serde](https://docs.rs/serde_json/latest/serde_json/fn.to_writer.html) · [Rotación en Docker](https://docs.docker.com/engine/logging/drivers/local/)

## Cómo se midió

Se usaron imágenes de entrega en Linux arm64, un Immich v3.4.2 local y Postgres con datos de prueba. Cada proxy tenía afinidad y cuota de dos CPU y un límite de 4 GiB. La VM de Docker Desktop tenía nueve CPU y 7,75 GiB compartidos con Immich, la base y el cliente de carga. Las cifras de memoria corresponden al proceso del proxy. La CX23 usa amd64.

La prueba individual reutiliza una conexión y alterna el orden de los tres servidores en seis tandas. En cada tanda lee 128 miniaturas por servidor, 128 rangos de vídeo de 16 KiB y 40 listados de 520 fotos. Comprueba los bytes de la miniatura, el rango y los bytes del vídeo, y todo el JSON público del álbum contra el Rust anterior. Para obtener el mismo listado directamente desde Immich, el cliente consulta el enlace, la cabecera del álbum, la lista de meses y las columnas de cada mes. Verifica los 520 identificadores y su orden. Immich devuelve las columnas originales y el proxy devuelve el JSON público ya filtrado. El tamaño de respuesta del recorrido directo suma todos sus cuerpos.

La visita de galería abre un álbum de 25 elementos, pide ocho miniaturas y lee el inicio de un vídeo. Cuatro lectores hacen 480 visitas por backend y tanda. Cada backend ocupa todas las posiciones de ejecución el mismo número de veces. La CPU se calcula con los ticks de usuario y sistema del PID 1. Las latencias y visitas por segundo incluyen a Immich y al cliente de carga. Los registros de Docker estuvieron activos. [Método de medición de Rust](https://std-dev-guide.rust-lang.org/development/perf-benchmarking.html)

## Pruebas de concurrencia y logs

En una variante, Rust solicitaba dos meses a la vez y conservaba el orden de las fotos. En las seis tandas, la variación de visitas por segundo frente al Rust anterior fue de −3,6 % a +3,2 %. La versión elegida conserva las lecturas secuenciales por álbum. [Tandas de la variante](bucket-concurrency.tsv)

Con cuatro clientes enviando peticiones de salud, escribir cada línea completa con Docker local alcanzó una mediana de 7.804 peticiones/s. Añadir una cola de 128 entradas y un hilo escritor dio 7.905 y elevó el p95 de 0,95 a 1,00 ms. La escritura directa a un archivo dentro del contenedor dio 8.546 peticiones/s, sin rotación ni sincronización forzada a disco en esa prueba. Con un lector artificialmente lento la cola absorbió parte de la ráfaga. Se verificaron los 18.000 identificadores de registro tras el vaciado. [Tandas de escritura](log-sinks.tsv)

## Comprobación funcional

La imagen local `ipp-perf-rust:cx23` contiene el mismo ejecutable que la medición de galería. SHA-256 del binario Linux arm64: `4ec71dc5a83764472dd190624a7580de0c7dfc4c9e481000319523f436e882d9`.

Pasaron 40 pruebas unitarias Rust, 408 casos de contrato y 62 comparaciones contra Go en cada base de Immich real, v2.7.5 y v3.4.2. En la primera base v2, ambos proxies dieron 404 para la portada recién creada. Se repitió el ensayo en una base nueva tras esperar a que Go pudiera leer la portada. Las 62 comparaciones exigieron su estado HTTP previsto.

Con Caddy e Immich v3 pasaron 32 pruebas de Chromium de galería, datos de las fotos, enlaces públicos, contraseña y navegación por el álbum grande. En esta revisión se repitieron esas cinco suites del navegador. La matriz completa de la migración corresponde al binario anterior. [Alcance del contrato y diferencias conocidas](../rust-parity/README.md#diferencias-de-comportamiento)

## Repetición

Seguir la preparación de la base desechable del [ensayo de galería](README.md#repetición), conservar la imagen Rust anterior con la etiqueta `ipp-parity-rust:checkout` y la Go con `ipp-parity-go:checkout`. Dentro del mismo proyecto de prueba, antes de eliminar los volúmenes, ejecutar desde la raíz con Bash.

```bash
docker build --target rust -t ipp-perf-rust:cx23 .
docker compose -f e2e/docker-compose.e2e.yml run --rm --no-deps \
  --entrypoint /bin/bash seed /scripts/seed-large-album.sh
scripts/perf/overhead.sh "${COMPOSE_PROJECT_NAME}_default" \
  "$IPP_E2E_RUNTIME/seed.env" ipp-perf-rust:cx23 > overhead.tsv
IPP_PERF_LOG_DRIVER=local scripts/perf/gallery.sh "${COMPOSE_PROJECT_NAME}_default" \
  "$IPP_E2E_RUNTIME/seed.env" ipp-perf-rust:cx23 > gallery.tsv
```
