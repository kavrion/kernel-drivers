# Interfaz pública: virtio

Detalle canónico: [tecnica/02-virtio.md](../tecnica/02-virtio.md) y
[tecnica/05-virtio-gpu.md](../tecnica/05-virtio-gpu.md).

- `virtio`: `VirtqDesc`, `AvailRing<N>`, `UsedRing<N>`, `UsedElem`,
  `QueueLayout`, `VirtioQueue` con validación de tamaño/alineación/overflow/
  solape, `VirtioError`, `VirtioDevice`, constantes de estado, features y
  tipos de dispositivo, el protocolo `virtio::blk` (IDs PCI, tipos de
  request, estados, feature bits y `VirtioBlkReqHeader` de 16 bytes), el
  protocolo `virtio::net` (IDs PCI legacy/moderno, `VIRTIO_NET_HDR_SIZE = 10`,
  MTU 1500, `MAX_FRAME_SIZE`, MAC en device config y feature `F_MAC`) y el
  protocolo `virtio::ninep` (IDs PCI `1AF4:1009`/`1049`, subtipo 9,
  `F_MOUNT_TAG`, offsets del mount tag y `MAX_TAG_BYTES = 256`).
- `virtio_input`: protocolo virtio-input (ID 18, IDs PCI `0x1011`/`0x1052`,
  `virtio_input_event` LE de 8 B, selectores de config `ID_NAME`/`ID_DEVIDS`/
  `EV_BITS`/`ABS_INFO`/`PROP_BITS`, `F_REPEAT` opcional), máquina de estados
  `VirtioInput` (`acknowledge`/`negotiate_features`/`driver_ok`/`reset`),
  polling `poll_events` sobre el trait `EventQueue`, sink `EventSink`,
  `PollReport` y mock `MockInput`/`MockSink`. El trait se reexporta como
  `InputEventQueue` para no chocar con `kernel_gfx::input::EventQueue`.
- `virtio_pci`: `LegacyVirtioPci<P: PortIo>` con offsets legacy, features,
  selección de cola, PFN, notify, status/ISR y capacidad en sectores.
- `virtio_gpu`: protocolo de control virtio-gpu 2D (`CtrlHeader`, comandos,
  respuestas, `GpuFormat`, `Rect`, `MemEntry`, `GpuConfig`), codec
  `GpuCommand`/`Response` sin alloc, bookkeeping `ResourceSpec`/`ResourceTable`
  (IDs, backing DMA, pitch 32bpp y scanouts), driver de polling
  `VirtioGpu2D<GpuQueue>` y mock determinista `MockGpu`.
- `virtio_pci_modern`: `ModernVirtioPci<M = MmioRegion>` con capabilities
  vendor-specific, features de 64 bits (`device_feature_select/data`,
  `driver_feature_select/data`, `FEATURES_OK`), una cola split por llamada
  (`queue_select/size/desc/avail/used`, `queue_enable`, `queue_notify_off`),
  notify por capability, ISR opcional y device config de 8/16/32/64 bits.
  `VirtioPciCapability`/`VirtioPciCaps` decodifican y validan las ventanas
  contra los BARs; `SplitQueue` reutiliza `VirtioQueue`.
