# Hardware soportado y política de alcance (2026-12-19)

Este documento cierra la decisión de alcance de hardware del plan de
producción (HANDOFF 2026-12-19, P0 hardware y "Decisiones de alcance"). El
objetivo es una matriz concreta de equipos de referencia y una política
explícita de "no soportado" para todo lo demás.

## Matriz mínima de referencia

La validación física queda pendiente (el laboratorio actual es QEMU/OVMF/KVM);
estos equipos son la lista objetivo mínima que debe pasar el instalador, el
escritorio Wayland por software y las pruebas de hardware. Cualquier equipo
fuera de esta lista se considera no soportado salvo ampliación posterior.

### Portátiles (2-3)

| Equipo | CPU/GPU | Almacenamiento | Red cableada | Audio | Notas |
|---|---|---|---|---|---|
| Lenovo ThinkPad T480 | Intel i5-8250U / UHD 620 (GOP) | NVMe PCIe y/o SATA AHCI | Intel i219 (e1000e) | HDA Intel + codec Realtek | EC/batería/brillo/teclas Fn, teclado PS/2 + USB HID |
| Lenovo ThinkPad X1 Carbon Gen 6 | Intel i5-8350U / UHD 620 (GOP) | NVMe PCIe | Intel i219 (e1000e) | HDA Intel | Wi-Fi Intel 8265: solo firmware/uevent, radio no soportada |
| Dell Latitude 7490 | Intel i5-8350U / UHD 620 (GOP) | NVMe o SATA AHCI | Intel i219 (e1000e) | HDA Intel + Realtek | LID/EC/batería, teclado PS/2 interno |

### Sobremesas (2)

| Equipo | CPU/GPU | Almacenamiento | Red cableada | Audio | Notas |
|---|---|---|---|---|---|
| Sobremesa Intel Q35/Z390 UEFI | Intel Core / iGPU GOP o discreta no acelerada | NVMe PCIe + SATA AHCI | Intel i219 (e1000e) | HDA Intel/Realtek (line-out) | Arranque UEFI, cadenas PCIe con puentes/root ports |
| Sobremesa AMD B450/X570 UEFI | AMD Ryzen / GPU en GOP (sin aceleración nativa) | NVMe PCIe + SATA AHCI | Realtek RTL8168/8111 (r8169) | HDA AMD/Realtek | EC/ACPI, USB HID, AMP/ACPI de placa |

Requisitos comunes: firmware UEFI x86_64 con ACPI 2.0+ (MADT/MCFG/FADT),
teclado/ratón USB HID o PS/2, pantalla con GOP/simple-framebuffer (el backend
DRM simpledrm/GOP pertenece a `kernel`/`kernel-gfx`), TPM 2.0 opcional. La
GPU acelerada Intel/AMD y NVIDIA propietaria quedan fuera de esta matriz: en
hardware físico se usa GOP + llvmpipe; NVIDIA solo GOP/VFIO.

## Estado de los módulos de hardware en `kernel-drivers`

Implementado y probado en host (con mocks; cableado de `kernel` pendiente
cuando se indica):

- **PCI/PCIe:** ECAM desde MCFG (`pci/ecam.rs`), enumeración recursiva de
  buses/puentes/root ports con multifunction y cabeceras tipo 1
  (`pci/enumerate.rs`), BARs de 32/64 bits con reasignación y ventanas
  (`assign_bars`), MSI (`pci/msi.rs`) y MSI-X existente, asignador de
  vectores, parser MADT de I/O APIC + overrides, `_PRT` de AML y programación
  de entradas de redirección (`acpi/irq.rs`). En `kernel/src/acpi.rs` se añade
  `PciAccess` (ECAM perezoso con fallback legacy) y `nvme`/`e1000e`/`xhci`/
  `iommu` enumeran ya toda la jerarquía PCI.
- **Almacenamiento:** AHCI/SATA con reset de puerto, IDENTIFY, read/write
  DMA EXT por PRDT y FLUSH CACHE EXT (`ahci/`), más el controlador NVMe
  existente (MSI-X, PRP) y codec SGL (`nvme/sgl.rs`, sin uso todavía en la
  ruta viva). USB mass storage BOT + CDB SCSI (`usb/storage.rs`); el
  transporte xHCI multi-dispositivo/hub queda pendiente en `kernel`.
- **Entrada:** PS/2/i8042 (`i8042.rs`: inicialización, scancode set 1,
  ratón 3/4 bytes), parser completo de descriptores HID e informe HID para
  teclado/ratón/tableta/consumidor (`usb/hid.rs`), descriptores USB estándar
  (`usb/descriptors.rs`), hubs USB (`usb/hub.rs`) y HID boot existente en
  `xhci/hid.rs`.
- **Red:** e1000e existente; r8169 mínimo por polling (`r8169.rs`); tabla de
  identificación de NICs cableadas y Wi-Fi (`nic.rs`); cargador de firmware
  con rutas `/lib/firmware`, uevent y fallback sysfs (`firmware.rs`).
  CDC-ECM/NCM: descubrimiento de interfaces y peticiones de clase
  (`usb/cdc.rs`); el datapath USB no está conectado a `kernel-net`.
- **Audio/energía:** HDA con reset, CORB/RIRB, verbos, enumeración de
  codecs/DAC/pin y stream de reproducción PCM (`hda/`); ACPI EC
  (`acpi/ec.rs`), FADT de energía/PM1 y eventos power/sleep/RTC
  (`acpi/power.rs`), batería/AC/brillo/thermal/cpufreq/cpuidle/LID
  (`acpi/power.rs`) y alarmas RTC (`rtc.rs`).
- **ACPI/TPM/IOMMU:** parsers existentes, VT-d y TPM2 CRB se conservan.

## Política de hardware no soportado

1. Todo equipo fuera de la matriz mínima se declara **no soportado**. El
   kernel no debe colgarse: si un dispositivo no tiene driver, no se enlaza
   (los probes devuelven `NotFound`/`NotSupported` y el arranque continúa).
2. **Sin `.ko`/DKMS/LinuxKPI**: los drivers son nativos o no existen. Los
   paquetes que dependan de `linux`/`linux-headers`/DKMS/NVIDIA quedan fuera
   del baseline.
3. **Wi-Fi/Bluetooth:** no hay pila 802.11/HCI. `firmware.rs` y `nic.rs`
   permiten detectar el radio, pedir el blob y emitir el uevent, pero el
   dispositivo no se presenta como interfaz de red/Bluetooth.
4. **GPU:** solo simple-framebuffer/GOP + llvmpipe; aceleración nativa
   Intel/AMD/NVIDIA no soportada.
5. **NVMe:** una cola de I/O, namespace 1, bloques lógicos de 512 B; SGL y
   colas múltiples quedan como extensión documentada.
6. **USB:** xHCI actual cubre teclado boot en un puerto root; hubs y varios
   dispositivos requieren ampliar el controlador (los codecs hub/HID/BOT ya
   están listos). UAS, webcams UVC, I2C-HID/touchpads y gamepads no
   soportados.
7. **Energía:** suspensión a RAM/disco, perfiles y cpufreq hardware real
   quedan pendientes; los modelos están listos para el adaptador de `kernel`.

## Cableado exacto pendiente en `kernel/src/init.rs` (fuera de alcance)

Los siguientes puntos requieren cambios en `init.rs` o módulos nuevos de
`kernel` (no editados por este bloque):

- **PCI/IRQ:** usar `crate::acpi::with_pci_config` (ya disponible) y, para
  dispositivos INTx sin MSI-X, programar el I/O APIC con `acpi::irq` +
  `MadtRouting` y registrar el vector; los drivers actuales usan MSI-X o
  polling.
- **AHCI:** nuevo módulo adaptador de bloque en `kernel` que asigne
  `DmaBuffer`, llame a `AhciController::start`, publique
  `BlockDevice`/particiones (`/dev/sdaN`) con `read_blocks`/`write_blocks`/
  `flush` y lo invoque en `init.rs` tras `iommu::init`.
- **HDA/ALSA:** adaptador `kernel` que asigne `HdaDma`, ejecute
  `enumerate_codec` + `program_output_stream`, publique `/dev/snd/*`
  (control/pcmC0D0p) y nodos `/sys/class/sound`; PipeWire/ALSA los consume.
- **PS/2:** tras `I8042::initialize`, sondear teclado/ratón con
  `Ps2Keyboard`/`Ps2Mouse`, encolar en `EventQueue` evdev existente y
  publicar `/dev/input/eventN`; fallback cuando xHCI no ofrece teclado.
- **xHCI USB:** ampliar `XhciController` a slots/rings por dispositivo y
  hubs (`usb/hub.rs`), usar `usb/descriptors.rs`, `usb/hid.rs` (ratón/tableta)
  y `usb/storage.rs` + `usb/cdc.rs` para registro de bloque/red; hotplug vía
  `PORT_STATUS_CHANGE`.
- **Firmware:** adaptador VFS que lea `/lib/firmware` (initramfs/rootfs),
  `FirmwareLoader::request/complete`, uevent `KOBJECT_UEVENT` y atributos
  sysfs `/sys/class/firmware/<name>/{loading,data}`.
- **r8169:** probe PCI con `PciEnumerator`, `NetDevice` sobre `R8169`,
  `Eth0` si no hay virtio-net/e1000e.
- **Energía/sensores:** instanciar `EcController`/`FadtPower`/`Pm1Controller`
  en `acpi::probe`, enlazar SCI (vector GSI de `sci_interrupt`), y publicar
  `/sys/class/power_supply/{AC,BAT0}`, `/sys/class/backlight/*`,
  `/sys/class/thermal/*`, `/sys/class/hwmon/*`, `cpufreq`/`cpuidle` y
  eventos input `SW_LID`/`KEY_POWER`.
