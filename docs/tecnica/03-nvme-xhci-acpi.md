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

- el controlador base sondea con presupuesto; el kernel añade MSI-X (vector
  0x51) e IRQ real cuando la función lo expone;
- el crate no integra IOMMU; el kernel traduce el DMA con VT-d;
- sin SGL, sin PRP list de más de una página y sin colas múltiples;
- un único namespace (`NSID=1`) y solo bloques lógicos de 512 bytes;
- una sola petición en vuelo y como máximo 64 KiB por comando;
- el DMA se asigna en el kernel y no se libera (no hay free de frames);
- BAR0 debe quedar fuera del identity map del kernel (QEMU/OVMF lo asigna en
  `0xc000000000`); un BAR por debajo del rango mapeado por huge pages requiere
  split de página y no está soportado.

## 2. xHCI (`xhci.rs`, `xhci/controller.rs` y `xhci/hid.rs`)

### ABI de TRB y cursores de anillo

`Trb` replica `struct xhci_trb`:

| Offset | Campo |
|---:|---|
| 0 | `parameter: u64` |
| 8 | `status: u32` |
| 12 | `control: u32` |

El tamaño es 16 bytes. El tipo de TRB ocupa `control[15:10]` y el bit de ciclo
es `control[0]`; `Trb::typed` y `Trb::control_word` construyen el dword de
control, y `trb_type`/`cycle` lo decodifican. `trb_type` y `completion_code`
exponen las constantes de la especificación xHCI 1.1 (transfer, link, comandos,
eventos, success, stall, ring full, errores de transacción, etc.).

Dos cursores cubren usos distintos:

- `Ring` es el cursor productor/consumidor con contador `pending` que usan los
  tests de host: base alineada a 16, índices que vuelven a cero, bits de ciclo
  independientes, `Busy` si está lleno y `WouldBlock` si está vacío.
- `TrbRing` es el cursor de hardware: solo guarda `base`, `entries`, índice y
  ciclo. `advance()` devuelve `TrbSlot { index, address, cycle }` y el
  controlador escribe el TRB con ese ciclo. El último TRB de los anillos de
  comando/transferencia es un `LINK` con `TC=1` que apunta al inicio; al
  envolver se reescribe con el ciclo de la nueva pasada.

### Layout DMA

`XhciLayout` reparte una única ventana `DmaBuffer` contigua. Todas las
estructuras empiezan en página de 4 KiB:

| Estructura | Páginas | Uso |
|---|---:|---|
| `command_ring` | 1 | 256 TRB de comando |
| `event_ring` | 1 | 256 TRB de evento |
| `erst` | 1 | Event Ring Segment Table (1 entrada) |
| `dcbaa` | 1 | Device Context Base Address Array |
| `scratchpad_array` | 1 | Array de punteros a scratchpads |
| `scratchpad_buffers` | 0..256 | Una página por scratchpad del HC |
| `input_context` | 1 | Input Control + Slot + EP0 + EP1 |
| `device_context` | 1 | 33 contextos de 32/64 B |
| `ep0_ring` | 1 | 256 TRB de control |
| `ep1_ring` | 1 | 256 TRB de interrupt IN |
| `data` | 1 | Descriptores y reportes HID |

`probe_layout(regs)` lee `HCSPARAMS2` y devuelve el layout antes de asignar
frames; `XhciController::start` vuelve a leer los registros y exige que la
ventana cubra `layout.bytes()`. QEMU publica `scratchpads=0`; el layout admite
hasta 256 buffers.

### Controlador (`XhciController<A: MmioAccess, D: XhciDma>`)

`start(regs, dma)` ejecuta, sin `unsafe`:

1. valida `CAPLENGTH`, `HCSPARAMS1/2`, `HCCPARAMS`, `DBOFF`, `RTSOFF` y que
   todos los bloques de registros (operacional, puertos, runtime y doorbell)
   estén dentro del BAR0 mapeado;
2. para el controlador (`USBCMD.RUN=0`), escribe `USBCMD.RST`, espera a que se
   autolimpie y a que `USBSTS.CNR` quede a 0;
3. escribe los `LINK` TRB, el `DCBAA` (entrada 0 = scratchpad array), el
   scratchpad array, la ERST de un segmento de 256 TRB y el interrupter 0
   (`IMAN.IE=0`, `ERSTSZ=1`, `ERSTBA`, `ERDP=base|EHB`); programa `CONFIG`,
   `DCBAAP` y `CRCR|RCS` con escrituras de 32 bits bajo+alto;
4. arranca (`USBCMD.RUN=1`, espera `USBSTS.HCH=0`) y envía un `No Op` para
   validar el anillo de comando.

La enumeración escanea los puertos root con `CCS=1`, hace reset del puerto
(`PORTSC.PR`, espera `PR=0` y limpia `PRC`), y ejecuta:

1. `Enable Slot` (slot id en `control[31:24]` del evento);
2. `Address Device` con un input context de Slot + EP0 y `MAX_PACKET=8`; el
   slot id viaja en `control[31:24]` del TRB;
3. `GET_DESCRIPTOR` (8 B) para leer `bMaxPacketSize0`, `Evaluate Context` con
   el tamaño real y `GET_DESCRIPTOR` (18 B);
4. `GET_DESCRIPTOR` de configuración (cabecera de 9 B y blob completo, máximo
   512 B), `SET_CONFIGURATION` sin etapa de datos, `SET_PROTOCOL` HID boot
   (8 B), `GET_DESCRIPTOR` del HID report descriptor (longitud declarada por el
   descriptor HID, máximo 512 B) y `Configure Endpoint` para añadir el endpoint
   interrupt IN (DCI `2*ep+1`, p. ej. EP1 IN = 3);
5. deja armado un `NORMAL` TRB de 8 B con `IOC` en el anillo EP1.

`poll_events(sink)` consume el event ring respetando el bit de ciclo, actualiza
`ERDP` con `EHB` para reconocer cada evento y decodifica los eventos de
transferencia del endpoint. Con un reporte de 8 B, `hid::BootKeyboard` compara
con el reporte anterior y emite `EV_KEY` (press/release) más un `EV_SYN`
`SYN_REPORT` por lote; un reporte idéntico no genera eventos. Los errores
(STALL, transaction, etc.) marcan el teclado como detenido y no vuelven a
consumir tiempo de polling.

### Límites

- el controlador base sondea el event ring y un TRB de interrupt IN; el kernel
  añade MSI-X opcional (vector 0x52) con IRQ real;
- un único teclado boot en un puerto root; sin hubs;
- contexto de 32 o 64 B, un solo event ring segment e interrupter 0;
- sin streams, isochronous, SGL ni IOMMU;
- protocolo boot de 8 B (modificadores + 6 usages); sin LEDs, repeat timer ni
  hot-unplug recovery;
- la ventana DMA no se libera (no hay free de frames).

## 3. ACPI (`acpi.rs`, `acpi/tables.rs`, `acpi/dmar.rs` y `acpi/tpm2.rs`)

### Inventario

| Tabla | Parser | Qué expone |
|---|---|---|
| RSDP v1/v2 | `Rsdp::parse` | revisión, `rsdt_address`, `xsdt_address`, longitud y checksums. |
| Cabecera común | `TableHeader::parse` | firma, longitud, checksum y metadatos OEM. |
| RSDT/XSDT | `AcpiTables::from_rsdp` | recorrido acotado del árbol de tablas. |
| FACP | `Fadt::parse` | flags, PM1a/PM1b, reset y direcciones DSDT/X_DSDT. |
| DSDT/SSDT | `AcpiTables` | solo `TableRef { address, length }`; no se interpreta AML. |
| MADT | `Madt::parse` | APICs locales/I/O, overrides y NMI. |
| MCFG | `Mcfg::parse` | ventanas ECAM por segmento y rango de buses. |
| DMAR | `Dmar::parse` | DRHD, RMRR y ATSR con sus device scopes. |
| TPM2 | `Tpm2::parse` | control address, start method y trailer de log (rev >= 4); ver [`07-tpm2.md`](07-tpm2.md). |

Todas las longitudes del firmware se comprueban contra el buffer real y
`MAX_ACPI_TABLE_SIZE` (1 MiB); ninguna firma, longitud o checksum se acepta
sin validar.

### Descubrimiento XSDT/RSDT (`AcpiTables`)

`AcpiTables::parse(rsdp_bytes, reader)` (o `from_rsdp`) elige XSDT si el RSDP
lo ofrece y, si no, RSDT. `reader` es un closure `Fn(u64) -> Option<&[u8]>` que
devuelve la imagen completa de una tabla física; en host se usa un mapa de
buffers sintéticos y en `kernel` será `read_table`.

Valida la cabecera del root (firma XSDT/RSDT, longitud, checksum), exige que el
payload sea un número entero de entradas de 4 u 8 bytes, limita el root a
`MAX_ROOT_ENTRIES = 128` entradas y valida la cabecera de cada tabla hija. Las
tablas ausentes o con checksum inválido se omiten; un DMAR o un TPM2 con
checksum válido pero contenido corrupto se propaga como `KernelError::Corrupted`.

La vista resultante es:

```text
AcpiTables {
    fadt: Option<TableRef>,   // FACP
    dsdt: Option<TableRef>,   // X_DSDT, luego DSDT de 32 bits, luego root
    ssdt: SsdtList,           // hasta MAX_SSDT = 64 referencias
    dmar: Option<Dmar>,       // tabla parseada, prestada del reader
    tpm2: Option<Tpm2>,       // tabla TPM2 copiada (getter tpm2())
}
```

`root()`, `root_kind()` y `table_count()` completan el inventario. El DSDT no
suele figurar en XSDT/RSDT: se resuelve desde `FADT.X_DSDT` (64 bits) con
fallback a `FADT.DSDT` (32 bits) y, por último, a una entrada DSDT del root. Se
valida la cabecera del DSDT antes de publicarlo; `TableRef` guarda dirección y
longitud, no contenido AML.

### DMAR (VT-d)

Layout validado (little-endian):

| Offset | Campo |
|---:|---|
| 0 | cabecera ACPI de 36 bytes (`DMAR`) |
| 36 | host address width (<= 63) |
| 37 | flags DMAR (`INTR_REMAP`, `X2APIC_OPT_OUT`, `DMA_CTRL_PLATFORM_OPT_IN`) |
| 38..48 | 10 bytes reservados |
| 48 | primera estructura de remapping |

Cada estructura tiene `type: u16` y `length: u16`. El parser valida
`length >= 4`, que el final no salga de la tabla y el tamaño mínimo por tipo:

- **DRHD** (tipo 0, mínimo 16 bytes): `flags`, `segment`, `register_base`
  (no nulo y alineado a 4 KiB) y device scopes desde el offset 16. El flag
  `INCLUDE_PCI_ALL` se expone con `Drhd::includes_all()`.
- **RMRR** (tipo 1, mínimo 24 bytes): `segment`, `base`, `limit` inclusivo;
  se exige `limit >= base` y se validan sus device scopes.
- **ATSR** (tipo 2, mínimo 8 bytes): `flags`, `segment` y device scopes.
- **Otros** (RHSA/ANDD/desconocidos): se conservan como `DmarUnit::Other` con
  los bytes crudos, sin interpretarlos.

Un device scope tiene `type`, `length`, `enumeration_id`, `start_bus` y un path
de `length - 4` bytes; se valida que cada scope quepa en su estructura padre.
`MAX_DMAR_STRUCTURES = 64` acota el número de unidades por tabla.

API:

```rust
let dmar = Dmar::parse(bytes)?;
dmar.units();        // DmarUnits: DRHD, RMRR, ATSR y Other
dmar.unit_count();   // todas las estructuras
dmar.drhd_count();   // unidades de hardware
dmar.has_iommu();    // true si hay al menos un DRHD
```

`Drhd`, `Rmrr` y `Atsr` exponen `scopes()`/`device_count()`; `DmarUnit` añade
`structure_type()` y `segment()`. No hay escrituras MMIO, context tables,
second-level translation, queues de fault ni invalidación de IOTLB: eso es el
siguiente paso de F5/hardware.

### Límites AML

`DSDT` y `SSDT` solo se localizan y se validan como tablas. No hay intérprete
AML, evaluador de `_OSI`, resolución de `_CRS` ni ejecución de métodos. Si hace
falta AML, se extrae a `libs/acpi-aml/`; este crate no lo incorpora.

### Plan de integración en `kernel`

`kernel/src/init.rs` ya recorre el root a mano para MADT/MCFG/FADT. La
integración pendiente (otro cambio, fuera de este repo) sustituye ese
recorrido por:

```rust
let tables = acpi::AcpiTables::parse(rsdp_bytes, |addr| {
    read_table(addr).map(|(table, _)| table)
})?;
let units = tables.dmar.as_ref().map_or(0, acpi::Dmar::drhd_count);
// "kernel: iommu dmar units=N"
```

`read_table` devuelve `&'static [u8]`, así que el closure satisface el lifetime
de `AcpiTables`. El log propuesto es `kernel: iommu dmar units=N`, con `N` =
número de DRHD (unidades de hardware); `unit_count()` incluye además RMRR/ATSR.
El smoke usa `-machine q35` y añade `-device intel-iommu`; QEMU publica un DMAR
con host address width y uno o más DRHD. El siguiente paso tras este
descubrimiento es mapear `register_base`, habilitar translation y crear
context tables (F5), que no forman parte de este parser.
