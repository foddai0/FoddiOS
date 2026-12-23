use crate::firmware::{Firmware, MIPS_VIEW_BASE};
use crate::model::{MAC, Model, SHMEM};
use crate::regs::*;
use crate::ring;
use crate::*;
use std::vec;
use std::vec::Vec;

static FW: &[u8] = include_bytes!("../../../userland/drivers/bnx2/firmware/bcm5709.bin");

struct Mem {
    ctl: Vec<u64>,
    rx: Vec<u64>,
    tx: Vec<u64>,
}

const CTL_PHYS: u64 = 0x1_2340_0000;
const RX_PHYS: u64 = 0x1_4000_0000;
const TX_PHYS: u64 = 0x1_5000_0000;

impl Mem {
    fn new() -> Mem {
        Mem {
            ctl: vec![0; CONTROL_SIZE / 8],
            rx: vec![0; RX_BUFS_SIZE / 8],
            tx: vec![0; TX_BUFS_SIZE / 8],
        }
    }

    fn nic<'m>(&mut self, model: &'m mut Model) -> Nic<&'m mut Model> {
        // SAFETY: the vectors outlive each test's Nic and are not
        // touched through anything else while it runs.
        let (ctl, rx, tx) = unsafe {
            (
                Region::new(self.ctl.as_mut_ptr() as *mut u8, CONTROL_SIZE, CTL_PHYS),
                Region::new(self.rx.as_mut_ptr() as *mut u8, RX_BUFS_SIZE, RX_PHYS),
                Region::new(self.tx.as_mut_ptr() as *mut u8, TX_BUFS_SIZE, TX_PHYS),
            )
        };
        Nic::new(model, 0, ctl, rx, tx)
    }
}

fn fw() -> Firmware<'static> {
    Firmware::parse(FW).expect("firmware image")
}

#[test]
fn ring_indices_skip_the_next_page_entry() {
    assert_eq!(ring::next(0), 1);
    assert_eq!(ring::next(0xfd), 0xfe);
    assert_eq!(ring::next(0xfe), 0x100);
    assert_eq!(ring::next(0xfffe), 0);
    assert_eq!(ring::hw_index(0xff), 0x100);
    assert_eq!(ring::hw_index(0x1ff), 0x200);
    assert_eq!(ring::hw_index(0x105), 0x105);
    assert_eq!(ring::in_flight(0x100, 0), 255);
    assert_eq!(ring::in_flight(0x100, 0xfe), 1);
    assert_eq!(ring::in_flight(5, 5), 0);
    assert_eq!(ring::in_flight(0x0002, 0xfffe), 3);
    // Walking a whole ring visits every usable slot once.
    let mut seen = [false; 256];
    let mut i = 0u16;
    for _ in 0..ring::USABLE {
        assert!(!seen[ring::slot(i)] && ring::slot(i) < ring::USABLE);
        seen[ring::slot(i)] = true;
        i = ring::next(i);
    }
    assert_eq!(ring::slot(i), 0);
}

#[test]
fn frame_header_and_phy_resolution() {
    let h = ring::FrameHeader::parse(0, 64 << 16 | 5);
    assert!(h.is_good());
    assert_eq!(h.payload_len(), 60);
    assert!(!ring::FrameHeader::parse(1 << 17, 64 << 16).is_good());
    assert!(!ring::FrameHeader::parse(0, 4 << 16).is_good());
    assert_eq!(ring::resolve(0x0704), Some(Link { speed: 1000, full_duplex: true }));
    assert_eq!(ring::resolve(0x0500), Some(Link { speed: 100, full_duplex: true }));
    assert_eq!(ring::resolve(0x0100), Some(Link { speed: 10, full_duplex: false }));
    assert_eq!(ring::resolve(0x0000), None);
}

#[test]
fn firmware_image_is_the_5709_release() {
    let f = fw();
    assert_eq!(&f.version()[..9], b"rxp6.0.17");
    // Every processor's code starts inside its text.
    for c in &f.cpus {
        let text = c.sections[0];
        assert!(text.len > 0 && text.data.is_some());
        assert!(c.start >= text.addr && c.start < text.addr + text.len);
        for s in &c.sections {
            assert!(s.len == 0 || s.addr >= MIPS_VIEW_BASE);
            assert!(s.data.is_none_or(|d| d.len() == s.len as usize));
        }
    }
    assert!(!f.rv2p.0.is_empty() && !f.rv2p.1.is_empty());
    assert!(!f.rv2p_ax.0.is_empty() && !f.rv2p_ax.1.is_empty());
    // The receive chain's page holds 255 usable descriptors, which is
    // what RV2P processor 2's code assumes (instruction 2, low half).
    assert_eq!(u32::from_le_bytes(f.rv2p.1[20..24].try_into().unwrap()) & 0xffff, 0xff);
    // A damaged image is refused.
    let mut bad = FW.to_vec();
    bad[0] ^= 1;
    assert!(Firmware::parse(&bad).is_none());
    assert!(Firmware::parse(&FW[..100]).is_none());
}

#[test]
fn probe_reads_the_bootcode_and_the_address() {
    let mut model = Model::new();
    let mut mem = Mem::new();
    let mut nic = mem.nic(&mut model);
    let info = nic.probe().unwrap();
    assert_eq!(info.chip_id, 0x5709_2000);
    assert_eq!(info.shmem, SHMEM);
    assert_eq!(info.mac, MAC);
    assert_eq!(bootcode_version(info.bootcode), [5, 2, 8]);
    assert_eq!(info.phy_id, 0x0143_bc70);
    assert!(!info.management_fw);
}

#[test]
fn probe_refuses_other_chips_and_serdes_ports() {
    let mut model = Model::new();
    model.regs.insert(MISC_ID, 0x5708_1000);
    let mut mem = Mem::new();
    assert_eq!(mem.nic(&mut model).probe().unwrap_err(), Error::NotA5709(0x5708_1000));
    let mut model = Model::new();
    model.regs.insert(MISC_DUAL_MEDIA_CTRL, 12);
    assert_eq!(mem.nic(&mut model).probe().unwrap_err(), Error::SerDes);
    let mut model = Model::new();
    model.ind.insert(SHMEM + DEV_INFO_SIGNATURE, 0);
    assert_eq!(mem.nic(&mut model).probe().unwrap_err(), Error::NoBootcode(0));
}

fn started(model: &mut Model, mem: &mut Mem) -> Result<(), Error> {
    let f = fw();
    let mut nic = mem.nic(model);
    nic.probe()?;
    nic.start(&f)
}

#[test]
fn start_loads_every_processor_and_programs_the_rings() {
    let mut model = Model::new();
    let mut mem = Mem::new();
    started(&mut model, &mut mem).unwrap();
    let f = fw();
    // Each processor's text landed in its scratch memory, and its program
    // counter points at its entry; all run (none halted).
    for (cpu, image) in CPUS.iter().zip(f.cpus.iter()) {
        let text = image.sections[0];
        let data = text.data.unwrap();
        for i in [0usize, 1, text.len as usize / 4 - 1] {
            let at = cpu.scratch + text.addr - MIPS_VIEW_BASE + 4 * i as u32;
            assert_eq!(
                model.ind(at),
                u32::from_le_bytes(data[4 * i..4 * i + 4].try_into().unwrap()),
                "{}",
                cpu.name
            );
        }
        assert_eq!(model.ind(cpu.base + CPU_PROGRAM_COUNTER), image.start, "{}", cpu.name);
        assert_eq!(model.ind(cpu.base + CPU_MODE) & CPU_MODE_SOFT_HALT, 0, "{}", cpu.name);
    }
    // RV2P: both processors, every instruction pair, in order.
    assert_eq!(model.rv2p[0].len(), f.rv2p.0.len() / 8);
    assert_eq!(model.rv2p[1].len(), f.rv2p.1.len() / 8);
    // Bootcode handshake: three reset messages, the last acknowledged.
    assert_eq!(model.ind(SHMEM + DRV_MB) & 0xffff_0000, DRV_MSG_CODE_RESET | DRV_MSG_DATA_WAIT2);
    assert_eq!(model.ind(SHMEM + DRV_MB) & 0xffff, 7 + 3);
    assert_eq!(model.ind(SHMEM + DRV_RESET_SIGNATURE), DRV_RESET_SIGNATURE_MAGIC);
    assert_eq!(model.ind(SHMEM + DRV_ACK_CAP_MB), DRV_ACK_CAP_SIGNATURE_MAGIC | FW_CAP_KEEP_VLAN);
    // Context pages, status block, every block enabled, our address.
    assert_eq!(model.reg(HC_STATUS_ADDR_L), CTL_PHYS as u32);
    assert_eq!(model.reg(HC_STATUS_ADDR_H), (CTL_PHYS >> 32) as u32);
    assert_eq!(model.reg(MISC_ENABLE_SET_BITS), MISC_ENABLE_DEFAULT_XI);
    assert_eq!(model.reg(EMAC_MAC_MATCH0), 0x0024);
    assert_eq!(model.reg(EMAC_MAC_MATCH1), 0xe812_3456);
    assert_eq!(model.reg(EMAC_RX_MTU_SIZE), 1522);
    assert_ne!(model.reg(RPM_SORT_USER0) & RPM_SORT_USER0_ENA, 0);
    // Receive chain: 255 descriptors handed over, the ring's address in
    // the receive context; transmit context points at its ring.
    assert_eq!(model.reg(0x10000 + L2MQ_RX_HOST_BDIDX), 0x100);
    assert_eq!(model.reg(0x10000 + L2MQ_RX_HOST_BSEQ), 255 * RX_BUF as u32);
    let rx_ring = CTL_PHYS + RX_RING_OFF as u64;
    assert_eq!(model.ctx[&L2CTX_RX_NX_BDHADDR_LO], rx_ring as u32);
    assert_eq!(model.ctx[&L2CTX_RX_NX_BDHADDR_HI], (rx_ring >> 32) as u32);
    let tx_ring = CTL_PHYS + TX_RING_OFF as u64;
    assert_eq!(model.ctx[&((TX_CID << 7) + L2CTX_TX_TBDR_BHADDR_LO_XI)], tx_ring as u32);
    assert_eq!(
        model.ctx[&((TX_CID << 7) + L2CTX_TX_TYPE_XI)],
        L2CTX_TX_TYPE_TYPE_L2_XI | L2CTX_TX_TYPE_SIZE_L2_XI
    );
    // The descriptors themselves (control region words).
    let ctl = &mem.ctl;
    let d = |off: usize| (ctl[off / 8] >> (8 * (off % 8))) as u32;
    let rd = RX_RING_OFF + 3 * 16;
    assert_eq!(d(rd + 4), (RX_PHYS + 3 * RX_BUF as u64) as u32);
    assert_eq!(d(rd + 8), RX_BUF as u32);
    let last = RX_RING_OFF + 255 * 16;
    assert_eq!(d(last + 4), rx_ring as u32);
    // PHY: auto-negotiation restarted with every speed advertised.
    assert_eq!(model.phy[0] & (BMCR_ANEG | BMCR_RESTART), BMCR_ANEG | BMCR_RESTART);
    assert_eq!(model.phy[9], 0x0300);
    // Interrupts masked: the driver polls.
    assert_ne!(model.reg(PCICFG_INT_ACK_CMD) & PCICFG_INT_ACK_CMD_MASK_INT, 0);
}

#[test]
fn start_fails_cleanly_without_the_bootcode() {
    let mut model = Model::new();
    model.ack_messages = false;
    let mut mem = Mem::new();
    let err = started(&mut model, &mut mem).unwrap_err();
    assert!(matches!(err, Error::FirmwareTimeout(m) if m & DRV_MSG_DATA == DRV_MSG_DATA_WAIT1));
    assert_eq!(model.ind(SHMEM + DRV_MB) & DRV_MSG_CODE, DRV_MSG_CODE_FW_TIMEOUT);
    let mut model = Model::new();
    model.swap_ok = false;
    assert!(matches!(started(&mut model, &mut mem), Err(Error::BadSwap(_))));
}

#[test]
fn frames_go_in_and_out() {
    let mut model = Model::new();
    let mut mem = Mem::new();
    let f = fw();
    let status_rx = STATUS_OFF + STATUS_RX_CONS0;
    let status_tx = STATUS_OFF + STATUS_TX_CONS0;
    let (ctl_ptr, rx_ptr) = (mem.ctl.as_mut_ptr() as *mut u8, mem.rx.as_mut_ptr() as *mut u8);
    let mut nic = mem.nic(&mut model);
    nic.probe().unwrap();
    nic.start(&f).unwrap();
    assert!(!nic.has_frame());
    // The chip receives two frames into slots 0 and 1: a bad one, then a
    // good one of 64 bytes with CRC.
    // SAFETY: test memory owned by `mem`; the model "DMA" writes there.
    unsafe {
        let hdr = |slot: usize, status: u32, len: u32| {
            let p = rx_ptr.add(slot * RX_BUF);
            (p as *mut u32).write_volatile(status);
            (p.add(8) as *mut u32).write_volatile(len << 16);
            for i in 0..64 {
                p.add(ring::RX_DATA_OFF + i).write_volatile(i as u8 + slot as u8);
            }
        };
        hdr(0, 1 << 17, 64);
        hdr(1, 0, 64);
        (ctl_ptr.add(status_rx) as *mut u16).write_volatile(2);
    }
    assert!(nic.has_frame());
    let mut out = [0u8; 1600];
    let n = nic.take_frame(&mut out);
    assert_eq!(n, 60);
    assert_eq!(out[0], 1);
    assert_eq!(out[59], 60);
    assert!(!nic.has_frame());
    // Both buffers were given back.
    assert_eq!(nic.bus.reg(0x10000 + L2MQ_RX_HOST_BDIDX), 0x102);
    // Sending: descriptor 0 gets the (padded) frame, the mailbox moves.
    nic.send(&[0xaa; 42]).unwrap();
    let mb = 0x10000 + (TX_CID << 8);
    assert_eq!(nic.bus.reg(mb + L2MQ_TX_HOST_BIDX), 1);
    assert_eq!(nic.bus.reg(mb + L2MQ_TX_HOST_BSEQ), 60);
    // The ring fills up if the chip never consumes.
    for _ in 1..254 {
        nic.send(&[1; 100]).unwrap();
    }
    assert_eq!(nic.send(&[1; 100]), Err(Error::TxFull));
    // SAFETY: as above.
    unsafe { (ctl_ptr.add(status_tx) as *mut u16).write_volatile(16) };
    nic.send(&[1; 100]).unwrap();
    assert_eq!(nic.send(&[0; 2000]), Err(Error::TooBig));
    let d = |off: usize| (mem.ctl[off / 8] >> (8 * (off % 8))) as u32;
    assert_eq!(d(TX_RING_OFF + 4), TX_PHYS as u32);
    assert_eq!(d(TX_RING_OFF + 8), 60);
    assert_eq!(d(TX_RING_OFF + 12) & 0xffff, (TX_BD_FLAGS_START | TX_BD_FLAGS_END) as u32);
}

#[test]
fn link_changes_set_the_mac_port_mode() {
    let mut model = Model::new();
    let mut mem = Mem::new();
    let f = fw();
    let mut nic = mem.nic(&mut model);
    nic.probe().unwrap();
    nic.start(&f).unwrap();
    assert_eq!(nic.check_link(), None);
    nic.bus.set_link(Some(7));
    assert_eq!(nic.check_link(), Some(Some(Link { speed: 1000, full_duplex: true })));
    assert_eq!(
        nic.bus.reg(EMAC_MODE) & (EMAC_MODE_PORT | EMAC_MODE_HALF_DUPLEX),
        EMAC_MODE_PORT_GMII
    );
    assert_eq!(nic.check_link(), None);
    nic.bus.set_link(Some(3));
    assert_eq!(nic.check_link(), Some(Some(Link { speed: 100, full_duplex: false })));
    assert_eq!(
        nic.bus.reg(EMAC_MODE) & (EMAC_MODE_PORT | EMAC_MODE_HALF_DUPLEX),
        EMAC_MODE_PORT_MII | EMAC_MODE_HALF_DUPLEX
    );
    nic.bus.set_link(None);
    assert_eq!(nic.check_link(), Some(None));
    assert!(nic.pulse());
}
