# kernel-drivers — virtio

Volver al [índice](../tecnica.md).

## 1. Virtio split-ring (`virtio.rs`)

### Layouts

Solo se modela el **split ring** de virtio 1.0+; los anillos packed no están
implementados.

- `VirtqDesc`: 16 bytes (`addr:u64`, `len:u32`, `flags:u16`, `next:u16`).
- `AvailRing<N>`: `flags:u16`, `idx:u16`, `ring:[u16;N]`, `used_event:u16`.
- `UsedRing<N>`: `flags:u16`, `idx:u16`, `ring:[UsedElem;N]`,
  `avail_event:u16`.
- `UsedElem`: 8 bytes (`id:u32`, `len:u32`).

Los campos opcionales de event suppression se incluyen en las estructuras para
reservar el hueco completo. `QueueLayout::for_size` calcula:

- descriptores: `16 * size`;
- avail: `6 + 2 * size` (incluye `used_event`);
- used: `6 + 8 * size` (incluye `avail_event`).

`size_of::<UsedRing<8>>()` es 72 por el padding final de alineación 4; el
layout lógico usa 70 bytes. El test fija offsets, no el tamaño agregado como
si fuera el tamaño de la región DMA.

### Validación de `VirtioQueue`

`VirtioQueue::new` exige:

- `size` potencia de dos en `1..=32768`;
- tabla de descriptores alineada a 16;
- avail alineada a 2;
- used alineada a 4;
- direcciones físicas no nulas;
- rangos sin overflow de `u64`;
- ausencia de solape entre los tres rangos.

`VirtioError` cubre tamaño inválido, dirección nula, desalineación, overflow
y solape; `From<VirtioError> for KernelError` lo convierte en
`InvalidArgument`. `VirtioDevice` define `device_id`, features, estado,
`queue_max_size`, `setup_queue`, `notify`, `set_status` y `reset`.

Constantes incluidas: flags de descriptor, bits de estado, features
seleccionadas (`INDIRECT_DESC`, `EVENT_IDX`, `VERSION_1`, `ACCESS_PLATFORM`)
y tipos de dispositivo (net, block, console, rng, gpu, input, filesystem).

## 2. Protocolo virtio-blk (`virtio::blk`)

- IDs PCI: vendor `0x1AF4`, legacy `0x1001`, moderno `0x1042`, subtipo block
  `2`.
- Offsets del device config: capacidad low en `0x00`, high en `0x04`.
- Requests: `REQ_IN=0`, `REQ_OUT=1`, `REQ_FLUSH=4`, `REQ_GET_ID=8`.
- Estados: `STATUS_OK=0`, `STATUS_IOERR=1`, `STATUS_UNSUPP=2`.
- Feature bits básicos: barrier, size/seg max, geometry, RO, block size,
  flush, topology, config WCE y multiqueue.
- `VirtioBlkReqHeader` es `repr(C)` y mide 16 bytes (`type_:u32`,
  `reserved:u32`, `sector:u64`), fijado por test de layout.

## 3. Protocolo virtio-net (`virtio::net`)

Constantes y layouts que usa el driver legacy de `kernel/src/virtio_net.rs`:

- IDs PCI: vendor `0x1AF4`, legacy `0x1000`, moderno `0x1041`, subtipo net
  `1`.
- `VIRTIO_NET_HDR_SIZE = 10`: cabecera legacy sin buffers RX fusionables.
  Campos little-endian: `flags:u8`, `gso_type:u8`, `hdr_len:u16`,
  `gso_size:u16`, `csum_start:u16`, `csum_offset:u16`.
- `MTU = 1500`, `ETHERNET_HEADER_SIZE = 14` y
  `MAX_FRAME_SIZE = 1514`.
- `MAC_OFFSET = 0` y `MAC_SIZE = 6`: la MAC son los seis primeros bytes del
  device config; el driver lee dos dwords little-endian y conserva los seis
  bytes bajos.
- Features: `F_MAC = 1 << 5`, `F_STATUS = 1 << 16` y
  `F_MRG_RXBUF = 1 << 15`. El driver de `kernel` solo negocia `F_MAC`; el
  header asume que no hay buffers fusionables.
- `PCI_SUBSYSTEM_ID = 1` identifica el tipo de dispositivo de red.

Este módulo no toca hardware: no define colas, DMA ni transporte. Esas piezas
están en el driver de `kernel` (colas RX/TX, `DmaBuffer` y polling) y en el
transporte legacy de la sección 5.

## 4. Protocolo virtio-9p (`virtio::ninep`)

Constantes que usa el driver legacy de `kernel/src/virtio_9p.rs`; el protocolo
9P2000.L y el cliente viven en `kernel-fs/src/ninep.rs`:

- IDs PCI: vendor `0x1AF4`, legacy `0x1009`, moderno `0x1049`, subtipo 9
  (`device_type::NINEP = 9`).
- `F_MOUNT_TAG = 1 << 0`: feature que debe ofrecer el dispositivo para exponer
  el mount tag.
- `CONFIG_TAG_LEN = 0`: offset del `u16` little-endian con la longitud del tag
  en la configuración del dispositivo.
- `CONFIG_TAG = 2`: offset del primer byte del tag.
- `MAX_TAG_BYTES = 256`: longitud máxima aceptada; el driver exige tag no
  vacío, UTF-8 y dentro del límite.

Este módulo no define colas, DMA ni transporte. El driver de `kernel` negocia
`F_MOUNT_TAG`, lee el tag y publica una cola split con dos descriptores
(request/response); el cliente 9P monta el share en `/host` en modo lectura.
No hay constantes ni soporte de virtio-fs.

## 5. Transporte virtio PCI legacy (`virtio_pci.rs`)

`LegacyVirtioPci<P: PortIo>` encapsula un I/O BAR legacy (`io_base`) y un
backend de puertos. Offsets relativos al BAR:

| Offset | Registro | Ancho |
|---:|---|---|
| `0x00` | device features | 32 |
| `0x04` | driver features | 32 |
| `0x08` | queue PFN | 32 |
| `0x0C` | queue size | 16 |
| `0x0E` | queue select | 16 |
| `0x10` | queue notify | 16 |
| `0x12` | device status | 8 |
| `0x13` | ISR | 8 |
| `0x14` | device config | variable |

Métodos: `device_features`, `set_driver_features`, `queue_max_size`,
`set_queue_pfn`, `notify`, `status`/`set_status`, `read_isr`,
`read_device_config_u32` y `read_capacity_sectors` (u64 little-endian:
low en device config `0x00` y high en `0x04`).

`queue_max_size` y `set_queue_pfn` escriben primero `QUEUE_SELECT` para elegir
la cola. Todos los métodos toman `&mut self` porque el port I/O tiene efectos
laterales; el transporte no implementa `VirtioDevice` (cuyas lecturas toman
`&self`) y se integra mediante sus métodos tipados. Los tests de host usan
`MockPortIo` con un mapa de bytes y un registro de operaciones, así que
verifican la secuencia exacta de accesos sin hardware.
