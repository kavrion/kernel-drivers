# kernel-drivers — documentación

Esta carpeta documenta `kernel-drivers`, el crate de contratos y drivers de
hardware del kernel: modelo de bus/dispositivo/driver, PCI/PCIe, virtio,
virtio-gpu, virtio-input, NVMe, e1000e (Intel 82574L), xHCI, ACPI y TPM2. El portal
no repite el diseño de los documentos técnicos ni el árbol de
`estructura.md`; ayuda a localizar el contrato, el módulo y la prueba que
corresponden a cada cambio.

## Qué es esta carpeta y cómo usarla

`docs/` se organiza en cuatro niveles:

| Nivel | Documento | Rol |
|---|---|---|
| Portal | `README.md` (este archivo) | Navegación, mapa por tareas y estado resumido. |
| Índice | [`tecnica.md`](tecnica.md) | Tabla de dominios y criterio para elegir cada uno. |
| Detalle | [`tecnica/01-modelo-y-pci.md`](tecnica/01-modelo-y-pci.md), [`02-virtio.md`](tecnica/02-virtio.md), [`03-nvme-xhci-acpi.md`](tecnica/03-nvme-xhci-acpi.md), [`04-errores-tests-estado.md`](tecnica/04-errores-tests-estado.md), [`05-virtio-gpu.md`](tecnica/05-virtio-gpu.md), [`06-e1000e.md`](tecnica/06-e1000e.md), [`07-tpm2.md`](tecnica/07-tpm2.md) | Contratos, layouts ABI, comportamiento y límites por dominio. |
| Estructura | [`estructura.md`](estructura.md) | Organización de `src/`, mapa de módulos y límites de dependencia. |

Rutas de lectura recomendadas:

| Perfil | Orden |
|---|---|
| Consumir un contrato desde `kernel` | [`interfaz/driver-y-pci.md`](interfaz/driver-y-pci.md) → `tecnica/01-modelo-y-pci.md` a `tecnica/03-nvme-xhci-acpi.md` → el módulo de `../src/` |
| Añadir un driver o un transporte | `estructura.md` §4 → `tecnica/01-modelo-y-pci.md`/`tecnica/02-virtio.md` → tests del módulo |
| Implementar PCI real | `tecnica/01-modelo-y-pci.md` §PCI/PCIe → `../src/pci/{ecam,enumerate,msi}.rs`, `../src/pci.rs` y `../src/acpi.rs` |
| Revisar deuda y límites | `tecnica/04-errores-tests-estado.md` → `estructura.md` §6-§7 |

Convenciones: documentación en español; identificadores y comentarios técnicos
en inglés; `#![forbid(unsafe_code)]`; sin `alloc` fuera de tests y sin crates
externos.

## Inventario de documentos

| Documento | Propósito | Contenido | Cuándo usarlo | Secciones clave |
|---|---|---|---|---|
| [`../README.md`](../README.md) | Índice del repositorio | Enlaces a las páginas de `docs/` | Primera lectura | Enlaces |
| [`proposito-capa-y-licencia.md`](proposito-capa-y-licencia.md) | Identidad del crate | Propósito, capa, dependencias, workspace y licencia | Primera lectura | Propósito, Capa, Dependencias |
| [`interfaz/driver-y-pci.md`](interfaz/driver-y-pci.md) | API de `driver` y `pci` | Identidad, recursos, BDF, BARs, config space y capabilities | Para consultar la API exportada | `driver`, `pci` |
| [`interfaz/virtio.md`](interfaz/virtio.md) | API de virtio | virtio, virtio-input, transportes PCI legacy/moderno y virtio-gpu | Para consultar la API de virtio | `virtio`, `virtio_input`, `virtio_pci`, `virtio_pci_modern`, `virtio_gpu` |
| [`interfaz/nvme-xhci-acpi.md`](interfaz/nvme-xhci-acpi.md) | API de NVMe, xHCI y ACPI | Comandos/colas, TRB y parsers ACPI | Para consultar la API de esos módulos | `nvme`, `xhci`, `acpi` |
| [`interfaz/e1000e.md`](interfaz/e1000e.md) | API de e1000e | NIC 82574L, adaptador `NetDevice` integrado, selección frente a virtio-net y smoke | Para revisar la integración del NIC en `kernel` | `e1000e` |
| [`hardware-soportado.md`](hardware-soportado.md) | Matriz de hardware soportado | Equipos de referencia, estado de integración por bloque, política de no soportados e integración pendiente | Para decidir alcance de hardware | Matriz, Estado, Política, Integración pendiente |
| [`estado-y-roadmap.md`](estado-y-roadmap.md) | Estado y deuda | Estado por subsistema, tests y próximos pasos | Para revisar cobertura y deuda | Estado, Próximos pasos |
| [`build-y-testing.md`](build-y-testing.md) | Verificación | Comandos de test, check y clippy | Antes de validar un cambio | Cómo probar |
| [`tecnica.md`](tecnica.md) | Índice técnico | Tabla de dominios y regla de lectura | Para elegir el documento de detalle | Documentos, Regla de lectura |
| [`tecnica/01-modelo-y-pci.md`](tecnica/01-modelo-y-pci.md) | Modelo y PCI | Modelo de dispositivo, recursos, `PortIo`, direcciones/clases/BARs y config space legacy | Antes de añadir un driver o tocar PCI | Modelo, Invariantes, PCI/PCIe |
| [`tecnica/02-virtio.md`](tecnica/02-virtio.md) | Virtio | Split-ring, validación de colas, virtio-blk, virtio-net, virtio-9p y transporte PCI legacy | Antes de implementar o validar virtio | Layouts, Validación, virtio-blk, virtio-net, virtio-9p, Transporte |
| [`tecnica/03-nvme-xhci-acpi.md`](tecnica/03-nvme-xhci-acpi.md) | NVMe, xHCI y ACPI | Comandos/colas NVMe, TRB/anillo xHCI y parsers ACPI | Antes de ampliar un protocolo de hardware | NVMe, xHCI, ACPI |
| [`tecnica/04-errores-tests-estado.md`](tecnica/04-errores-tests-estado.md) | Calidad y estado | Errores, estilo, tests host, comandos y próximos pasos | Para validar un cambio o revisar deuda | Errores, Tests, Estado |
| [`tecnica/05-virtio-gpu.md`](tecnica/05-virtio-gpu.md) | Virtio-gpu 2D | Protocolo de control, codec, recursos, driver de polling, mock, límites e integración | Para implementar o revisar el driver 2D y su wiring | Protocolo, Codec, Recursos, Driver, Integración |
| [`tecnica/06-e1000e.md`](tecnica/06-e1000e.md) | Intel 82574L | Registros, reset, MAC, rings legacy, layout DMA, ownership, errores, límites e integración | Para implementar o revisar el NIC y su adaptador `NetDevice` | API, Layout DMA, Descriptores, Init, TX/RX, Límites |
| [`tecnica/07-tpm2.md`](tecnica/07-tpm2.md) | TPM 2.0 | ACPI `TPM2`, transporte MMIO seguro, CRB por polling con deadline, stub TIS, codecs big-endian, integración actual en `kernel` y límites | Para revisar TPM2 o `kernel/src/tpm.rs` | ACPI TPM2, Transporte, CRB, Comandos, Límites, Integración |
| [`estructura.md`](estructura.md) | Organización del crate | Árbol de `src/`, responsabilidad por archivo, mapa de módulos, dónde añadir código, tests y límites | Antes de añadir un módulo, constante o test | §2 Responsabilidad por archivo, §3 Mapa de módulos, §4 Dónde añadir código, §6 Qué no debe entrar, §7 Límites |
| `README.md` | Portal de navegación | Inventario, tareas, módulos, contratos, tests y deuda | Para orientarse rápido | Este documento |

Referencias primarias fuera de `docs/`:
[`../src/lib.rs`](../src/lib.rs) (módulos y re-exports),
[`../Cargo.toml`](../Cargo.toml) (dependencias) y los módulos de `../src/`.

## Mapa orientado a tareas

| Quiero... | Documento y sección | Código | Verificación |
|---|---|---|---|
| Añadir un driver nuevo | `estructura.md` §4 «Nuevo driver» | `../src/driver.rs` (`Driver`, `Device`, `DeviceResources`), `../src/lib.rs` | `driver::tests`; `cargo test -p kernel-drivers --offline` |
| Entender el match de un dispositivo | [`tecnica/01-modelo-y-pci.md`](tecnica/01-modelo-y-pci.md) §modelo | `../src/driver.rs` (`DeviceId`, `Driver::matches`, `id_table`) | `driver::tests` |
| Asignar MMIO, I/O, DMA o IRQ | [`tecnica/01-modelo-y-pci.md`](tecnica/01-modelo-y-pci.md) §invariantes | `../src/driver.rs` (`set_mmio`, `set_io`, `set_dma`, `set_irq`) | `driver::tests` |
| Parsear una dirección PCI | [`tecnica/01-modelo-y-pci.md`](tecnica/01-modelo-y-pci.md) §PCI/PCIe | `../src/pci.rs` (`PciAddress`, `FromStr`, `Display`) | `pci::tests` |
| Leer config space legacy | [`tecnica/01-modelo-y-pci.md`](tecnica/01-modelo-y-pci.md) §PCI/PCIe | `../src/pci.rs` (`PciConfig`, `LegacyPciConfig`) | `pci::tests`; `virtio-smoke.py` |
| Recorrer capabilities PCI | [`tecnica/01-modelo-y-pci.md`](tecnica/01-modelo-y-pci.md) §capacidades | `../src/pci/capability.rs` (`CapabilityWalker`, `PciCapability`, `find_capability`) | `pci::capability::tests` |
| Decodificar un BAR de 64 bits | [`tecnica/01-modelo-y-pci.md`](tecnica/01-modelo-y-pci.md) §BARs | `../src/pci/bar.rs` (`read_bar`, `read_bars`) | `pci::bar::tests` |
| Abrir un virtio-pci moderno | [`tecnica/02-virtio.md`](tecnica/02-virtio.md) §transporte moderno | `../src/virtio_pci_modern.rs` (`ModernVirtioPci`, `VirtioPciCaps`, `SplitQueue`) | `virtio_pci_modern::tests` y `caps::tests` |
| Mapear una ventana MMIO | [`tecnica/02-virtio.md`](tecnica/02-virtio.md) §glue | `kernel-core` (`mmio::MmioRegion`, `MmioMapper`) | `kernel-core` `mmio::tests` |
| Implementar ECAM o enumeración PCI | [`tecnica/01-modelo-y-pci.md`](tecnica/01-modelo-y-pci.md) §PCI/PCIe; [`hardware-soportado.md`](hardware-soportado.md) | `../src/pci/ecam.rs`, `../src/pci/enumerate.rs`, `../src/pci.rs` (`PciConfig`), `../src/acpi.rs` (`Mcfg`) | `pci::ecam::tests`, `pci::enumerate::tests`, `acpi::tests`; `kernel/src/acpi.rs` (`PciAccess`) |
| Construir o validar una virtqueue | [`tecnica/02-virtio.md`](tecnica/02-virtio.md) §split-ring | `../src/virtio.rs` (`VirtioQueue`, `QueueLayout`, `VirtioError`) | `virtio::tests` |
| Añadir un dispositivo virtio | [`tecnica/02-virtio.md`](tecnica/02-virtio.md) §virtio | `../src/virtio.rs` (`device_type`, submódulos como `virtio::blk`/`virtio::net`/`virtio::ninep`) | `virtio::tests`; `virtio-smoke.py` para blk, `net-smoke.py`/`tcp-smoke.py` para net y `9p-smoke.py` para 9p |
| Extender o revisar virtio-net | [`tecnica/02-virtio.md`](tecnica/02-virtio.md) §virtio-net; [`tecnica/04-errores-tests-estado.md`](tecnica/04-errores-tests-estado.md) §estado | `../src/virtio.rs` (`virtio::net`: IDs PCI, cabecera de 10 bytes, MTU, MAC y features); el `NetDevice` y el driver real viven en `kernel` (`src/virtio_net.rs`), no aquí | Tests de layout en `kernel`; `net-smoke.py`/`tcp-smoke.py` en `kernel-tests` |
| Extender o revisar virtio-9p | [`tecnica/02-virtio.md`](tecnica/02-virtio.md) §virtio-9p; [`tecnica/04-errores-tests-estado.md`](tecnica/04-errores-tests-estado.md) §estado | `../src/virtio.rs` (`virtio::ninep`: IDs PCI `1AF4:1009`/`1049`, subtipo 9, `F_MOUNT_TAG`, `CONFIG_TAG_LEN`/`CONFIG_TAG`, `MAX_TAG_BYTES`); el transporte real y el mount tag viven en `kernel` (`src/virtio_9p.rs`) | `virtio::tests`; `9p-smoke.py` en `kernel-tests` |
| Implementar una request virtio-blk | [`tecnica/02-virtio.md`](tecnica/02-virtio.md) §virtio-blk | `../src/virtio.rs` (`virtio::blk`, `VirtioBlkReqHeader`) | `virtio::tests`; `virtio-smoke.py` |
| Implementar o revisar virtio-gpu 2D | [`tecnica/05-virtio-gpu.md`](tecnica/05-virtio-gpu.md) | `../src/virtio_gpu/` (`VirtioGpu2D`, `GpuCommand`, `ResourceTable`, `MockGpu`) | `virtio_gpu::tests`; `cargo test -p kernel-drivers --offline` |
| Implementar o revisar virtio-input | [`tecnica/02-virtio.md`](tecnica/02-virtio.md) §virtio-input | `../src/virtio_input.rs` + `../src/virtio_input/` (`VirtioInput`, `VirtioInputEvent`, `EventQueue`, `EventSink`, `ConfigReader`, `MockInput`) | `virtio_input::tests`; `cargo test -p kernel-drivers --offline` |
| Añadir un comando NVMe | [`tecnica/03-nvme-xhci-acpi.md`](tecnica/03-nvme-xhci-acpi.md) §NVMe | `../src/nvme.rs` (`NvmeCommand`, opcodes, colas), `../src/nvme/controller.rs` (`NvmeController`) | `nvme::controller::tests`; `nvme-smoke.py` en `kernel-tests` |
| Implementar o revisar e1000e | [`tecnica/06-e1000e.md`](tecnica/06-e1000e.md), [`interfaz/e1000e.md`](interfaz/e1000e.md) | `../src/e1000e/` (`E1000e`, `Dma`, `RxDescriptor`, `TxDescriptor`) | `e1000e::device::tests` (17); smoke `qemu/e1000e-smoke.py` |
| Ampliar el controlador xHCI | [`tecnica/03-nvme-xhci-acpi.md`](tecnica/03-nvme-xhci-acpi.md) §xHCI | `../src/xhci/controller.rs` (`XhciController`, `TrbRing`, contextos) y `../src/xhci/hid.rs` | `xhci::controller::tests`, `xhci::hid::tests`; `xhci-input-smoke.py` en `kernel-tests` |
| Parsear MADT, MCFG o FADT | [`tecnica/03-nvme-xhci-acpi.md`](tecnica/03-nvme-xhci-acpi.md) §ACPI | `../src/acpi.rs` (`Madt`, `Mcfg`, `Fadt`) | `acpi::tests`; `boot-smoke.sh` de forma indirecta |
| Descubrir XSDT/RSDT, DSDT o SSDT | [`tecnica/03-nvme-xhci-acpi.md`](tecnica/03-nvme-xhci-acpi.md) §ACPI | `../src/acpi/tables.rs` (`AcpiTables`, `TableRef`, `SsdtList`) con un closure lector | `acpi::tables::tests` |
| Parsear DMAR (VT-d) | [`tecnica/03-nvme-xhci-acpi.md`](tecnica/03-nvme-xhci-acpi.md) §DMAR | `../src/acpi/dmar.rs` (`Dmar`, `Drhd`, `Rmrr`, `Atsr`) | `acpi::dmar::tests` |
| Parsear ACPI TPM2 o depurar el driver TPM | [`tecnica/07-tpm2.md`](tecnica/07-tpm2.md) | `../src/acpi/tpm2.rs` (`Tpm2`), `../src/tpm2/` (`CrbDriver`, `TpmTransport`, codecs); integración en `kernel/src/tpm.rs` | `acpi::tpm2::tests`, `tpm2::tests`; `tpm-smoke.py` |
| Integrar el descubrimiento en `kernel` | [`tecnica/03-nvme-xhci-acpi.md`](tecnica/03-nvme-xhci-acpi.md) §Plan de integración | `kernel/src/init.rs` y `kernel/src/acpi.rs` (fuera de este repo): `AcpiTables::parse`, `kernel: iommu dmar units=N` y `tpm::init` | `iommu-smoke.py`, `tpm-smoke.py` |
| Añadir una tabla ACPI | `estructura.md` §4 y §7 | `../src/acpi/<tabla>.rs` y registro por firma en `acpi/tables.rs`; no ampliar `acpi.rs` | Tests del submódulo |
| Escribir tests con puertos simulados | `estructura.md` §4 «Nuevos tests» | `../src/virtio_pci.rs` (`MockPortIo`) | `cargo test -p kernel-drivers --offline` |

## Mapa de módulos

| Módulo | Archivo | Responsabilidad | API pública principal | Tests host |
|---|---|---|---|---:|
| `driver` | [`driver.rs`](../src/driver.rs) | Modelo de bus/dispositivo/driver, identidad, recursos acotados y eje de port I/O | `Bus`, `Class`, `DeviceId`, `Device`, `DeviceResources`, `MmioRegion`, `IoRegion`, `DmaRegion`, `PortIo`, `X86PortIo`, `Driver`, `MAX_REGIONS` | 2 |
| `pci` | [`pci.rs`](../src/pci.rs), [`pci/`](../src/pci/) | Direcciones BDF, clases, BARs, contrato de config space, transporte legacy, walker de capabilities y BARs de 64 bits | `PciAddress`, `PciClass`, `Bar`, `PciConfig`, `LegacyPciConfig`, `read_bar`/`read_bars`, `CapabilityWalker`, `find_capability` | 19 |
| `virtio` | [`virtio.rs`](../src/virtio.rs) | Geometría split-ring, validación de colas, contrato de dispositivo y protocolos virtio-blk/virtio-net/virtio-9p | `VirtqDesc`, `AvailRing`, `UsedRing`, `UsedElem`, `QueueLayout`, `VirtioQueue`, `VirtioDevice`, `virtio::blk`, `virtio::net`, `virtio::ninep` | 5 |
| `virtio_pci` | [`virtio_pci.rs`](../src/virtio_pci.rs) | Transporte virtio PCI legacy sobre un backend `PortIo` | `LegacyVirtioPci<P>`, módulo `legacy` con offsets de registro | 6 |
| `virtio_pci_modern` | [`virtio_pci_modern.rs`](../src/virtio_pci_modern.rs), [`virtio_pci_modern/`](../src/virtio_pci_modern/) | Transporte virtio PCI moderno: capabilities, features de 64 bits, colas split, notify/ISR y device config | `ModernVirtioPci<M = MmioRegion>`, `SplitQueue`, `VirtioPciCapability`, `VirtioPciCaps`, `common`, `cap_type` | 15 |
| `virtio_gpu` | [`virtio_gpu/`](../src/virtio_gpu/) | Protocolo de control virtio-gpu 2D, codec, bookkeeping, driver de polling y mock | `VirtioGpu2D`, `GpuQueue`, `GpuCommand`, `GpuResponse`, `GpuError`, `ResourceTable`, `MockGpu`, `Rect`, `ResourceSpec` | 46 |
| `virtio_input` | [`virtio_input.rs`](../src/virtio_input.rs), [`virtio_input/`](../src/virtio_input/) | Protocolo virtio-input, codec LE, selectores de config, features, polling, sink y mock | `VirtioInput`, `VirtioInputEvent`, `VirtioInputError`, `ConfigReader`, `EventQueue`, `EventSink`, `PollReport`, `MockInput`, `MockSink` | 13 |
| `nvme` | [`nvme.rs`](../src/nvme.rs), [`nvme/`](../src/nvme/) | ABI de comando/completion, colas, Identify y controlador de polling con PRP y read/write/flush | `NvmeCommand`, `Completion`, `NvmeController`, `NvmeDma`, `NvmeInfo`, `NvmeError`, `IdentifyController` | 13 |
| `e1000e` | [`e1000e/`](../src/e1000e/) | NIC Intel 82574L por polling: reset, MAC, rings legacy, DMA, TX/RX y errores tipados | `E1000e`, `Dma`, `E1000eError`, `InitOptions`, `ServiceReport`, `RxDescriptor`, `TxDescriptor`, `pci_ids` | 17 |
| `xhci` | [`xhci.rs`](../src/xhci.rs), [`xhci/`](../src/xhci/) | TRB, constantes, cursores de anillo, controlador por polling (reset, rings, contextos, puertos) y decodificador HID boot | `Trb`, `TrbSlot`, `Ring`, `TrbRing`, `trb_type`, `completion_code`, `XhciController`, `XhciError`, `XhciLayout`, `KeyboardInfo`, `BootKeyboard` | 22 |
| `acpi` | [`acpi.rs`](../src/acpi.rs), [`acpi/tables.rs`](../src/acpi/tables.rs), [`acpi/dmar.rs`](../src/acpi/dmar.rs), [`acpi/tpm2.rs`](../src/acpi/tpm2.rs) | Descubrimiento XSDT/RSDT con FACP/DSDT/SSDT, parsers DMAR (DRHD/RMRR/ATSR) y TPM2, y tablas estáticas (MADT/MCFG/FADT) | `AcpiTables`, `TableRef`, `SsdtList`, `Dmar`, `DmarUnit`, `Drhd`, `Rmrr`, `Atsr`, `Tpm2`, `Tpm2LogArea`, `DeviceScope`, `Rsdp`, `TableHeader`, `Madt`, `Mcfg`, `Fadt` | 65 |
| `tpm2` | [`tpm2/mod.rs`](../src/tpm2/mod.rs), [`tpm2/crb.rs`](../src/tpm2/crb.rs), [`tpm2/commands.rs`](../src/tpm2/commands.rs), [`tpm2/transport.rs`](../src/tpm2/transport.rs) | Base TPM 2.0 no-hardware: trait MMIO de 4 KiB, CRB por polling con deadline, stub TIS y codecs big-endian; el kernel aporta el adaptador MMIO, el probe y `/dev/tpm0` | `TpmTransport`, `TpmError`, `CrbDriver`, `TisTransport`, `PcrSelection`, `TpmDigest`, `startup_command`, `get_capability_command`, `pcr_read_command`, `pcr_extend_sha256_command`, `parse_*` | 12 |
| `rtc` | [`rtc.rs`](../src/rtc.rs) | Reloj CMOS y conversión a tiempo Unix | `CmosRtc`, `RtcDateTime`, `RtcError`, `RtcRegisters` | 8 |

Total actual: **395 tests de host** (verificado con `cargo test -p kernel-drivers --offline`). Incluye los módulos de hardware físico añadidos el 2026-12-19: `ahci`, `firmware`, `hda`, `i8042`, `nic`, `nvme::sgl`, `r8169`, `usb`, `pci::ecam/enumerate/msi` y `acpi::{ec,irq,power}`; matriz de equipos y alcance en [`hardware-soportado.md`](hardware-soportado.md).

## Contratos con el kernel y reglas de dependencia

Dependencias del crate:

```text
kernel-drivers -> kernel-abi   (errno)
               -> kernel-core  (KernelError, KernelResult, mem, irq, port I/O)
```

Tipos compartidos que usa el crate:

- `kernel_core::mem::{PhysAddr, VirtAddr, Frame, PAGE_SIZE}` para BARs, colas,
  anillos y regiones DMA.
- `kernel_core::irq::IrqNumber` para la IRQ asignada a un dispositivo.
- `kernel_core::arch::x86_64::port::{inb, inw, inl, outb, outw, outl}` como
  primitivas seguras; el `unsafe` vive en `kernel-core`.

Contratos que no deben romperse:

- `DeviceResources` es acotado y sin asignación dinámica: hasta
  `MAX_REGIONS = 6` ventanas MMIO, I/O y DMA, más una IRQ opcional. Los
  setters rechazan longitud cero, overflow, slots ocupados y solapes.
- `Driver::probe` no asume orden global y debe liberar recursos en `remove`.
  `suspend`/`resume` devuelven `NotSupported` por defecto.
- `PortIo` toma `&mut self` porque el port I/O tiene efectos laterales y debe
  serializarse. `X86PortIo` es el backend real; los tests usan un fake.
- `PciConfig` valida offsets `0..4096` y alineación natural. El mecanismo
  legacy solo tiene 6 bits de offset: los offsets `>= 0x100` se truncan y
  aliasan la primera página de 256 bytes; ECAM es el transporte correcto para
  el espacio extendido.
- `VirtioQueue` exige tamaño potencia de dos en `1..=32768`, alineaciones
  16/2/4, direcciones no nulas, sin overflow y sin solapes.
- `virtio::ninep` fija `PCI_VENDOR_ID = 0x1AF4`, legacy `0x1009`, moderno
  `0x1049`, subtipo `9`, `F_MOUNT_TAG = 1 << 0`, `CONFIG_TAG_LEN = 0`,
  `CONFIG_TAG = 2` y `MAX_TAG_BYTES = 256`. Es solo el contrato de
  constantes; el mount tag y la cola los implementa `kernel/src/virtio_9p.rs`.
- `LegacyVirtioPci` es un transporte con métodos tipados; no implementa
  `VirtioDevice` porque sus operaciones toman `&mut self`.
- `virtio_input` fija `DEVICE_ID = 18`, IDs PCI `0x1011`/`0x1052`, colas 0
  (eventos) y 1 (status/LED, no implementada), `EVENT_SIZE = 8`,
  `F_REPEAT = 1` y `MAX_EVENT_BUFFER = 512`. `VirtioInput::poll_events` exige
  `DRIVER_OK`, valida cada buffer completo antes de entregarlo, filtra
  `REPEAT` sin `F_REPEAT`, cuenta lotes `SYN_REPORT`/`SYN_DROPPED` y no tiene
  semántica rel/abs, LEDs, timer de repeat ni capa evdev de ioctls.
- `NvmeCommand` mide 64 bytes, `Completion` 16 bytes y `IdentifyController`
  4096 bytes; los layouts están fijados por tests.
- `Trb` mide 16 bytes; `Ring` es un cursor acotado sobre una región DMA, sin
  almacenar los TRB.
- Los parsers ACPI validan firma, longitud y checksum; ninguna longitud del
  firmware se usa sin comprobar límites. `AcpiTables` acota el root a 128
  entradas y 1 MiB por tabla; `Dmar` valida cada DRHD/RMRR/ATSR, sus device
  scopes y un máximo de 64 estructuras. Un DMAR corrupto se reporta, no se
  ignora.

Integración con `kernel`:

- `kernel/src/virtio_blk.rs`, `kernel/src/virtio_rng.rs`,
  `kernel/src/virtio_net.rs` y `kernel/src/virtio_9p.rs` componen drivers reales
  con `LegacyVirtioPci` y `X86PortIo`; las colas, el DMA y el polling viven en
  `kernel`, no en este crate. `virtio::net` y `virtio::ninep` aportan solo las
  constantes y layouts que usan esos drivers.
- `kernel` usa los parsers ACPI durante el arranque para RSDP, MADT, MCFG,
  FADT, `AcpiTables` (FACP/DSDT/SSDT), DMAR y TPM2; `kernel/src/acpi.rs` expone
  `PciAccess` (ECAM perezoso con fallback legacy) y `nvme`/`e1000e`/`xhci`/
  `iommu` enumeran la jerarquía PCI. `kernel/src/init.rs` integra IOMMU, TPM2,
  NVMe, e1000e, xHCI, AHCI y el fallback PS/2.
- El glue de virtio-input (split-ring, DMA, `EventSink` sobre
  `kernel_gfx::input::EventQueue`, `/dev/input/event0`, `read`/`poll`/
  `EVIOCGNAME`/`EVIOCGBIT`) pertenece a `kernel`; aquí solo viven el protocolo,
  la máquina de estados y el mock.
- Los controladores AHCI, NVMe, e1000e y xHCI tienen lógica funcional en esta
  crate; su cableado (DMA real, enumeración PCI, composición y adaptadores)
  vive en `kernel`. ACPI/TPM2 mantienen los parsers y la base testeable.

Reglas de dependencia:

- Prohibido depender de `kernel`, `kernel-fs`, `kernel-net`, `kernel-gfx`,
  `kernel-user` o `kernel-tools`.
- Sin `unsafe`, sin crates externos; `alloc` se usa solo en parsers/codecs acotados (`acpi::aml`, `tpm2::commands`).
- Sin programación directa de MMIO, DMA, doorbells, PRP/SGL o handlers IRQ.
- Sin composición de drivers, orden de arranque ni exposición en `/sys`; eso
  pertenece a `kernel`.

## Tests host y smokes QEMU

Comandos locales:

```bash
cargo test -p kernel-drivers --offline
cargo check -p kernel-drivers --target x86_64-unknown-none --offline
cargo clippy -p kernel-drivers --target x86_64-unknown-none --offline -- -D warnings
```

Cobertura de host: PCI BDF/clases/BARs/config legacy, virtio split-ring,
virtio-blk, constantes de virtio-net y virtio-9p, protocolo/codec/bookkeeping
de virtio-gpu 2D con su driver de polling y mock, virtio-input (evento LE,
truncamiento, config `ID_NAME`/`EV_BITS`/devids/absinfo, features, lotes SYN,
filtrado de repeat, drops del sink, IDs QEMU y estado), transporte virtio PCI
con `MockPortIo`, ABI y colas NVMe, **e1000e** (reset, MAC, layout DMA,
ownership TX, wrap TX/RX, cola llena, errores y desbordes con MMIO/DMA
simulados), TRB y anillo xHCI, RSDP/MADT/MCFG/FADT, descubrimiento XSDT/RSDT
con FACP/DSDT/SSDT, DMAR (DRHD/RMRR/ATSR) y modelo de dispositivo.

Smokes relevantes, desde la raíz del workspace:

```bash
python3 repos/kernel-tests/qemu/virtio-smoke.py esp
python3 repos/kernel-tests/qemu/9p-smoke.py esp
bash repos/kernel-tests/qemu/boot-smoke.sh esp
bash repos/kernel-tests/qemu/matrix-smoke.sh
```

| Smoke | Qué valida | Relación con este crate |
|---|---|---|
| `virtio-smoke.py` | virtio-blk legacy de lectura y virtio-rng; exige capacidad, self-test del sector 0 y `kernel: virtio-rng ok` | Ejercita `LegacyVirtioPci` y las constantes de `virtio::blk` a través de los drivers de `kernel` |
| `9p-smoke.py` | virtio-9p legacy y 9P2000.L RW en `/host` | Ejercita `LegacyVirtioPci` y las constantes de `virtio::ninep` a través del driver `kernel/src/virtio_9p.rs` |
| `boot-smoke.sh` | Arranque UEFI, ACPI/APIC, timer y consola | Ejercita los parsers ACPI y la inicialización temprana |
| `nvme-smoke.py` | Controlador NVMe real sobre QEMU: detecta BAR0/namespace, monta ext4 desde `/dev/nvme0n1`, lee, escribe, sincroniza y desmonta; el host valida con `debugfs` y `e2fsck -fn` | Ejercita `NvmeController`, `NvmeDma` y el adaptador de bloque de `kernel` |
| `matrix-smoke.sh` | Matriz completa; `VIRTIO=1`, `NINEP=1` y `NVME=0` por defecto | Orquesta virtio, 9p, NVMe y el resto de smokes |

virtio-net se prueba en `kernel-tests` con `net-smoke.py`/`tcp-smoke.py`,
virtio-9p con `9p-smoke.py` y NVMe con `nvme-smoke.py` (activable con
`NVME=1`). Los tests de host con `MockPortIo` y con MMIO/DMA simulados
verifican la secuencia exacta de accesos sin ejecutar `in`/`out` reales.

## Límites, deuda y próximos pasos

Límites actuales:

- PCI/PCIe: ECAM desde `MCFG` (`pci/ecam.rs`), enumeración recursiva
  (`pci/enumerate.rs`), BARs 32/64 bits, MSI (`pci/msi.rs`) y MSI-X
  (`pci/msix.rs`) ya están implementados y cableados en `kernel`; falta
  cablear INTx/IOAPIC (`acpi/irq.rs`) en `kernel` para dispositivos sin
  MSI/MSI-X.
- Virtio: split-ring, transporte PCI legacy y moderno, virtio-blk/net/9p y
  protocolos gpu/input; sin anillos packed, virtio-mmio, virtio-fs ni
  notificaciones MSI-X. Los drivers reales de red/9p y el glue de GPU/input
  viven en `kernel`.
- Virtio-gpu/input: protocolos, codecs, bookkeeping, polling y mock en este
  crate; 2D gpu sin 3D/virgl, cursor, blobs ni EDID. El adaptador de cola, DMA,
  `/dev/dri`, evdev `/dev/input/event0` y los ioctls se conectan desde `kernel`
  y `kernel-gfx`.
- NVMe: controlador por polling con BAR0 MMIO, admin/I/O queues, Identify,
  PRP1/PRP2/PRP list, read/write/flush; el kernel añade MSI-X (vector 0x51) e
  IOMMU. El codec SGL existe en `nvme/sgl.rs` pero no está cableado en la ruta
  viva; sin varios namespaces ni liberación de DMA.
- e1000e: 82574L con BAR0 MMIO, MAC, rings legacy, DMA y polling; el kernel
  añade MSI-X (vector 0x50), IRQ, adaptador `NetDevice` y smoke. Sin VLAN,
  offloads, EEPROM/PHY, jumbo ni varias colas.
- AHCI/SATA: controlador en `ahci/` integrado en `kernel/src/ahci.rs` e
  `init.rs`, con `/dev/sda` y `/dev/sdaN` y read/write/flush; faltan varios
  puertos, NCQ y hotplug.
- PS/2/i8042: integrado como fallback en `kernel/src/input/ps2.rs` con teclado
  y ratón evdev; faltan extensiones del protocolo y hotplug.
- xHCI: controlador completo por polling (rings, contextos, slots, puertos,
  teclado boot HID); el kernel añade MSI-X (vector 0x52) e IRQ. Sin hubs,
  streams ni hot-plug.
- HDA y energía: HDA con CORB/RIRB, codecs y PCM en `hda/`, con adaptador de
  audio/`/dev/snd/*` pendiente en `kernel`; EC, energía/batería/brillo/
  thermal/cpufreq/cpuidle/LID y RTC existen como modelos, con cableado
  SCI/sysfs/input pendiente en `kernel`.
- Firmware y red física: `firmware.rs` y `nic.rs`/`r8169.rs` están probados en
  host; faltan los adaptadores VFS/uevent/sysfs y el probe PCI/`NetDevice` en
  `kernel`.
- ACPI/TPM2: RSDP/XSDT/RSDT, FACP/DSDT/SSDT, DMAR (DRHD/RMRR/ATSR), MADT,
  MCFG, FADT, tabla `TPM2`, AML mínimo (`\_S5`/`_CRS`/`_PRT`/`_DSM`) y VT-d real
  (`vtd.rs`, dominio identidad, IR, dominios por BDF y fault records). El kernel
  consume el inventario, programa el IOMMU y ejecuta el driver TPM2 CRB
  (`kernel/src/tpm.rs`); faltan ATS/aislamiento DMA estricto, ampliación AML y
  TPM 1.2/TIS/log de eventos.
- `src/acpi.rs` tiene 1298 líneas y supera el límite duro de 800; debe dividirse
  en `acpi/` (`rsdp`, `header`, `madt`, `mcfg`, `fadt`, `tests`). Las
  responsabilidades nuevas ya están en `acpi/tables.rs`, `acpi/dmar.rs`,
  `acpi/tpm2.rs` y `acpi/aml.rs`.

Deuda y próximos pasos:

1. Cablear INTx/IOAPIC (`acpi/irq.rs`) en `kernel` para dispositivos sin
   MSI/MSI-X.
2. Virtio moderno integrado con `VirtioDevice`; virtio-mmio y virtio-fs;
   negociación de features y liberación de DMA en `kernel`.
3. NVMe: cablear el codec SGL en la ruta viva, varios namespaces, varios
   comandos en vuelo y liberación de DMA.
4. xHCI: hubs, varios dispositivos, hot-plug y liberación de DMA.
5. AHCI: varios puertos, NCQ y hotplug; PS/2: extensiones del protocolo y
   hotplug.
6. HDA/firmware/r8169/energía: adaptadores en `kernel` (`/dev/snd/*`,
   `/lib/firmware`+sysfs, probe PCI/`NetDevice`, SCI/sysfs/input).
7. ACPI/AML: Embedded Controller, power resources, `_PRT` completo y reserva de
   regiones; ATS/PRI, aislamiento DMA estricto y RMRR efectivo en VT-d.
8. TPM2: TIS (start method 6), TPM 1.2, `/dev/tpmrm0`, log TCG2/`tpm_event_log`,
   sellado/atestación y hardware real.
9. Fuzzing de descriptores/rings, pruebas QEMU adicionales de virtio/NVMe/
   e1000e/xHCI/TPM y validación en hardware físico.

## Documentos relacionados y mantenimiento

- [`../README.md`](../README.md): índice del repositorio y enlaces a `docs/`.
- [`tecnica.md`](tecnica.md): índice de los dominios técnicos.
- [`tecnica/01-modelo-y-pci.md`](tecnica/01-modelo-y-pci.md),
  [`tecnica/02-virtio.md`](tecnica/02-virtio.md),
  [`tecnica/03-nvme-xhci-acpi.md`](tecnica/03-nvme-xhci-acpi.md),
  [`tecnica/04-errores-tests-estado.md`](tecnica/04-errores-tests-estado.md),
  [`tecnica/05-virtio-gpu.md`](tecnica/05-virtio-gpu.md) y
  [`tecnica/06-e1000e.md`](tecnica/06-e1000e.md): contratos, layouts y
  comportamiento.
- [`estructura.md`](estructura.md): árbol, módulos y límites.
- En el workspace, `repos/kernel-tests/qemu/README.md` documenta los smokes y
  sus requisitos.

Al cambiar este repo:

1. Si añades un módulo, actualiza el mapa de módulos de este índice y el de
   `estructura.md`.
2. Si añades tests, actualiza el recuento y la columna de verificación; el
   número vigente se obtiene de los `#[test]` de `src/`.
3. Si añades un smoke, enlaza el script y sus variables en la tabla de tests.
4. Antes de ampliar `acpi.rs`, ejecuta la división pendiente y actualiza
   `estructura.md` §7.
5. No dupliques el diseño de `tecnica/`; enlaza el documento y la sección
   concreta y verifica los enlaces a `../src/`.

Licencia: doble GPL-3.0-or-later o comercial Kavrion - X - Xscriptor. Copyright (C) 2026 Kavrion - X - Xscriptor.
