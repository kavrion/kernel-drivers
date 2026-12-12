# kernel-drivers — estructura

Referencia de organización del crate `kernel-drivers`: qué hay en `src/`, qué
responsabilidad tiene cada archivo, dónde va el código nuevo y qué no debe
entrar en el repo.

## 1. Vista general

```text
kernel-drivers/
├── Cargo.toml            # crate no_std; deps: kernel-abi, kernel-core
├── README.md
├── LICENSE / NOTICE
├── rust-toolchain.toml
├── docs/
│   ├── README.md
│   ├── tecnica.md
│   ├── tecnica/
│   │   ├── 01-modelo-y-pci.md
│   │   ├── 02-virtio.md
│   │   ├── 03-nvme-xhci-acpi.md
│   │   ├── 04-errores-tests-estado.md
│   │   └── 05-virtio-gpu.md
│   └── estructura.md
└── src/
    ├── lib.rs
    ├── driver.rs
    ├── pci.rs
    ├── pci/
    │   ├── bar.rs
    │   ├── capability.rs
    │   └── test_support.rs
    ├── virtio.rs
    ├── virtio_pci.rs
    ├── virtio_pci_modern.rs
    ├── virtio_pci_modern/
    │   ├── caps.rs
    │   └── caps_tests.rs
    ├── virtio_pci_modern_tests.rs
    ├── virtio_gpu/
    │   ├── mod.rs
    │   ├── protocol/
    │   ├── codec/
    │   ├── resource.rs
    │   ├── device/
    │   ├── mock/
    │   └── error.rs
    ├── virtio_input.rs
    ├── virtio_input/
    │   ├── wire.rs
    │   ├── reader.rs
    │   ├── device.rs
    │   └── mock.rs
    ├── virtio_input_tests.rs
    ├── nvme.rs
    ├── nvme/
    │   ├── controller.rs
    │   └── controller/tests.rs
    ├── xhci.rs
    └── acpi.rs
```

No hay carpeta `tests/`: los tests de host viven dentro de cada módulo.

## 2. Responsabilidad por archivo

| Archivo | Líneas | Responsabilidad | API principal |
|---|---:|---|---|
| `lib.rs` | 44 | Declara módulos y re-exporta la API pública. No contiene lógica. | Re-exports de `Driver`, `PortIo`, PCI, virtio, NVMe, xHCI y ACPI. |
| `driver.rs` | 449 | Modelo de bus/dispositivo/driver, identidad, recursos acotados y eje de port I/O. | `Bus`, `Class`, `DeviceId`, `Device`, `DeviceResources`, `MmioRegion`, `IoRegion`, `DmaRegion`, `PortIo`, `X86PortIo`, `Driver`, `MAX_REGIONS`. |
| `pci.rs` | 525 | Direcciones BDF, clases, BARs, contrato de config space y transporte legacy; re-exporta los helpers de `pci/`. | `PciAddress`, `PciClass`, `Bar`, `PciConfig`, `LegacyPciConfig`, `read_bar`/`read_bars`, `CapabilityWalker`, `find_capability`, `PciCapability`. |
| `pci/capability.rs` | 403 | Walker acotado de la lista de capabilities PCI, detección de ciclos y offsets malformados. | `CapabilityWalker`, `PciCapability`, `find_capability`, `MAX_CAPABILITIES`, constantes `STATUS_*`/`CAP_*`. |
| `pci/bar.rs` | 300 | Decodificación y sondeo de BARs, incluidos los de 64 bits. | `read_bar`, `read_bars`, `BAR_COUNT`, constantes `BAR_*`. |
| `virtio.rs` | 598 | Geometría del split-ring, validación de colas, contrato de dispositivo y protocolos virtio-blk/virtio-net/virtio-9p. | `VirtqDesc`, `AvailRing`, `UsedRing`, `UsedElem`, `QueueLayout`, `VirtioQueue`, `VirtioError`, `VirtioDevice`, `virtio::blk`, `virtio::net`, `virtio::ninep`, `virtio::status`, `virtio::feature`, `virtio::device_type`. |
| `virtio_pci.rs` | 330 | Transporte virtio PCI legacy sobre un backend `PortIo` mockeable. | `LegacyVirtioPci<P>`, `legacy` con los offsets de registro. |
| `virtio_pci_modern.rs` | 527 | Transporte virtio PCI moderno: features de 64 bits, colas split, notify/ISR y device config. | `ModernVirtioPci<M = MmioRegion>`, `SplitQueue`, `common`, `cap_type`. |
| `virtio_pci_modern/caps.rs` | 246 | Decodificación de capabilities vendor-specific de virtio y validación contra BARs. | `VirtioPciCapability`, `VirtioPciCaps`, `cap_type`. |
| `virtio_gpu/mod.rs` | 39 | Re-exports del protocolo, codec, recursos, driver y mock. | `GpuError`, `GpuQueue`, `VirtioGpu2D`, `ResourceTable`, `MockGpu`. |
| `virtio_gpu/protocol/` | 457 + 170 | Constantes y layouts ABI little-endian del control queue 2D; tests de tamaño/offset. | `CtrlHeader`, `Rect`, `DisplayOne`, `MemEntry`, `GpuConfig`, `GpuFormat`, `cmd`, `resp`. |
| `virtio_gpu/codec/` | 517 + 508 | Encoder sin alloc, decoder validado y buffer LE compartido; tests de buffers/errores. | `GpuCommand`, `Response`, `DisplayInfo`, `CapsetInfo`. |
| `virtio_gpu/resource.rs` | 558 | IDs, geometría 32bpp, backing DMA, límites y scanouts fijos. | `ResourceSpec`, `Resource`, `Backing`, `ResourceTable`, `MAX_RESOURCES`. |
| `virtio_gpu/device/` | 309 + 291 | Trait de cola y máquina de estados de polling con fence y timeout. | `GpuQueue`, `VirtioGpu2D`, `MAX_COMMAND_BYTES`, `DEFAULT_POLL_LIMIT`. |
| `virtio_gpu/mock/` | 454 + 221 | Dispositivo simulado determinista y fallos inyectables. | `MockGpu`, `MockFault`. |
| `virtio_gpu/error.rs` | 286 | Errores de protocolo, dispositivo y bookkeeping. | `GpuError`, `ResponseError`, `From<GpuError> for KernelError`. |
| `virtio_input.rs` | 222 | Fachada del protocolo virtio-input, reexports y errores tipados. | `VirtioInputError`, `VirtioInputEvent`, `VirtioInput`, `ConfigReader`, `EventQueue`, `EventSink`, `MockInput`. |
| `virtio_input/wire.rs` | 171 | Codec LE de eventos, devids y absinfo. | `VirtioInputEvent`, `decode_events`, `VirtioInputDevIds`, `VirtioInputAbsInfo`. |
| `virtio_input/reader.rs` | 112 | Selectores config/subsel y bitmaps. | `ConfigReader`, `read_id_name`, `read_ev_bits`, `read_devids`, `bitmap_supports`, `trim_name`. |
| `virtio_input/device.rs` | 221 | Features, estado y polling de buffers completados. | `VirtioInput`, `EventQueue`, `EventSink`, `PollReport`. |
| `virtio_input/mock.rs` | 200 | Backend determinista de host. | `MockInput`, `MockSink`. |
| `virtio_input_tests.rs` | 356 | Tests del codec, config, features, lotes y drops. | 13 tests. |
| `nvme.rs` | 539 | ABI de comando/completion, esqueletos de colas, Identify Controller y fachada del controlador. | `NvmeCommand`, `Completion`, `CompletionStatus`, `SubmissionQueue`, `CompletionQueue`, `IdentifyController`, módulos de opcodes/CNS/status, re-exports del controlador. |
| `nvme/controller.rs` | 772 | Controlador NVMe por polling: reset, admin/I/O queues, Identify, PRP, read/write/flush y errores tipados. | `NvmeController`, `NvmeDma`, `NvmeInfo`, `NvmeError`, `MAX_IO_BYTES`, `DATA_PAGES`, `encode_command`, `decode_completion`. |
| `nvme/controller/tests.rs` | 318 | Tests de host del controlador con MMIO y DMA simulados. | Codificación, PRP, comandos, doorbells, timeouts y mapeo de errores. |
| `xhci.rs` | 320 | TRB de 16 bytes, constantes de tipo/completion y cursor de anillo. | `Trb`, `TrbSlot`, `Ring`, `trb_type`, `completion_code`. |
| `acpi.rs` | 1184 | Descubrimiento ACPI y tablas estáticas de F0.1. | `Rsdp`, `TableHeader`, `Madt`/`MadtEntry`, `Mcfg`/`McfgEntry`, `Fadt`, `GenericAddress`, helpers de checksum/firma. |

## 3. Mapa de módulos

```text
lib
├── driver ─────> kernel-core (mem, irq) y arch::x86_64::port
├── pci ────────> driver::Class, kernel-core::arch::x86_64::port
├── pci::bar ───> kernel-core::mem (PhysAddr)
├── pci::capability ─> kernel-core (errores)
├── virtio ─────> kernel-core::mem (PhysAddr)
├── virtio_pci ─> driver::PortIo, virtio::blk
├── virtio_pci_modern ─> kernel-core::mmio, pci, virtio
├── virtio_gpu ─> kernel-core::mem (PhysAddr)
├── virtio_input ─> kernel-core (errores); virtio::status/device_type
├── nvme ───────> kernel-core::mem (PhysAddr, PAGE_SIZE)
├── nvme::controller ─> kernel-core::mmio (MmioAccess), kernel-core::dma (DmaBuffer), nvme (ABI)
├── xhci ───────> kernel-core::mem (PhysAddr)
└── acpi ───────> kernel-core::mem (PhysAddr)
```

Los módulos de protocolo (`nvme`, `xhci`, `acpi`) no dependen entre sí ni de
`virtio`. `virtio_pci` es la única pieza que depende de otro módulo de
protocolo (`virtio`), además de `driver`. `lib.rs` solo declara y re-exporta.
Todos los módulos usan `kernel-core` para `KernelError`/`KernelResult`; el mapa
solo detalla las dependencias estructurales.

## 4. Dónde añadir código

### Nuevo driver

1. Crea `src/<nombre>.rs` con un tipo que implemente `Driver` (`name`,
   `class`, `id_table`, `probe` y, si aplica, `remove`/`suspend`/`resume`).
2. Declara `pub mod <nombre>;` y el re-export en `src/lib.rs`.
3. Usa `DeviceResources` para MMIO/I/O/DMA/IRQ; no accedas a hardware
   directamente desde este crate.
4. Si el módulo supera 600 líneas, conviértelo en `<nombre>/mod.rs` con
   submódulos por responsabilidad (`regs.rs`, `queue.rs`, `tests.rs`, ...).

### Nuevo transporte o protocolo

- **PCI**: implementa `PciConfig` en un módulo nuevo o amplía
  `LegacyPciConfig`. El acceso a puertos va por `PortIo` o por los wrappers
  seguros de `kernel-core`/`arch`.
- **Capabilities/BARs**: la lógica nueva de config space va en `pci/` y se
  re-exporta desde `pci.rs`; no añadas otro walker ni otro sondeo de BAR.
- **Virtio**: añade constantes y structs del dispositivo en un submódulo
  `virtio::<dispositivo>` (como `virtio::blk`/`virtio::net`/`virtio::ninep`),
  con `#[repr(C)]` y tests de tamaño/offset. La geometría común se queda en
  `virtio.rs`; el driver real y sus colas viven en `kernel`. Para 9p, el
  protocolo 9P2000.L y el cliente están en `kernel-fs/src/ninep.rs`; aquí solo
  van los IDs, features y offsets del device config. virtio-input tiene módulo
  propio `virtio_input/` porque incluye codec, config, estado y mock.
- **NVMe/xHCI**: añade comandos, TRB o estructuras en el módulo existente con
  tests de layout. Si crece, divide por dominio antes de superar 600 líneas.
- **ACPI**: añade el parser de tabla en `acpi/` cuando se haga la división
  pendiente; valida firma, longitud y checksum y no confíes en tamaños del
  firmware.

### Nuevos identificadores o constantes

- IDs PCI, features y opcodes van en el módulo del dispositivo
  (`pci.rs`, `virtio::blk`, `virtio::net`, `nvme`, `xhci`), no en `lib.rs`.
- Los identificadores de `DeviceId` se comparan por igualdad exacta; un driver
  con wildcards debe sobrescribir `Driver::matches`.
- Cualquier estructura que cruce un registro o un descriptor debe ser
  `#[repr(C)]` y llevar un test de `size_of`/`offset_of!`.

### Nuevos tests

- Unitarios: `#[cfg(test)] mod tests` al final del archivo afectado, con
  `use super::*;`. Si el módulo crece, usa un `#[path = "<modulo>_tests.rs"]`
  como `virtio_pci_modern_tests.rs` o `virtio_input_tests.rs` para no superar
  el límite de líneas.
- Transportes: usa el patrón `MockPortIo` de `virtio_pci.rs` (mapa de puertos y
  registro de operaciones); no ejecutes `in`/`out` reales en host.
- ACPI: construye imágenes sintéticas con checksum válido y casos corruptos,
  como en `acpi.rs`.
- E2E y hardware: en `kernel-tests` (QEMU/OVMF), no en este repo.
- No crees un directorio `tests/` en este repo.

## 5. Tests actuales

| Módulo | Tests | Cubre |
|---|---:|---|
| `driver` | 2 | match de identidad y validación de recursos. |
| `pci` | 19 | BDF, entradas malformadas, clases, BARs, address legacy, capabilities (7) y BARs 64 bits/sondeo (6). |
| `virtio` | 5 | Layouts, geometría de cola, validación, header de virtio-blk y constantes de `virtio::net`/`virtio::ninep` (estas se prueban en `kernel`). |
| `virtio_pci` | 6 | Offsets/IDs legacy, features, capacidad, selección de cola, status/ISR/notify e `io_base`. |
| `virtio_pci_modern` | 14 | Capabilities (3), features/sequencing, colas, notify, ISR, reset y device config (11). |
| `virtio_gpu` | 46 | Layouts, encoder/decoder, errores, pitch/backing/IDs, ciclo del driver, timeout/busy, fences y mock. |
| `virtio_input` | 13 | Evento LE/truncado, config ID/EV_BITS/devids/absinfo, features/estado, lotes SYN, repeat, drops del sink e IDs QEMU. |
| `nvme` | 4 | Comando/completion, status, Identify Controller y cursores de cola. |
| `xhci` | 2 | TRB de 16 bytes y anillo con vuelta de ciclo. |
| `acpi` | 14 | RSDP v1/v2, cabeceras, MADT, MCFG, FADT y helpers de firma. |
| `rtc` | 8 | CMOS, BCD/binario, 12/24 h, siglo, fechas Unix y update-in-progress acotado. |
| **Total** | **133** | Verificado con `cargo test -p kernel-drivers --offline`. |

Comandos:

```bash
cargo test -p kernel-drivers --offline
cargo check -p kernel-drivers --target x86_64-unknown-none --offline
cargo clippy -p kernel-drivers --target x86_64-unknown-none --offline -- -D warnings
```

## 6. Qué no debe entrar

- `unsafe`: el crate declara `#![forbid(unsafe_code)]`. `in`/`out`, MMIO, DMA e
  interrupciones se implementan en `kernel-core`/`arch` detrás de contratos
  seguros.
- Crates externos: solo `kernel-abi` y `kernel-core` como dependencias.
- `alloc` y `std` fuera de tests: el crate no necesita asignación dinámica.
- `unwrap`/`expect`/`todo!`/`unimplemented!` fuera de tests; usa
  `KernelResult`, `VirtioError` y errores tipados.
- Programación directa de registros, doorbells, PRP/SGL o IRQ handlers: eso
  pertenece al driver real y a `kernel-core`/`arch`.
- Composición de drivers, orden de arranque, política de dispositivos y
  exposición en `/sys`: eso vive en `kernel`.
- Semántica de filesystem, procesos, scheduler o red.
- Un intérprete AML dentro de `acpi.rs`: si hace falta, se extrae a
  `libs/acpi-aml/` según el estándar 19 §2.3.

## 7. Límites de dependencia y tamaño

```text
kernel-drivers -> kernel-abi, kernel-core
```

- Prohibido depender de `kernel`, `kernel-fs`, `kernel-net`, `kernel-gfx`,
  `kernel-user` o `kernel-tools`.
- Sin dependencias circulares entre crates; el grafo de `Cargo.toml` manda.
- Límite blando: 600 líneas por archivo; duro: 800 (estándar 19 §2.1).
  `src/acpi.rs` tiene 1184 líneas y es la única infracción actual. Debe
  dividirse en `acpi/mod.rs` + `rsdp.rs`, `header.rs`, `madt.rs`, `mcfg.rs`,
  `fadt.rs` y `tests.rs` antes de añadir nuevas tablas; hasta entonces, no
  añadir más responsabilidades al archivo.
