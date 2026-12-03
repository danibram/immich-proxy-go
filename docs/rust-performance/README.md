# Rendimiento de Go y Rust en Docker

Registro histórico de la migración. Los comandos y las rutas de este informe corresponden al [checkout v1.20.0](https://github.com/danibram/immich-proxy-go/tree/v1.20.0/). La arquitectura actual se describe en [ADR-013](../adrs/013-rust-backend.md).

El ensayo mide el coste para el proxy de abrir una galería compartida. La decisión para la CX23 depende del tiempo de CPU por visita, la memoria máxima del proceso y la latencia que percibe el lector. La prueba local compara las imágenes que pasaron la matriz funcional. [Informe de paridad](../rust-parity/README.md)

La siguiente medición compara también el Rust optimizado e Immich directo con las conexiones calientes. [Coste añadido por el proxy](optimization.md)

## Carga de galería

- Usar las imágenes de entrega en Linux arm64 y la misma base de Immich 3.4.2 con 24 fotos y un vídeo. El generador de carga y los servicios de Immich se ejecutan fuera del contenedor medido. El generador accede al proxy por la red de Docker.
- Limitar el proxy a dos CPU visibles, dos CPU de cuota y 4 GiB de memoria, con el intercambio desactivado. Usar idéntica configuración y conservar los controles de acceso. El límite general de 5.000 peticiones por minuto permite medir las visitas completas.
- Abrir una galería con cuatro lectores concurrentes. Cada lector reutiliza su conexión HTTP y hace 120 visitas. Cada visita completa lee el JSON del álbum, ocho miniaturas y los primeros 16 KiB del vídeo. El cliente comprueba el número de elementos, los códigos HTTP y el SHA-256 de los nueve cuerpos multimedia contra la referencia Go.
- Iniciar un proceso nuevo por tanda y hacer cuatro visitas de calentamiento. Ejecutar cinco tandas por backend e invertir el orden dentro de cada pareja en las tandas pares. Un error de red, estado o contenido invalida la ejecución.
- Medir latencia por visita completa y visitas por segundo en el generador. Leer los ticks de CPU de usuario y sistema del PID 1 en Linux antes y después de la carga. Leer el máximo de memoria residente de ese proceso desde su arranque. La CPU excluye el trabajo del cliente y de Immich. La latencia sí incluye ambos, más la red local y la comprobación de contenido.

## Resultados locales

Las diez tandas completaron 4.800 visitas y validaron 48.000 respuestas HTTP en la carga medida. En las cinco parejas el proceso Rust consumió menos CPU por visita y tuvo menor pico de memoria residente. Los intervalos de latencia p95 y de visitas por segundo se solapan. [Datos por tanda](gallery-runs.tsv)

| Métrica | Go, mediana [mín., máx.] | Rust, mediana [mín., máx.] |
| --- | ---: | ---: |
| CPU por visita (ms) | 2.60 [2.54, 2.90] | 2.10 [2.06, 2.17] |
| Pico de memoria residente (MiB) | 15.40 [15.27, 15.52] | 5.58 [5.56, 5.59] |
| Latencia p95 por visita (ms) | 59.97 [50.69, 78.79] | 60.40 [50.27, 72.33] |
| Visitas por segundo (visitas/s) | 79.02 [63.40, 86.95] | 75.75 [66.00, 88.92] |

La VM de Docker Desktop disponía de nueve CPU arm64 y 7,75 GiB. La cuota y la afinidad se aplicaron al proxy. Immich y Postgres compartían la VM con el generador y tenían acceso a las otras CPU. Durante una muestra con Go, Docker registró aproximadamente 19 % de CPU para el proxy, 107 % para Immich, 30 % para Postgres y 12 % para el cliente, donde 100 % equivale a un núcleo. El host tenía una carga media inicial de 14,69 sobre 11 CPU lógicas. El resultado caracteriza este álbum con cachés calientes. La máquina de destino usa amd64, y la carga de subidas, el coste en disco de los ZIP y el rendimiento en la red del usuario requieren el ensayo específico de la CX23.

## Repetición

Ejecutar desde la raíz del proyecto con Bash y Docker Compose. El script reutiliza las imágenes locales de entrega. Se puede sustituir el primer paso por la construcción de las imágenes con los destinos Docker `go` y `rust` y sus correspondientes etiquetas `ipp-parity-go:checkout` e `ipp-parity-rust:checkout`. La prueba requiere dos CPU visibles para Docker.

```bash
set -euo pipefail
export COMPOSE_PROJECT_NAME="ipp-perf-$(date +%s)-$$"
export COMPOSE_DISABLE_ENV_FILE=1
export IMMICH_VERSION=release@sha256:fc880c1bf665b4aab1e74c15e56ab871225989cd546536e6b77e771869af06bd
export IPP_E2E_RUNTIME=$(mktemp -d)
compose=(docker compose -f e2e/docker-compose.e2e.yml)
trap '"${compose[@]}" down -v; rm -rf "$IPP_E2E_RUNTIME"' EXIT
docker image inspect ipp-parity-go:checkout ipp-parity-rust:checkout >/dev/null
"${compose[@]}" up -d immich-server
"${compose[@]}" run --rm --build seed >"$IPP_E2E_RUNTIME/seed.log"
scripts/perf/gallery.sh "${COMPOSE_PROJECT_NAME}_default" "$IPP_E2E_RUNTIME/seed.env" > gallery-runs.tsv
```

[Generador de visitas](https://github.com/danibram/immich-proxy-go/tree/v1.20.0/scripts/perf/gallery.py) · [Límites y contadores del proceso](https://github.com/danibram/immich-proxy-go/tree/v1.20.0/scripts/perf/gallery.sh)

## Ensayo en la CX23

1. Repetir la galería en Linux amd64 nativo con las mismas revisiones y recursos. Si Immich comparte máquina con el proxy en el despliegue, incluir sus servicios dentro del presupuesto total y registrar su consumo por separado. Reservar espacio para el sistema, los datos de Immich y los temporales.
2. Medir apertura en frío, galería de 520 elementos y saltos de vídeo en posiciones distintas con 1, 4 y 8 visitantes. Registrar p50, p95, errores, CPU por visita y pico de memoria del proceso y del contenedor. Medir primero el proxy directo y después el mismo recorrido detrás del proxy inverso del despliegue.
3. En una base desechable, medir subida directa y por fragmentos con vídeos de 100 y 512 MiB y descargar una selección como ZIP mientras se navega. Comprobar el checksum final, la integridad del ZIP y la liberación de temporales. Registrar MiB/s, espacio temporal máximo, CPU por GiB, p95 de la galería y rechazos por cuota. Restaurar los datos iniciales antes de cada tanda para que la deduplicación haga el mismo trabajo en ambos servidores.
4. Comparar cinco parejas por escenario con orden alterno. Para elegir el backend de producción, comprobar que el ahorro se repite en amd64, que ambos completan la misma carga y que la variación de latencia y los picos de disco y memoria caben en el presupuesto real de la instancia.
