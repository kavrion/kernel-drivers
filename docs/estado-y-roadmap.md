# Estado y roadmap

Detalle canónico: [tecnica/04-errores-tests-estado.md](tecnica/04-errores-tests-estado.md).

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
- NVMe: ABI de comando/completion y controlador completo por polling: reset,
  AQA/ASQ/ACQ, doorbells, Identify Controller/Namespace, Create I/O CQ/SQ,
  PRP1/PRP2/PRP list, read/write/flush y errores tipados;
  transporte, PRP/SGL y MSI-X pendientes.
- e1000e (Intel 82574L): controlador completo por polling con BAR0 MMIO,
  reset, MAC de RAL0/RAH0, `RFCTL.EXTEN` limpio, rings legacy de 16 B,
  descriptores de 16 B, 16 buffers RX/TX, `transmit` asíncrono, `receive`/
  `poll` con reciclado, `service` de TX/link, errores tipados y una región DMA
  de 66 KiB. Sin IRQ/MSI-X, VLAN, offloads, EEPROM/PHY ni varias colas; el
  adaptador `NetDevice`, el bus master PCI y el smoke QEMU viven en
  `kernel/src/e1000e.rs`, `kernel/src/net.rs` y
  `kernel-tests/qemu/e1000e-smoke.py`.
- xHCI: TRB, cursores de anillo (`Ring`/`TrbRing`), controlador completo por
  polling (reset, command/event rings, ERST, DCBAA y scratchpads, Enable
  Slot/Address Device/Evaluate Context/Configure Endpoint, transferencias de
  control, puerto root y teclado boot HID de 8 B). Sin MSI-X/IRQ, un solo
  teclado, sin hubs/streams/isochronous.
- ACPI: RSDP v1/v2, cabecera de tabla, recorrido acotado XSDT/RSDT,
  inventario FACP/DSDT/SSDT (`AcpiTables`), MADT, MCFG, FADT y DMAR (VT-d) con
  DRHD/RMRR/ATSR y device scopes, todo host-testeable. Sin intérprete AML y sin
  programación del IOMMU (context tables, translation, fault handling): el
  descubrimiento DMAR es el insumo para esa fase F5.
- El controlador NVMe ya usa MMIO y DMA reales a través de `MmioAccess` y
  `NvmeDma`; el kernel aporta `MmioRegion`/`DmaBuffer`. Siguen pendientes
  MSI-X, IOMMU, SGL y varios namespaces.
- La suite de host suma 199 tests: 181 previos (incluye ACPI XSDT/RSDT,
  FADT/DSDT, DMAR con DRHD/RMRR/ATSR y los bloques xHCI/e1000e integrados), 17
  del controlador e1000e (reset, MAC, rings, ownership, wrap y errores) y el
  test extra de xHCI (scratchpads/contextos y SET_PROTOCOL boot).
  `src/acpi.rs` (1298 líneas) sigue pendiente de dividir según `estructura.md`;
  las responsabilidades nuevas viven en `acpi/tables.rs` y `acpi/dmar.rs`.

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
5. NVMe: MSI-X/interrupciones, IOMMU, SGL, más namespaces y flush de cola
   múltiple; el camino de polling ya está integrado.
6. e1000e integrado en `kernel` (F5): enumeración `8086:10d3`, memory +
   bus master, BAR0, 17 frames DMA, `NetDevice` y smoke
   `-device e1000e,netdev=n0`; virtio-net sigue teniendo prioridad.
7. Ampliar xHCI: MSI-X/IRQ, hubs, varios dispositivos y hot-plug; hoy el
   controlador cubre un teclado boot en un puerto root.
8. Integrar `AcpiTables`/`Dmar` en `kernel/src/init.rs` (log
   `kernel: iommu dmar units=N`) y añadir `-device intel-iommu` al smoke QEMU.
9. F5/hardware: mapear DRHD, context tables, second-level translation, fault
   queues e invalidación IOTLB; después, DMA coherente/streaming opcional.
10. ACPICA o intérprete AML mínimo, si se necesita; extraerlo a
    `libs/acpi-aml/` en lugar de meterlo en este crate.
11. Tests de fuzz para descriptores/rings y pruebas QEMU de virtio/NVMe/e1000e/
    xHCI.
