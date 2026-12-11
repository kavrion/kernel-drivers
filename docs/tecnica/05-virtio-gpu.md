# kernel-drivers — virtio-gpu 2D

Volver al [índice](../tecnica.md).

**Estado:** F4.1 M2 implementado en `src/virtio_gpu/`; capa de protocolo,
codec, bookkeeping y driver de polling listos para el transporte virtio-pci
moderno. Sin MMIO, DMA ni `unsafe` en este módulo.

## 1. Alcance y capa

`virtio_gpu` es una capa de protocolo y estado independiente del transporte.
No habla con registros PCI: recibe un adaptador `GpuQueue` que publica una
cadena de dos descriptores (comando legible + respuesta escribible), notifica
el dispositivo y devuelve la longitud usada. El transporte moderno vive en
otro módulo; aquí solo hay bytes little-endian, tablas fijas y una máquina de
estados síncrona.

```text
kernel-gfx / kernel
        │  ResourceSpec, MemEntry, GpuCommand
        ▼
VirtioGpu2D<GpuQueue> ──► ResourceTable (8 recursos, 16 scanouts)
        │
        ▼
GpuQueue::submit / poll_used
        │
        ├── transporte virtio-pci moderno (kernel)
        └── MockGpu (host tests)
```

Módulos:

| Archivo | Responsabilidad |
|---|---|
| `protocol/mod.rs` | Constantes, IDs PCI, estructuras `repr(C)`, formatos y config del dispositivo. |
| `codec/mod.rs` | `GpuCommand`, encoder sin alloc, `Response` y decodificación validada. |
| `resource.rs` | `ResourceSpec`, `Backing`, `Resource`, `ResourceTable`, IDs y scanouts. |
| `device/mod.rs` | Trait `GpuQueue` y driver `VirtioGpu2D`. |
| `mock/mod.rs` | Dispositivo simulado determinista y fallos inyectables. |
| `error.rs` | `GpuError`, `ResponseError` y conversión a `KernelError`. |

## 2. Subconjunto de protocolo

### Cabecera de control

`CtrlHeader` mide 24 bytes:

| Offset | Campo | Tipo |
|---:|---|---|
| 0 | `type_` | `u32` LE |
| 4 | `flags` | `u32` LE (`FLAG_FENCE = 1 << 0`) |
| 8 | `fence_id` | `u64` LE |
| 16 | `ctx_id` | `u32` LE (0 para 2D) |
| 20 | `ring_idx` | `u8` (0) |
| 21 | `padding` | `[u8; 3]` |

Comandos implementados (`cmd::*`):

| Comando | Valor | Tamaño | Respuesta esperada |
|---|---:|---:|---|
| `GET_DISPLAY_INFO` | `0x0100` | 24 | `OK_DISPLAY_INFO` |
| `RESOURCE_CREATE_2D` | `0x0101` | 40 | `OK_NODATA` |
| `RESOURCE_UNREF` | `0x0102` | 32 | `OK_NODATA` |
| `SET_SCANOUT` | `0x0103` | 48 | `OK_NODATA` |
| `RESOURCE_FLUSH` | `0x0104` | 48 | `OK_NODATA` |
| `TRANSFER_TO_HOST_2D` | `0x0105` | 56 | `OK_NODATA` |
| `RESOURCE_ATTACH_BACKING` | `0x0106` | `32 + 16*n` | `OK_NODATA` |
| `RESOURCE_DETACH_BACKING` | `0x0107` | 32 | `OK_NODATA` |
| `GET_CAPSET_INFO` | `0x0108` | 32 | `OK_CAPSET_INFO` |
| `GET_CAPSET` | `0x0109` | 32 | `OK_CAPSET` |

Respuestas: `OK_NODATA=0x1100`, `OK_DISPLAY_INFO=0x1101`,
`OK_CAPSET_INFO=0x1102`, `OK_CAPSET=0x1103`; errores
`ERR_UNSPEC=0x1200`, `ERR_OUT_OF_MEMORY=0x1201`,
`ERR_INVALID_SCANOUT_ID=0x1202`, `ERR_INVALID_RESOURCE_ID=0x1203`,
`ERR_INVALID_CONTEXT_ID=0x1204`, `ERR_INVALID_PARAMETER=0x1205`.

`GET_DISPLAY_INFO` devuelve 16 `DisplayOne` de 24 bytes (rect de 16 bytes +
`enabled` + `flags`), en total 408 bytes. `GET_CAPSET_INFO` devuelve
`capset_id`, `capset_max_version`, `capset_max_size` y padding (40 bytes).

Formatos (`GpuFormat`, todos 32bpp): `B8G8R8A8=1`, `B8G8R8X8=2`,
`A8R8G8B8=3`, `X8R8G8B8=4`, `R8G8B8A8=67`, `X8B8G8R8=68`,
`A8B8G8R8=121`, `R8G8B8X8=134`. Son los valores de `linux/virtio_gpu.h`,
no fourcc del kernel.

Config del dispositivo: `events_read=0x00`, `events_clear=0x04`,
`num_scanouts=0x08`, `num_capsets=0x0c`, `blob_alignment=0x10` (20 bytes).
El módulo expone `GpuConfig` y el bit `EVENT_DISPLAY`.

IDs PCI: vendor `0x1AF4`, legacy `0x100F`, moderno `0x1050`, subtipo `16`.
Cola de control: índice `0`; la cola de cursor (índice `1`) no se usa.

## 3. Codec

`GpuCommand<'_>` es un enum prestado; no asigna memoria. Métodos:

- `command_type()` y `response_type()`;
- `encoded_len()`;
- `encode(fence_id, &mut [u8]) -> Result<usize, GpuError>`.

El encoder escribe la cabecera completa, incluido `FLAG_FENCE` cuando
`fence_id != 0`, y todos los campos en little-endian (`to_le_bytes`). Nunca
hace cast de la estructura `repr(C)` sobre el buffer. Si el buffer es corto
devuelve `BufferTooSmall { needed, provided }`.

`Response::parse(buffer, used_len)`:

1. rechaza `used_len > buffer.len()` como `OversizedResponse`;
2. rechaza `used_len < 24` como `TruncatedResponse`;
3. decodifica la cabecera y convierte cualquier tipo `0x12xx` en
   `GpuError::Device(ResponseError)`;
4. expone `header()`, `payload()`, `used_len()`, `expect_type()`,
   `expect_nodata()`, `expect_fence()`, `display_info()`, `capset_info()` y
   `capset_data()`.

`display_info()` exige 384 bytes de payload (16 × 24) y `capset_info()` 16.
Los bytes por encima de `used_len` se ignoran; el payload nunca se lee fuera
del rango validado.

## 4. Bookkeeping de recursos y scanouts

`ResourceSpec::new(width, height, format)` exige:

- `width > 0` y `height > 0`;
- `pitch = width * 4` sin overflow de `u32`;
- `pitch * height` sin overflow de `u32`.

`ResourceTable` es fija: `MAX_RESOURCES = 8`, `MAX_BACKING_ENTRIES = 8`,
`MAX_SCANOUTS = 16`. Los IDs empiezan en 1, crecen de forma monotónica y
saltan IDs ocupados tras el wrap; nunca se entrega 0. Destruir un recurso
limpia los scanouts que lo referencian.

`attach` valida:

- recurso existente y sin backing previo;
- entre 1 y 8 segmentos;
- cada `addr != 0`, `length > 0` y `addr + length` sin overflow;
- `pitch == width * 4` (`PitchMismatch` en otro caso);
- suma de longitudes ≥ `pitch * height` (`BackingTooSmall`).

`set_scanout(id, resource_id)` exige `id < num_scanouts`; `resource_id = 0`
desactiva el scanout. El driver solo actualiza el bookkeeping después de que el
dispositivo confirma el comando; si el dispositivo devuelve error, se revierte
la creación o el attach.

## 5. Driver `VirtioGpu2D`

```rust
pub trait GpuQueue {
    fn submit(&mut self, command: &[u8], response: &mut [u8]) -> Result<(), GpuError>;
    fn poll_used(&mut self) -> Result<Option<u32>, GpuError>;
}
```

Contrato del adaptador: `submit` publica exactamente dos descriptores, el
primero legible con el comando y el segundo escribible con la respuesta
(`VIRTQ_DESC_F_WRITE`), notifica la cola 0 y mantiene ambos mapeos válidos
hasta que `poll_used` devuelve `Some(used_len)`. La respuesta no debe tocarse
entre ambas llamadas.

`VirtioGpu2D` guarda los buffers de comando (160 bytes) y respuesta (408
bytes) dentro del propio driver, de modo que un timeout no deja al dispositivo
escribiendo en memoria de pila muerta. Mantiene como máximo un comando en
vuelo.

Métodos:

- `new(queue, num_scanouts)` y `with_poll_limit(queue, num_scanouts, limit)`;
- `get_display_info()`, `get_capset_info(index)`;
- `create_resource(spec) -> u32`;
- `attach_backing(id, &[MemEntry], pitch)`, `detach_backing(id)`;
- `set_scanout(scanout_id, resource_id)`;
- `flush(id, rect)`, `transfer_to_host(id, rect, offset)`;
- `destroy_resource(id)`;
- consultas `resource(id)`, `scanout(id)`, `resource_count()`,
  `num_scanouts()`, `in_flight()`.

Cada comando lleva un fence incremental (empieza en 1, vuelve a 1 tras
`u64::MAX`). El driver exige que la respuesta tenga `FLAG_FENCE` y el mismo
`fence_id`; si no, falla con `MissingFence` o `FenceMismatch`.

El polling consume como máximo `poll_limit` vueltas (por defecto
`1_000_000`). Al agotarse devuelve `Timeout` y el driver queda ocupado
(`Busy`) porque el dispositivo puede seguir usando los buffers. La recuperación
correcta es resetear la cola/dispositivo desde el transporte y reconstruir el
driver; no se reutiliza un mando cuyo resultado es desconocido.

## 6. Mock

`MockGpu` implementa `GpuQueue` en memoria:

- cuatro scanouts habilitados: 1024×768, 800×600, 640×480 y 1280×720;
- recursos, attach/detach, flush, transfer, set_scanout y unref;
- capset info determinista (`id = index + 1`, versión 1, tamaño 64);
- errores de dispositivo reales (`INVALID_RESOURCE_ID`, etc.);
- `MockFault::{ResponseType, UsedLenDelta, WrongFence, NoCompletion}`.

Se usa en los tests de `device` y `codec`; también puede adaptarse desde
`kernel-tests` para ejercitar el driver sin QEMU.

## 7. API pública

Re-exportada por `lib.rs`:

`GpuCommand`, `GpuResponse`, `ResponseError`, `GpuError`, `GpuFormat`,
`GpuQueue`, `VirtioGpu2D`, `CtrlHeader`, `Rect`, `DisplayOne`, `DisplayInfo`,
`CapsetInfo`, `MemEntry`, `GpuConfig`, `ResourceSpec`, `Resource`,
`ResourceTable`, `Backing`, `MockGpu`, `MockFault`, `MAX_RESOURCES`,
`MAX_SCANOUTS`, `cmd`, `resp`.

## 8. Límites

- Solo 2D: no hay 3D, virgl, `CTX_*`, blobs, UUID, EDID ni multi-planar.
- No se implementa la cola de cursor (`UPDATE_CURSOR`/`MOVE_CURSOR`).
- Un único fence en vuelo; no hay timestamps ni fences múltiples.
- Polling de la used ring; no hay interrupciones ni MSI-X en este módulo.
- Solo formatos de 32bpp y `pitch == width * 4`; no se valida compresión,
  tiling ni modificadores.
- Capacidades fijas: 8 recursos, 8 segmentos de backing y 16 scanouts.
- `GET_CAPSET` se puede codificar/decodificar con el codec, pero el driver
  solo expone `get_capset_info` (el payload de capset es de tamaño variable).
- Sin MMIO, DMA, IOMMU ni `unsafe`; el transporte y el mapeo de buffers son
  responsabilidad del adaptador.

## 9. Integración con el kernel

### Transporte virtio-pci moderno

1. Negociar `VIRTIO_F_VERSION_1` y **no** ofrecer `VIRTIO_GPU_F_VIRGL`; el
   feature `0` (`VIRGL`) debe quedar desactivado.
2. Leer `num_scanouts` y `num_capsets` del device config en `0x08`/`0x0c`
   antes de crear `VirtioGpu2D`.
3. Configurar la cola de control (índice 0) con el split-ring de
   `virtio.rs`; el adaptador `GpuQueue` escribe el descriptor de comando
   (legible), el de respuesta (`VIRTQ_DESC_F_WRITE`) y actualiza `avail.idx`.
4. `VirtioGpu2D::poll_limit` debe ajustarse al presupuesto de arranque; en
   runtime conviene exponer el driver a un hilo/servicio que pueda resetear la
   cola si hay timeout.

### Backing DMA

`MemEntry::from_phys(PhysAddr, length)` envuelve direcciones físicas ya
mapeadas para el dispositivo. El pitch debe ser `width * 4`; para un
framebuffer contiguo basta un segmento de `pitch * height` bytes. Si se usan
varias páginas no contiguas, se pasan hasta ocho entradas en orden; la suma
debe cubrir el recurso. El IOMMU, si existe, debe programarse antes del
`attach`.

### `/dev/dri`

La correspondencia natural es:

- `drm_mode_create_dumb` → `ResourceSpec` con `width`, `height`, pitch 32bpp;
- handle de GEM → `resource_id` de `VirtioGpu2D`;
- page flip / dirty fb → `transfer_to_host` + `flush`;
- CRTC/scanout → `set_scanout`;
- cierre de handle → `destroy_resource`.

Los ioctls DRM, el nodo `/dev/dri` y la exposición de `kernel-gfx` pertenecen
a `kernel`/`kernel-gfx`; este módulo solo aporta el contrato y el driver de la
cola de control.

## 10. Verificación

```bash
source scripts/env.sh
cargo test -p kernel-drivers --offline
cargo clippy -p kernel-drivers --all-targets --offline -- -D warnings
cargo check -p kernel-drivers --target x86_64-unknown-none --offline
```

Los tests de `protocol` fijan tamaños/offsets de todas las estructuras y los
valores de IDs, comandos, respuestas y formatos. Los de `codec` cubren
buffers cortos, cabeceras truncadas, `used_len` excesivo, payloads truncados,
tipos inesperados, errores de dispositivo, fences y capsets. Los de `resource`
cubren pitch 32bpp, IDs, wrap, backing partido y scanouts. Los de `device` y
`mock` cubren el ciclo completo, rollback por error, timeout/busy y fallos de
longitud/fence.
