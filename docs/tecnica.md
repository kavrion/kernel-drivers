# kernel-drivers — documentación técnica

**Versión:** 1.0 · **Fecha:** 2026-12-15 · **Estado:** esqueletos y
contratos verificados; PCI con capabilities y BARs de 64 bits, virtio-pci
legacy y moderno (features de 64 bits, una cola split), protocolos
virtio-blk/virtio-net/virtio-9p, virtio-gpu y virtio-input; controlador
e1000e/82574L por polling; descubrimiento ACPI XSDT/RSDT, DMAR
(DRHD/RMRR/ATSR) y TPM2; base TPM2 CRB por polling con codecs de comandos y
transporte MMIO seguro; suite de host en crecimiento.

El detalle está dividido por dominio. Este archivo solo indexa; no repite
layouts ni firmas.

## Documentos

| Archivo | Contenido | Cuándo usarlo |
|---|---|---|
| [`tecnica/01-modelo-y-pci.md`](tecnica/01-modelo-y-pci.md) | Propósito, capa y dependencias, modelo de dispositivo, recursos acotados, `PortIo` y PCI/PCIe (`PciAddress`, clases, BARs, `PciConfig`, transporte legacy `0xCF8/0xCFC`, capabilities y BARs de 64 bits). | Para añadir un driver, entender el match o tocar config space PCI. |
| [`tecnica/02-virtio.md`](tecnica/02-virtio.md) | Split-ring, layouts y validación de `VirtioQueue`, protocolos virtio-blk, virtio-net, virtio-9p y virtio-input, transporte PCI legacy y transporte PCI moderno con capabilities. | Para construir colas virtio, añadir un dispositivo, revisar los transportes o integrar entrada. |
| [`tecnica/03-nvme-xhci-acpi.md`](tecnica/03-nvme-xhci-acpi.md) | ABI NVMe y colas, TRB y anillo xHCI, descubrimiento ACPI XSDT/RSDT con FACP/DSDT/SSDT y parser DMAR (DRHD/RMRR/ATSR), además de MADT/MCFG/FADT. | Para ampliar comandos NVMe, anillos xHCI, tablas ACPI o preparar la integración del IOMMU. |
| [`tecnica/04-errores-tests-estado.md`](tecnica/04-errores-tests-estado.md) | Errores y estilo, suite de host, comandos de verificación, estado y próximos pasos. | Para validar un cambio o planificar deuda y límites. |
| [`tecnica/05-virtio-gpu.md`](tecnica/05-virtio-gpu.md) | Protocolo de la cola de control virtio-gpu 2D, codec, bookkeeping de recursos/scanouts, driver de polling, mock y notas de integración. | Para implementar o revisar virtio-gpu, su backing DMA o el wiring con `/dev/dri`. |
| [`tecnica/06-e1000e.md`](tecnica/06-e1000e.md) | Controlador Intel 82574L (`e1000e`): registros, reset, MAC, rings legacy de 16 B, layout DMA, ownership TX/RX, errores, límites e integración con `kernel`. | Para revisar el NIC, adaptar `NetDevice`, tocar rings o depurar el smoke de QEMU. |
| [`tecnica/07-tpm2.md`](tecnica/07-tpm2.md) | TPM 2.0: parser ACPI `TPM2`, trait `TpmTransport` de 4 KiB, CRB por polling con deadline, stub TIS, codecs big-endian de Startup/GetCapability/PCR_Read/PCR_Extend, límites e integración en `kernel`. | Para revisar o integrar TPM2, preparar el adaptador MMIO del TCB, medir el arranque o publicar `/dev/tpm0`. |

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
