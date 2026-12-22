//! Broadcom NetXtreme II BCM5709 gigabit Ethernet: everything the `bnx2`
//! driver does except touching real hardware, so it can be tested on the
//! host against a model of the chip (ADR-0102).
//!
//! The BCM5709 is the four-port controller built into Dell's 11th
//! generation servers (PowerEdge R610, R710, T610...). Unlike simpler
//! cards it needs its host driver to load code into five small MIPS
//! processors and two RV2P engines on every start; that code is Broadcom's
//! and comes from [`firmware`].
//!
//! Provenance: written for FoddiOS in Rust; no source text or comments
//! were copied. The register map, bit values, structure layouts, the order
//! of the start-up steps and the default coalescing values follow FreeBSD's
//! `bce` driver (`if_bce.c`, BSD-2-Clause; `if_bcereg.h`, tagged
//! BSD-3-Clause with the same two clauses in its text; Copyright QLogic),
//! used as the chip's documentation, and its notice is shipped
//! (`docs/THIRD_PARTY.md`, `userland/drivers/bnx2/firmware/NOTICE`). The
//! Broadcom PHY's auxiliary status encoding was checked against FreeBSD's
//! `brgphy` (facts only). See ADR-0102.

#![no_std]

#[cfg(test)]
extern crate std;

pub mod firmware;
pub mod regs;
pub mod ring;

#[cfg(test)]
mod model;

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};
use regs::*;

/// Register access to the controller's memory BAR.
pub trait Bus {
    fn rd(&mut self, off: u32) -> u32;
    fn wr(&mut self, off: u32, v: u32);
    fn wr16(&mut self, off: u32, v: u16);
    /// Waits at least `us` microseconds.
    fn delay_us(&mut self, us: u32);
}

/// A physically contiguous block of DMA memory.
#[derive(Clone, Copy)]
pub struct Region {
    ptr: *mut u8,
    len: usize,
    phys: u64,
}

impl Region {
    /// # Safety
    /// `ptr..ptr+len` must stay mapped, writable and unused by anything
    /// else for as long as the region is used, and `phys` must be the
    /// device-visible address of `ptr`.
    pub unsafe fn new(ptr: *mut u8, len: usize, phys: u64) -> Region {
        Region { ptr, len, phys }
    }

    pub fn phys(&self, off: usize) -> u64 {
        self.phys + off as u64
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn r32(&self, off: usize) -> u32 {
        assert!(off + 4 <= self.len);
        // SAFETY: in bounds (checked); the region is mapped (see `new`).
        unsafe { read_volatile(self.ptr.add(off) as *const u32) }
    }

    pub fn r16(&self, off: usize) -> u16 {
        assert!(off + 2 <= self.len);
        // SAFETY: as above.
        unsafe { read_volatile(self.ptr.add(off) as *const u16) }
    }

    pub fn w32(&self, off: usize, v: u32) {
        assert!(off + 4 <= self.len);
        // SAFETY: as above.
        unsafe { write_volatile(self.ptr.add(off) as *mut u32, v) }
    }

    pub fn w16(&self, off: usize, v: u16) {
        assert!(off + 2 <= self.len);
        // SAFETY: as above.
        unsafe { write_volatile(self.ptr.add(off) as *mut u16, v) }
    }

    pub fn copy_in(&self, off: usize, data: &[u8]) {
        assert!(off + data.len() <= self.len);
        // SAFETY: in bounds; the source is a separate slice.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), self.ptr.add(off), data.len()) }
    }

    pub fn copy_out(&self, off: usize, out: &mut [u8]) {
        assert!(off + out.len() <= self.len);
        // SAFETY: as above.
        unsafe { core::ptr::copy_nonoverlapping(self.ptr.add(off), out.as_mut_ptr(), out.len()) }
    }

    pub fn zero(&self) {
        // SAFETY: the whole region.
        unsafe { core::ptr::write_bytes(self.ptr, 0, self.len) }
    }
}

// Control region layout (CONTROL_SIZE bytes, 4 KiB aligned).
pub const STATUS_OFF: usize = 0;
pub const STATS_OFF: usize = 0x1000;
pub const CTX_OFF: usize = 0x2000;
pub const TX_RING_OFF: usize = 0x4000;
pub const RX_RING_OFF: usize = 0x5000;
pub const CONTROL_SIZE: usize = 0x6000;
/// Receive buffer size (one per receive descriptor): the frame header the
/// chip writes, two bytes of padding and a full frame with its CRC.
pub const RX_BUF: usize = 2048;
pub const RX_BUFS_SIZE: usize = ring::USABLE * RX_BUF;
/// Transmit buffer size (one per transmit descriptor).
pub const TX_BUF: usize = 1536;
pub const TX_BUFS_SIZE: usize = ring::USABLE * TX_BUF;
/// Ethernet MTU with header, VLAN tag and CRC.
const RX_MTU: u32 = 1500 + 14 + 4 + 4;
/// The MII address of the copper PHY.
const PHY_ADDR: u32 = 1;

/// Why the controller could not be started; each names the step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NotA5709(u32),
    SerDes,
    NoBootcode(u32),
    BadSwap(u32),
    FirmwareTimeout(u32),
    ContextInit,
    ContextPage(usize),
    BadFirmware,
    TooBig,
    TxFull,
}

/// What `probe` found, before anything is changed (for the log).
#[derive(Clone, Copy, Debug, Default)]
pub struct Info {
    pub chip_id: u32,
    pub shmem: u32,
    pub bootcode: u32,
    pub mac: [u8; 6],
    pub management_fw: bool,
    pub bond_id: u32,
    pub phy_id: u32,
}

/// A link state: speed in Mb/s and full duplex.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub speed: u16,
    pub full_duplex: bool,
}

pub struct Nic<B: Bus> {
    pub bus: B,
    ctl: Region,
    rxb: Region,
    txb: Region,
    /// The PCI function: each port has its own shared memory block.
    function: u32,
    pub info: Info,
    fw_seq: u32,
    pulse_seq: u32,
    rx_prod: u16,
    rx_cons: u16,
    rx_bseq: u32,
    tx_prod: u16,
    tx_cons: u16,
    tx_bseq: u32,
    rx_mode: u32,
    hc_command: u32,
    pub link: Option<Link>,
}

impl<B: Bus> Nic<B> {
    /// `ctl` must be CONTROL_SIZE bytes, `rxb` RX_BUFS_SIZE, `txb`
    /// TX_BUFS_SIZE, all zeroed.
    pub fn new(bus: B, function: u32, ctl: Region, rxb: Region, txb: Region) -> Nic<B> {
        assert!(
            ctl.len() >= CONTROL_SIZE && rxb.len() >= RX_BUFS_SIZE && txb.len() >= TX_BUFS_SIZE
        );
        Nic {
            bus,
            ctl,
            rxb,
            txb,
            function,
            info: Info::default(),
            fw_seq: 0,
            pulse_seq: 0,
            rx_prod: 0,
            rx_cons: 0,
            rx_bseq: 0,
            tx_prod: 0,
            tx_cons: 0,
            tx_bseq: 0,
            rx_mode: 0,
            hc_command: 0,
            link: None,
        }
    }

    fn rd_ind(&mut self, off: u32) -> u32 {
        self.bus.wr(PCICFG_REG_WINDOW_ADDRESS, off);
        self.bus.rd(PCICFG_REG_WINDOW)
    }

    fn wr_ind(&mut self, off: u32, v: u32) {
        self.bus.wr(PCICFG_REG_WINDOW_ADDRESS, off);
        self.bus.wr(PCICFG_REG_WINDOW, v);
    }

    fn shmem_rd(&mut self, off: u32) -> u32 {
        let base = self.info.shmem;
        self.rd_ind(base + off)
    }

    fn shmem_wr(&mut self, off: u32, v: u32) {
        let base = self.info.shmem;
        self.wr_ind(base + off, v)
    }

    fn set_bits(&mut self, off: u32, bits: u32) {
        let v = self.bus.rd(off);
        self.bus.wr(off, v | bits);
    }

    fn clear_bits(&mut self, off: u32, bits: u32) {
        let v = self.bus.rd(off);
        self.bus.wr(off, v & !bits);
    }

    /// Waits until `(rd(off) & mask) == 0`, polling `tries` times.
    fn wait_clear(&mut self, off: u32, mask: u32, tries: u32) -> bool {
        for _ in 0..tries {
            if self.bus.rd(off) & mask == 0 {
                return true;
            }
            self.bus.delay_us(5);
        }
        self.bus.rd(off) & mask == 0
    }

    /// Writes one 32-bit word of a connection context (on-chip context
    /// memory backed by host pages on the 5709).
    fn ctx_wr(&mut self, cid: u32, off: u32, v: u32) {
        let addr = (cid << CTX_SHIFT) + off;
        self.bus.wr(CTX_CTX_DATA, v);
        self.bus.wr(CTX_CTX_CTRL, addr | CTX_CTX_CTRL_WRITE_REQ);
        self.wait_clear(CTX_CTX_CTRL, CTX_CTX_CTRL_WRITE_REQ, 100);
    }

    pub fn mdio_rd(&mut self, reg: u32) -> Option<u16> {
        let cmd = PHY_ADDR << 21
            | (reg & 0x1f) << 16
            | EMAC_MDIO_COMM_COMMAND_READ
            | EMAC_MDIO_COMM_DISEXT
            | EMAC_MDIO_COMM_START_BUSY;
        self.bus.wr(EMAC_MDIO_COMM, cmd);
        for _ in 0..100 {
            self.bus.delay_us(10);
            let v = self.bus.rd(EMAC_MDIO_COMM);
            if v & EMAC_MDIO_COMM_START_BUSY == 0 {
                self.bus.delay_us(5);
                return Some(self.bus.rd(EMAC_MDIO_COMM) as u16);
            }
        }
        None
    }

    pub fn mdio_wr(&mut self, reg: u32, v: u16) -> bool {
        let cmd = PHY_ADDR << 21
            | (reg & 0x1f) << 16
            | v as u32
            | EMAC_MDIO_COMM_COMMAND_WRITE
            | EMAC_MDIO_COMM_DISEXT
            | EMAC_MDIO_COMM_START_BUSY;
        self.bus.wr(EMAC_MDIO_COMM, cmd);
        for _ in 0..100 {
            self.bus.delay_us(10);
            if self.bus.rd(EMAC_MDIO_COMM) & EMAC_MDIO_COMM_START_BUSY == 0 {
                self.bus.delay_us(5);
                return true;
            }
        }
        false
    }

    /// Reads what the controller and its bootcode report, changing
    /// nothing but the register window set-up. Fails on anything that is
    /// not a copper BCM5709 with its bootcode running.
    pub fn probe(&mut self) -> Result<Info, Error> {
        // Register window on, mailbox word swap (as the bootcode expects
        // from a little-endian host). devmgr wrote the same through PCI
        // configuration space before starting the driver.
        self.bus.wr(
            PCICFG_MISC_CONFIG,
            PCICFG_MISC_CONFIG_REG_WINDOW_ENA | PCICFG_MISC_CONFIG_TARGET_MB_WORD_SWAP,
        );
        let id = self.bus.rd(MISC_ID);
        self.info.chip_id = id;
        if id & 0xffff_0000 != CHIP_NUM_5709 {
            return Err(Error::NotA5709(id));
        }
        let sig = self.rd_ind(SHM_HDR_SIGNATURE);
        self.info.shmem = if sig & 0xffff_0000 == SHM_HDR_SIGNATURE_SIG {
            self.rd_ind(SHM_HDR_ADDR_0 + 4 * self.function)
        } else {
            HOST_VIEW_SHMEM_BASE
        };
        let dev = self.shmem_rd(DEV_INFO_SIGNATURE);
        if dev & DEV_INFO_SIGNATURE_MAGIC_MASK != DEV_INFO_SIGNATURE_MAGIC {
            return Err(Error::NoBootcode(dev));
        }
        self.info.bootcode = self.shmem_rd(DEV_INFO_BC_REV);
        let hi = self.shmem_rd(PORT_HW_CFG_MAC_UPPER);
        let lo = self.shmem_rd(PORT_HW_CFG_MAC_LOWER);
        self.info.mac = [
            (hi >> 8) as u8,
            hi as u8,
            (lo >> 24) as u8,
            (lo >> 16) as u8,
            (lo >> 8) as u8,
            lo as u8,
        ];
        self.info.management_fw = self.shmem_rd(PORT_FEATURE) & PORT_FEATURE_ASF_ENABLED != 0
            && self.shmem_rd(BC_STATE_CONDITION) & CONDITION_MFW_RUN_MASK != 0;
        self.info.bond_id = self.bus.rd(MISC_DUAL_MEDIA_CTRL) & 0xff;
        if self.info.bond_id == DUAL_MEDIA_BOND_ID_S {
            return Err(Error::SerDes);
        }
        let id1 = self.mdio_rd(2).unwrap_or(0) as u32;
        let id2 = self.mdio_rd(3).unwrap_or(0) as u32;
        self.info.phy_id = id1 << 16 | id2;
        // Continue the bootcode's message numbering.
        self.fw_seq = self.shmem_rd(DRV_MB) & DRV_MSG_SEQ;
        self.pulse_seq = self.shmem_rd(DRV_PULSE_MB) & DRV_MSG_SEQ;
        Ok(self.info)
    }

    /// Sends `msg` to the bootcode and waits up to a second for its
    /// acknowledgement.
    fn fw_sync(&mut self, msg: u32) -> Result<(), Error> {
        self.fw_seq = (self.fw_seq + 1) & DRV_MSG_SEQ;
        let msg = msg | self.fw_seq;
        self.shmem_wr(DRV_MB, msg);
        for _ in 0..1000 {
            if self.shmem_rd(FW_MB) & FW_MSG_ACK == msg & DRV_MSG_SEQ {
                return Ok(());
            }
            self.bus.delay_us(1000);
        }
        // The first message of a reset may go unanswered.
        if msg & DRV_MSG_DATA == DRV_MSG_DATA_WAIT0 {
            return Ok(());
        }
        self.shmem_wr(DRV_MB, (msg & !DRV_MSG_CODE) | DRV_MSG_CODE_FW_TIMEOUT);
        Err(Error::FirmwareTimeout(msg))
    }

    /// Resets the controller with the bootcode's cooperation.
    pub fn reset(&mut self) -> Result<(), Error> {
        let keep = EMAC_MODE_PORT | EMAC_MODE_HALF_DUPLEX | EMAC_MODE_25G;
        let emac_mode = self.bus.rd(EMAC_MODE) & keep;
        self.bus.wr(
            MISC_ENABLE_CLR_BITS,
            MISC_ENABLE_TX_DMA
                | MISC_ENABLE_DMA_ENGINE
                | MISC_ENABLE_RX_DMA
                | MISC_ENABLE_HOST_COALESCE,
        );
        self.bus.rd(MISC_ENABLE_CLR_BITS);
        self.bus.delay_us(5);
        self.clear_bits(MISC_NEW_CORE_CTL, MISC_NEW_CORE_CTL_DMA_ENABLE);
        self.fw_sync(DRV_MSG_DATA_WAIT0 | DRV_MSG_CODE_RESET)?;
        self.shmem_wr(DRV_RESET_SIGNATURE, DRV_RESET_SIGNATURE_MAGIC);
        self.bus.rd(MISC_ID);
        self.bus.wr(MISC_COMMAND, MISC_COMMAND_SW_RESET);
        self.bus.rd(MISC_COMMAND);
        self.bus.delay_us(5);
        self.bus.wr(
            PCICFG_MISC_CONFIG,
            PCICFG_MISC_CONFIG_REG_WINDOW_ENA | PCICFG_MISC_CONFIG_TARGET_MB_WORD_SWAP,
        );
        let swap = self.bus.rd(PCI_SWAP_DIAG0);
        if swap != 0x0102_0304 {
            return Err(Error::BadSwap(swap));
        }
        self.fw_sync(DRV_MSG_DATA_WAIT1 | DRV_MSG_CODE_RESET)?;
        // Firmware capabilities: accept that it keeps VLAN tags.
        let cap = self.shmem_rd(FW_CAP_MB);
        if cap & 0xffff_0000 == FW_CAP_SIGNATURE_MAGIC && cap & FW_CAP_KEEP_VLAN == FW_CAP_KEEP_VLAN
        {
            self.shmem_wr(DRV_ACK_CAP_MB, DRV_ACK_CAP_SIGNATURE_MAGIC | FW_CAP_KEEP_VLAN);
        }
        let v = self.bus.rd(EMAC_MODE);
        self.bus.wr(EMAC_MODE, (v & !keep) | emac_mode);
        Ok(())
    }

    fn load_rv2p(&mut self, code: &[u8], proc2: bool) {
        for (i, pair) in code.chunks_exact(8).enumerate() {
            self.bus.wr(RV2P_INSTR_HIGH, word(pair, 0));
            self.bus.wr(RV2P_INSTR_LOW, word(pair, 1));
            let (reg, rdwr) = if proc2 {
                (RV2P_PROC2_ADDR_CMD, RV2P_PROC2_ADDR_CMD_RDWR)
            } else {
                (RV2P_PROC1_ADDR_CMD, RV2P_PROC1_ADDR_CMD_RDWR)
            };
            self.bus.wr(reg, i as u32 | rdwr);
        }
        let reset = if proc2 { RV2P_COMMAND_PROC2_RESET } else { RV2P_COMMAND_PROC1_RESET };
        self.bus.wr(RV2P_COMMAND, reset);
    }

    fn halt_cpu(&mut self, cpu: &Cpu) {
        let mode = self.rd_ind(cpu.base + CPU_MODE);
        self.wr_ind(cpu.base + CPU_MODE, mode | CPU_MODE_SOFT_HALT);
        self.wr_ind(cpu.base + CPU_STATE, CPU_STATE_CLEAR);
    }

    fn start_cpu(&mut self, cpu: &Cpu) {
        let mode = self.rd_ind(cpu.base + CPU_MODE);
        self.wr_ind(cpu.base + CPU_STATE, CPU_STATE_CLEAR);
        self.wr_ind(cpu.base + CPU_MODE, mode & !CPU_MODE_SOFT_HALT);
    }

    fn load_cpu(&mut self, cpu: &Cpu, image: &firmware::CpuImage) -> Result<(), Error> {
        self.halt_cpu(cpu);
        for s in &image.sections {
            if s.len == 0 {
                continue;
            }
            let base = cpu.scratch
                + s.addr.checked_sub(firmware::MIPS_VIEW_BASE).ok_or(Error::BadFirmware)?;
            for i in 0..s.len / 4 {
                let v = s.data.map_or(0, |d| word(d, i as usize));
                self.wr_ind(base + 4 * i, v);
            }
        }
        self.wr_ind(cpu.base + CPU_INSTRUCTION, 0);
        self.wr_ind(cpu.base + CPU_PROGRAM_COUNTER, image.start);
        Ok(())
    }

    fn init_context(&mut self) -> Result<(), Error> {
        self.bus
            .wr(CTX_COMMAND, CTX_COMMAND_ENABLED | CTX_COMMAND_MEM_INIT | 1 << 12 | (12 - 8) << 16);
        if !self.wait_clear(CTX_COMMAND, CTX_COMMAND_MEM_INIT, 100) {
            return Err(Error::ContextInit);
        }
        for i in 0..2 {
            let phys = self.ctl.phys(CTX_OFF + i * 4096);
            self.bus.wr(
                CTX_HOST_PAGE_TBL_DATA0,
                (phys as u32 & 0xffff_fff0) | CTX_HOST_PAGE_TBL_DATA0_VALID,
            );
            self.bus.wr(CTX_HOST_PAGE_TBL_DATA1, (phys >> 32) as u32);
            self.bus.wr(CTX_HOST_PAGE_TBL_CTRL, i as u32 | CTX_HOST_PAGE_TBL_CTRL_WRITE_REQ);
            if !self.wait_clear(CTX_HOST_PAGE_TBL_CTRL, CTX_HOST_PAGE_TBL_CTRL_WRITE_REQ, 100) {
                return Err(Error::ContextPage(i));
            }
        }
        Ok(())
    }

    /// DMA set-up, context memory and the on-chip processors' code.
    pub fn chip_init(&mut self, fw: &firmware::Firmware) -> Result<(), Error> {
        self.disable_interrupts();
        let dma = DMA_CONFIG_DATA_BYTE_SWAP
            | DMA_CONFIG_DATA_WORD_SWAP
            | DMA_CONFIG_CNTL_WORD_SWAP
            | 5 << 12
            | 3 << 16
            | 2 << 20
            | DMA_CONFIG_CNTL_PCI_COMP_DLY;
        self.bus.wr(DMA_CONFIG, dma);
        self.bus.wr(
            MISC_ENABLE_SET_BITS,
            MISC_ENABLE_HOST_COALESCE | MISC_ENABLE_RX_V2P | MISC_ENABLE_CONTEXT,
        );
        self.init_context()?;
        // Revision A chips take another RV2P image.
        let (p1, p2) = if self.info.chip_id & 0xf000 == 0 { fw.rv2p_ax } else { fw.rv2p };
        self.load_rv2p(p1, false);
        self.load_rv2p(p2, true);
        for (cpu, image) in CPUS.iter().zip(fw.cpus.iter()) {
            self.load_cpu(cpu, image)?;
            // The receive processor starts last, once everything is set.
            if cpu.base != CPUS[0].base {
                self.start_cpu(cpu);
            }
        }
        let mut mq = self.bus.rd(MQ_CONFIG) & !MQ_CONFIG_KNL_BYP_BLK_SIZE;
        mq |= MQ_CONFIG_BIN_MQ_MODE;
        if self.info.chip_id & 0xffff_fff0 == CHIP_ID_5709_A1 {
            mq |= MQ_CONFIG_HALT_DIS;
        }
        self.bus.wr(MQ_CONFIG, mq);
        let window = 0x10000 + (MAX_CID_CNT << MB_KERNEL_CTX_SHIFT);
        self.bus.wr(MQ_KNL_BYP_WIND_START, window);
        self.bus.wr(MQ_KNL_WIND_END, window);
        self.bus.wr(RV2P_CONFIG, (12 - 8) << 24);
        let tbdr = self.bus.rd(TBDR_CONFIG) & !TBDR_CONFIG_PAGE_SIZE;
        self.bus.wr(TBDR_CONFIG, tbdr | (12 - 8) << 24 | 0x40);
        self.wr_ind(RXP_PM_CTRL, 0);
        Ok(())
    }

    fn set_mac(&mut self) {
        let m = self.info.mac;
        self.bus.wr(EMAC_MAC_MATCH0, (m[0] as u32) << 8 | m[1] as u32);
        self.bus.wr(EMAC_MAC_MATCH1, u32::from_be_bytes([m[2], m[3], m[4], m[5]]));
    }

    /// Status block, host coalescing, the remaining blocks.
    pub fn block_init(&mut self) -> Result<(), Error> {
        self.set_mac();
        let m = self.info.mac.map(|b| b as u32);
        self.bus.wr(
            EMAC_BACKOFF_SEED,
            m[0] + (m[1] << 8) + (m[2] << 16) + m[3] + (m[4] << 8) + (m[5] << 16),
        );
        self.rx_mode = EMAC_RX_MODE_SORT_MODE;
        self.bus.wr(EMAC_ATTENTION_ENA, EMAC_ATTENTION_ENA_LINK);
        let status = self.ctl.phys(STATUS_OFF);
        let stats = self.ctl.phys(STATS_OFF);
        self.bus.wr(HC_STATUS_ADDR_L, status as u32);
        self.bus.wr(HC_STATUS_ADDR_H, (status >> 32) as u32);
        self.bus.wr(HC_STATISTICS_ADDR_L, stats as u32);
        self.bus.wr(HC_STATISTICS_ADDR_H, (stats >> 32) as u32);
        self.bus.wr(HC_TX_QUICK_CONS_TRIP, 20 << 16 | 20);
        self.bus.wr(HC_RX_QUICK_CONS_TRIP, 6 << 16 | 6);
        self.bus.wr(HC_TX_TICKS, 80 << 16 | 80);
        self.bus.wr(HC_RX_TICKS, 18 << 16 | 18);
        self.bus.wr(HC_STATS_TICKS, 1_000_000 & 0xffff00);
        self.bus.wr(HC_STAT_COLLECT_TICKS, 0xbb8);
        self.bus.wr(HC_COMP_PROD_TRIP, 0);
        self.bus.wr(HC_COM_TICKS, 0);
        self.bus.wr(HC_CMD_TICKS, 0);
        self.bus
            .wr(HC_CONFIG, HC_CONFIG_RX_TMR_MODE | HC_CONFIG_TX_TMR_MODE | HC_CONFIG_COLLECT_STATS);
        self.bus.wr(HC_COMMAND, HC_COMMAND_CLR_STAT_NOW);
        let dev = self.shmem_rd(DEV_INFO_SIGNATURE);
        if dev & DEV_INFO_SIGNATURE_MAGIC_MASK != DEV_INFO_SIGNATURE_MAGIC {
            return Err(Error::NoBootcode(dev));
        }
        self.set_bits(MISC_NEW_CORE_CTL, MISC_NEW_CORE_CTL_DMA_ENABLE);
        self.fw_sync(DRV_MSG_DATA_WAIT2 | DRV_MSG_CODE_RESET)?;
        self.bus.wr(HC_ATTN_BITS_ENABLE, STATUS_ATTN_BITS_LINK_STATE);
        self.start_cpu(&CPUS[0]);
        self.bus.wr(MISC_ENABLE_SET_BITS, MISC_ENABLE_DEFAULT_XI);
        self.bus.rd(MISC_ENABLE_SET_BITS);
        self.bus.delay_us(20);
        self.hc_command = self.bus.rd(HC_COMMAND);
        Ok(())
    }

    /// Receive filter: our address, broadcast and every multicast group
    /// (IPv6 needs several); `all` also takes every other frame.
    pub fn set_rx_mode(&mut self, all: bool) {
        let mut mode = self.rx_mode & !(EMAC_RX_MODE_PROMISCUOUS | EMAC_RX_MODE_KEEP_VLAN_TAG);
        mode |= EMAC_RX_MODE_KEEP_VLAN_TAG;
        let mut sort = 1 | RPM_SORT_USER0_BC_EN | RPM_SORT_USER0_MC_EN;
        if all {
            mode |= EMAC_RX_MODE_PROMISCUOUS;
            sort |= RPM_SORT_USER0_PROM_EN;
        }
        for i in 0..8 {
            self.bus.wr(EMAC_MULTICAST_HASH0 + 4 * i, u32::MAX);
        }
        self.rx_mode = mode;
        self.bus.wr(EMAC_RX_MODE, mode);
        self.bus.wr(RPM_SORT_USER0, 0);
        self.bus.wr(RPM_SORT_USER0, sort);
        self.bus.wr(RPM_SORT_USER0, sort | RPM_SORT_USER0_ENA);
    }

    fn init_rx(&mut self) {
        let ring = RX_RING_OFF;
        let next = self.ctl.phys(ring);
        for slot in 0..ring::USABLE {
            let d = ring + slot * 16;
            let buf = self.rxb.phys(slot * RX_BUF);
            self.ctl.w32(d, (buf >> 32) as u32);
            self.ctl.w32(d + 4, buf as u32);
            self.ctl.w32(d + 8, RX_BUF as u32);
            self.ctl.w32(d + 12, RX_BD_FLAGS_START | RX_BD_FLAGS_END);
        }
        // The last entry points back to the start of the (one-page) chain.
        let last = ring + ring::USABLE * 16;
        self.ctl.w32(last, (next >> 32) as u32);
        self.ctl.w32(last + 4, next as u32);
        let hi_water = (ring::USABLE as u32 / 4 / 16).min(0xf);
        let ctx = L2CTX_RX_CTX_TYPE_CTX_BD_CHN_TYPE_VALUE
            | L2CTX_RX_CTX_TYPE_SIZE_L2
            | 2 << 8
            | hi_water << 4;
        self.ctx_wr(RX_CID, L2CTX_RX_CTX_TYPE, ctx);
        self.set_bits(MQ_MAP_L2_5, MQ_MAP_L2_5_ARM);
        self.ctx_wr(RX_CID, L2CTX_RX_NX_BDHADDR_HI, (next >> 32) as u32);
        self.ctx_wr(RX_CID, L2CTX_RX_NX_BDHADDR_LO, next as u32);
        fence(Ordering::SeqCst);
        self.rx_prod = 0;
        self.rx_cons = 0;
        self.rx_bseq = 0;
        for _ in 0..ring::USABLE {
            self.rx_prod = ring::next(self.rx_prod);
            self.rx_bseq = self.rx_bseq.wrapping_add(RX_BUF as u32);
        }
        self.post_rx();
    }

    fn post_rx(&mut self) {
        let mb = mailbox(RX_CID);
        self.bus.wr16(mb + L2MQ_RX_HOST_BDIDX, self.rx_prod);
        self.bus.wr(mb + L2MQ_RX_HOST_BSEQ, self.rx_bseq);
    }

    fn init_tx(&mut self) {
        let ring = self.ctl.phys(TX_RING_OFF);
        let last = TX_RING_OFF + ring::USABLE * 16;
        self.ctl.w32(last, (ring >> 32) as u32);
        self.ctl.w32(last + 4, ring as u32);
        self.ctx_wr(TX_CID, L2CTX_TX_TYPE_XI, L2CTX_TX_TYPE_TYPE_L2_XI | L2CTX_TX_TYPE_SIZE_L2_XI);
        self.ctx_wr(TX_CID, L2CTX_TX_CMD_TYPE_XI, L2CTX_TX_CMD_TYPE_TYPE_L2_XI | 8 << 16);
        self.ctx_wr(TX_CID, L2CTX_TX_TBDR_BHADDR_HI_XI, (ring >> 32) as u32);
        self.ctx_wr(TX_CID, L2CTX_TX_TBDR_BHADDR_LO_XI, ring as u32);
        self.tx_prod = 0;
        self.tx_cons = 0;
        self.tx_bseq = 0;
    }

    /// Starts the PHY's auto-negotiation for every copper speed.
    fn start_autoneg(&mut self) {
        // 10/100 half and full duplex, IEEE 802.3, symmetric pause.
        self.mdio_wr(MII_ANAR, 0x05e1);
        // 1000BASE-T half and full duplex.
        self.mdio_wr(MII_GTCR, 0x0300);
        self.mdio_wr(MII_BMCR, BMCR_ANEG | BMCR_RESTART);
    }

    pub fn disable_interrupts(&mut self) {
        self.bus.wr(PCICFG_INT_ACK_CMD, PCICFG_INT_ACK_CMD_MASK_INT);
        self.bus.rd(PCICFG_INT_ACK_CMD);
    }

    /// The whole start: reset, code, rings, receive filter, PHY. The
    /// device is polled; its interrupts stay masked.
    pub fn start(&mut self, fw: &firmware::Firmware) -> Result<(), Error> {
        self.ctl.zero();
        self.reset()?;
        self.chip_init(fw)?;
        self.block_init()?;
        self.set_mac();
        self.bus.wr(EMAC_RX_MTU_SIZE, RX_MTU);
        self.set_rx_mode(false);
        self.init_rx();
        self.init_tx();
        self.disable_interrupts();
        self.start_autoneg();
        self.pulse();
        Ok(())
    }

    /// Tells the bootcode the driver is alive; call about once a second.
    /// Returns false if the bootcode no longer sees the driver.
    pub fn pulse(&mut self) -> bool {
        self.pulse_seq = (self.pulse_seq + 1) & DRV_MSG_SEQ;
        let seq = self.pulse_seq;
        self.shmem_wr(DRV_PULSE_MB, seq);
        self.shmem_rd(BC_STATE_CONDITION) & CONDITION_DRV_PRESENT != 0
    }

    /// Asks the host coalescing block to write the status block now.
    pub fn refresh(&mut self) {
        let c = self.hc_command;
        self.bus.wr(HC_COMMAND, c | HC_COMMAND_COAL_NOW);
    }

    fn hw_rx_cons(&self) -> u16 {
        fence(Ordering::SeqCst);
        ring::hw_index(self.ctl.r16(STATUS_OFF + STATUS_RX_CONS0))
    }

    fn hw_tx_cons(&self) -> u16 {
        fence(Ordering::SeqCst);
        ring::hw_index(self.ctl.r16(STATUS_OFF + STATUS_TX_CONS0))
    }

    pub fn has_frame(&self) -> bool {
        self.hw_rx_cons() != self.rx_cons
    }

    /// Copies the next good frame (without its CRC) into `out` and gives
    /// its buffer back to the chip; 0 when none is waiting.
    pub fn take_frame(&mut self, out: &mut [u8]) -> usize {
        let hw = self.hw_rx_cons();
        while self.rx_cons != hw {
            let slot = ring::slot(self.rx_cons);
            let base = slot * RX_BUF;
            let hdr = ring::FrameHeader::parse(self.rxb.r32(base), self.rxb.r32(base + 8));
            let n = hdr.payload_len().min(out.len()).min(RX_BUF - ring::RX_DATA_OFF);
            let good = hdr.is_good();
            if good {
                self.rxb.copy_out(base + ring::RX_DATA_OFF, &mut out[..n]);
            }
            // The buffer goes straight back: the producer is one full
            // ring ahead, so it sits at the same slot.
            self.rx_cons = ring::next(self.rx_cons);
            self.rx_prod = ring::next(self.rx_prod);
            self.rx_bseq = self.rx_bseq.wrapping_add(RX_BUF as u32);
            self.post_rx();
            if good {
                return n;
            }
        }
        0
    }

    /// Queues one frame. Short frames are padded to 60 bytes.
    pub fn send(&mut self, frame: &[u8]) -> Result<(), Error> {
        if frame.len() > TX_BUF {
            return Err(Error::TooBig);
        }
        self.tx_cons = self.hw_tx_cons();
        if ring::in_flight(self.tx_prod, self.tx_cons) >= ring::USABLE - 1 {
            return Err(Error::TxFull);
        }
        let slot = ring::slot(self.tx_prod);
        let len = frame.len().max(60);
        self.txb.copy_in(slot * TX_BUF, frame);
        if frame.len() < len {
            self.txb.copy_in(slot * TX_BUF + frame.len(), &[0; 60][..len - frame.len()]);
        }
        let buf = self.txb.phys(slot * TX_BUF);
        let d = TX_RING_OFF + slot * 16;
        self.ctl.w32(d, (buf >> 32) as u32);
        self.ctl.w32(d + 4, buf as u32);
        self.ctl.w32(d + 8, len as u32);
        self.ctl.w16(d + 12, TX_BD_FLAGS_START | TX_BD_FLAGS_END);
        self.ctl.w16(d + 14, 0);
        fence(Ordering::SeqCst);
        self.tx_prod = ring::next(self.tx_prod);
        self.tx_bseq = self.tx_bseq.wrapping_add(len as u32);
        let mb = mailbox(TX_CID);
        self.bus.wr16(mb + L2MQ_TX_HOST_BIDX, self.tx_prod);
        self.bus.wr(mb + L2MQ_TX_HOST_BSEQ, self.tx_bseq);
        Ok(())
    }

    /// Reads the PHY; on a change of link, sets the MAC's port mode to
    /// match and returns the new state.
    pub fn check_link(&mut self) -> Option<Option<Link>> {
        // The link bit latches low: the second read is the current state.
        self.mdio_rd(MII_BMSR)?;
        let up = self.mdio_rd(MII_BMSR)? & BMSR_LINK != 0;
        let link = if up { ring::resolve(self.mdio_rd(BRGPHY_AUXSTS)?) } else { None };
        if link == self.link {
            return None;
        }
        self.link = link;
        if let Some(l) = link {
            let mut mode = self.bus.rd(EMAC_MODE)
                & !(EMAC_MODE_PORT
                    | EMAC_MODE_HALF_DUPLEX
                    | EMAC_MODE_MAC_LOOP
                    | EMAC_MODE_FORCE_LINK
                    | EMAC_MODE_25G);
            mode |= match l.speed {
                1000 => EMAC_MODE_PORT_GMII,
                100 => EMAC_MODE_PORT_MII,
                _ => EMAC_MODE_PORT_MII_10,
            };
            if !l.full_duplex {
                mode |= EMAC_MODE_HALF_DUPLEX;
            }
            self.bus.wr(EMAC_MODE, mode);
        }
        Some(link)
    }
}

/// The mailbox address of connection `cid`.
fn mailbox(cid: u32) -> u32 {
    0x10000 + (cid << MB_KERNEL_CTX_SHIFT)
}

/// Little-endian word `i` of `data`.
fn word(data: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([data[4 * i], data[4 * i + 1], data[4 * i + 2], data[4 * i + 3]])
}

/// One of the on-chip processors: its register block and scratch memory.
pub struct Cpu {
    pub name: &'static str,
    pub base: u32,
    pub scratch: u32,
}

/// In the firmware image's order.
pub const CPUS: [Cpu; 5] = [
    Cpu { name: "RXP", base: 0x000c_5000, scratch: 0x000e_0000 },
    Cpu { name: "TXP", base: 0x0004_5000, scratch: 0x0006_0000 },
    Cpu { name: "TPAT", base: 0x0008_5000, scratch: 0x000a_0000 },
    Cpu { name: "COM", base: 0x0010_5000, scratch: 0x0012_0000 },
    Cpu { name: "CP", base: 0x0018_5000, scratch: 0x001a_0000 },
];

/// The bootcode version for the log, as "a.b.c".
pub fn bootcode_version(rev: u32) -> [u8; 3] {
    [(rev >> 24) as u8, (rev >> 16) as u8, (rev >> 8) as u8]
}

#[cfg(test)]
mod tests;
