# Paridad del proxy Go y Rust

Registro histórico de la migración. Los comandos y las rutas de este informe corresponden al [checkout v1.20.0](https://github.com/danibram/immich-proxy-go/tree/v1.20.0/). La arquitectura actual se describe en [ADR-013](../adrs/013-rust-backend.md).

El backend Rust implementa las 41 combinaciones de método y ruta del proxy Go. Ambos binarios sirvieron la misma web. Go sigue siendo el destino Docker predeterminado. Para construir Rust se usa `--target rust`, y para seleccionarlo en el entorno E2E, `IPP_BACKEND=rust`. El proceso Rust habla directamente con Immich. [Backend y contratos](../../proxy-rs/CONTRACT.md) · [Inventario con handlers y pruebas](routes.tsv)

La referencia es el árbol local sobre `bc26405f01bd7c3b81467a3c7fa0bc4c0df0c33b`. La primera toma incluyó 186 archivos de Go, web y plan. Durante las pruebas se incorporaron cambios de otra tarea en la web, entre ellos la demo de la portada. Las imágenes finales usan la toma de las 04:53:49 CET del 3 de diciembre de 2026, con 196 archivos. Los fuentes Go conservan las huellas iniciales. [Huellas iniciales](baseline.sha256) · [Referencia integrada](integrated-baseline.sha256)

La migración modificó una prueba de galería. En ambos backends la prueba podía dar por cargada una ventana con cero fotos visibles. Ahora comprueba en la misma observación que haya fotos y que todas estén cargadas, con el mismo límite de dos segundos. [Prueba de galería](../../web/e2e/share-virtual-window.spec.ts)

## Qué se comprobó

| Entorno | Resultado | Evidencia |
| --- | --- | --- |
| Router Go y binarios Linux | 25 registros, 41/41 combinaciones públicas. Cada fila pasó con su método, HEAD, OPTIONS y preflight CORS en v2 y v3. | [Rutas](routes.tsv) |
| Immich controlado en loopback | 408/408 casos coincidieron en Go y Rust. Incluyen permisos, caducidad, caché pública y privada, errores transitorios, reintentos, concurrencia, aislamiento y cancelación. | [Matriz de respuestas](http.tsv) · [Casos y reglas de comparación](https://github.com/danibram/immich-proxy-go/tree/v1.20.0/e2e/parity/README.md) |
| CLI y configuración | Cuatro invocaciones coincidieron en texto y código de salida. Los tres perfiles YAML produjeron las mismas respuestas. Se verificaron alias, datos de petición y ocultación de secretos en el registro. | [CLI y perfiles](cli.tsv) |
| Immich real con la misma base de datos para los dos proxies | 62/62 comparaciones en v2.7.5 y 62/62 en v3.4.2. Cada backend creó un PNG. Ambos leyeron los bytes originales, identificaron el duplicado y aceptaron la cookie emitida por el otro backend. Se verificaron también galería, EXIF, miniaturas, vídeo parcial, raw, ZIP y archivos de la web. | [Immich v2](real-v2.tsv) · [Immich v3](real-v3.tsv) |
| Web compilada en Docker | Los 37 archivos tienen los mismos nombres y SHA-256 en las dos imágenes. | [Go](go-web.sha256) · [Rust](rust-web.sha256) |
| Suites de código | Pasaron seis paquetes Go, incluidos 175 tests principales y 158 subtests. Los seis pasaron también con el detector de carreras. Rust pasó 40 pruebas. Vitest pasó 237 pruebas en 24 archivos y Vite compiló la web. | [Go](go-tests.txt) · [Por test](go-cases.tsv) · [Go con race](go-race.txt) · [Rust](rust-tests.txt) · [Vitest](web-tests.txt) · [Build web](web-build.txt) |
| E2E con Immich v2.7.5 | Cada backend pasó las mismas 256 ejecuciones Playwright, seis recorridos de shell y la subida de cuatro fragmentos con límite de cuerpo. | [Resumen](e2e-v2.tsv) · [Por prueba](browser-v2.tsv) |
| E2E con Immich v3.4.2 | Cada backend pasó 256 ejecuciones Playwright en Chromium, seis recorridos de shell con la matriz de permisos y la subida con límite de cuerpo. Se usaron Caddy 2.9.1, Traefik 3.6.25 y un álbum de 520 elementos. | [Resumen](e2e-v3.tsv) · [Por prueba](browser-v3.tsv) |
| Caducidad de ZIP con reloj real | A los 595 s ambos archivos respondieron 200. Las dos rutas devolvieron 404 y sus directorios quedaron vacíos a los 600,3 s en Go y a los 600,1 s en Rust. | [Medición en Linux](zip-expiry.tsv) |
| Enlace público autorizado | Una petición GET de lectura devolvió HTTP 200 y 2911 bytes de HTML. Las escrituras y las pruebas de permisos se ejecutaron en fixtures locales. | [Registro de lectura](public-smoke.txt) |

Una primera ejecución Go con Immich v2 se interrumpió al editar el script de E2E mientras Bash lo leía. El resultado registrado corresponde a una repetición completa con el script definitivo.

En cada matriz de navegador, los perfiles con descargas y metadatos activos ejecutan 88 pruebas por proxy inverso. Los otros dos perfiles ejecutan 19 cada uno y la protección contra hotlink ejecuta dos. Caddy rechazó con 413 la subida directa de 3.633.058 bytes bajo un límite de 2 MiB. La subida en cuatro fragmentos de hasta 1 MiB devolvió el original con SHA-1 `01941c440fc759b63386c152e4422345092e550e`.

El comparador comprueba estado, redirecciones, cabeceras, contenido JSON y bytes de archivos. En ZIP comprueba orden, nombres, método de compresión y bytes de cada miembro, incluidos nombres repetidos. Verifica los identificadores generados consultando el recurso correspondiente. El orden de campos JSON, el orden de los valores de Vary y el instante de creación del archivo ZIP pueden variar. Los UUID y las imágenes creadas para las pruebas también cambian entre ejecuciones.

La verificación independiente identificó diferencias en HEAD y en el tipo MIME del icono. Al repetirla en Linux se ajustó también el MIME de las fuentes WOFF. La matriz integrada usa los ejecutables Linux extraídos de las imágenes sin cambiar sus listeners. Los binarios Rust del comparador y de Compose tienen el mismo SHA-256. [Verificación independiente](https://github.com/danibram/immich-proxy-go/tree/v1.20.0/e2e/parity/differences.md) · [Correspondencia con los 32 archivos de pruebas Go](https://github.com/danibram/immich-proxy-go/tree/v1.20.0/e2e/parity/go-tests.tsv) · [Versiones e imágenes](versions.txt) · [Huellas del código integrado](source.sha256)

## Diferencias de comportamiento

- Rust identifica una sesión de subida o un trabajo ZIP por el prefijo y el identificador del enlace. Si una clave y un slug tienen el mismo texto, cada enlace conserva sus propios trabajos y sesiones. Go usa el texto para identificar al propietario.
- Al iniciar el almacenamiento de fragmentos, Go comprueba que las entradas de la raíz sean directorios. Rust verifica también los nombres de sesión y sus archivos antes de limpiar restos. Si encuentra contenido ajeno lo conserva y desactiva la subida por fragmentos. La subida directa sigue disponible.
- Rust cuenta los temporales de reescritura contra la cuota de disco. Con la cuota llena acepta repetir un fragmento idéntico. Devuelve 429 si para sustituirlo necesita espacio adicional.
- Cuando Immich redirige una lectura a almacenamiento en otro origen, Rust conserva Range y omite las cabeceras de credenciales del enlace en el nuevo origen. Las escrituras con credenciales sólo siguen redirecciones dentro del origen de Immich.

Los plazos del servidor son 30 segundos de lectura, 60 de escritura y 120 de inactividad. Las pruebas unitarias usan plazos reducidos para comprobar cada fase, incluida la transmisión del cuerpo. El servidor conserva los trabajos ZIP fallidos con estado consultable y respuesta 409 al pedir su archivo. Los trabajos listos caducan a los diez minutos. La comparación de rendimiento queda para el hilo padre.

## Cómo repetirlo

Desde la raíz del checkout, con Cargo 1.91 o posterior, Go, Node, Chromium de Playwright y Docker Compose. Estos comandos guardan los resultados de la repetición en un directorio temporal.

```sh
out=$(mktemp -d)
shasum -c docs/rust-parity/source.sha256 docs/rust-parity/integrated-baseline.sha256
(cd proxy && go test -count=1 -mod=readonly ./... && go test -race -count=1 -mod=readonly ./...)
cargo fmt --manifest-path proxy-rs/Cargo.toml --check
cargo test --manifest-path proxy-rs/Cargo.toml --locked
(cd web && npm ci && npm run build && npm test -- --run --maxWorkers=2)
(cd web && npx playwright install chromium)
python3 -B e2e/parity/inventory.py
docker build --target go -t ipp-local-go .
docker build --target rust -t ipp-local-rust .
IPP_PARITY_ZIP_EXPIRY=true scripts/parity/compare-images.sh ipp-local-go ipp-local-rust "$out"
```

La imagen web usa Node 22. En este host, con Node 26, se ejecutó Vitest con `NODE_OPTIONS=--no-experimental-webstorage` para usar el almacenamiento de su entorno de pruebas. El último comando compara los binarios en un contenedor Linux con red limitada a loopback. La opción de caducidad espera los diez minutos del servidor.

Para el E2E y la comparación de bases de datos, usar proyectos Compose nuevos y ejecutar los dos backends por turnos. Caddy y Traefik escuchan en loopback en los puertos 8080, 8081 y 8082. El script crea y borra los volúmenes del proyecto de prueba entre perfiles. El ejemplo conserva los resultados en `$out`.

```bash
set -e
export COMPOSE_DISABLE_ENV_FILE=1
for series in v2 v3; do
  case "$series" in
    v2) export IMMICH_VERSION='v2@sha256:c15bff75068effb03f4355997d03dc7e0fc58720c2b54ad6f7f10d1bc57efaa5' ;;
    v3) export IMMICH_VERSION='release@sha256:fc880c1bf665b4aab1e74c15e56ab871225989cd546536e6b77e771869af06bd' ;;
  esac
  for backend in go rust; do
    export IPP_BACKEND="$backend" IPP_E2E_LARGE=true
    export COMPOSE_PROJECT_NAME="ipp-parity-$series-$backend-$$"
    export IPP_E2E_RUNTIME="$out/$series-$backend"
    mkdir -p "$IPP_E2E_RUNTIME"
    (
      set -e
      trap 'docker compose -f e2e/docker-compose.e2e.yml --profile "*" down -v --remove-orphans' EXIT
      bash e2e/run.sh --proxy both --with-playwright --keep-up >"$out/$series-$backend.log" 2>&1
      if [[ $backend == go ]]; then
        scripts/parity/compare-seed.sh "$COMPOSE_PROJECT_NAME" "$IPP_E2E_RUNTIME" ipp-local-rust >"$out/real-$series.tsv"
      fi
    )
  done
  python3 scripts/parity/e2e-report.py "$series" "$out/$series-go.log" "$out/$series-rust.log" \
    --cases "$out/browser-$series.tsv" >"$out/e2e-$series.tsv"
done
```

Las etiquetas locales de entrega son `ipp-parity-go:checkout` e `ipp-parity-rust:checkout`. El archivo de referencia incluye el código y las pruebas necesarios para reconstruirlas. SHA-256 `4d274e67a4403869e10d2bcb876a61a992ad73ee573d38660dea9d2dfed80692`. [Limpieza de los proyectos E2E](cleanup.tsv)

Las huellas de imágenes y binarios identifican las compilaciones ensayadas en Linux arm64. La validación no incluyó despliegues, publicación de imágenes ni mediciones de rendimiento.
