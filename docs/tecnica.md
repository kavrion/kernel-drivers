# kernel-drivers — documentación técnica

**Versión:** 0.5 · **Fecha:** 2026-12-10 · **Estado:** esqueletos y
contratos verificados; transporte PCI legacy, virtio-pci legacy y protocolos
virtio-blk/virtio-net/virtio-9p (constantes y layouts); 39 tests de host.

El detalle está dividido por dominio. Este archivo solo indexa; no repite
layouts ni firmas.

## Documentos

| Archivo | Contenido | Cuándo usarlo |
|---|---|---|
| [`tecnica/01-modelo-y-pci.md`](tecnica/01-modelo-y-pci.md) | Propósito, capa y dependencias, modelo de dispositivo, recursos acotados, `PortIo` y PCI/PCIe (`PciAddress`, clases, BARs, `PciConfig` y transporte legacy `0xCF8/0xCFC`). | Para añadir un driver, entender el match o tocar config space PCI. |
| [`tecnica/02-virtio.md`](tecnica/02-virtio.md) | Split-ring, layouts y validación de `VirtioQueue`, protocolos virtio-blk, virtio-net y virtio-9p (constantes/layouts) y transporte virtio PCI legacy sobre `PortIo`. | Para construir colas virtio, añadir un dispositivo o revisar el transporte legacy. |
| [`tecnica/03-nvme-xhci-acpi.md`](tecnica/03-nvme-xhci-acpi.md) | ABI NVMe y colas, TRB y anillo xHCI, y parsers ACPI (RSDP, cabecera, MADT, MCFG y FADT). | Para ampliar comandos NVMe, anillos xHCI o tablas ACPI. |
| [`tecnica/04-errores-tests-estado.md`](tecnica/04-errores-tests-estado.md) | Errores y estilo, suite de host, comandos de verificación, estado y próximos pasos. | Para validar un cambio o planificar deuda y límites. |

## Regla de lectura

- `docs/README.md` es el portal: orienta, enlaza tareas y resume el estado.
- `tecnica.md` (este archivo) es el índice: elige el dominio y no duplica el
  diseño.
- `tecnica/NN-*.md` es el detalle: conserva layouts, contratos y límites.
- `estructura.md` describe el árbol de `src/`, la responsabilidad por archivo y
  dónde añadir código.

## Convenciones

- Documentación en español; identificadores y comentarios técnicos en inglés.
- Sin `unsafe`, sin `alloc` fuera de tests y sin crates externos.
- Toda estructura ABI es `#[repr(C)]` y lleva test de `size_of`/`offset_of!`.
- Si cambia un layout, actualiza el documento de dominio y el test en el mismo
  cambio.
