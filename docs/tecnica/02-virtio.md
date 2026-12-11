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
El tipo GPU tiene su propio documento: [`05-virtio-gpu.md`](05-virtio-gpu.md).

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

## 5. Protocolo virtio-input (`virtio_input`)

El módulo `virtio_input` implementa el protocolo y la máquina de estados del
driver, pero no toca MMIO, puertos ni DMA. La cola de eventos llega por el trait
`EventQueue` (el transporte copia el `used_len` de un descriptor completado) y
los eventos decodificados salen por `EventSink`.

### IDs, colas y features

- `DEVICE_ID = 18` (`VIRTIO_ID_INPUT`); el tipo ya existe como
  `virtio::device_type::INPUT`.
- Vendor PCI `0x1AF4`; legacy `0x1011` (`0x1000 + 18 - 1`); moderno `0x1052`
  (`0x1040 + 18`). QEMU 11.1.3 reporta `1af4:1052` y subsistema `1af4:1100`
  para `virtio-keyboard-pci`, `virtio-mouse-pci` y `virtio-tablet-pci`.
- Cola 0 = eventos (device → driver); cola 1 = status/LED (driver → device), no
  implementada.
- `F_REPEAT = 1 << 0` (`VIRTIO_INPUT_F_REPEAT`) es la única feature específica
  del dispositivo que entiende el driver. `SUPPORTED_FEATURES = F_REPEAT` y
  `VIRTIO_INPUT_F_REPEAT` es el alias con la ortografía del header.
- Tamaños: `EVENT_SIZE = 8`, `config::HEADER_BYTES = 8`, `DATA_BYTES = 128`,
  `DEVIDS_BYTES = 8`, `ABS_INFO_BYTES = 20`; `MAX_EVENT_BUFFER = 512` (64
  eventos por buffer completado).

### Eventos y configuración

`VirtioInputEvent { type_: u16, code: u16, value: i32 }` es `repr(C)` de 8
bytes. `encode`/`decode` usan little-endian (`type`/`code` u16 y `value` u32/i32
en complemento a dos); `validate` acota `EV_MAX = 0x1f`, los códigos y los
valores de `EV_SYN`/`EV_KEY`/`EV_SW`/`EV_LED`. `decode_events` exige que el
buffer sea múltiplo de 8 y valida cada entrada; el polling decodifica primero
en un buffer temporal y solo entrega al sink después de validar el buffer
completo, así que un evento malformado no produce una entrega parcial.

Selectores (`virtio_input::config`): `UNSET = 0`, `ID_NAME = 1`, `ID_SERIAL =
2`, `ID_DEVIDS = 3`, `PROP_BITS = 0x10`, `EV_BITS = 0x11`, `ABS_INFO = 0x12`;
los alias `VIRTIO_INPUT_CFG_*` conservan la ortografía de
`linux/virtio_input.h`.
`ConfigReader::read_config(select, subsel, out)` devuelve el tamaño anunciado
por el dispositivo; los helpers `read_id_name`, `read_id_serial`,
`read_ev_bits`, `read_prop_bits`, `read_devids` y `read_abs_info` validan que
quepa en el buffer y `bitmap_supports`/`trim_name` interpretan bitmaps y
nombres NUL. `VirtioInputDevIds` y `VirtioInputAbsInfo` decodifican sus
payloads; el driver aún no usa ABS.

### Máquina de estados y polling

`VirtioInput` implementa la secuencia `ACK → DRIVER → FEATURES_OK →
DRIVER_OK`:

- `acknowledge()` exige reset y devuelve el status a escribir.
- `negotiate_features(offered, requested)` exige `ACK`, rechaza bits no
  ofrecidos (`FeatureNotOffered`) o fuera del subconjunto
  (`UnsupportedFeatures`), y avanza a `ACK|DRIVER|FEATURES_OK`.
- `confirm_features(status_leido)` trata la ausencia de `FEATURES_OK` como
  `FeaturesRejected` y marca `FAILED`; `driver_ok()` exige `FEATURES_OK`.
- `is_ready`, `fail` y `reset` completan el ciclo. Las features de transporte
  (`VIRTIO_F_VERSION_1`, etc.) no se negocian aquí: son del transporte.

`poll_events(queue, sink)` exige `DRIVER_OK`, decodifica y valida cada buffer
completo antes de entregar nada, filtra `EV_KEY`/`REPEAT` si `F_REPEAT` no se
negoció, cuenta lotes `SYN_REPORT` y `SYN_DROPPED`, mantiene
`pending_batch` y devuelve un `PollReport` con buffers, eventos, lotes,
repetidos filtrados y drops del sink. Si el sink rechaza un evento (cola llena),
el evento se cuenta en `sink_dropped` y el polling continúa. Un buffer
malformado se recicla y devuelve el error tipado sin entregar eventos parciales.

### Mock de host

`virtio_input::mock` ofrece `MockInput` (8 buffers de 64 B, nombre, un bitmap
`EV_BITS`, devids y absinfo fijos) que implementa `EventQueue` y
`ConfigReader`, y `MockSink` (128 eventos, límite de aceptación) que implementa
`EventSink`. `push_buffer`/`recycled`/`pending` permiten probar el reciclado y
la política de drops sin DMA.

### Transportes

- **Moderno PCI**: `1af4:1052`, capabilities common/notify/device; features de
  64 bits; el glue usa `ModernVirtioPci` y publica buffers de eventos en la
  cola 0.
- **Legacy/transicional**: `1af4:1011`, I/O BAR, página de features de 32 bits,
  device config en `0x14`; el protocolo es idéntico. QEMU 11.1.3 no expone la
  variante legacy de input (`info qtree` fuerza `disable-legacy = "on"`), pero
  el contrato se conserva para otros transportes.
- **virtio-mmio / virtio-bus**: `virtio-keyboard-device`, `virtio-mouse-device`
  y `virtio-tablet-device`; solo cambia el acceso a registros.

Evidencia QEMU local (11.1.3):

```text
$ qemu-system-x86_64 -device virtio-keyboard-pci,help
  disable-legacy=<OnOffAuto> ...  event_idx=<bool> ...  packed=<bool>
$ qemu-system-x86_64 -M q35 -device virtio-keyboard-pci \
    -device virtio-mouse-pci -device virtio-tablet-pci -display none -monitor stdio
  Keyboard: PCI device 1af4:1052   (subsystem 1af4:1100)
  Mouse: PCI device 1af4:1052
  Class 2432: PCI device 1af4:1052
$ qemu-system-x86_64 -device help | grep virtio-keyboard
  name "virtio-keyboard-device", bus virtio-bus
  name "virtio-keyboard-pci", bus PCI, alias "virtio-keyboard"
```

La ayuda del dispositivo muestra `event_idx=on`, `indirect_desc=on`,
`packed=off`, `queue_reset=on` y `disable-legacy=auto`; `info qtree` confirma
`disable-legacy = "on"`. El protocolo no depende de esas opciones: el
transporte decide si usa event_idx, indirectos o anillos packed.

### Límites y glue pendiente en `kernel`

Límites de este módulo: no hay dispositivos relativos/absolutos (los eventos
`EV_REL`/`EV_ABS` se decodifican, pero no se interpretan), no hay cola 1/LEDs,
no hay temporizador de repetición (solo se filtra o se deja pasar `REPEAT`) y
no hay capa evdev de ioctls. El glue que falta en `kernel` es:

1. Enumerar PCI (`1af4:1011`/`1052`), resetear, negociar `ACK|DRIVER`,
   `F_REPEAT` opcional, `FEATURES_OK`, `DRIVER_OK`; crear la cola 0 con buffers
   DMA de eventos y notificar.
2. Implementar `EventQueue` sobre la split-ring: `next_buffer` copia el
   `used_len` (múltiplo de 8) del descriptor y `recycle` lo devuelve a avail.
   Implementar `EventSink` en un newtype local que envuelva
   `kernel_gfx::input::EventQueue` (las reglas de orphan impiden hacerlo
   directamente), llame a `set_who(device_index)` y `set_now(reloj)` y haga
   `push` del evento.
3. Exponer `/dev/input/event0` (char 13:64): `read` de `struct input_event` de
   24 B, `poll(POLLIN)` y `EVIOCGNAME(256) = 0x81004506`,
   `EVIOCGBIT(0, 4) = 0x80044520`,
   `EVIOCGBIT(EV_KEY, 96) = 0x80604521`; el `copy_to_user`, el waitqueue y el
   dispatch de ioctls no están en este crate.

## 6. Transporte virtio PCI legacy (`virtio_pci.rs`)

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

## 7. Transporte virtio PCI moderno (`virtio_pci_modern.rs`)

`ModernVirtioPci` implementa virtio 1.0+ sobre la lista de capabilities.
Requiere una capability vendor-specific (`0x09`) con `cfg_type` common (1),
notify (2) y, opcionalmente, ISR (3) y device (4).
`VirtioPciCaps::discover` valida:

- `cap_len >= 16` (20 para notify), `bar < 6` y `length > 0`;
- que la capability quepa en los primeros 256 bytes de config space;
- que `offset + length` no salga del BAR de memoria decodificado;
- una única capability por tipo (duplicados -> `Corrupted`);
- common >= `0x38`, notify >= 2, ISR >= 1.

`ModernVirtioPci::probe(config, address, mapper)` mapea cada ventana con
`kernel_core::mmio::MmioRegion::map`; `from_capabilities` permite construirlo
con ventanas ya mapeadas o con mocks. El tipo es genérico sobre `MmioAccess`
con `MmioRegion` por defecto.

API: `reset`, `read_status`/`set_status`, `read_device_features`,
`set_driver_features`, `negotiate_features(requested, require_version_1)`,
`num_queues`, `queue_max_size`, `setup_queue`, `notify`,
`read_isr`/`ack_interrupt` y accesores de device config (`u8/u16/u32/u64` y
slices). Las features y las direcciones de cola de 64 bits se escriben como dos
accesos de 32 bits; el device config de 64 bits se lee/escribe igual. La
secuencia de negociación es `ACK|DRIVER`, selección de device features 0/1,
escritura de guest features 0/1, `FEATURES_OK` y relectura de status.

`setup_queue` selecciona la cola, comprueba el tamaño máximo, escribe
`queue_size`, desc/avail/used (dos dwords cada uno), lee `queue_notify_off`,
valida `notify_off * multiplier + 2 <= notify.len` y solo entonces escribe
`queue_enable = 1`. Devuelve `SplitQueue`, que reutiliza `VirtioQueue` y añade
`notify_offset`. `notify` escribe el índice de cola de 16 bits en esa posición.
No implementa `VirtioDevice` porque las lecturas de registros toman `&mut self`
(MMIO con efectos laterales), igual que el transporte legacy.

Límites: una cola por llamada, polling, sin MSI-X, sin IOMMU, sin anillos packed
y sin unmap automático. `probe` necesita un `MmioMapper` real implementado en
`kernel` (ver §8). El device config no incluye reintentos por
`config_generation`.

## 8. Glue pendiente en `kernel`

1. Implementar `unsafe impl kernel_core::mmio::MmioMapper` con
   `with_frames(|frames| { let mut builder =
   PageTableBuilder::with_root(IdentityPageMemory, frames, root)?; ... })`, donde
   `root` sale de `Frame::from_number(cpu::read_cr3() >> 12)`. Elegir una
   ventana virtual de kernel reservada (por ejemplo
   `0xffff_a000_0000_0000`), mapear página a página con
   `READ|WRITE|CACHE_DISABLE` y `flush_tlb_range`.
2. Reservar `DmaBuffer` contiguos (descriptores, avail, used y buffers de
   request) con `with_frames`, respetar `QueueLayout` y publicar `VirtioQueue`
   con `phys() + offset`.
3. Enumerar PCI con `LegacyPciConfig`/ECAM, filtrar `1af4:1040..=107f` y llamar
   a `ModernVirtioPci::probe`; después `reset`, `ACK|DRIVER`,
   `negotiate_features(VERSION_1, true)`, `setup_queue`, `DRIVER_OK` y polling
   de `read_isr`/used ring. Sin MSI-X ni IOMMU.
