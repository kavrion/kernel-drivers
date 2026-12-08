# kernel-drivers — documentación

Índice de la documentación de `kernel-drivers`, el crate de contratos y
esqueletos de drivers de hardware del kernel.

## Propósito

`kernel-drivers` fija los contratos seguros y los layouts ABI sobre los que se
construirán los drivers reales: modelo de bus/dispositivo/driver, PCI/PCIe,
virtio, NVMe, xHCI y ACPI. No programa MMIO ni DMA; esas piezas viven en
`kernel-core`/`arch` y en `kernel`, que compone los drivers. No contiene
`unsafe`, no usa `alloc` y no tiene crates externos.

## Estado actual

- Modelo de dispositivo, recursos acotados y eje `PortIo`/`X86PortIo`:
  implementados.
- PCI: direcciones BDF, clases, BARs, contrato `PciConfig` y transporte legacy
  `0xCF8/0xCFC`; enumeración real y ECAM pendientes.
- Virtio: split-ring, validación de colas, protocolo virtio-blk y transporte
  PCI legacy sobre `PortIo`; virtio-mmio y colas reales pendientes.
- NVMe: comando/completion, esqueletos de colas e Identify Controller;
  transporte, PRP/SGL y MSI-X pendientes.
- xHCI: TRB, cursor de anillo y constantes; contextos, slots, endpoints y
  puertos pendientes.
- ACPI: RSDP v1/v2, cabecera, MADT, MCFG y FADT con validación de firma,
  longitud y checksum; RSDT/XSDT y AML pendientes.
- 38 tests de host.
- Deuda de estructura: `src/acpi.rs` tiene 1184 líneas y supera el límite duro
  de 800; debe dividirse en `acpi/` antes de añadir tablas o responsabilidades.

## Por dónde empezar

1. `../README.md`: propósito, interfaz pública, estado y comandos.
2. `tecnica.md`: contratos, layouts y comportamiento de cada módulo.
3. `estructura.md`: árbol de `src/`, mapa de módulos, dónde añadir código y
   límites del repo.

Si vas a **consumir** un contrato o comprobar un layout, empieza por
`tecnica.md`. Si vas a **añadir** un driver, un parser o un test, empieza por
`estructura.md`.

## Documentos

| Documento | Contenido |
|---|---|
| `../README.md` | Resumen del crate, interfaz pública y comandos de build/test. |
| `tecnica.md` | Modelo de dispositivo, PCI, virtio, NVMe, xHCI y ACPI. |
| `estructura.md` | Árbol de `src/`, mapa de módulos, tests y límites de dependencia. |

## Verificación

```bash
cargo test -p kernel-drivers --offline
cargo check -p kernel-drivers --target x86_64-unknown-none --offline
cargo clippy -p kernel-drivers --target x86_64-unknown-none --offline -- -D warnings
```

Los tests son de host; las pruebas con hardware o QEMU viven en
`kernel-tests`, no en este repo.
