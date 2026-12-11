# kernel-drivers — modelo de dispositivo y PCI

Volver al [índice](../tecnica.md).

## 1. Propósito y alcance

`kernel-drivers` fija los contratos y las estructuras de datos de los drivers de
hardware de kernel. No programa todavía MMIO ni DMA: define el modelo de
dispositivo, las direcciones PCI, la geometría de las virtqueues, el ABI de
comandos NVMe, los TRB de xHCI y la validación de tablas ACPI.

El alcance de esta fase es:

- APIs seguras y tipadas para que `kernel` componga drivers;
- layouts `repr(C)` con tamaños/offsets verificados por tests;
- errores tipados (`KernelError`, `VirtioError`) sin `unwrap`, `expect`,
  `todo!` ni `unimplemented!` en código de kernel;
- cero `unsafe`, cero crates externos y cero `alloc` fuera de tests.

Quedan fuera de esta crate la implementación de MMIO, DMA, interrupciones y
los transportes concretos. Esas piezas viven en `kernel-core`/`arch` y en el
driver de cada dispositivo.

## 2. Capa y dependencias

```text
kernel-drivers -> kernel-abi, kernel-core
```

`kernel-drivers` es una capa de servicios de hardware. No depende de `kernel-fs`,
`kernel-net`, `kernel-gfx` ni `kernel`; es `kernel` quien compone los drivers.
No hay ciclos.

La crate usa `#![cfg_attr(not(test), no_std)]` y `#![forbid(unsafe_code)]`.
Los tests de host usan `std` a través de `cfg(test)`.

### Tipos reutilizados

- `kernel_core::KernelError` y `kernel_core::KernelResult`: errores y retornos.
- `kernel_core::mem::PhysAddr`: direcciones físicas de BARs, colas y anillos.
- `kernel_core::mem::VirtAddr`: mapeo virtual de regiones MMIO en el modelo de
  dispositivo.
- `kernel_core::mem::Frame`: base de regiones DMA.
- `kernel_core::irq::IrqNumber`: IRQ asignada a un dispositivo.
- `kernel_core::arch::x86_64::port::{inb,inw,inl,outb,outw,outl}`: primitivas
  seguras de port I/O; el `unsafe` vive en `kernel-core` y los tests de host
  de esa crate usan stubs.

## 3. Modelo de dispositivo (`driver.rs`)

### Tipos

- `Bus`: `Pci`, `VirtioMmio`, `VirtioPci`, `Usb`, `Acpi`, `Platform`,
  `Unknown`.
- `Class`: `Block`, `Network`, `Input`, `Display`, `Serial`, `Usb`, `Rng`,
  `Other`.
- `DeviceId { bus, vendor, device, class }`: identidad exacta para el match.
- `Device`: identidad, clase y `DeviceResources`.
- `DeviceResources`: hasta `MAX_REGIONS` (6) ventanas MMIO, I/O y DMA, más una
  IRQ opcional.
- `MmioRegion { phys, virt: Option<VirtAddr>, len }`.
- `IoRegion { base: u16, len: u16 }`.
- `DmaRegion { frame: Frame, len }`.
- `PortIo`: trait de acceso a puertos `inb`/`inw`/`inl` y
  `outb`/`outw`/`outl`, con `&mut self` porque el port I/O tiene efectos
  laterales y debe serializarse.
- `X86PortIo`: implementación de `PortIo` que delega en
  `kernel_core::arch::x86_64::port`. Los transportes se prueban en host con
  un fake que implementa el mismo trait, sin ejecutar `in`/`out`.

### Invariantes

- `set_mmio` rechaza longitud cero, overflow de dirección, slots ocupados y
  solapes con otras ventanas MMIO.
- `set_io` rechaza longitud cero, ventanas que salen del espacio de 16 bits,
  slots ocupados y solapes.
- `set_dma` rechaza longitud cero/overflow y slots ocupados.
- `Driver::probe` no asume orden global; `remove` debe liberar recursos.
- `suspend`/`resume` devuelven `NotSupported` por defecto.

El match por defecto recorre la tabla estática `id_table` y compara identidad
exacta. Un driver con wildcards puede sobrescribir `Driver::matches`.

## 4. PCI/PCIe (`pci.rs`)

### Direcciones

`PciAddress` representa `bus:u8`, `device:0..=31`, `function:0..=7`.
`FromStr` acepta exactamente `bb:dd.f`:

- dos dígitos hexadecimales para el bus;
- dos para el device;
- uno para la function;
- separadores `:` y `.` obligatorios.

Se rechazan longitudes distintas, dígitos no hexadecimales, device `> 31`,
function `> 7`, dominios (`0000:00:1f.2`) y cualquier carácter extra.
`Display` normaliza a minúsculas con relleno (`00:1f.2`).

Helpers: `device_function`, `bdf`, `config_address` (legacy `0xCF8`) y
`from_config_address`.

### Clases y BARs

`PciClass { base, subclass, interface }` decodifica el dword de offset
`0x08` y lo mapea a `driver::Class` para block, red, display, serial, input
y USB. `Bar` es un enum `None`/`Io`/`Memory`; los constructores validan
tamaño potencia de dos, mínimo 16 bytes para MMIO y 4 para I/O, y alineación
base-tamaño.

`PciConfig` es el contrato de config space: lecturas/escrituras de 8/16/32
bits y helpers `vendor_id`, `device_id`, `class` y `header_type`. El
implementador debe rechazar offsets fuera de `0..4096` y accesos desalineados
con `InvalidArgument`.

### Transporte legacy `0xCF8/0xCFC`

`LegacyPciConfig` implementa `PciConfig` con el mecanismo legacy:

- escribe `PciAddress::config_address(offset)` con el bit 31 (`CONFIG_ADDRESS_ENABLE`)
  en `CONFIG_ADDRESS_PORT` (`0xCF8`);
- lee o escribe el dword en `CONFIG_DATA_PORT` (`0xCFC`);
- para 8/16 bits lee el dword alineado y desplaza/mascara; para escrituras hace
  read-modify-write;
- valida `offset < CONFIG_SPACE_SIZE` y la alineación natural (1/2/4) antes de
  tocar los puertos y devuelve `InvalidArgument` si falla.

El registro legacy solo tiene 6 bits de offset, así que los offsets
`>= 0x100` se truncan y aliasan la primera página de 256 bytes. El contrato
`PciConfig` sigue validando contra los 4096 bytes completos; ECAM es el
transporte correcto para el espacio extendido.

`PortIo` permite mockear el transporte virtio; `LegacyPciConfig` usa
directamente las primitivas de `kernel_core::arch::x86_64::port` porque sus
puertos son fijos. Los tests de host solo ejercitan offsets y alineaciones
inválidas, de modo que nunca ejecutan `in`/`out` reales.

### Capacidades PCI (`pci/capability.rs`)

`PciConfig` expone además `status()` (offset `0x06`) y
`has_capability_list()` (bit 4). `CapabilityWalker::new` exige ese bit y un
puntero de cabeza no nulo, alineado a 4 y dentro de `0x40..0x100`.
`next_capability` recorre la lista con:

- validación de cada `next` (alineación, rango y header de dos bytes);
- detección de ciclos con una tabla fija de offsets visitados;
- tope duro `MAX_CAPABILITIES = 48`;
- rechazo de `id = 0xff` y de cualquier lectura fuera del espacio estándar;
- fin de la lista con `next = 0`.

`PciCapability` expone `id`, `offset`, `next` y lecturas relativas 8/16/32 bits
con comprobación de límites. `find_capability` devuelve la primera coincidencia.
Un dispositivo sin bit 4 devuelve `NotSupported`; un puntero malformado, un
ciclo o un offset fuera de rango devuelven `Corrupted`.

### BARs y BAR de 64 bits (`pci/bar.rs`)

`read_bar` decodifica un BAR y `read_bars` los seis. Para memoria:

- tipo `0x0` es 32 bits y ocupa un slot;
- tipo `0x4` es 64 bits, lee el dword alto del slot siguiente y consume dos;
- tipo `0x2`/`0x6` se rechazan como `Corrupted`;
- los BAR de I/O usan la máscara de 4 bytes y se limitan al espacio de puertos
  de 16 bits.

El tamaño se obtiene con el sondeo estándar de escribir `0xFFFF_FFFF` y leer la
máscara; el valor original de todos los registros se restaura siempre, incluso
si la lectura falla. Se rechazan tamaños no potencia de dos, menores que 16
bytes (memoria) o 4 (I/O), base desalineada y el desbordamiento de un BAR de
64 bits en el último slot. El slot alto de un BAR de 64 bits se representa como
`Bar::None` en el array de `read_bars`.
