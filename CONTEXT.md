# Acceso público a contenido compartido

Immich administra las fotos, los álbumes y sus enlaces. El proxy controla qué puede ver o transferir un visitante a través de uno de esos enlaces.

## Vocabulario

**Enlace compartido**. Permiso que el propietario concede en Immich sobre un álbum o una selección de archivos. El enlace tiene su propio identificador, permisos y caducidad. Dos enlaces al mismo álbum pueden conceder permisos distintos.

**Clave y slug**. Dos formas de resolver un enlace. Una clave en `/share/` y un slug en `/s/` con el mismo texto pueden identificar enlaces diferentes.

**Visitante**. Persona que abre el enlace. El proxy distingue al visitante anónimo, la sesión local y la contraseña explícita al asociar un ZIP o una subida a quien la inició.

**Permiso por operación**. Regla que combina la caducidad del enlace, los permisos de Immich y las opciones del proxy. El permiso de ver una imagen a tamaño completo es independiente del permiso de descargar un archivo.

**Vista pública**. Datos que el proxy entrega al visitante después de aplicar los permisos del enlace, las opciones del operador y las reglas de privacidad. Omite los archivos en la papelera y retira datos privados como la ruta del original.

**Trabajo ZIP**. Encargo temporal de preparar una selección de archivos para un enlace. El visitante puede consultar su progreso y recoger el archivo mientras conserva acceso a toda la selección.

**Sesión de subida**. Transferencia temporal de un archivo por fragmentos, identificada dentro de un enlace. Immich recibe el archivo una vez que el proxy reúne los fragmentos.

[Mapa de módulos y flujos](docs/architecture.md)
