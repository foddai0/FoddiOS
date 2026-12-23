//! BCM5709 register offsets and bit values (interface facts, see the
//! crate documentation). Offsets are into the memory BAR, or, for the
//! large ones, into the indirect register space reached through the
//! register window.

// PCI configuration block, mirrored at the start of the memory BAR.
pub const PCICFG_MISC_CONFIG: u32 = 0x68;
pub const PCICFG_MISC_CONFIG_REG_WINDOW_ENA: u32 = 1 << 7;
pub const PCICFG_MISC_CONFIG_TARGET_MB_WORD_SWAP: u32 = 1 << 3;
pub const PCICFG_REG_WINDOW_ADDRESS: u32 = 0x78;
pub const PCICFG_REG_WINDOW: u32 = 0x80;
pub const PCICFG_INT_ACK_CMD: u32 = 0x84;
pub const PCICFG_INT_ACK_CMD_MASK_INT: u32 = 1 << 18;
pub const PCI_SWAP_DIAG0: u32 = 0x418;

// Miscellaneous block.
pub const MISC_COMMAND: u32 = 0x800;
pub const MISC_COMMAND_SW_RESET: u32 = 1 << 4;
pub const MISC_ID: u32 = 0x808;
pub const MISC_ENABLE_SET_BITS: u32 = 0x810;
pub const MISC_ENABLE_CLR_BITS: u32 = 0x814;
pub const MISC_ENABLE_TX_DMA: u32 = 1 << 4;
pub const MISC_ENABLE_RX_V2P: u32 = 1 << 15;
pub const MISC_ENABLE_RX_DMA: u32 = 1 << 17;
pub const MISC_ENABLE_HOST_COALESCE: u32 = 1 << 19;
pub const MISC_ENABLE_CONTEXT: u32 = 1 << 21;
pub const MISC_ENABLE_DMA_ENGINE: u32 = 1 << 26;
/// Every block of the 5709.
pub const MISC_ENABLE_DEFAULT_XI: u32 = 0x17ff_ffff;
pub const MISC_NEW_CORE_CTL: u32 = 0x8c8;
pub const MISC_NEW_CORE_CTL_DMA_ENABLE: u32 = 1 << 16;
pub const MISC_DUAL_MEDIA_CTRL: u32 = 0x8ec;
/// Bond id of a 5709 wired for SerDes (fibre or backplane) only.
pub const DUAL_MEDIA_BOND_ID_S: u32 = 12;

pub const CHIP_NUM_5709: u32 = 0x5709_0000;
pub const CHIP_ID_5709_A1: u32 = 0x5709_0010;

pub const DMA_CONFIG: u32 = 0xc08;
pub const DMA_CONFIG_DATA_BYTE_SWAP: u32 = 1 << 0;
pub const DMA_CONFIG_DATA_WORD_SWAP: u32 = 1 << 1;
pub const DMA_CONFIG_CNTL_WORD_SWAP: u32 = 1 << 5;
pub const DMA_CONFIG_CNTL_PCI_COMP_DLY: u32 = 1 << 11;

// Context block.
pub const CTX_COMMAND: u32 = 0x1000;
pub const CTX_COMMAND_ENABLED: u32 = 1 << 0;
pub const CTX_COMMAND_MEM_INIT: u32 = 1 << 13;
pub const CTX_CTX_CTRL: u32 = 0x101c;
pub const CTX_CTX_CTRL_WRITE_REQ: u32 = 1 << 30;
pub const CTX_CTX_DATA: u32 = 0x1020;
pub const CTX_HOST_PAGE_TBL_CTRL: u32 = 0x10c8;
pub const CTX_HOST_PAGE_TBL_CTRL_WRITE_REQ: u32 = 1 << 30;
pub const CTX_HOST_PAGE_TBL_DATA0: u32 = 0x10cc;
pub const CTX_HOST_PAGE_TBL_DATA0_VALID: u32 = 1 << 0;
pub const CTX_HOST_PAGE_TBL_DATA1: u32 = 0x10d0;
/// A connection context is 128 bytes.
pub const CTX_SHIFT: u32 = 7;

// Connections and their context words.
pub const RX_CID: u32 = 0;
pub const TX_CID: u32 = 16;
pub const L2CTX_RX_CTX_TYPE: u32 = 0x00;
pub const L2CTX_RX_CTX_TYPE_CTX_BD_CHN_TYPE_VALUE: u32 = 1 << 28;
pub const L2CTX_RX_CTX_TYPE_SIZE_L2: u32 = (0x20 / 20) << 16;
pub const L2CTX_RX_NX_BDHADDR_HI: u32 = 0x10;
pub const L2CTX_RX_NX_BDHADDR_LO: u32 = 0x14;
pub const L2CTX_TX_TYPE_XI: u32 = 0x80;
pub const L2CTX_TX_TYPE_TYPE_L2_XI: u32 = 1 << 28;
pub const L2CTX_TX_TYPE_SIZE_L2_XI: u32 = (0xc0 / 0x20) << 16;
pub const L2CTX_TX_CMD_TYPE_XI: u32 = 0x240;
pub const L2CTX_TX_CMD_TYPE_TYPE_L2_XI: u32 = 0;
pub const L2CTX_TX_TBDR_BHADDR_HI_XI: u32 = 0x258;
pub const L2CTX_TX_TBDR_BHADDR_LO_XI: u32 = 0x25c;

// Mailboxes: 0x10000 + (cid << 8) + these.
pub const MB_KERNEL_CTX_SHIFT: u32 = 8;
pub const MAX_CID_CNT: u32 = 0x4000;
pub const L2MQ_RX_HOST_BDIDX: u32 = 0x04;
pub const L2MQ_RX_HOST_BSEQ: u32 = 0x08;
pub const L2MQ_TX_HOST_BIDX: u32 = 0x88;
pub const L2MQ_TX_HOST_BSEQ: u32 = 0x90;

// EMAC (the Ethernet MAC).
pub const EMAC_MODE: u32 = 0x1400;
pub const EMAC_MODE_HALF_DUPLEX: u32 = 1 << 1;
pub const EMAC_MODE_PORT: u32 = 3 << 2;
pub const EMAC_MODE_PORT_MII: u32 = 1 << 2;
pub const EMAC_MODE_PORT_GMII: u32 = 2 << 2;
pub const EMAC_MODE_PORT_MII_10: u32 = 3 << 2;
pub const EMAC_MODE_MAC_LOOP: u32 = 1 << 4;
pub const EMAC_MODE_25G: u32 = 1 << 5;
pub const EMAC_MODE_FORCE_LINK: u32 = 1 << 11;
pub const EMAC_ATTENTION_ENA: u32 = 0x1408;
pub const EMAC_ATTENTION_ENA_LINK: u32 = 1 << 11;
pub const EMAC_MAC_MATCH0: u32 = 0x1410;
pub const EMAC_MAC_MATCH1: u32 = 0x1414;
pub const EMAC_BACKOFF_SEED: u32 = 0x1498;
pub const EMAC_RX_MTU_SIZE: u32 = 0x149c;
pub const EMAC_MDIO_COMM: u32 = 0x14ac;
pub const EMAC_MDIO_COMM_COMMAND_WRITE: u32 = 1 << 26;
pub const EMAC_MDIO_COMM_COMMAND_READ: u32 = 2 << 26;
pub const EMAC_MDIO_COMM_START_BUSY: u32 = 1 << 29;
pub const EMAC_MDIO_COMM_DISEXT: u32 = 1 << 30;
pub const EMAC_RX_MODE: u32 = 0x14c8;
pub const EMAC_RX_MODE_PROMISCUOUS: u32 = 1 << 8;
pub const EMAC_RX_MODE_KEEP_VLAN_TAG: u32 = 1 << 10;
pub const EMAC_RX_MODE_SORT_MODE: u32 = 1 << 12;
pub const EMAC_MULTICAST_HASH0: u32 = 0x14d0;

// Receive packet matcher.
pub const RPM_SORT_USER0: u32 = 0x1820;
pub const RPM_SORT_USER0_BC_EN: u32 = 1 << 16;
pub const RPM_SORT_USER0_MC_EN: u32 = 1 << 17;
pub const RPM_SORT_USER0_PROM_EN: u32 = 1 << 19;
pub const RPM_SORT_USER0_ENA: u32 = 1 << 31;

// RV2P engines.
pub const RV2P_COMMAND: u32 = 0x2800;
pub const RV2P_COMMAND_PROC1_RESET: u32 = 1 << 16;
pub const RV2P_COMMAND_PROC2_RESET: u32 = 1 << 17;
pub const RV2P_CONFIG: u32 = 0x2808;
pub const RV2P_INSTR_HIGH: u32 = 0x2830;
pub const RV2P_INSTR_LOW: u32 = 0x2834;
pub const RV2P_PROC1_ADDR_CMD: u32 = 0x2838;
pub const RV2P_PROC1_ADDR_CMD_RDWR: u32 = 1 << 31;
pub const RV2P_PROC2_ADDR_CMD: u32 = 0x283c;
pub const RV2P_PROC2_ADDR_CMD_RDWR: u32 = 1 << 31;

// Mailbox queue and transmit descriptor reader.
pub const MQ_CONFIG: u32 = 0x3c08;
pub const MQ_CONFIG_HALT_DIS: u32 = 1 << 1;
pub const MQ_CONFIG_BIN_MQ_MODE: u32 = 1 << 2;
pub const MQ_CONFIG_KNL_BYP_BLK_SIZE: u32 = 7 << 4;
pub const MQ_KNL_BYP_WIND_START: u32 = 0x3c1c;
pub const MQ_KNL_WIND_END: u32 = 0x3c20;
pub const MQ_MAP_L2_5: u32 = 0x3d34;
pub const MQ_MAP_L2_5_ARM: u32 = 3 << 26;
pub const TBDR_CONFIG: u32 = 0x5008;
pub const TBDR_CONFIG_PAGE_SIZE: u32 = 0xf << 24;

// Host coalescing.
pub const HC_COMMAND: u32 = 0x6800;
pub const HC_COMMAND_COAL_NOW: u32 = 1 << 16;
pub const HC_COMMAND_CLR_STAT_NOW: u32 = 1 << 21;
pub const HC_CONFIG: u32 = 0x6808;
pub const HC_CONFIG_COLLECT_STATS: u32 = 1 << 0;
pub const HC_CONFIG_RX_TMR_MODE: u32 = 1 << 1;
pub const HC_CONFIG_TX_TMR_MODE: u32 = 1 << 2;
pub const HC_ATTN_BITS_ENABLE: u32 = 0x680c;
pub const HC_STATUS_ADDR_L: u32 = 0x6810;
pub const HC_STATUS_ADDR_H: u32 = 0x6814;
pub const HC_STATISTICS_ADDR_L: u32 = 0x6818;
pub const HC_STATISTICS_ADDR_H: u32 = 0x681c;
pub const HC_TX_QUICK_CONS_TRIP: u32 = 0x6820;
pub const HC_COMP_PROD_TRIP: u32 = 0x6824;
pub const HC_RX_QUICK_CONS_TRIP: u32 = 0x6828;
pub const HC_RX_TICKS: u32 = 0x682c;
pub const HC_TX_TICKS: u32 = 0x6830;
pub const HC_COM_TICKS: u32 = 0x6834;
pub const HC_CMD_TICKS: u32 = 0x6838;
pub const HC_STAT_COLLECT_TICKS: u32 = 0x6840;
pub const HC_STATS_TICKS: u32 = 0x6844;
pub const STATUS_ATTN_BITS_LINK_STATE: u32 = 1 << 0;

// Status block (little-endian host view): byte offsets.
pub const STATUS_TX_CONS0: usize = 10;
pub const STATUS_RX_CONS0: usize = 18;

// Indirect space: processors, matcher, shared memory with the bootcode.
pub const CPU_MODE: u32 = 0x00;
pub const CPU_MODE_SOFT_HALT: u32 = 1 << 10;
pub const CPU_STATE: u32 = 0x04;
pub const CPU_STATE_CLEAR: u32 = 0x00ff_ffff;
pub const CPU_PROGRAM_COUNTER: u32 = 0x1c;
pub const CPU_INSTRUCTION: u32 = 0x20;
pub const RXP_PM_CTRL: u32 = 0x000e_00d0;
pub const MCP_SCRATCH: u32 = 0x0016_0000;
pub const SHM_HDR_SIGNATURE: u32 = MCP_SCRATCH;
pub const SHM_HDR_SIGNATURE_SIG: u32 = 0x5353_0000;
pub const SHM_HDR_ADDR_0: u32 = MCP_SCRATCH + 4;
pub const HOST_VIEW_SHMEM_BASE: u32 = 0x0016_7c00;

// Shared memory words (offsets from the port's shared memory base).
pub const DRV_RESET_SIGNATURE: u32 = 0x00;
pub const DRV_RESET_SIGNATURE_MAGIC: u32 = 0x4841_564b;
pub const DRV_MB: u32 = 0x04;
pub const FW_MB: u32 = 0x08;
pub const DRV_PULSE_MB: u32 = 0x10;
pub const DEV_INFO_SIGNATURE: u32 = 0x20;
pub const DEV_INFO_SIGNATURE_MAGIC: u32 = 0x4456_4900;
pub const DEV_INFO_SIGNATURE_MAGIC_MASK: u32 = 0xffff_ff00;
pub const DEV_INFO_BC_REV: u32 = 0x4c;
pub const PORT_HW_CFG_MAC_UPPER: u32 = 0x50;
pub const PORT_HW_CFG_MAC_LOWER: u32 = 0x54;
pub const PORT_FEATURE: u32 = 0xd8;
pub const PORT_FEATURE_ASF_ENABLED: u32 = 0x0400_0000;
pub const BC_STATE_CONDITION: u32 = 0x1c8;
pub const CONDITION_DRV_PRESENT: u32 = 0x100;
pub const CONDITION_MFW_RUN_MASK: u32 = 0xe000;
pub const DRV_ACK_CAP_MB: u32 = 0x364;
pub const DRV_ACK_CAP_SIGNATURE_MAGIC: u32 = 0x3545_0000;
pub const FW_CAP_MB: u32 = 0x368;
pub const FW_CAP_SIGNATURE_MAGIC: u32 = 0xaa55_0000;
/// Management and boot firmware both keep VLAN tags.
pub const FW_CAP_KEEP_VLAN: u32 = 0x08 | 0x10;

pub const DRV_MSG_CODE: u32 = 0xff00_0000;
pub const DRV_MSG_CODE_RESET: u32 = 0x0100_0000;
pub const DRV_MSG_CODE_FW_TIMEOUT: u32 = 0x0500_0000;
pub const DRV_MSG_DATA: u32 = 0x00ff_0000;
pub const DRV_MSG_DATA_WAIT0: u32 = 0x0001_0000;
pub const DRV_MSG_DATA_WAIT1: u32 = 0x0002_0000;
pub const DRV_MSG_DATA_WAIT2: u32 = 0x0003_0000;
pub const DRV_MSG_SEQ: u32 = 0xffff;
pub const FW_MSG_ACK: u32 = 0xffff;

// Descriptors.
pub const RX_BD_FLAGS_END: u32 = 1 << 2;
pub const RX_BD_FLAGS_START: u32 = 1 << 3;
pub const TX_BD_FLAGS_END: u16 = 1 << 6;
pub const TX_BD_FLAGS_START: u16 = 1 << 7;

// PHY (IEEE 802.3 clause 22 and the Broadcom auxiliary status).
pub const MII_BMCR: u32 = 0;
pub const MII_BMSR: u32 = 1;
pub const MII_ANAR: u32 = 4;
pub const MII_GTCR: u32 = 9;
pub const BRGPHY_AUXSTS: u32 = 0x19;
pub const BMCR_RESTART: u16 = 1 << 9;
pub const BMCR_ANEG: u16 = 1 << 12;
pub const BMSR_LINK: u16 = 1 << 2;
