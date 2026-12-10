# kernel-drivers — drivers y hardware de kernel

## Propósito

`kernel-drivers` contiene el vocabulario y los esqueletos de los drivers de
hardware de kernel: modelo de bus/dispositivo/driver, PCI/PCIe, virtio, NVMe,
xHCI y ACPI. El objetivo de esta fase es fijar contratos seguros y layouts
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
  `PciClass`, `Bar` decodificado, el trait `PciConfig` para config space y
  `LegacyPciConfig` como transporte `0xCF8/0xCFC`.
- `virtio`: `VirtqDesc`, `AvailRing<N>`, `UsedRing<N>`, `UsedElem`,
  `QueueLayout`, `VirtioQueue` con validación de tamaño/alineación/overflow/
  solape, `VirtioError`, `VirtioDevice`, constantes de estado, features y
  tipos de dispositivo, el protocolo `virtio::blk` (IDs PCI, tipos de
  request, estados, feature bits y `VirtioBlkReqHeader` de 16 bytes), el
  protocolo `virtio::net` (IDs PCI legacy/moderno, `VIRTIO_NET_HDR_SIZE = 10`,
  MTU 1500, `MAX_FRAME_SIZE`, MAC en device config y feature `F_MAC`) y el
  protocolo `virtio::ninep` (IDs PCI `1AF4:1009`/`1049`, subtipo 9,
  `F_MOUNT_TAG`, offsets del mount tag y `MAX_TAG_BYTES = 256`).
- `virtio_pci`: `LegacyVirtioPci<P: PortIo>` con offsets legacy, features,
  selección de cola, PFN, notify, status/ISR y capacidad en sectores.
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
  virtio-net y virtio-9p (solo constantes/layout) y transporte PCI legacy sobre
  `PortIo`. Los drivers reales de virtio-net y virtio-9p viven en `kernel`; aquí
  no hay MMIO ni DMA. virtio-mmio, features modernas y notificaciones con colas
  reales pendientes; virtio-fs no está implementado.
- NVMe: ABI de comando/completion, esqueleto de colas e Identify Controller;
  transporte, PRP/SGL y MSI-X pendientes.
- xHCI: TRB, cursores de anillo y constantes; contextos, slots, endpoints y
  puertos pendientes.
- ACPI: RSDP v1/v2, cabecera de tabla, MADT, MCFG y FADT con validación de
  firma, longitud y checksum; RSDT/XSDT y AML pendientes.
- Sin drivers funcionales todavía: no hay MMIO ni DMA reales en esta crate.
- La suite de host suma 39 tests. `src/acpi.rs` (1184 líneas) queda pendiente
  de dividir según `docs/estructura.md`.

## Cómo probar

```bash
cargo test -p kernel-drivers --offline
cargo check -p kernel-drivers --target x86_64-unknown-none --offline
cargo clippy -p kernel-drivers --target x86_64-unknown-none --offline -- -D warnings
```

## Próximos pasos

1. Enumerar el bus PCI con `LegacyPciConfig`, decodificar BARs/MSI-X y añadir
   ECAM (`MCFG`) sobre `PhysAddr`.
2. Completar virtio-pci: negociación de features, colas reales y virtio-mmio;
   integrar `LegacyVirtioPci` con `VirtioDevice`. Los protocolos `virtio::net`
   y `virtio::ninep` ya existen; el transporte moderno y los drivers reales de
   red/9p son de `kernel`.
3. Completar NVMe: PRP lists, doorbells, admin queue e Identify Namespace.
4. Completar xHCI: contextos, slots, endpoints, event ring y puertos.
5. RSDT/XSDT y ACPICA o intérprete AML mínimo.
6. DMA coherente/streaming con IOMMU opcional y validación de descriptores.
7. Tests de fuzz para descriptores/rings y pruebas QEMU de virtio/NVMe/xHCI.

## Documentación

- [`docs/README.md`](docs/README.md): portal, propósito, estado y por dónde
  empezar.
- [`docs/tecnica.md`](docs/tecnica.md): índice breve de los dominios técnicos.
- [`docs/tecnica/01-modelo-y-pci.md`](docs/tecnica/01-modelo-y-pci.md): modelo
  de dispositivo, recursos y PCI/PCIe.
- [`docs/tecnica/02-virtio.md`](docs/tecnica/02-virtio.md): split-ring,
  virtio-blk, virtio-net, virtio-9p y transporte PCI legacy.
- [`docs/tecnica/03-nvme-xhci-acpi.md`](docs/tecnica/03-nvme-xhci-acpi.md):
  NVMe, xHCI y ACPI.
- [`docs/tecnica/04-errores-tests-estado.md`](docs/tecnica/04-errores-tests-estado.md):
  errores, tests, estado y próximos pasos.
- [`docs/estructura.md`](docs/estructura.md): árbol de `src/`, responsabilidades,
  tests y límites.

## License

GPL-3.0-or-later. Copyright (C) 2026 xscriptor <x@xscriptor.com>. See `LICENSE`.

## Workspace

Este repositorio forma parte del workspace del kernel Kavrion. Los crates entre
repos usan dependencias de path hermanas (`../kernel-*`); clona el workspace
completo para compilar.
