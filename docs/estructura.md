# kernel-drivers — estructura

Referencia de organización del crate `kernel-drivers`: qué hay en `src/`, qué
responsabilidad tiene cada archivo, dónde va el código nuevo y qué no debe
entrar en el repo.

## 1. Vista general

```text
kernel-drivers/
├── Cargo.toml            # crate no_std; deps: kernel-abi, kernel-core
├── README.md
├── LICENSE / NOTICE
├── rust-toolchain.toml
├── docs/
│   ├── README.md
│   ├── tecnica.md
│   ├── tecnica/
│   │   ├── 01-modelo-y-pci.md
│   │   ├── 02-virtio.md
│   │   ├── 03-nvme-xhci-acpi.md
│   │   └── 04-errores-tests-estado.md
│   └── estructura.md
└── src/
    ├── lib.rs
    ├── driver.rs
    ├── pci.rs
    ├── virtio.rs
    ├── virtio_pci.rs
    ├── nvme.rs
    ├── xhci.rs
    └── acpi.rs
```

No hay carpeta `tests/`: los tests de host viven dentro de cada módulo.

## 2. Responsabilidad por archivo

| Archivo | Líneas | Responsabilidad | API principal |
|---|---:|---|---|
| `lib.rs` | 44 | Declara módulos y re-exporta la API pública. No contiene lógica. | Re-exports de `Driver`, `PortIo`, PCI, virtio, NVMe, xHCI y ACPI. |
| `driver.rs` | 449 | Modelo de bus/dispositivo/driver, identidad, recursos acotados y eje de port I/O. | `Bus`, `Class`, `DeviceId`, `Device`, `DeviceResources`, `MmioRegion`, `IoRegion`, `DmaRegion`, `PortIo`, `X86PortIo`, `Driver`, `MAX_REGIONS`. |
| `pci.rs` | 503 | Direcciones BDF, clases, BARs, contrato de config space y transporte legacy. | `PciAddress`, `PciClass`, `Bar`, `PciConfig`, `LegacyPciConfig`, constantes `CONFIG_*`. |
| `virtio.rs` | 598 | Geometría del split-ring, validación de colas, contrato de dispositivo y protocolos virtio-blk/virtio-net/virtio-9p. | `VirtqDesc`, `AvailRing`, `UsedRing`, `UsedElem`, `QueueLayout`, `VirtioQueue`, `VirtioError`, `VirtioDevice`, `virtio::blk`, `virtio::net`, `virtio::ninep`, `virtio::status`, `virtio::feature`, `virtio::device_type`. |
| `virtio_pci.rs` | 330 | Transporte virtio PCI legacy sobre un backend `PortIo` mockeable. | `LegacyVirtioPci<P>`, `legacy` con los offsets de registro. |
| `nvme.rs` | 529 | ABI de comando/completion, esqueletos de colas e Identify Controller. | `NvmeCommand`, `Completion`, `CompletionStatus`, `SubmissionQueue`, `CompletionQueue`, `IdentifyController`, módulos de opcodes/CNS/status. |
| `xhci.rs` | 320 | TRB de 16 bytes, constantes de tipo/completion y cursor de anillo. | `Trb`, `TrbSlot`, `Ring`, `trb_type`, `completion_code`. |
| `acpi.rs` | 1184 | Descubrimiento ACPI y tablas estáticas de F0.1. | `Rsdp`, `TableHeader`, `Madt`/`MadtEntry`, `Mcfg`/`McfgEntry`, `Fadt`, `GenericAddress`, helpers de checksum/firma. |

## 3. Mapa de módulos

```text
lib
├── driver ─────> kernel-core (mem, irq) y arch::x86_64::port
├── pci ────────> driver::Class, kernel-core::arch::x86_64::port
├── virtio ─────> kernel-core::mem (PhysAddr)
├── virtio_pci ─> driver::PortIo, virtio::blk
├── nvme ───────> kernel-core::mem (PhysAddr, PAGE_SIZE)
├── xhci ───────> kernel-core::mem (PhysAddr)
└── acpi ───────> kernel-core::mem (PhysAddr)
```

Los módulos de protocolo (`nvme`, `xhci`, `acpi`) no dependen entre sí ni de
`virtio`. `virtio_pci` es la única pieza que depende de otro módulo de
protocolo (`virtio`), además de `driver`. `lib.rs` solo declara y re-exporta.
Todos los módulos usan `kernel-core` para `KernelError`/`KernelResult`; el mapa
solo detalla las dependencias estructurales.

## 4. Dónde añadir código

### Nuevo driver

1. Crea `src/<nombre>.rs` con un tipo que implemente `Driver` (`name`,
   `class`, `id_table`, `probe` y, si aplica, `remove`/`suspend`/`resume`).
2. Declara `pub mod <nombre>;` y el re-export en `src/lib.rs`.
3. Usa `DeviceResources` para MMIO/I/O/DMA/IRQ; no accedas a hardware
   directamente desde este crate.
4. Si el módulo supera 600 líneas, conviértelo en `<nombre>/mod.rs` con
   submódulos por responsabilidad (`regs.rs`, `queue.rs`, `tests.rs`, ...).

### Nuevo transporte o protocolo

- **PCI**: implementa `PciConfig` en un módulo nuevo o amplía
  `LegacyPciConfig`. El acceso a puertos va por `PortIo` o por los wrappers
  seguros de `kernel-core`/`arch`.
- **Virtio**: añade constantes y structs del dispositivo en un submódulo
  `virtio::<dispositivo>` (como `virtio::blk`/`virtio::net`/`virtio::ninep`),
  con `#[repr(C)]` y tests de tamaño/offset. La geometría común se queda en
  `virtio.rs`; el driver real y sus colas viven en `kernel`. Para 9p, el
  protocolo 9P2000.L y el cliente están en `kernel-fs/src/ninep.rs`; aquí solo
  van los IDs, features y offsets del device config.
- **NVMe/xHCI**: añade comandos, TRB o estructuras en el módulo existente con
  tests de layout. Si crece, divide por dominio antes de superar 600 líneas.
- **ACPI**: añade el parser de tabla en `acpi/` cuando se haga la división
  pendiente; valida firma, longitud y checksum y no confíes en tamaños del
  firmware.

### Nuevos identificadores o constantes

- IDs PCI, features y opcodes van en el módulo del dispositivo
  (`pci.rs`, `virtio::blk`, `virtio::net`, `nvme`, `xhci`), no en `lib.rs`.
- Los identificadores de `DeviceId` se comparan por igualdad exacta; un driver
  con wildcards debe sobrescribir `Driver::matches`.
- Cualquier estructura que cruce un registro o un descriptor debe ser
  `#[repr(C)]` y llevar un test de `size_of`/`offset_of!`.

### Nuevos tests

- Unitarios: `#[cfg(test)] mod tests` al final del archivo afectado, con
  `use super::*;`.
- Transportes: usa el patrón `MockPortIo` de `virtio_pci.rs` (mapa de puertos y
  registro de operaciones); no ejecutes `in`/`out` reales en host.
- ACPI: construye imágenes sintéticas con checksum válido y casos corruptos,
  como en `acpi.rs`.
- E2E y hardware: en `kernel-tests` (QEMU/OVMF), no en este repo.
- No crees un directorio `tests/` en este repo.

## 5. Tests actuales

| Módulo | Tests | Cubre |
|---|---:|---|
| `driver` | 2 | match de identidad y validación de recursos. |
| `pci` | 6 | BDF, entradas malformadas, clases, BARs, address legacy y accesos inválidos. |
| `virtio` | 5 | Layouts, geometría de cola, validación, header de virtio-blk y constantes de `virtio::net`/`virtio::ninep` (estas se prueban en `kernel`). |
| `virtio_pci` | 6 | Offsets/IDs legacy, features, capacidad, selección de cola, status/ISR/notify e `io_base`. |
| `nvme` | 4 | Comando/completion, status, Identify Controller y cursores de cola. |
| `xhci` | 2 | TRB de 16 bytes y anillo con vuelta de ciclo. |
| `acpi` | 14 | RSDP v1/v2, cabeceras, MADT, MCFG, FADT y helpers de firma. |
| **Total** | **39** | |

Comandos:

```bash
cargo test -p kernel-drivers --offline
cargo check -p kernel-drivers --target x86_64-unknown-none --offline
cargo clippy -p kernel-drivers --target x86_64-unknown-none --offline -- -D warnings
```

## 6. Qué no debe entrar

- `unsafe`: el crate declara `#![forbid(unsafe_code)]`. `in`/`out`, MMIO, DMA e
  interrupciones se implementan en `kernel-core`/`arch` detrás de contratos
  seguros.
- Crates externos: solo `kernel-abi` y `kernel-core` como dependencias.
- `alloc` y `std` fuera de tests: el crate no necesita asignación dinámica.
- `unwrap`/`expect`/`todo!`/`unimplemented!` fuera de tests; usa
  `KernelResult`, `VirtioError` y errores tipados.
- Programación directa de registros, doorbells, PRP/SGL o IRQ handlers: eso
  pertenece al driver real y a `kernel-core`/`arch`.
- Composición de drivers, orden de arranque, política de dispositivos y
  exposición en `/sys`: eso vive en `kernel`.
- Semántica de filesystem, procesos, scheduler o red.
- Un intérprete AML dentro de `acpi.rs`: si hace falta, se extrae a
  `libs/acpi-aml/` según el estándar 19 §2.3.

## 7. Límites de dependencia y tamaño

```text
kernel-drivers -> kernel-abi, kernel-core
```

- Prohibido depender de `kernel`, `kernel-fs`, `kernel-net`, `kernel-gfx`,
  `kernel-user` o `kernel-tools`.
- Sin dependencias circulares entre crates; el grafo de `Cargo.toml` manda.
- Límite blando: 600 líneas por archivo; duro: 800 (estándar 19 §2.1).
  `src/acpi.rs` tiene 1184 líneas y es la única infracción actual. Debe
  dividirse en `acpi/mod.rs` + `rsdp.rs`, `header.rs`, `madt.rs`, `mcfg.rs`,
  `fadt.rs` y `tests.rs` antes de añadir nuevas tablas; hasta entonces, no
  añadir más responsabilidades al archivo.
