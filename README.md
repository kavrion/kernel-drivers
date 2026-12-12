# kernel-drivers — drivers y hardware de kernel

Contratos y esqueletos de drivers de hardware: bus/dispositivo/driver,
PCI/PCIe, virtio (blk, net, 9p, input y GPU 2D), NVMe, xHCI y ACPI. Sin
`unsafe`, sin crates externos y con layouts ABI verificables.

Estado: modelo de dispositivo y PCI legacy implementados; virtio sobre
transporte PCI legacy y moderno; **controlador NVMe real por polling** (BAR0,
admin/I/O queues, Identify, PRP, read/write/flush) listo para QEMU/OVMF;
xHCI y ACPI como esqueletos; 143 tests de host. El DMA real de NVMe se asigna
en el kernel; `kernel-drivers` sigue sin `unsafe` y sin crates externos.

| Documento | Contenido |
|---|---|
| [`docs/proposito-capa-y-licencia.md`](docs/proposito-capa-y-licencia.md) | Propósito, capa, dependencias, workspace y licencia. |
| [`docs/interfaz/driver-y-pci.md`](docs/interfaz/driver-y-pci.md) | API de `driver` y `pci`: identidad, recursos, BDF, BARs, config space y capabilities. |
| [`docs/interfaz/virtio.md`](docs/interfaz/virtio.md) | API de virtio, virtio-input, transportes PCI legacy/moderno y virtio-gpu. |
| [`docs/interfaz/nvme-xhci-acpi.md`](docs/interfaz/nvme-xhci-acpi.md) | API de NVMe, xHCI y ACPI. |
| [`docs/estado-y-roadmap.md`](docs/estado-y-roadmap.md) | Estado por subsistema, recuento de tests y próximos pasos. |
| [`docs/build-y-testing.md`](docs/build-y-testing.md) | Comandos de test, check y clippy. |
| [`docs/tecnica.md`](docs/tecnica.md) | Índice breve de los dominios técnicos. |
| [`docs/tecnica/01-modelo-y-pci.md`](docs/tecnica/01-modelo-y-pci.md) | Modelo de dispositivo, recursos, PCI/PCIe, capabilities y BARs de 64 bits. |
| [`docs/tecnica/02-virtio.md`](docs/tecnica/02-virtio.md) | Split-ring, virtio-blk, virtio-net, virtio-9p, virtio-input y transportes PCI legacy y moderno. |
| [`docs/tecnica/03-nvme-xhci-acpi.md`](docs/tecnica/03-nvme-xhci-acpi.md) | Controlador NVMe (reset, colas, Identify, PRP, polling), xHCI y ACPI. |
| [`docs/tecnica/04-errores-tests-estado.md`](docs/tecnica/04-errores-tests-estado.md) | Errores, tests, estado y próximos pasos. |
| [`docs/tecnica/05-virtio-gpu.md`](docs/tecnica/05-virtio-gpu.md) | Protocolo virtio-gpu 2D, codec, recursos, driver de polling, mock, límites e integración con el transporte, el DMA y `/dev/dri`. |
| [`docs/estructura.md`](docs/estructura.md) | Árbol de `src/`, responsabilidades, tests y límites. |

Portal de documentación: [`docs/README.md`](docs/README.md) (portal, propósito, estado y por dónde empezar).

Licencia: doble GPL-3.0-or-later o comercial Kavrion - X - Xscriptor; ver [`LICENSE`](LICENSE), [`LICENSE-GPL-3.0`](LICENSE-GPL-3.0) y [`COMMERCIAL.md`](COMMERCIAL.md).
