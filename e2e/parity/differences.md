# Resultados de paridad

El 3 de diciembre de 2026 los dos binarios pasaron las 408 filas de la matriz en macOS arm64. La comparación final encontró cero diferencias. Cada binario usó su propio fixture de Immich v2 o v3. Sol conserva la verificación con binarios Linux sin modificar y las pruebas Docker con Immich real. [Matriz por caso](matrix.tsv)

| Ejecución | Resultado |
| --- | --- |
| Inventario del router Go | 25 registros, 41 combinaciones de método y ruta con ambos prefijos. La tabla de correspondencia incluye los 32 archivos de pruebas Go. |
| Suite Go | Pasaron los seis paquetes con pruebas. El paquete cmd/server carece de pruebas unitarias. |
| Suite Rust | Pasaron 29 pruebas. |
| Comparación HTTP | 408 filas con resultado pass en Go y Rust e igualdad en la comparación. Incluye cookies intercambiadas en ambos sentidos, ZIP con reintento y limpieza del spool de subida. |

## Diferencias que motivaron cambios

| Respuesta | Primera comparación en macOS | Verificación final |
| --- | --- | --- |
| HEAD sobre las 41 rutas | Ambos devolvían 405 y el mismo Allow. Rust añadía Content-Length de cero. Go omitía esa cabecera. La diferencia se repetía en los dos fixtures. | Los dos omiten Content-Length y devuelven un cuerpo vacío. |
| GET /favicon.ico | Go enviaba image/x-icon y Rust enviaba image/vnd.microsoft.icon. Coincidían los bytes. | Los dos envían image/x-icon en macOS. El tipo que Go obtiene del sistema puede variar en Linux. |

## Reproducción

Go 1.24.1, rustc y Cargo 1.91.0, axum 0.8.9, reqwest 0.12.28 y Python 3.14.5. La base Git era `bc26405f01bd7c3b81467a3c7fa0bc4c0df0c33b`. La compilación de Go incluyó los cambios locales en los trabajos ZIP. Los comandos de compilación y ejecución HTTP están en el [README](README.md).

```sh
(cd proxy && go test -count=1 -mod=readonly ./...)
cargo test --manifest-path proxy-rs/Cargo.toml --locked --offline --target-dir "$work/target"
python3 -B e2e/parity/inventory.py
```

| Entrada o resultado | SHA-256 |
| --- | --- |
| proxy/cmd/server/main.go | 52928e43d8cd42c2603cab7559ffdcece7d9f381cc18c74e18360e5dee3b0615 |
| proxy/internal/handlers/share_download.go | 9c53f889845646aa8b8a065b3f8fbea34cc938477aeb84babc131b6f8c474939 |
| proxy/internal/handlers/share_download_jobs.go | 26a314f04c7d52e6bff5d038c817910be2690ba9375596fc62959c4baad1240c |
| Fuentes Rust, Cargo.toml y Cargo.lock antes de ajustar el listener | 2be518548780074aa730691bd01cc2a7a49a22360946edd1c08408e76bf61597 |
| Binario Go enlazado a loopback | 10116f72e2d3e430a7e307a42dbe4a71d9647c4e0a08c50d50103fc1aff7cd6d |
| Binario Rust enlazado a loopback | 8ca59e97683fc73da1018ea9e95a3144910e6d8c83c56c78c50c31bd114757f5 |
| matrix.tsv | 10368b254d02dfe4d99548f2b4afb8763e9b10e0f5c2c7c99c681f5f3c5952c9 |

Las pruebas HTTP verificaron la liberación de archivos tras cancelar o completar una subida y tras preparar un ZIP. La suite Rust probó la retirada del ZIP por caducidad con un plazo corto. La ejecución HTTP terminó antes del plazo normal de diez minutos. La web que sirvieron ambos procesos era el mismo HTML sintético con archivos estáticos de prueba.
