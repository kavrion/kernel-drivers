# Interfaz pública: NVMe, xHCI y ACPI

Detalle canónico: [tecnica/03-nvme-xhci-acpi.md](../tecnica/03-nvme-xhci-acpi.md).

- `nvme`: `NvmeCommand` (64 bytes), `Completion`, `CompletionStatus`,
  `SubmissionQueue`, `CompletionQueue`, `IdentifyController` (4096 bytes) y
  constantes de opcodes/CNS/status. La fachada `controller` añade
  `NvmeController<A: MmioAccess, D: NvmeDma>`, `NvmeInfo`, `NvmeError`, el
  trait `NvmeDma` (implementado para `DmaBuffer`), `encode_command`,
  `decode_completion` y `encode_completion`.
- `xhci`: `Trb` (16 bytes), `TrbSlot`, `Ring`, módulos de constantes
  `trb_type` y `completion_code`.
- `acpi`: `Rsdp` (v1/v2), `TableHeader`, `Madt`/`MadtEntry`,
  `Mcfg`/`McfgEntry`, `Fadt`/`GenericAddress`, validación de firma, longitud
  y checksum, y helpers de firmas de tablas.
