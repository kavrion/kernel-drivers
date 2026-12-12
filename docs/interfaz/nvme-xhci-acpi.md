# Interfaz pública: NVMe, xHCI y ACPI

Detalle canónico: [tecnica/03-nvme-xhci-acpi.md](../tecnica/03-nvme-xhci-acpi.md).

- `nvme`: `NvmeCommand` (64 bytes), `Completion`, `CompletionStatus`,
  `SubmissionQueue`, `CompletionQueue`, `IdentifyController` (4096 bytes) y
  constantes de opcodes/CNS/status. La fachada `controller` añade
  `NvmeController<A: MmioAccess, D: NvmeDma>`, `NvmeInfo`, `NvmeError`, el
  trait `NvmeDma` (implementado para `DmaBuffer`), `encode_command`,
  `decode_completion` y `encode_completion`.
- `xhci`: `Trb` (16 bytes), `TrbSlot`, `Ring` (cursor software con
  `pending`), `TrbRing` (cursor de hardware), módulos de constantes `trb_type`
  y `completion_code`. La fachada `controller` añade
  `XhciController<A: MmioAccess, D: XhciDma>`, `XhciLayout`, `XhciCaps`,
  `KeyboardInfo` (incluye `report_length`), `XhciPollReport`, `XhciError`, el
  trait `HostEventSink`,
  `probe_layout`, `parse_device_descriptor`, `parse_config_descriptor`,
  `encode_trb`/`decode_trb` y `fill_key_bitmap`. `hid` añade
  `BootKeyboard`, `diff_reports` y `usage_to_keycode`.
- `acpi`: `Rsdp` (v1/v2), `TableHeader`, `Madt`/`MadtEntry`,
  `Mcfg`/`McfgEntry`, `Fadt`/`GenericAddress` (incluye `dsdt`, `x_dsdt` y
  `dsdt_address()`), validación de firma, longitud y checksum, y helpers de
  firmas de tablas.
- `acpi::AcpiTables`: `parse`/`from_rsdp` con un closure `Fn(u64) ->
  Option<&[u8]>`, campos `fadt`, `dsdt`, `ssdt` (`SsdtList`) y `dmar`, más
  `root()`, `root_kind()`, `table_count()` y `has_iommu()`. `TableRef` solo
  guarda `address` y `length`; no hay interpretación de AML.
- `acpi::dmar`: `Dmar::parse`, `units()` (`DmarUnit`: `Drhd`, `Rmrr`, `Atsr`
  o `Other`), `unit_count()`, `drhd_count()` y `has_iommu()`. `Drhd`, `Rmrr`
  y `Atsr` exponen `scopes()`/`device_count()` y los campos de segmento,
  base/flags correspondientes. Sin programación de IOMMU ni fault handling.
