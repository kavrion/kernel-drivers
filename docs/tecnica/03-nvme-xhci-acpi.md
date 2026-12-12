# kernel-drivers — NVMe, xHCI y ACPI

Volver al [índice](../tecnica.md).

## 1. NVMe (`nvme.rs` y `nvme/controller.rs`)

### ABI de comandos y colas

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

El tamaño total es 64 bytes y está fijado por test. `encode_command` produce la
entrada little-endian de 64 bytes y `decode_completion`/`encode_completion`
hacen lo mismo con la completion de 16 bytes; `CompletionStatus` separa el bit
de fase (`bit 0`) del código de estado (`bits 15:1`).

`SubmissionQueue` y `CompletionQueue` son esqueletos acotados con cursores
`head`/`tail`, contador `pending` y fase de completion. El controlador los usa
para contabilizar reservas/consumos; el dispositivo actualiza la fase real.

### Controlador (`NvmeController<A: MmioAccess, D: NvmeDma>`)

`NvmeController::start(regs, admin, io, data)` ejecuta, sin `unsafe` y sin
crates externos:

1. valida las tres regiones DMA (alineadas a página; `admin`/`io` de 2 páginas,
   `data` de `DATA_PAGES + 1` = 17 páginas);
2. lee `CAP`, exige `MQES >= 16`, `MPSMIN=0` y obtiene `DSTRD`; deshabilita
   `CC.EN`, espera `CSTS.RDY=0`, programa `AQA`, `ASQ`, `ACQ` y habilita con
   `IOSQES=6`, `IOCQES=4` y `CSS=NVM`;
3. ejecuta Identify Controller (`CNS=01h`) y Identify Namespace (`CNS=00h`,
   `NSID=1`): serial/modelo/firmware, `NSZE`, `FLBAS`/`NLBAF` y `LBADS`;
4. exige bloques lógicos de 512 bytes y un namespace no vacío;
5. crea la I/O CQ (`QID=1`, depth 16, contigua, sin interrupciones) y la I/O SQ
   (`QID=1`, depth 16, `CQID=1`).

Cada comando se escribe en la SQ, se hace `fence(SeqCst)` y se toca el doorbell
`0x1000 + (qid*2 [+1]) * (4 << DSTRD)`. La completion se sondea en la CQ
leyendo la fase esperada; al consumirla se actualiza el head de la CQ y su
doorbell. El presupuesto es `MAX_POLL_ITERATIONS` = 50M iteraciones; cada
16384 iteraciones se consulta `CSTS.CFS`. Un timeout o un estado fatal se
devuelve como `NvmeError::Timeout`/`ControllerFatal`, nunca como pánico.

### PRP, comandos y errores

La ventana de datos es contigua y alineada a página: 16 páginas de payload
(64 KiB) y una página final para la PRP list.

- 1 página: `PRP1 = base`, `PRP2 = 0`;
- 2 páginas: `PRP1 = base`, `PRP2 = base + 4 KiB`;
- más páginas: `PRP1 = base`, `PRP2 = página de lista`; la lista contiene las
  direcciones físicas de las páginas 2..N.

`read(offset, buf)` y `write(offset, data)` exigen longitud no nula, múltiplo de
512, rango dentro de `NSZE`, offsets alineados y `<= MAX_IO_BYTES`; rellenan
`cdw10/cdw11` con el LBA y `cdw12[15:0]` con `NLB-1`. `flush()` usa el opcode
`0x00` sobre el namespace. `NvmeInfo` expone serial/modelo/firmware,
`nsid`, `block_size`, `blocks` y `capacity_sectors()`.

Los errores son tipados (`NvmeError`: `Timeout`, `QueueFull`,
`InvalidArgument`, `NotSupported`, `NoNamespace`, `ControllerFatal`,
`Kernel`, `Completion`, `UnexpectedCompletion`) y se convierten a
`KernelError` para el bloque y los syscalls.

### Límites

- sin MSI-X ni interrupciones: polling con presupuesto;
- sin IOMMU: direcciones físicas directas (el kernel usa identidad/direct map
  para el DMA);
- sin SGL, sin PRP list de más de una página y sin colas múltiples;
- un único namespace (`NSID=1`) y solo bloques lógicos de 512 bytes;
- una sola petición en vuelo y como máximo 64 KiB por comando;
- el DMA se asigna en el kernel y no se libera (no hay free de frames);
- BAR0 debe quedar fuera del identity map del kernel (QEMU/OVMF lo asigna en
  `0xc000000000`); un BAR por debajo del rango mapeado por huge pages requiere
  split de página y no está soportado.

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
