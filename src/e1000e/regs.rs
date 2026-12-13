//! Register offsets and bit definitions used by the e1000e driver.
//!
//! Only the subset needed by the polled legacy-descriptor path is named here.
//! The 82574L register set is documented in the Intel 82574L datasheet; QEMU's
//! `e1000e` device implements the same map for the registers below.

/// Device Control.
pub const CTRL: usize = 0x0000;
/// Device Status.
pub const STATUS: usize = 0x0008;
/// EEPROM/Flash Control (read only in this driver).
pub const EECD: usize = 0x0010;
/// EEPROM Read (unused; MAC comes from RAL/RAH).
pub const EERD: usize = 0x0014;
/// Extended Device Control.
pub const CTRL_EXT: usize = 0x0018;
/// MDI Control (unused; no advanced PHY work).
pub const MDIC: usize = 0x0020;
/// Interrupt Cause Read.
pub const ICR: usize = 0x00c0;
/// Extended Interrupt Auto Clear mask.
pub const EIAC: usize = 0x00dc;
/// Interrupt Vector Allocation Register.
pub const IVAR: usize = 0x00e4;
/// Interrupt Mask Set/Read.
pub const IMS: usize = 0x00d0;
/// Interrupt Mask Clear.
pub const IMC: usize = 0x00d8;
/// Receive Control.
pub const RCTL: usize = 0x0100;
/// Transmit Control.
pub const TCTL: usize = 0x0400;
/// Transmit Inter-Packet Gap.
pub const TIPG: usize = 0x0410;
/// Receive Filter Control.
pub const RFCTL: usize = 0x5008;

/// Interrupt mask: transmit descriptor written back.
pub const IMS_TXDW: u32 = 1 << 0;
/// Interrupt mask: link status change.
pub const IMS_LSC: u32 = 1 << 2;
/// Interrupt mask: receive descriptor minimum threshold.
pub const IMS_RXDMT0: u32 = 1 << 4;
/// Interrupt mask: receiver overrun.
pub const IMS_RXO: u32 = 1 << 6;
/// Interrupt mask: receiver timer.
pub const IMS_RXT0: u32 = 1 << 7;
/// Interrupt mask: receive queue 0 (MSI-X).
pub const IMS_RXQ0: u32 = 1 << 20;
/// Interrupt mask: transmit queue 0 (MSI-X).
pub const IMS_TXQ0: u32 = 1 << 22;
/// Interrupt mask: other causes (link, errors) (MSI-X).
pub const IMS_OTHER: u32 = 1 << 24;
/// MSI-X causes routed through vector 0.
pub const EIAC_MSIX: u32 = IMS_RXQ0 | IMS_TXQ0 | IMS_OTHER;
/// IVAR value mapping every cause to vector 0 with the valid bit set.
pub const IVAR_ALL_VECTOR0: u32 = 0x0008_8888;
/// `CTRL_EXT.IAME`: keep IMS asserted across MSI-X notifications.
pub const CTRL_EXT_IAME: u32 = 1 << 27;

/// Receive Descriptor Base Address Low (queue 0).
pub const RDBAL0: usize = 0x2800;
/// Receive Descriptor Base Address High (queue 0).
pub const RDBAH0: usize = 0x2804;
/// Receive Descriptor Ring Length (queue 0).
pub const RDLEN0: usize = 0x2808;
/// Receive Descriptor Head (queue 0).
pub const RDH0: usize = 0x2810;
/// Receive Descriptor Tail (queue 0).
pub const RDT0: usize = 0x2818;

/// Transmit Descriptor Base Address Low (queue 0).
pub const TDBAL0: usize = 0x3800;
/// Transmit Descriptor Base Address High (queue 0).
pub const TDBAH0: usize = 0x3804;
/// Transmit Descriptor Ring Length (queue 0).
pub const TDLEN0: usize = 0x3808;
/// Transmit Descriptor Head (queue 0).
pub const TDH0: usize = 0x3810;
/// Transmit Descriptor Tail (queue 0).
pub const TDT0: usize = 0x3818;

/// Receive Address Low (slot 0).
pub const RAL0: usize = 0x5400;
/// Receive Address High (slot 0), holds the upper MAC bytes and `RAH.AV`.
pub const RAH0: usize = 0x5404;

/// `CTRL.FD`: full duplex.
pub const CTRL_FD: u32 = 1 << 0;
/// `CTRL.SLU`: set link up.
pub const CTRL_SLU: u32 = 1 << 6;
/// `CTRL.RST`: MAC software reset; self-clearing.
pub const CTRL_RST: u32 = 1 << 26;
/// `CTRL.PHY_RST`: PHY reset; intentionally unused.
pub const CTRL_PHY_RST: u32 = 1 << 31;

/// `STATUS.FD`: full duplex.
pub const STATUS_FD: u32 = 1 << 0;
/// `STATUS.LSC`: link status change.
pub const STATUS_LSC: u32 = 1 << 2;
/// `STATUS.LU`: link up.
pub const STATUS_LU: u32 = 1 << 1;
/// `STATUS.SPEED_MASK`: link speed field.
pub const STATUS_SPEED_MASK: u32 = 0x3 << 6;
/// `STATUS.SPEED_SHIFT`: link speed field shift.
pub const STATUS_SPEED_SHIFT: u32 = 6;

/// `RAH.AV`: receive address valid.
pub const RAH_AV: u32 = 1 << 31;

/// `RCTL.EN`: receiver enable.
pub const RCTL_EN: u32 = 1 << 1;
/// `RCTL.UPE`: unicast promiscuous enable.
pub const RCTL_UPE: u32 = 1 << 3;
/// `RCTL.MPE`: multicast promiscuous enable.
pub const RCTL_MPE: u32 = 1 << 4;
/// `RCTL.LPE`: long packet enable.
pub const RCTL_LPE: u32 = 1 << 5;
/// `RCTL.BAM`: broadcast accept mode.
pub const RCTL_BAM: u32 = 1 << 15;
/// `RCTL.SECRC`: strip the Ethernet CRC from received frames.
pub const RCTL_SECRC: u32 = 1 << 26;

/// `RFCTL.EXTEN`: extended RX descriptors. Cleared to stay on the legacy
/// 16-byte format.
pub const RFCTL_EXTEN: u32 = 1 << 15;

/// `TCTL.EN`: transmitter enable.
pub const TCTL_EN: u32 = 1 << 1;
/// `TCTL.PSP`: pad short packets.
pub const TCTL_PSP: u32 = 1 << 3;
/// `TCTL.CT` shift (collision threshold).
pub const TCTL_CT_SHIFT: u32 = 4;
/// `TCTL.COLD` shift (collision distance).
pub const TCTL_COLD_SHIFT: u32 = 12;
/// Collision threshold programmed in `TCTL.CT`.
pub const TCTL_CT: u32 = 0x10;
/// Collision distance programmed in `TCTL.COLD`.
pub const TCTL_COLD: u32 = 0x40;

/// `TIPG.IPGT`: inter-packet gap transmit, in byte times.
pub const TIPG_IPGT: u32 = 8;
/// `TIPG.IPGR1`: inter-packet gap receive part 1.
pub const TIPG_IPGR1: u32 = 8;
/// `TIPG.IPGR2`: inter-packet gap receive part 2.
pub const TIPG_IPGR2: u32 = 6;
