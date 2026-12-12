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
- xHCI: TRB, cursores de anillo y constantes; contextos, slots, endpoints y
  puertos pendientes.
- ACPI: RSDP v1/v2, cabecera de tabla, MADT, MCFG y FADT con validación de
  firma, longitud y checksum; RSDT/XSDT y AML pendientes.
- El controlador NVMe ya usa MMIO y DMA reales a través de `MmioAccess` y
  `NvmeDma`; el kernel aporta `MmioRegion`/`DmaBuffer`. Siguen pendientes
  MSI-X, IOMMU, SGL y varios namespaces.
- La suite de host suma 143 tests: 47 previos, 27 del bloque F4.1
  PCI/virtio-pci moderno, 46 de virtio-gpu 2D, 13 de virtio-input y 10 del
  controlador NVMe.
  `src/acpi.rs` (1184 líneas) queda pendiente de dividir según
  `estructura.md`.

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
6. Completar xHCI: contextos, slots, endpoints, event ring y puertos.
7. RSDT/XSDT y ACPICA o intérprete AML mínimo.
8. DMA coherente/streaming con IOMMU opcional y validación de descriptores.
9. Tests de fuzz para descriptores/rings y pruebas QEMU de virtio/NVMe/xHCI.
