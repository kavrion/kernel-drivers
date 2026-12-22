# kernel-drivers — drivers y hardware de kernel

Contratos y drivers de hardware: bus/dispositivo/driver, PCI/PCIe,
virtio (blk, net, 9p, input y GPU 2D), NVMe, e1000e (Intel 82574L), xHCI, ACPI
y TPM2. Sin `unsafe`, sin crates externos y con layouts ABI verificables.

Estado: modelo de dispositivo y PCI legacy implementados; virtio sobre
transporte PCI legacy y moderno; **controlador NVMe real por polling** (BAR0,
admin/I/O queues, Identify, PRP, read/write/flush) listo para QEMU/OVMF;
**controlador e1000e/82574L por polling** (reset, MAC, rings legacy de 16 B,
TX/RX, link) host-testeable y listo para el adaptador `NetDevice`;
**controlador xHCI real por polling** (reset, command/event rings, ERST,
DCBAA/scratchpads, slots, contextos, puertos, transferencias de control y
teclado boot HID) listo para `qemu-xhci`/`usb-kbd`; parsers DMAR (VT-d) y TPM2,
descubrimiento ACPI XSDT/RSDT y base TPM2 CRB host-testeables; el kernel añade
MSI-X/IRQ e IOMMU a NVMe/e1000e/xHCI, integra `kernel/src/tpm.rs` (ACPI TPM2,
PCR 16, `/dev/tpm0`) y la suite de host suma 395 tests. El DMA real de
NVMe/e1000e se asigna en el kernel; `kernel-drivers` sigue sin `unsafe` y sin
crates externos. La matriz mínima de equipos, la política de no soportados y el
estado de integración de hardware están en [`docs/hardware-soportado.md`](docs/hardware-soportado.md).

| Documento | Contenido |
|---|---|
| [`docs/proposito-capa-y-licencia.md`](docs/proposito-capa-y-licencia.md) | Propósito, capa, dependencias, workspace y licencia. |
| [`docs/interfaz/driver-y-pci.md`](docs/interfaz/driver-y-pci.md) | API de `driver` y `pci`: identidad, recursos, BDF, BARs, config space y capabilities. |
| [`docs/interfaz/virtio.md`](docs/interfaz/virtio.md) | API de virtio, virtio-input, transportes PCI legacy/moderno y virtio-gpu. |
| [`docs/interfaz/nvme-xhci-acpi.md`](docs/interfaz/nvme-xhci-acpi.md) | API de NVMe, xHCI y ACPI. |
| [`docs/interfaz/e1000e.md`](docs/interfaz/e1000e.md) | API de e1000e, adaptador `NetDevice` integrado y smoke QEMU. |
| [`docs/hardware-soportado.md`](docs/hardware-soportado.md) | Matriz mínima de equipos, política de no soportados y estado de integración de hardware. |
| [`docs/estado-y-roadmap.md`](docs/estado-y-roadmap.md) | Estado por subsistema, recuento de tests y próximos pasos. |
| [`docs/build-y-testing.md`](docs/build-y-testing.md) | Comandos de test, check y clippy. |
| [`docs/tecnica.md`](docs/tecnica.md) | Índice breve de los dominios técnicos. |
| [`docs/tecnica/01-modelo-y-pci.md`](docs/tecnica/01-modelo-y-pci.md) | Modelo de dispositivo, recursos, PCI/PCIe, capabilities y BARs de 64 bits. |
| [`docs/tecnica/02-virtio.md`](docs/tecnica/02-virtio.md) | Split-ring, virtio-blk, virtio-net, virtio-9p, virtio-input y transportes PCI legacy y moderno. |
| [`docs/tecnica/03-nvme-xhci-acpi.md`](docs/tecnica/03-nvme-xhci-acpi.md) | Controlador NVMe (reset, colas, Identify, PRP, polling), controlador xHCI (rings, contextos, puertos, teclado boot HID), descubrimiento ACPI XSDT/RSDT y DMAR (VT-d). |
| [`docs/tecnica/04-errores-tests-estado.md`](docs/tecnica/04-errores-tests-estado.md) | Errores, tests, estado y próximos pasos. |
| [`docs/tecnica/05-virtio-gpu.md`](docs/tecnica/05-virtio-gpu.md) | Protocolo virtio-gpu 2D, codec, recursos, driver de polling, mock, límites e integración con el transporte, el DMA y `/dev/dri`. |
| [`docs/tecnica/06-e1000e.md`](docs/tecnica/06-e1000e.md) | Intel 82574L: registros, reset, MAC, rings legacy, layout DMA, ownership, errores, límites e integración. |
| [`docs/tecnica/07-tpm2.md`](docs/tecnica/07-tpm2.md) | TPM 2.0: ACPI `TPM2`, CRB por polling, codecs, integración en `kernel/src/tpm.rs` y límites. |
| [`docs/estructura.md`](docs/estructura.md) | Árbol de `src/`, responsabilidades, tests y límites. |

Portal de documentación: [`docs/README.md`](docs/README.md) (portal, propósito, estado y por dónde empezar).

Licencia: doble GPL-3.0-or-later o comercial Kavrion - X - Xscriptor; ver [`LICENSE`](LICENSE), [`LICENSE-GPL-3.0`](LICENSE-GPL-3.0) y [`COMMERCIAL.md`](COMMERCIAL.md).
