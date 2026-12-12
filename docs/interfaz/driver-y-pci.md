# Interfaz pública: driver y PCI

Detalle canónico: [tecnica/01-modelo-y-pci.md](../tecnica/01-modelo-y-pci.md).

- `driver`: `Bus`, `Class`, `DeviceId`, `Device`, `DeviceResources`,
  `MmioRegion`, `IoRegion`, `DmaRegion`, el trait `Driver` con
  `matches`/`probe`/`remove`/`suspend`/`resume`, y el eje de puertos
  `PortIo`/`X86PortIo`.
- `pci`: `PciAddress` (parseo y formato `bb:dd.f`, rechazo de BDF malformado),
  `PciClass`, `Bar` decodificado, el trait `PciConfig` para config space,
  `LegacyPciConfig` como transporte `0xCF8/0xCFC`, `status`/
  `has_capability_list`, el walker acotado `CapabilityWalker` con detección de
  ciclos y `read_bar`/`read_bars` con soporte de BARs de 64 bits.
