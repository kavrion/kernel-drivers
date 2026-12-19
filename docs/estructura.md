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
│   │   ├── 05-virtio-gpu.md
│   │   ├── 06-e1000e.md
│   │   └── 07-tpm2.md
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
    ├── e1000e/
    │   ├── mod.rs
    │   ├── device.rs
    │   ├── device/tests.rs
    │   ├── dma.rs
    │   ├── error.rs
    │   ├── regs.rs
    │   └── rings.rs
    ├── xhci.rs
    ├── xhci/
    │   ├── controller.rs
    │   ├── controller/tests.rs
    │   └── hid.rs
    ├── acpi.rs
    ├── acpi/
    │   ├── tables.rs
    │   ├── dmar.rs
    │   ├── dmar_tests.rs
    │   ├── tpm2.rs
    │   └── tpm2_tests.rs
    ├── tpm2/
    │   ├── mod.rs
    │   ├── crb.rs
    │   ├── commands.rs
    │   ├── transport.rs
    │   └── tests.rs
    └── rtc.rs
```

No hay carpeta `tests/`: los tests de host viven dentro de cada módulo.

## 2. Responsabilidad por archivo

| Archivo | Líneas | Responsabilidad | API principal |
|---|---:|---|---|
| `lib.rs` | 99 | Declara módulos y re-exporta la API pública. No contiene lógica. | Re-exports de `Driver`, `PortIo`, PCI, virtio, NVMe, e1000e, xHCI, ACPI y TPM2. |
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
| `e1000e/mod.rs` | 72 | Fachada del NIC 82574L, IDs PCI, constantes de dominio y re-exports. | `E1000e`, `Dma`, `E1000eError`, `InitOptions`, `ServiceReport`, `pci_ids`, `regs`, descriptores. |
| `e1000e/device.rs` | 588 | Reset, MAC, RCTL/TCTL, rings legacy de 16 B, buffers DMA, TX asíncrono, RX por polling y errores. | `E1000e<A, D>`, `E1000eStats`, `InitOptions`, `ServiceReport`, `DMA_BYTES`, `RX_RING_ENTRIES`, `TX_RING_ENTRIES`, `TX_QUEUE_CAPACITY`, `MTU`, `MAX_FRAME_BYTES`. |
| `e1000e/device/tests.rs` | 763 | Tests host con MMIO/DMA simulados: reset, MAC, rings, ownership, wrap y errores. | 17 tests de layout, init, TX, RX, link, bits de STATUS y mapeo de errores. |
| `e1000e/dma.rs` | 53 | Contrato DMA del NIC e implementación para `DmaBuffer`. | `Dma` (`phys`, `len`, `read`, `write`). |
| `e1000e` (constantes) | — | Tamaños, límites y frames DMA. | `RX_RING_ENTRIES`, `TX_RING_ENTRIES`, `TX_QUEUE_CAPACITY`, `DMA_BYTES`, `DMA_FRAMES`, `MIN_BAR_BYTES`, `MTU`, `MAX_FRAME_BYTES`. |
| `e1000e/error.rs` | 125 | Errores tipados y conversión a `KernelError`. | `E1000eError` (BAR/DMA, reset, link, ring, TX/RX). |
| `e1000e/regs.rs` | 119 | Offsets y bits de los registros usados del 82574L. | `CTRL`, `STATUS`, `RCTL`, `TCTL`, `RFCTL`, bases y tails de ambos rings, `RAL0`/`RAH0`. |
| `e1000e/rings.rs` | 216 | Descriptores legacy RX/TX de 16 B, codec LE y bits de estado/error. | `RxDescriptor`, `TxDescriptor`, `RX_DESC_SIZE`, `TX_DESC_SIZE`, `rx_status`, `rx_error`, `tx_cmd`, `tx_status`. |
| `xhci.rs` | 477 | TRB de 16 bytes, constantes de tipo/completion y cursores de anillo software (`Ring`) y hardware (`TrbRing`); declara el controlador y el decodificador HID. | `Trb`, `TrbSlot`, `Ring`, `TrbRing`, `trb_type`, `completion_code`. |
| `xhci/controller.rs` | 1684 | Controlador xHCI por polling: reset, rings, ERST, DCBAA/scratchpads, contextos, puertos, transferencias de control, enumeración del teclado boot y endpoint interrupt IN. | `XhciController`, `XhciLayout`, `XhciCaps`, `XhciDma`, `XhciError`, `KeyboardInfo`, `XhciPollReport`, `HostEventSink`, `probe_layout`, codecs de TRB y descriptores. |
| `xhci/controller/tests.rs` | 474 | Tests host de layout, caps QEMU/scratchpads, descriptores, contextos, anillos, ciclo de eventos, polling con reportes HID y stall. | 11 tests. |
| `xhci/hid.rs` | 311 | Tabla HID usage→evdev, diff de reportes boot de 8 B, bitmap `EV_KEY` y estado del teclado. | `BootKeyboard`, `ReportEdges`, `KeyEdge`, `diff_reports`, `usage_to_keycode`, `fill_key_bitmap`. |
| `acpi.rs` | 1301 | RSDP, cabecera común, MADT, MCFG, FADT y tests base; declara los submódulos de descubrimiento, DMAR y TPM2. | `Rsdp`, `TableHeader`, `Madt`/`MadtEntry`, `Mcfg`/`McfgEntry`, `Fadt`, `GenericAddress`, helpers de checksum/firma. |
| `acpi/tables.rs` | 648 | Recorrido acotado de XSDT/RSDT e inventario FACP/DSDT/SSDT/DMAR/TPM2. | `AcpiTables`, `TableRef`, `SsdtList`, `RootTableKind`, `MAX_ROOT_ENTRIES`, `MAX_SSDT`; campo/getter `tpm2`. |
| `acpi/aml.rs` | ~1000 | Parser/namespace/evaluador AML mínimo (`\_S5`, `_CRS`, `_PRT`, `_DSM`). | `AmlMachine`, `AmlValue`, `AmlError`, `normalize_path`. |
| `vtd.rs` | ~1700 | VT-d: root/context/SLPT, passthrough, fault records, QI/IOTLB. | `VtdInfo`, `IommuDomain`, `program_passthrough`, `FaultRecord`. |
| `acpi/dmar.rs` | 509 | Parser DMAR (VT-d): cabecera, DRHD, RMRR, ATSR y device scopes. | `Dmar`, `DmarUnit`, `Drhd`, `Rmrr`, `Atsr`, `DeviceScope`, constantes `DMAR_*`/`SCOPE_*`. |
| `acpi/dmar_tests.rs` | 319 | Tests host del parser DMAR con tablas sintéticas. | 10 tests de unidades, scopes, truncamiento, overflow y límites. |
| `acpi/tpm2.rs` | 206 | Parser de la tabla ACPI `TPM2`: cabecera, platform class, control address, start method y trailer de log rev >= 4; línea de log estable. | `Tpm2`, `Tpm2LogArea`, `TPM2_SIGNATURE`, `TPM2_START_METHOD_*`, `parse`, `summary_line`, `start_method_name`, `log_area`. |
| `acpi/tpm2_tests.rs` | 281 | Tests host del parser TPM2 y de su descubrimiento en `AcpiTables`. | 8 tests: CRB rev 4, rev 1, tablas cortas/corruptas, control nulo/desalineado, start method desconocido, TIS/CRB ACPI, XSDT y ausencia. |
| `tpm2/mod.rs` | 43 | Fachada del módulo TPM2: declara transport/crb/commands y re-exporta la API. | `TpmError`, `TpmTransport`, `CrbDriver`, `TisTransport`, builders/parsers TPM2. |
| `tpm2/transport.rs` | 150 | Trait de acceso MMIO de 4 KiB con bounds, errores tipados y stub TIS. | `MMIO_WINDOW_SIZE`, `TpmTransport`, `TpmError`, `TpmResult`, `TisTransport`. |
| `tpm2/crb.rs` | 377 | Máquina de estados CRB por polling: layout de buffers, localidad 0, cmdReady/idle, start, validación de tamaño de respuesta, deadline y liberación de localidad. | `CrbDriver<T>`, `CrbLayout`, constantes `CRB_*`, `CRB_DEFAULT_MAX_POLLS`. |
| `tpm2/commands.rs` | 468 | Codecs big-endian de comandos/respuestas TPM2 (Startup, GetCapability, PCR_Read, PCR_Extend SHA-256 con sesión de contraseña) y validación de cabeceras/rc. | `PcrSelection`, `TpmDigest`, `TpmCapabilityResponse`, `TpmPcrReadResponse`, `startup_command`, `get_capability_command`, `pcr_read_command`, `pcr_extend_sha256_command`, `parse_*`. |
| `tpm2/tests.rs` | 695 | Tests host con mock CRB de 4 KiB y reloj/deadline inyectados. | 12 tests: camino feliz, PCR read/extend, timeouts, localidad denegada, registros, tamaños de respuesta, bounds/fallback, TPM_RC, stub TIS y bytes wire. |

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
├── e1000e ─────> kernel-core (errores), e1000e::{dma, regs, rings, error}
├── e1000e::device ─> kernel-core::mmio (MmioAccess), kernel-core::dma (DmaBuffer), e1000e::Dma
├── xhci ───────> kernel-core::mem (PhysAddr)
├── xhci::controller ─> kernel-core::mmio (MmioAccess), kernel-core::dma (DmaBuffer), xhci (TRB/constantes)
├── xhci::hid ──> ningún crate externo (tabla HID→evdev y diff de reportes)
├── acpi ───────> kernel-core::mem (PhysAddr), kernel-core (errores)
├── acpi::tables ─> acpi (Rsdp, TableHeader, Fadt), acpi::dmar, acpi::tpm2
├── acpi::dmar ───> acpi (TableHeader, helpers LE), kernel-core (errores)
├── acpi::tpm2 ───> acpi (TableHeader, helpers LE), kernel-core (errores)
├── tpm2::transport ─> kernel-core (KernelError)
├── tpm2::commands ──> tpm2::transport (TpmError/TpmResult)
├── tpm2::crb ───────> tpm2::transport, tpm2::commands
└── tpm2 ────────────> tpm2::{transport, commands, crb}
```

Los módulos de protocolo (`nvme`, `e1000e`, `xhci`, `acpi`, `tpm2`) no dependen
entre sí ni de `virtio`; dentro de `tpm2` la dirección es `crb -> commands ->
transport`, sin ciclos. `virtio_pci` es la única pieza que depende de otro módulo de
protocolo (`virtio`), además de `driver`. `e1000e` no depende de `kernel-net`:
el adaptador `NetDevice` se compone en `kernel`. `lib.rs` solo declara y
re-exporta.
Todos los módulos usan `kernel-core` para `KernelError`/`KernelResult`; el mapa
solo detalla las dependencias estructurales.

## 4. Dónde añadir código

### Nuevo driver

1. Crea `src/<nombre>.rs` con un tipo que implemente `Driver` (`name`,
   `class`, `id_table`, `probe` y, si aplica, `remove`/`suspend`/`resume`).
   Para un controlador con estado propio, sigue el patrón `e1000e/` o
   `nvme/controller.rs`: genérico sobre `MmioAccess` y un trait DMA, sin
   `unsafe`, con tests de host.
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
- **ACPI**: las tablas nuevas van en `src/acpi/` (`dmar.rs` es el ejemplo); no
  añadas más responsabilidades a `acpi.rs`, que sigue pendiente de dividir.
  Valida firma, longitud y checksum, no confíes en tamaños del firmware y no
  interpretes AML. El descubrimiento del root y el inventario viven en
  `acpi/tables.rs`; cualquier parser nuevo se registra allí por firma.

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
- MMIO/DMA: usa `MmioRegion::test_buffer` y un `Dma` en memoria como en
  `e1000e/device/tests.rs` o `nvme/controller/tests.rs`; simula el
  self-clear de reset y los writebacks de los descriptores en el mock.
- ACPI: construye imágenes sintéticas con checksum válido y casos corruptos,
  como en `acpi.rs`.
- E2E y hardware: en `kernel-tests` (QEMU/OVMF), no en este repo.
- No crees un directorio `tests/` en este repo.

## 5. Tests actuales

| Módulo | Tests | Cubre |
|---|---:|---|
| `driver` | 2 | match de identidad y validación de recursos. |
| `pci` | 32 | BDF, entradas malformadas, clases, BARs, address legacy, capabilities, BARs 64 bits/sondeo y MSI-X. |
| `virtio` | 5 | Layouts, geometría de cola, validación, header de virtio-blk y constantes de `virtio::net`/`virtio::ninep`. |
| `virtio_pci` | 6 | Offsets/IDs legacy, features, capacidad, selección de cola, status/ISR/notify e `io_base`. |
| `virtio_pci_modern` | 15 | Capabilities (3), features/sequencing, colas, notify, ISR, reset y device config (12). |
| `virtio_gpu` | 46 | Layouts, encoder/decoder, errores, pitch/backing/IDs, ciclo del driver, timeout/busy, fences y mock. |
| `virtio_input` | 13 | Evento LE/truncado, config ID/EV_BITS/devids/absinfo, features/estado, lotes SYN, repeat, drops del sink e IDs QEMU. |
| `nvme` | 23 | Comando/completion, status, Identify Controller, cursores de cola y controlador con MMIO/DMA simulados. |
| `e1000e` | 17 | Layout DMA/descriptores, IDs PCI, reset/MAC/programación de rings, ownership TX, wrap TX/RX, cola llena, errores RX/TX, desbordes, link, bits de STATUS y mapeo de errores. |
| `xhci` | 25 | TRB, cursores de anillo, controlador, HID y report parsing. |
| `vtd` | 30 | Root/context/SLPT, passthrough, fault records, QI/IOTLB y tablas de layout. |
| `acpi` | 65 | 15 base (RSDP, cabeceras, MADT, MCFG, FADT, helpers), 8 de `tables` (con TPM2), 10 de `dmar`, 8 de `tpm2` y 24 de `aml`. |
| `rtc` | 8 | CMOS, BCD/binario, 12/24 h, siglo, fechas Unix y update-in-progress acotado. |
| `tpm2` | 12 | CRB mock (camino feliz, timeouts, localidad, registros, tamaños, bounds/fallback, TPM_RC), stub TIS y bytes wire de Startup/GetCapability/PCR_Read/PCR_Extend. |
| **Total** | **299** | Verificado con `cargo test -p kernel-drivers --offline`. |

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
- `std` fuera de tests. `alloc` está permitido para parsers/codecs acotados
  (`acpi::aml`, `tpm2::commands`); evita asignación en bucles calientes de
  driver cuando haya alternativa en pila.
- `unwrap`/`expect`/`todo!`/`unimplemented!` fuera de tests; usa
  `KernelResult`, `TpmError`, `VirtioError` y errores tipados.
- Mapeo MMIO/nodos TPM2 (adaptador `TpmTransport` sobre `MmioMapper`, mapeo de
  la ventana CRB, `/dev/tpm0`): pertenece al TCB de `kernel` y ya vive en
  `kernel/src/tpm.rs`; aquí solo están el contrato seguro y la máquina de
  estados testeable con mock (TIS real sigue diferido).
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
  `src/acpi.rs` tiene 1301 líneas y sigue siendo la única infracción: la
  división pendiente es `acpi/mod.rs` + `rsdp.rs`, `header.rs`, `madt.rs`,
  `mcfg.rs`, `fadt.rs` y `tests.rs`. Las responsabilidades nuevas ya viven en
  `acpi/tables.rs`, `acpi/dmar.rs` y `acpi/tpm2.rs`; no añadas más tablas a
  `acpi.rs`. `tpm2/commands.rs` (468), `tpm2/crb.rs` (377),
  `tpm2/transport.rs` (150), `tpm2/mod.rs` (43) y `tpm2/tests.rs` (695) quedan
  por debajo del límite duro; `acpi/tables.rs` (648) y `tpm2/tests.rs` (695)
  superan ligeramente el blando al ser archivos con tests.

## 8. Módulos de hardware P0 (2026-12-19)

Añadidos en el cierre P0 de hardware; todos con tests host y sin `unsafe`:

| Módulo | Archivos | Responsabilidad |
|---|---|---|
| `pci::ecam` | `src/pci/ecam.rs` | Ventanas `MCFG`, `EcamRegion` y transporte `EcamConfig` de configuración extendida (4 KiB). |
| `pci::enumerate` | `src/pci/enumerate.rs` | Enumeración recursiva de buses, puentes/root ports, multifunción, cabeceras tipo 1, ventanas de puente y reasignación de BARs 32/64 bits. |
| `pci::msi` | `src/pci/msi.rs` | Capability MSI, programación, máscara por vector y `VectorAllocator`. |
| `acpi::irq` | `src/acpi/irq.rs` | `MadtRouting` (I/O APIC + ISO), `_PRT` de AML, rutas INTx y programación de `IoApic`. |
| `acpi::ec` | `src/acpi/ec.rs` | Protocolo del Embedded Controller por puertos `0x62/0x66` with timeouts acotados. |
| `acpi::power` | `src/acpi/power.rs` | Campos de energía del FADT, PM1 status/enable/SCI, batería, AC, brillo, thermal, cpufreq, cpuidle y LID. |
| `ahci` | `src/ahci/{mod,regs,controller,tests}.rs` | Controlador AHCI/SATA por polling: reset, IDENTIFY, READ/WRITE DMA EXT, PRDT y FLUSH CACHE EXT. |
| `i8042` | `src/i8042.rs` | Controlador PS/2, scancode set 1, teclado y ratón 3/4 bytes. |
| `firmware` | `src/firmware.rs` | Cargador de firmware: validación, rutas Linux, uevent, sysfs fallback, estados y timeouts. |
| `usb` | `src/usb/{mod,descriptors,hid,storage,hub,cdc}.rs` | Descriptores USB, parser/decoder HID completo, BOT/SCSI, hubs y CDC-ECM/NCM. |
| `hda` | `src/hda/{mod,regs,codec,controller,tests}.rs` | Controlador HDA: CORB/RIRB, verbos, enumeración de codecs y stream PCM de salida. |
| `r8169` | `src/r8169.rs` | NIC Realtek RTL8168/8111 mínima por polling con anillos TX/RX. |
| `nic` | `src/nic.rs` | Clasificación de NICs cableadas y Wi-Fi por PCI ID y alcance implementado. |
| `nvme::sgl` | `src/nvme/sgl.rs` | Codec de descriptores SGL de 16 bytes (data block, bit bucket, segment). |

Total vigente: 395 tests de host; matriz de equipos y política de no soportados
en [`hardware-soportado.md`](hardware-soportado.md).
