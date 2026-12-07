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
  `MmioRegion`, `IoRegion`, `DmaRegion` y el trait `Driver` con
  `matches`/`probe`/`remove`/`suspend`/`resume`.
- `pci`: `PciAddress` (parseo y formato `bb:dd.f`, rechazo de BDF malformado),
  `PciClass`, `Bar` decodificado y el trait `PciConfig` para config space.
- `virtio`: `VirtqDesc`, `AvailRing<N>`, `UsedRing<N>`, `UsedElem`,
  `QueueLayout`, `VirtioQueue` con validación de tamaño/alineación/overflow/
  solape, `VirtioError`, `VirtioDevice` y constantes de estado, features y
  tipos de dispositivo.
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
- PCI: direcciones, clases, BARs y contrato de config space; transporte
  ECAM/legacy pendiente en `arch`.
- Virtio: geometría split-ring y validación de colas; transporte y
  negociación de features pendientes.
- NVMe: ABI de comando/completion, esqueleto de colas e Identify Controller;
  transporte, PRP/SGL y MSI-X pendientes.
- xHCI: TRB, cursores de anillo y constantes; contextos, slots, endpoints y
  puertos pendientes.
- ACPI: RSDP v1/v2, cabecera de tabla, MADT, MCFG y FADT con validación de
  firma, longitud y checksum; RSDT/XSDT y AML pendientes.
- Sin drivers funcionales todavía: no hay MMIO ni DMA reales en esta crate.

## Cómo probar

```bash
cargo test -p kernel-drivers
cargo check -p kernel-drivers
```

## Próximos pasos

1. Implementar el transporte PCI ECAM/legacy en `arch` y un `PciConfig`
   sobre él; enumeración y decodificación de BARs/MSI-X.
2. Añadir transporte virtio-mmio y virtio-pci, negociación de features y
   notificaciones de cola.
3. Completar NVMe: PRP lists, doorbells, admin queue e Identify Namespace.
4. Completar xHCI: contextos, slots, endpoints, event ring y puertos.
5. RSDT/XSDT y ACPICA o intérprete AML mínimo.
6. DMA coherente/streaming con IOMMU opcional y validación de descriptores.
7. Tests de fuzz para descriptores/rings y pruebas QEMU de virtio/NVMe/xHCI.

## License

GPL-3.0-or-later. Copyright (C) 2026 xscriptor <x@xscriptor.com>. See `LICENSE`.

## Workspace

This repository is part of the Kavrion kernel workspace. Cross-repo crates use
sibling path dependencies (`../kernel-*`); check out the full workspace to build.
