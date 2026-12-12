# Propósito, capa y licencia

Detalle canónico: [tecnica/01-modelo-y-pci.md](tecnica/01-modelo-y-pci.md)
(modelo y PCI), [tecnica/02-virtio.md](tecnica/02-virtio.md) (virtio),
[tecnica/03-nvme-xhci-acpi.md](tecnica/03-nvme-xhci-acpi.md) (NVMe, xHCI y
ACPI) y [tecnica/05-virtio-gpu.md](tecnica/05-virtio-gpu.md) (virtio-gpu).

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

## Dependencias

```text
kernel-drivers -> kernel-abi, kernel-core
```

Sin crates externos. `no_std` fuera de tests; no se necesita `alloc`.

## Workspace

Este repositorio forma parte del workspace del kernel Kavrion. Los crates entre
repos usan dependencias de path hermanas (`../kernel-*`); clona el workspace
completo para compilar.

## License

Doble licencia: GPL-3.0-or-later o comercial Kavrion - X - Xscriptor. Copyright (C) 2026 Kavrion - X - Xscriptor <x@xscriptor.com>. See [`LICENSE`](../LICENSE), [`LICENSE-GPL-3.0`](../LICENSE-GPL-3.0) and [`COMMERCIAL.md`](../COMMERCIAL.md).
