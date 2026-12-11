# kernel-drivers — drivers y hardware de kernel

## Propósito

`kernel-drivers` contiene el vocabulario y los esqueletos de los drivers de
hardware de kernel: modelo de bus/dispositivo/driver, PCI/PCIe, virtio,
virtio-gpu, virtio-input, NVMe, xHCI y ACPI. El objetivo de esta fase es fijar contratos seguros y layouts
ABI verificables sobre los que construir los drivers reales, sin `unsafe` ni
crates externos.

## Capa

Segunda capa de servicios. Depende solo de `kernel-abi` y `kernel-core`. No contiene
`unsafe`: MMIO, DMA, port I/O e interrupciones quedan detrás de contratos
seguros en `kernel-core`/`arch`. `kernel` es quien compone y arranca los
drivers.

## Interfaz pública

- `driver`: `Bus`, `Class`, `DeviceId`, `Device`, `DeviceResources`,
  `MmioRegion`, `IoRegion`, `DmaRegion`, el trait `Driver` con
  `matches`/`probe`/`remove`/`suspend`/`resume`, y el eje de puertos
  `PortIo`/`X86PortIo`.
- `pci`: `PciAddress` (parseo y formato `bb:dd.f`, rechazo de BDF malformado),
  `PciClass`, `Bar` decodificado, el trait `PciConfig` para config space,
  `LegacyPciConfig` como transporte `0xCF8/0xCFC`, `status`/
  `has_capability_list`, el walker acotado `CapabilityWalker` con detección de
  ciclos y `read_bar`/`read_bars` con soporte de BARs de 64 bits.
- `virtio`: `VirtqDesc`, `AvailRing<N>`, `UsedRing<N>`, `UsedElem`,
  `QueueLayout`, `VirtioQueue` con validación de tamaño/alineación/overflow/
  solape, `VirtioError`, `VirtioDevice`, constantes de estado, features y
  tipos de dispositivo, el protocolo `virtio::blk` (IDs PCI, tipos de
  request, estados, feature bits y `VirtioBlkReqHeader` de 16 bytes), el
  protocolo `virtio::net` (IDs PCI legacy/moderno, `VIRTIO_NET_HDR_SIZE = 10`,
  MTU 1500, `MAX_FRAME_SIZE`, MAC en device config y feature `F_MAC`) y el
  protocolo `virtio::ninep` (IDs PCI `1AF4:1009`/`1049`, subtipo 9,
  `F_MOUNT_TAG`, offsets del mount tag y `MAX_TAG_BYTES = 256`).
- `virtio_input`: protocolo virtio-input (ID 18, IDs PCI `0x1011`/`0x1052`,
  `virtio_input_event` LE de 8 B, selectores de config `ID_NAME`/`ID_DEVIDS`/
  `EV_BITS`/`ABS_INFO`/`PROP_BITS`, `F_REPEAT` opcional), máquina de estados
  `VirtioInput` (`acknowledge`/`negotiate_features`/`driver_ok`/`reset`),
  polling `poll_events` sobre el trait `EventQueue`, sink `EventSink`,
  `PollReport` y mock `MockInput`/`MockSink`. El trait se reexporta como
  `InputEventQueue` para no chocar con `kernel_gfx::input::EventQueue`.
- `virtio_pci`: `LegacyVirtioPci<P: PortIo>` con offsets legacy, features,
  selección de cola, PFN, notify, status/ISR y capacidad en sectores.
- `virtio_gpu`: protocolo de control virtio-gpu 2D (`CtrlHeader`, comandos,
  respuestas, `GpuFormat`, `Rect`, `MemEntry`, `GpuConfig`), codec
  `GpuCommand`/`Response` sin alloc, bookkeeping `ResourceSpec`/`ResourceTable`
  (IDs, backing DMA, pitch 32bpp y scanouts), driver de polling
  `VirtioGpu2D<GpuQueue>` y mock determinista `MockGpu`.
- `virtio_pci_modern`: `ModernVirtioPci<M = MmioRegion>` con capabilities
  vendor-specific, features de 64 bits (`device_feature_select/data`,
  `driver_feature_select/data`, `FEATURES_OK`), una cola split por llamada
  (`queue_select/size/desc/avail/used`, `queue_enable`, `queue_notify_off`),
  notify por capability, ISR opcional y device config de 8/16/32/64 bits.
  `VirtioPciCapability`/`VirtioPciCaps` decodifican y validan las ventanas
  contra los BARs; `SplitQueue` reutiliza `VirtioQueue`.
- `nvme`: `NvmeCommand` (64 bytes), `Completion`, `CompletionStatus`,
  `SubmissionQueue`, `CompletionQueue`, `IdentifyController` (4096 bytes) y
  constantes de opcodes/CNS/status.
- `xhci`: `Trb` (16 bytes), `TrbSlot`, `Ring`, módulos de constantes
  `trb_type` y `completion_code`.
- `acpi`: `Rsdp` (v1/v2), `TableHeader`, `Madt`/`MadtEntry`,
  `Mcfg`/`McfgEntry`, `Fadt`/`GenericAddress`, validación de firma, longitud
  y checksum, y helpers de firmas de tablas.

## Dependencias

```
kernel-drivers -> kernel-abi, kernel-core
```

Sin crates externos. `no_std` fuera de tests; no se necesita `alloc`.

## Estado

- Modelo de dispositivo y recursos acotados: implementado.
- PCI: direcciones, clases, BARs, contrato de config space y transporte
  legacy `0xCF8/0xCFC`; enumeración real y ECAM pendientes.
- Virtio: geometría split-ring, validación de colas, protocolos virtio-blk,
  virtio-net y virtio-9p (solo constantes/layout), transporte PCI legacy sobre
  `PortIo` y transporte PCI moderno sobre `kernel_core::mmio::MmioRegion`
  (features de 64 bits, una cola split, notify/ISR/device config). Los drivers
  reales de virtio-net y virtio-9p viven en `kernel`; aquí no hay DMA ni
  MSI-X. virtio-mmio, IOMMU y notificaciones MSI-X siguen pendientes;
  virtio-fs no está implementado.
- Virtio-gpu 2D: protocolo de la cola de control, codec, bookkeeping y driver
  de polling implementados y testeados en host; el adaptador de la cola, el
  backing DMA y la exposición `/dev/dri` se conectan desde `kernel` y
  `kernel-gfx`. Sin 3D/virgl, cursor, blobs ni interrupciones.
- Virtio-input: codec LE, selectores de config, negociación de features,
  polling con lotes `SYN_REPORT`, filtrado de repeat y mock de host. Sin
  semántica rel/abs, cola 1/LEDs, timer de repeat ni capa evdev de ioctls; el
  glue de split-ring, DMA, `/dev/input/event0` y `read`/`poll`/`EVIOCGNAME`/
  `EVIOCGBIT` vive en `kernel`.
- NVMe: ABI de comando/completion, esqueleto de colas e Identify Controller;
  transporte, PRP/SGL y MSI-X pendientes.
- xHCI: TRB, cursores de anillo y constantes; contextos, slots, endpoints y
  puertos pendientes.
- ACPI: RSDP v1/v2, cabecera de tabla, MADT, MCFG y FADT con validación de
  firma, longitud y checksum; RSDT/XSDT y AML pendientes.
- Sin drivers funcionales todavía: no hay MMIO ni DMA reales en esta crate.
- La suite de host suma 133 tests: 47 previos, 27 del bloque F4.1
  PCI/virtio-pci moderno, 46 de virtio-gpu 2D y 13 de virtio-input.
  `src/acpi.rs` (1184 líneas) queda pendiente de dividir según
  `docs/estructura.md`.

## Cómo probar

```bash
cargo test -p kernel-drivers --offline
cargo check -p kernel-drivers --target x86_64-unknown-none --offline
cargo clippy -p kernel-drivers --target x86_64-unknown-none --offline -- -D warnings
```

## Próximos pasos

1. Enumerar el bus PCI con `LegacyPciConfig`, añadir ECAM (`MCFG`) sobre
   `PhysAddr` y MSI-X; la decodificación de BARs (incluidos 64 bits) y las
   capabilities ya están implementadas.
2. Completar virtio-pci: virtio-mmio, MSI-X/IOMMU y notificaciones con colas
   reales; integrar `LegacyVirtioPci` y `ModernVirtioPci` con `VirtioDevice`.
   Los protocolos `virtio::net` y `virtio::ninep` ya existen; el `MmioMapper`
   real, la DMA y los drivers de red/9p son de `kernel`.
3. Integrar `VirtioGpu2D` con el transporte moderno: adaptar `GpuQueue` a la
   cola de control 0, mapear backing DMA, exponer `/dev/dri` y conectar
   transfer/flush/set_scanout con `kernel-gfx`.
4. Integrar virtio-input: adaptar `EventQueue` a la split-ring, implementar
   `EventSink` sobre `kernel-gfx::input::EventQueue`, registrar
   `/dev/input/event0` y añadir `read`/`poll`/`EVIOCGNAME`/`EVIOCGBIT`.
5. Completar NVMe: PRP lists, doorbells, admin queue e Identify Namespace.
6. Completar xHCI: contextos, slots, endpoints, event ring y puertos.
7. RSDT/XSDT y ACPICA o intérprete AML mínimo.
8. DMA coherente/streaming con IOMMU opcional y validación de descriptores.
9. Tests de fuzz para descriptores/rings y pruebas QEMU de virtio/NVMe/xHCI.

## Documentación

- [`docs/README.md`](docs/README.md): portal, propósito, estado y por dónde
  empezar.
- [`docs/tecnica.md`](docs/tecnica.md): índice breve de los dominios técnicos.
- [`docs/tecnica/01-modelo-y-pci.md`](docs/tecnica/01-modelo-y-pci.md): modelo
  de dispositivo, recursos, PCI/PCIe, capabilities y BARs de 64 bits.
- [`docs/tecnica/02-virtio.md`](docs/tecnica/02-virtio.md): split-ring,
  virtio-blk, virtio-net, virtio-9p, virtio-input y transportes PCI legacy y
  moderno.
- [`docs/tecnica/03-nvme-xhci-acpi.md`](docs/tecnica/03-nvme-xhci-acpi.md):
  NVMe, xHCI y ACPI.
- [`docs/tecnica/05-virtio-gpu.md`](docs/tecnica/05-virtio-gpu.md): protocolo
  virtio-gpu 2D, codec, recursos, driver de polling, mock, límites e
  integración con el transporte, el DMA y `/dev/dri`.
- [`docs/tecnica/04-errores-tests-estado.md`](docs/tecnica/04-errores-tests-estado.md):
  errores, tests, estado y próximos pasos.
- [`docs/estructura.md`](docs/estructura.md): árbol de `src/`, responsabilidades,
  tests y límites.

## License

Doble licencia: GPL-3.0-or-later o comercial Kavrion - X - Xscriptor. Copyright (C) 2026 Kavrion - X - Xscriptor <x@xscriptor.com>. See `LICENSE`, `LICENSE-GPL-3.0` and `COMMERCIAL.md`.

## Workspace

Este repositorio forma parte del workspace del kernel Kavrion. Los crates entre
repos usan dependencias de path hermanas (`../kernel-*`); clona el workspace
completo para compilar.
