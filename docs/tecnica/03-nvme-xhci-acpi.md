# kernel-drivers — NVMe, xHCI y ACPI

Volver al [índice](../tecnica.md).

## 1. NVMe (`nvme.rs`)

`NvmeCommand` replica `struct nvme_command` con `repr(C)`:

| Offset | Campo |
|---:|---|
| 0 | `opcode` |
| 1 | `flags` |
| 2 | `command_id` |
| 4 | `nsid` |
| 8 | `cdw2` |
| 12 | `cdw3` |
| 16 | `metadata` |
| 24 | `prp1` |
| 32 | `prp2` |
| 40..=60 | `cdw10`..`cdw15` |

El tamaño total es 64 bytes y está fijado por test. `NvmeCommand::new` crea un
comando vacío y `identify_controller` codifica `CNS=01h`.

`Completion` replica `struct nvme_completion` (16 bytes). `CompletionStatus`
separa el bit de fase (`bit 0`) del código de estado (`bits 15:1`) y expone
`phase`, `code`, `is_success` e `is_error`. Los códigos genéricos viven en
`status_code`.

### Colas

`SubmissionQueue` y `CompletionQueue` son esqueletos acotados:

- profundidad `2..=65536`;
- base física no nula y alineada a página (`PAGE_SIZE`);
- rango `base + depth * entry_size` sin overflow;
- cursores `head`/`tail` con vuelta a cero al alcanzar la profundidad;
- contador `pending` para `is_empty`/`is_full`;
- `reserve`/`complete` en submission y `push`/`pop` en completion;
- `CompletionQueue` mantiene el bit de fase esperado y lo invierte al envolver
  el índice de consumo.

No hay doorbells, PRP lists, SGL ni MSI-X todavía.

`IdentifyController` es un stub `repr(C)` de 4096 bytes. El prefijo cubre
VID/SSVID, serial, modelo, firmware, RAB, IEEE, CMIC, MDTS, CNTLID, VER, RTD3
y CTRATT; el resto queda reservado. Incluye helpers `*_str` para los campos
ASCII.

## 2. xHCI (`xhci.rs`)

`Trb` replica `struct xhci_trb`:

| Offset | Campo |
|---:|---|
| 0 | `parameter: u64` |
| 8 | `status: u32` |
| 12 | `control: u32` |

El tamaño es 16 bytes. El tipo de TRB ocupa `control[15:10]` y el bit de ciclo
es `control[0]`; `Trb::typed` y `Trb::control_word` construyen el dword de
control, y `trb_type`/`cycle` lo decodifican.

`trb_type` y `completion_code` exponen las constantes de la especificación
xHCI 1.1 (transfer, link, comandos, eventos, success, stall, ring full,
errores de transacción, etc.).

`Ring` es un cursor acotado sobre una región DMA contigua de `entries` TRB:

- base no nula y alineada a 16;
- longitud sin overflow;
- índices productor/consumidor con vuelta a cero;
- bits de ciclo independientes que se invierten al envolver;
- `TrbSlot { index, address, cycle }` como resultado de reservar/consumir;
- `Busy` si está lleno y `WouldBlock` si está vacío.

No incluye todavía contextos de dispositivo, slots, endpoints, event ring
table ni puertos.

## 3. ACPI (`acpi.rs`)

Implementa el descubrimiento y las tablas estáticas de F0.1: RSDP (v1/v2),
cabecera común, MADT, MCFG y FADT. Todos los parsers validan firma, longitud
y checksum, y ninguna longitud de firmware se usa sin comprobar límites.

### RSDP

`Rsdp::parse` (alias `from_bytes`) devuelve una vista semántica con
`revision`, `rsdt_address: Option<u32>`, `xsdt_address: Option<u64>` y
`length` (20 en v1; el campo del firmware en v2). Valida la firma
`RSD PTR `, el checksum de los primeros 20 bytes y, para `revision >= 2`, que
`36 <= length <= bytes.len()` y el checksum extendido sobre `length` bytes.
`to_bytes`, `validate`, `is_v2`, `rsdt_phys` y `xsdt_phys` conservan la API
anterior.

### Cabecera de tabla

`TableHeader` mantiene `struct acpi_table_header` (36 bytes): firma,
longitud, revisión, checksum, OEM ID, OEM table ID, revisión OEM, creator ID
y revisión del creator. `TableHeader::parse` decodifica y valida longitud,
firma ASCII imprimible y checksum; `decode` decodifica sin validar y
`validate` valida una cabecera ya obtenida.

### MADT, MCFG y FADT

- `Madt::parse` expone `local_apic_address()`, `flags()`, `entry_count()`,
  `local_apic_count()` y `entries()`. El iterador produce `LocalApic`,
  `IoApic`, `InterruptSourceOverride`, `LocalApicNmi`, `X2Apic` y `Other`
  (tipo, offset de los datos y longitud cruda). Las entradas con longitud
  menor que la de su tipo, o que salen de la tabla, se descartan; un encuadre
  inválido detiene la iteración para no localizar la siguiente entrada a
  ciegas.
- `Mcfg::parse` exige los 8 bytes reservados y un número entero de entradas
  de 16 bytes; cada `base_address` debe estar alineada a 4 KiB. `entries()`
  devuelve `McfgEntry { base_address, segment, bus_start, bus_end }`.
- `Fadt::parse` valida la firma `FACP` y extrae `flags`, `pm1a_control`,
  `pm1b_control`, `reset_register` (GAS de 12 bytes en `GenericAddress`) y
  `reset_value`. Las tablas ACPI 1.0 de 116 bytes se aceptan con los campos de
  reset a cero.

Helpers: `checksum8`, `checksum_ok`, `signature_eq`, `signature_matches`,
`signature_str` y `TableHeader::has_signature`. Se incluyen constantes para
RSDT, XSDT, FACP/FADT, DSDT, APIC/MADT, MCFG, SRAT y SLIT.
