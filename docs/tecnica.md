# kernel-drivers — documentación técnica

**Versión:** 0.3 · **Fecha:** 2026-12-08 · **Estado:** esqueletos y
contratos verificados; transporte PCI legacy y virtio-pci legacy; 38 tests de
host

---

## 1. Propósito y alcance

`kernel-drivers` fija los contratos y las estructuras de datos de los drivers de
hardware de kernel. No programa todavía MMIO ni DMA: define el modelo de
dispositivo, las direcciones PCI, la geometría de las virtqueues, el ABI de
comandos NVMe, los TRB de xHCI y la validación de tablas ACPI.

El alcance de esta fase es:

- APIs seguras y tipadas para que `kernel` componga drivers;
- layouts `repr(C)` con tamaños/offsets verificados por tests;
- errores tipados (`KernelError`, `VirtioError`) sin `unwrap`, `expect`,
  `todo!` ni `unimplemented!` en código de kernel;
- cero `unsafe`, cero crates externos y cero `alloc` fuera de tests.

Quedan fuera de esta crate la implementación de MMIO, DMA, interrupciones y
los transportes concretos. Esas piezas viven en `kernel-core`/`arch` y en el
driver de cada dispositivo.

---

## 2. Capa y dependencias

```
kernel-drivers -> kernel-abi, kernel-core
```

`kernel-drivers` es una capa de servicios de hardware. No depende de `kernel-fs`,
`kernel-net`, `kernel-gfx` ni `kernel`; es `kernel` quien compone los drivers.
No hay ciclos.

La crate usa `#![cfg_attr(not(test), no_std)]` y `#![forbid(unsafe_code)]`.
Los tests de host usan `std` a través de `cfg(test)`.

### Tipos reutilizados

- `kernel_core::KernelError` y `kernel_core::KernelResult`: errores y retornos.
- `kernel_core::mem::PhysAddr`: direcciones físicas de BARs, colas y anillos.
- `kernel_core::mem::VirtAddr`: mapeo virtual de regiones MMIO en el modelo de
  dispositivo.
- `kernel_core::mem::Frame`: base de regiones DMA.
- `kernel_core::irq::IrqNumber`: IRQ asignada a un dispositivo.
- `kernel_core::arch::x86_64::port::{inb,inw,inl,outb,outw,outl}`: primitivas
  seguras de port I/O; el `unsafe` vive en `kernel-core` y los tests de host
  de esa crate usan stubs.

---

## 3. Modelo de dispositivo (`driver.rs`)

### Tipos

- `Bus`: `Pci`, `VirtioMmio`, `VirtioPci`, `Usb`, `Acpi`, `Platform`,
  `Unknown`.
- `Class`: `Block`, `Network`, `Input`, `Display`, `Serial`, `Usb`, `Rng`,
  `Other`.
- `DeviceId { bus, vendor, device, class }`: identidad exacta para el match.
- `Device`: identidad, clase y `DeviceResources`.
- `DeviceResources`: hasta `MAX_REGIONS` (6) ventanas MMIO, I/O y DMA, más una
  IRQ opcional.
- `MmioRegion { phys, virt: Option<VirtAddr>, len }`.
- `IoRegion { base: u16, len: u16 }`.
- `DmaRegion { frame: Frame, len }`.
- `PortIo`: trait de acceso a puertos `inb`/`inw`/`inl` y
  `outb`/`outw`/`outl`, con `&mut self` porque el port I/O tiene efectos
  laterales y debe serializarse.
- `X86PortIo`: implementación de `PortIo` que delega en
  `kernel_core::arch::x86_64::port`. Los transportes se prueban en host con
  un fake que implementa el mismo trait, sin ejecutar `in`/`out`.

### Invariantes

- `set_mmio` rechaza longitud cero, overflow de dirección, slots ocupados y
  solapes con otras ventanas MMIO.
- `set_io` rechaza longitud cero, ventanas que salen del espacio de 16 bits,
  slots ocupados y solapes.
- `set_dma` rechaza longitud cero/overflow y slots ocupados.
- `Driver::probe` no asume orden global; `remove` debe liberar recursos.
- `suspend`/`resume` devuelven `NotSupported` por defecto.

El match por defecto recorre la tabla estática `id_table` y compara identidad
exacta. Un driver con wildcards puede sobrescribir `Driver::matches`.

---

## 4. PCI/PCIe (`pci.rs`)

### Direcciones

`PciAddress` representa `bus:u8`, `device:0..=31`, `function:0..=7`.
`FromStr` acepta exactamente `bb:dd.f`:

- dos dígitos hexadecimales para el bus;
- dos para el device;
- uno para la function;
- separadores `:` y `.` obligatorios.

Se rechazan longitudes distintas, dígitos no hexadecimales, device `> 31`,
function `> 7`, dominios (`0000:00:1f.2`) y cualquier carácter extra.
`Display` normaliza a minúsculas con relleno (`00:1f.2`).

Helpers: `device_function`, `bdf`, `config_address` (legacy `0xCF8`) y
`from_config_address`.

### Clases y BARs

`PciClass { base, subclass, interface }` decodifica el dword de offset
`0x08` y lo mapea a `driver::Class` para block, red, display, serial, input
y USB. `Bar` es un enum `None`/`Io`/`Memory`; los constructores validan
tamaño potencia de dos, mínimo 16 bytes para MMIO y 4 para I/O, y alineación
base-tamaño.

`PciConfig` es el contrato de config space: lecturas/escrituras de 8/16/32
bits y helpers `vendor_id`, `device_id`, `class` y `header_type`. El
implementador debe rechazar offsets fuera de `0..4096` y accesos desalineados
con `InvalidArgument`.

### Transporte legacy `0xCF8/0xCFC`

`LegacyPciConfig` implementa `PciConfig` con el mecanismo legacy:

- escribe `PciAddress::config_address(offset)` con el bit 31 (`CONFIG_ADDRESS_ENABLE`)
  en `CONFIG_ADDRESS_PORT` (`0xCF8`);
- lee o escribe el dword en `CONFIG_DATA_PORT` (`0xCFC`);
- para 8/16 bits lee el dword alineado y desplaza/mascara; para escrituras hace
  read-modify-write;
- valida `offset < CONFIG_SPACE_SIZE` y la alineación natural (1/2/4) antes de
  tocar los puertos y devuelve `InvalidArgument` si falla.

El registro legacy solo tiene 6 bits de offset, así que los offsets
`>= 0x100` se truncan y aliasan la primera página de 256 bytes. El contrato
`PciConfig` sigue validando contra los 4096 bytes completos; ECAM es el
transporte correcto para el espacio extendido.

`PortIo` permite mockear el transporte virtio; `LegacyPciConfig` usa
directamente las primitivas de `kernel_core::arch::x86_64::port` porque sus
puertos son fijos. Los tests de host solo ejercitan offsets y alineaciones
inválidas, de modo que nunca ejecutan `in`/`out` reales.

---

## 5. Virtio split-ring (`virtio.rs`)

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

### Protocolo virtio-blk (`virtio::blk`)

- IDs PCI: vendor `0x1AF4`, legacy `0x1001`, moderno `0x1042`, subtipo block
  `2`.
- Offsets del device config: capacidad low en `0x00`, high en `0x04`.
- Requests: `REQ_IN=0`, `REQ_OUT=1`, `REQ_FLUSH=4`, `REQ_GET_ID=8`.
- Estados: `STATUS_OK=0`, `STATUS_IOERR=1`, `STATUS_UNSUPP=2`.
- Feature bits básicos: barrier, size/seg max, geometry, RO, block size,
  flush, topology, config WCE y multiqueue.
- `VirtioBlkReqHeader` es `repr(C)` y mide 16 bytes (`type_:u32`,
  `reserved:u32`, `sector:u64`), fijado por test de layout.

### Transporte virtio PCI legacy (`virtio_pci.rs`)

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

---

## 6. NVMe (`nvme.rs`)

`NvmeCommand` replica `struct nvme_command` con `repr(C)`:

| Offset | Campo |
|---:|---|
| 0 | `opcode` |
| 1 | `flags` |
| 2 | `command_id` |
| 4 | `nsid` |
| 8 | `cdw2` |
| 12 | `cdw3` |
| 16 | `metadata` |
| 24 | `prp1` |
| 32 | `prp2` |
| 40..=60 | `cdw10`..`cdw15` |

El tamaño total es 64 bytes y está fijado por test. `NvmeCommand::new` crea un
comando vacío y `identify_controller` codifica `CNS=01h`.

`Completion` replica `struct nvme_completion` (16 bytes). `CompletionStatus`
separa el bit de fase (`bit 0`) del código de estado (`bits 15:1`) y expone
`phase`, `code`, `is_success` e `is_error`. Los códigos genéricos viven en
`status_code`.

### Colas

`SubmissionQueue` y `CompletionQueue` son esqueletos acotados:

- profundidad `2..=65536`;
- base física no nula y alineada a página (`PAGE_SIZE`);
- rango `base + depth * entry_size` sin overflow;
- cursores `head`/`tail` con vuelta a cero al alcanzar la profundidad;
- contador `pending` para `is_empty`/`is_full`;
- `reserve`/`complete` en submission y `push`/`pop` en completion;
- `CompletionQueue` mantiene el bit de fase esperado y lo invierte al envolver
  el índice de consumo.

No hay doorbells, PRP lists, SGL ni MSI-X todavía.

`IdentifyController` es un stub `repr(C)` de 4096 bytes. El prefijo cubre
VID/SSVID, serial, modelo, firmware, RAB, IEEE, CMIC, MDTS, CNTLID, VER, RTD3
y CTRATT; el resto queda reservado. Incluye helpers `*_str` para los campos
ASCII.

---

## 7. xHCI (`xhci.rs`)

`Trb` replica `struct xhci_trb`:

| Offset | Campo |
|---:|---|
| 0 | `parameter: u64` |
| 8 | `status: u32` |
| 12 | `control: u32` |

El tamaño es 16 bytes. El tipo de TRB ocupa `control[15:10]` y el bit de ciclo
es `control[0]`; `Trb::typed` y `Trb::control_word` construyen el dword de
control, y `trb_type`/`cycle` lo decodifican.

`trb_type` y `completion_code` exponen las constantes de la especificación
xHCI 1.1 (transfer, link, comandos, eventos, success, stall, ring full,
errores de transacción, etc.).

`Ring` es un cursor acotado sobre una región DMA contigua de `entries` TRB:

- base no nula y alineada a 16;
- longitud sin overflow;
- índices productor/consumidor con vuelta a cero;
- bits de ciclo independientes que se invierten al envolver;
- `TrbSlot { index, address, cycle }` como resultado de reservar/consumir;
- `Busy` si está lleno y `WouldBlock` si está vacío.

No incluye todavía contextos de dispositivo, slots, endpoints, event ring
table ni puertos.

---

## 8. ACPI (`acpi.rs`)

Implementa el descubrimiento y las tablas estáticas de F0.1: RSDP (v1/v2),
cabecera común, MADT, MCFG y FADT. Todos los parsers validan firma, longitud
y checksum, y ninguna longitud de firmware se usa sin comprobar límites.

### RSDP

`Rsdp::parse` (alias `from_bytes`) devuelve una vista semántica con
`revision`, `rsdt_address: Option<u32>`, `xsdt_address: Option<u64>` y
`length` (20 en v1; el campo del firmware en v2). Valida la firma
`RSD PTR `, el checksum de los primeros 20 bytes y, para `revision >= 2`, que
`36 <= length <= bytes.len()` y el checksum extendido sobre `length` bytes.
`to_bytes`, `validate`, `is_v2`, `rsdt_phys` y `xsdt_phys` conservan la API
anterior.

### Cabecera de tabla

`TableHeader` mantiene `struct acpi_table_header` (36 bytes): firma,
longitud, revisión, checksum, OEM ID, OEM table ID, revisión OEM, creator ID
y revisión del creator. `TableHeader::parse` decodifica y valida longitud,
firma ASCII imprimible y checksum; `decode` decodifica sin validar y
`validate` valida una cabecera ya obtenida.

### MADT, MCFG y FADT

- `Madt::parse` expone `local_apic_address()`, `flags()`, `entry_count()`,
  `local_apic_count()` y `entries()`. El iterador produce `LocalApic`,
  `IoApic`, `InterruptSourceOverride`, `LocalApicNmi`, `X2Apic` y `Other`
  (tipo, offset de los datos y longitud cruda). Las entradas con longitud
  menor que la de su tipo, o que salen de la tabla, se descartan; un encuadre
  inválido detiene la iteración para no localizar la siguiente entrada a
  ciegas.
- `Mcfg::parse` exige los 8 bytes reservados y un número entero de entradas
  de 16 bytes; cada `base_address` debe estar alineada a 4 KiB. `entries()`
  devuelve `McfgEntry { base_address, segment, bus_start, bus_end }`.
- `Fadt::parse` valida la firma `FACP` y extrae `flags`, `pm1a_control`,
  `pm1b_control`, `reset_register` (GAS de 12 bytes en `GenericAddress`) y
  `reset_value`. Las tablas ACPI 1.0 de 116 bytes se aceptan con los campos de
  reset a cero.

Helpers: `checksum8`, `checksum_ok`, `signature_eq`, `signature_matches`,
`signature_str` y `TableHeader::has_signature`. Se incluyen constantes para
RSDT, XSDT, FACP/FADT, DSDT, APIC/MADT, MCFG, SRAT y SLIT.

---

## 9. Errores y estilo

- Código de kernel sin `unwrap`/`expect`; los tests sí pueden usarlos.
- Errores de dominio: `KernelError` en todas las APIs y `VirtioError` en la
  validación de colas.
- Sin `todo!`/`unimplemented!`: lo no implementado se representa con tipos y
  métodos que devuelven `NotSupported` o con esqueletos sin efectos.
- Nombres `PascalCase`/`snake_case`/`SCREAMING_SNAKE`; comentarios técnicos en
  inglés y documentación en español.
- Estructuras ABI con `#[repr(C)]` y tests de `size_of`/`offset_of!`.

---

## 10. Tests de host

La suite cubre 38 tests:

- PCI: parseo/formato BDF, entradas malformadas, clases, BARs, codificación
  del address legacy con bit de enable/truncación y rechazo de offsets o
  alineaciones inválidas.
- ACPI: RSDP v1/v2, firma/checksums/longitudes corruptas, cabecera de tabla,
  MADT con entradas locales/IOAPIC/override/NMI/x2APIC y entradas
  malformadas, MCFG con dos asignaciones y longitud/alineación inválidas,
  FADT con reset/power y tamaño ACPI 1.0, helpers de firma.
- Virtio: tamaño/offsets de descriptor y anillos, layout de cola, validación
  de tamaño, alineación y solape, y layout de `VirtioBlkReqHeader`.
- Virtio PCI: offsets/IDs legacy, features, capacidad low/high, selección de
  cola antes de size/PFN, status/ISR/notify y ventana desplazada por
  `io_base`, todo con `MockPortIo`.
- NVMe: tamaño 64 de comando y offsets, completion de 16 bytes y decodificación
  de estado, Identify Controller de 4096 bytes, cursores de cola.
- xHCI: TRB de 16 bytes, offsets, tipo/ciclo, anillo con vuelta de ciclo.
- Driver: match de identidad y validación de recursos.

Comandos:

```bash
cargo test -p kernel-drivers --offline
cargo check -p kernel-drivers --target x86_64-unknown-none --offline
cargo clippy -p kernel-drivers --target x86_64-unknown-none --offline -- -D warnings
```

Resultado esperado: 38 tests OK, `check` y `clippy` limpios (los avisos de
workspace sobre dependencias no usadas provienen del `Cargo.toml` raíz, que no
se modifica desde esta crate).

`src/acpi.rs` tiene 1184 líneas y supera el límite duro de 800 del estándar 19
§2.1. Antes de añadir nuevas tablas o responsabilidades debe dividirse en
`acpi/` (`rsdp`, `header`, `madt`, `mcfg`, `fadt`, `tests`), como se detalla en
`estructura.md`.

---

## 11. Estado y próximos pasos

Implementado: modelo de dispositivo y `PortIo`, PCI BDF/clases/BARs/contrato
config, transporte PCI legacy `0xCF8/0xCFC`, virtio split-ring y validación de
cola, protocolo virtio-blk, transporte virtio PCI legacy sobre `PortIo`, ABI
NVMe y esqueletos de cola, TRB y cursor de anillo xHCI, RSDP/cabecera ACPI,
MADT, MCFG y FADT con checksum.

Pendiente:

1. Enumeración PCI real, ECAM (`MCFG`) y decodificación de BARs/MSI-X.
2. Virtio-mmio, negociación de features y notificaciones con colas reales;
   integración de `LegacyVirtioPci` con `VirtioDevice`.
3. NVMe: PRP/SGL, doorbells, admin queue, namespaces.
4. xHCI: contextos, slots, endpoints, event ring y puertos.
5. ACPI: RSDT/XSDT y ACPICA o intérprete AML mínimo.
6. DMA/IOMMU y validación de descriptores.
7. Fuzzing de descriptores/rings y pruebas en QEMU (virtio, NVMe, xHCI).
