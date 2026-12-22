//! A model of the BCM5709 as the driver sees it, for host tests: a
//! register file, the indirect window, a bootcode that answers mailbox
//! messages, context memory, an MDIO bus with a PHY, and just enough DMA
//! to receive and send frames.

use crate::regs::*;
use std::collections::BTreeMap;
use std::vec::Vec;

pub const SHMEM: u32 = 0x0016_7c00;
pub const MAC: [u8; 6] = [0x00, 0x24, 0xe8, 0x12, 0x34, 0x56];

pub struct Model {
    pub regs: BTreeMap<u32, u32>,
    pub ind: BTreeMap<u32, u32>,
    pub ctx: BTreeMap<u32, u32>,
    pub phy: [u16; 32],
    pub window: u32,
    /// Every write to direct registers, in order.
    pub log: Vec<(u32, u32)>,
    pub rv2p: [Vec<(u32, u32)>; 2],
    pub ack_messages: bool,
    pub swap_ok: bool,
    pub slept_us: u64,
}

impl Model {
    pub fn new() -> Model {
        let mut m = Model {
            regs: BTreeMap::new(),
            ind: BTreeMap::new(),
            ctx: BTreeMap::new(),
            phy: [0; 32],
            window: 0,
            log: Vec::new(),
            rv2p: [Vec::new(), Vec::new()],
            ack_messages: true,
            swap_ok: true,
            slept_us: 0,
        };
        m.regs.insert(MISC_ID, 0x5709_2000);
        m.regs.insert(MISC_DUAL_MEDIA_CTRL, 3);
        m.ind.insert(SHM_HDR_SIGNATURE, SHM_HDR_SIGNATURE_SIG | 1);
        m.ind.insert(SHM_HDR_ADDR_0, SHMEM);
        m.ind.insert(SHMEM + DEV_INFO_SIGNATURE, DEV_INFO_SIGNATURE_MAGIC | 0x26);
        m.ind.insert(SHMEM + DEV_INFO_BC_REV, 0x0502_0800);
        m.ind.insert(SHMEM + PORT_HW_CFG_MAC_UPPER, u32::from_be_bytes([0, 0, MAC[0], MAC[1]]));
        m.ind.insert(
            SHMEM + PORT_HW_CFG_MAC_LOWER,
            u32::from_be_bytes([MAC[2], MAC[3], MAC[4], MAC[5]]),
        );
        m.ind.insert(SHMEM + DRV_MB, 0x0100_0007);
        m.ind.insert(SHMEM + FW_MB, 0x0000_0007);
        m.ind.insert(SHMEM + BC_STATE_CONDITION, CONDITION_DRV_PRESENT);
        m.ind.insert(SHMEM + FW_CAP_MB, FW_CAP_SIGNATURE_MAGIC | FW_CAP_KEEP_VLAN);
        m.phy[2] = 0x0143;
        m.phy[3] = 0xbc70;
        m
    }

    pub fn reg(&self, off: u32) -> u32 {
        *self.regs.get(&off).unwrap_or(&0)
    }

    pub fn ind(&self, off: u32) -> u32 {
        *self.ind.get(&off).unwrap_or(&0)
    }

    /// Sets the PHY's link and resolved speed (auxiliary status bits).
    pub fn set_link(&mut self, res: Option<u16>) {
        match res {
            Some(r) => {
                self.phy[1] = 0x796d;
                self.phy[0x19] = r << 8 | 0x8004;
            }
            None => {
                self.phy[1] = 0x7949;
                self.phy[0x19] = 0;
            }
        }
    }

    fn wr_ind(&mut self, off: u32, v: u32) {
        self.ind.insert(off, v);
        if off == SHMEM + DRV_MB && self.ack_messages {
            self.ind.insert(SHMEM + FW_MB, v & FW_MSG_ACK);
        }
    }
}

impl crate::Bus for &mut Model {
    fn rd(&mut self, off: u32) -> u32 {
        match off {
            PCICFG_REG_WINDOW => self.ind(self.window),
            PCI_SWAP_DIAG0 => {
                if self.swap_ok {
                    0x0102_0304
                } else {
                    0x0403_0201
                }
            }
            // Requests complete at once.
            CTX_COMMAND => self.reg(off) & !CTX_COMMAND_MEM_INIT,
            CTX_CTX_CTRL => self.reg(off) & !CTX_CTX_CTRL_WRITE_REQ,
            CTX_HOST_PAGE_TBL_CTRL => self.reg(off) & !CTX_HOST_PAGE_TBL_CTRL_WRITE_REQ,
            EMAC_MDIO_COMM => self.reg(off) & !EMAC_MDIO_COMM_START_BUSY,
            _ => self.reg(off),
        }
    }

    fn wr(&mut self, off: u32, v: u32) {
        self.log.push((off, v));
        match off {
            PCICFG_REG_WINDOW_ADDRESS => self.window = v,
            PCICFG_REG_WINDOW => {
                let w = self.window;
                self.wr_ind(w, v);
            }
            CTX_CTX_CTRL => {
                let data = self.reg(CTX_CTX_DATA);
                self.ctx.insert(v & !CTX_CTX_CTRL_WRITE_REQ, data);
            }
            RV2P_PROC1_ADDR_CMD | RV2P_PROC2_ADDR_CMD => {
                let pair = (self.reg(RV2P_INSTR_HIGH), self.reg(RV2P_INSTR_LOW));
                self.rv2p[(off == RV2P_PROC2_ADDR_CMD) as usize].push(pair);
            }
            EMAC_MDIO_COMM => {
                let reg = (v >> 16 & 0x1f) as usize;
                if v & EMAC_MDIO_COMM_COMMAND_READ != 0 {
                    let data = self.phy[reg] as u32;
                    self.regs.insert(off, (v & !0xffff) | data);
                    return;
                }
                self.phy[reg] = v as u16;
            }
            _ => {}
        }
        self.regs.insert(off, v);
    }

    fn wr16(&mut self, off: u32, v: u16) {
        self.log.push((off, v as u32));
        self.regs.insert(off, v as u32);
    }

    fn delay_us(&mut self, us: u32) {
        self.slept_us += us as u64;
    }
}
