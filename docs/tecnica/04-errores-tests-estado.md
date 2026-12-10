# kernel-drivers — errores, tests y estado

Volver al [índice](../tecnica.md).

## 1. Errores y estilo

- Código de kernel sin `unwrap`/`expect`; los tests sí pueden usarlos.
- Errores de dominio: `KernelError` en todas las APIs y `VirtioError` en la
  validación de colas.
- Sin `todo!`/`unimplemented!`: lo no implementado se representa con tipos y
  métodos que devuelven `NotSupported` o con esqueletos sin efectos.
- Nombres `PascalCase`/`snake_case`/`SCREAMING_SNAKE`; comentarios técnicos en
  inglés y documentación en español.
- Estructuras ABI con `#[repr(C)]` y tests de `size_of`/`offset_of!`.

## 2. Tests de host

La suite cubre 39 tests:

- PCI: parseo/formato BDF, entradas malformadas, clases, BARs, codificación
  del address legacy con bit de enable/truncación y rechazo de offsets o
  alineaciones inválidas.
- ACPI: RSDP v1/v2, firma/checksums/longitudes corruptas, cabecera de tabla,
  MADT con entradas locales/IOAPIC/override/NMI/x2APIC y entradas
  malformadas, MCFG con dos asignaciones y longitud/alineación inválidas,
  FADT con reset/power y tamaño ACPI 1.0, helpers de firma.
- Virtio: tamaño/offsets de descriptor y anillos, layout de cola, validación
  de tamaño, alineación y solape, layout de `VirtioBlkReqHeader` y constantes
  de `virtio::ninep` (IDs PCI, subtipo, `F_MOUNT_TAG`, offsets del tag y
  `MAX_TAG_BYTES`).
- Virtio PCI: offsets/IDs legacy, features, capacidad low/high, selección de
  cola antes de size/PFN, status/ISR/notify y ventana desplazada por
  `io_base`, todo con `MockPortIo`.
- NVMe: tamaño 64 de comando y offsets, completion de 16 bytes y decodificación
  de estado, Identify Controller de 4096 bytes, cursores de cola.
- xHCI: TRB de 16 bytes, offsets, tipo/ciclo, anillo con vuelta de ciclo.
- Driver: match de identidad y validación de recursos.

Comandos:

```bash
cargo test -p kernel-drivers --offline
cargo check -p kernel-drivers --target x86_64-unknown-none --offline
cargo clippy -p kernel-drivers --target x86_64-unknown-none --offline -- -D warnings
```

Resultado esperado: 39 tests OK, `check` y `clippy` limpios (los avisos de
workspace sobre dependencias no usadas provienen del `Cargo.toml` raíz, que no
se modifica desde esta crate).

`src/acpi.rs` tiene 1184 líneas y supera el límite duro de 800 del estándar 19
§2.1. Antes de añadir nuevas tablas o responsabilidades debe dividirse en
`acpi/` (`rsdp`, `header`, `madt`, `mcfg`, `fadt`, `tests`), como se detalla en
`estructura.md`.

## 3. Estado y próximos pasos

Implementado: modelo de dispositivo y `PortIo`, PCI BDF/clases/BARs/contrato
config, transporte PCI legacy `0xCF8/0xCFC`, virtio split-ring y validación de
cola, protocolos virtio-blk, virtio-net y virtio-9p (constantes y layouts),
transporte virtio PCI legacy sobre `PortIo`, ABI NVMe y esqueletos de cola, TRB
y cursor de anillo xHCI, RSDP/cabecera ACPI, MADT, MCFG y FADT con checksum. Los
drivers reales de virtio-net y virtio-9p y sus tests de layout viven en
`kernel`.

Pendiente:

1. Enumeración PCI real, ECAM (`MCFG`) y decodificación de BARs/MSI-X.
2. Virtio-mmio, negociación de features y notificaciones con colas reales;
   integración de `LegacyVirtioPci` con `VirtioDevice`. Los protocolos
   `virtio::net` y `virtio::ninep` ya existen, pero sus drivers reales están en
   `kernel`; virtio-fs sigue pendiente.
3. NVMe: PRP/SGL, doorbells, admin queue, namespaces.
4. xHCI: contextos, slots, endpoints, event ring y puertos.
5. ACPI: RSDT/XSDT y ACPICA o intérprete AML mínimo.
6. DMA/IOMMU y validación de descriptores.
7. Fuzzing de descriptores/rings y pruebas en QEMU (virtio, NVMe, xHCI).
