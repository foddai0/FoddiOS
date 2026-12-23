# ADR-0097: Wi-Fi, and the first card (M38)

- Status: accepted (2026-12-21)

## Context

FoddiOS reaches the network only through a cable. Most laptops have no
network port, so without Wi-Fi they cannot use FoddiOS at all. Valerio asked
to start on roadmap milestone M38 now.

Wi-Fi needs three things that a wired card does not: a driver for a much
more complex card, firmware that the card's maker owns, and a sign-in
(WPA2, WPA3) that the system carries out itself.

### Which card

No maker publishes a programming manual for a current Wi-Fi card. What
exists is firmware with a licence, and drivers whose source is public.

| Family | Source that describes the interface | Firmware | Notes |
|---|---|---|---|
| Intel AX200 to AX211 | Files under "GPL-2.0 or BSD-3-Clause" | Redistributable | Found in many Intel laptops; no USB version known to us |
| MediaTek MT7921, MT7922 (also sold as AMD RZ608, RZ616) | `openwrt/mt76`: BSD-3-Clause-Clear in the headers of the files for these chips, BSD-3-Clause in `LICENSE`; the Clear variant grants no patent rights | Redistributable, `LICENCE.mediatek`, for devices with MediaTek chips | Found in laptops with AMD processors; the same chip and commands exist as USB adapters and M.2 cards |
| Realtek RTL8852 and others | "GPL-2.0 or BSD-3-Clause" | Redistributable | Several generations with different interfaces |
| Atheros AR9xxx | ISC | None needed | Up to 802.11n, only in old laptops |

## Decision

1. **The first family is MediaTek MT7921 and MT7922** (PCI 14c3:7961,
   7922, 0608, 0616). The description of its interface carries only
   permissive licences, its firmware may be downloaded or shipped, it is
   current (Wi-Fi 6, WPA3), and because the same chip exists as a USB
   adapter, a later USB driver can share almost everything. Intel comes
   next.
2. **How the public driver may be used.** As with the RAID controller
   (ADR-0037): `openwrt/mt76` at commit ddead0a7 is read as a description
   of the device. Only facts of the interface are taken (register
   addresses, the layout of descriptors and commands, the order of the
   start-up). No code, comments or structure definitions are copied or
   translated. The driver's documentation names the source, and
   `docs/THIRD_PARTY.md` credits it when the driver lands. The parts of
   Linux that are GPL (mac80211, cfg80211) are not read. mt76 is also
   shipped inside Linux; it is read only from the permissively licensed
   openwrt repository, as a source of facts, so the rule "no code from
   Linux" still holds. What the device requires at start-up is first
   written down in our own notes, and the driver is written from them.
3. **Firmware.** Never in the repository. It is downloaded from
   linux-firmware at a pinned commit, checked by size and SHA-256, and used
   unmodified, as for the NVIDIA cards (ADR-0049). A laptop without a cable
   cannot download it, so shipping the files unmodified in the ISO, with
   the licence in `NOTICES.txt`, is decided with the driver step and its
   own legal review.
4. **The sign-in is our own code**, in the crate `libc/wifi`
   (`foddi-wifi`), written from IEEE 802.11-2020 and free of I/O: frames,
   key derivation, SAE in both forms, the four-way and group handshakes,
   the state machine that joins a network. A driver gives it frames and a
   clock.
5. **What is supported**: open networks, WPA2 personal and WPA3 personal,
   with AES (CCMP). **WEP and TKIP are refused**: they are broken.
   Enterprise sign-in (802.1X), enhanced open (OWE) and hidden networks
   come later.
6. **Security rules** built into the crate:
   - the strongest sign-in both sides have is used; a network joined with
     WPA3 can be marked so that it never falls back to WPA2, and a network
     with a saved password is not joined when it is suddenly open;
   - a key in use is never installed again (the KRACK attacks);
   - what the beacon said is compared with what the access point repeats
     under the session key;
   - fragments are refused, and aggregates that look like a changed normal
     frame are dropped (the FragAttacks);
   - with WPA3, management frames are protected, and a goodbye that is not
     protected is checked with the access point before it is believed;
   - SAE is written to take the same time whatever the password is (not
     measured or audited).
7. **Passwords.** They stay in the Wi-Fi service, in memory only, so saved
   networks last until the restart. The encrypted store of `authd`
   (ADR-0096) exists now; `wifid` does not use it yet. They never go to a log, to a
   diagnosis or to an AI service. The names of networks nearby are
   personal data too (they can reveal a place): they are shown on the
   screen, and never logged or sent to an AI service.

8. **Three parts** (`docs/abi/wifi.md`): `wifid` holds the passwords and
   signs in; the driver is only a radio and gets session keys, never a
   password; `netd` uses the joined card like a wired one. Only Settings
   can talk to `wifid`.
9. **One card at a time**: the cable while it is plugged in, otherwise
   Wi-Fi. Changing network drops the connections and asks for new
   addresses.
10. **Wi-Fi counts as a public network.** Firewall rules for the local
   network let nobody in, and the home network map does not look around:
   on a café's network the other computers are strangers'. A "home network"
   switch per saved network can come later.

## Steps

1. The crate `libc/wifi` with its tests (this change).
2. The service `wifid`, saved networks, the link state in netd, Settings >
   Network, and a stand-in card and access point so that `make test` joins
   a network in QEMU (done).
3. The MT7921 driver and its firmware. **Waiting** (2026-12-22): there is
   no computer with a Wi-Fi card to test it on, so it is not started. The
   first card is chosen again if that computer has another one.
4. The check on a real computer.

## Testing

- **Host tests** (`make test-host`): the test vectors of IEEE 802.11-2020
  annex J (passphrase, PRF, CCMP, SAE by both methods), RFC 3394 and
  RFC 9380 (the SAE values were read from hostapd's unit tests, which
  attribute them to the annex); a stand-in access
  point for the failures and attacks above.
- **Interoperability** (`tools/wifi-interop/run.sh`, by hand): a Linux
  virtual machine with simulated radios runs hostapd, and `libc/wifi` joins
  it: open, WPA2, WPA2 with SHA-256 and protected management frames, WPA3
  by both methods, with and without anti-clogging tokens, mixed networks,
  wrong passwords, group key renewal. 11 of 11 pass (2026-12-22).
- **No passwords in the repository**: every test makes its own up when it
  runs. The only key-like values are the published test vectors.
- **In QEMU** (`make test-wifi`, both firmwares): a stand-in card with
  three access points, carried by the emulated wired card. `wifi-check`
  joins the open, WPA2 and WPA3 networks and opens a page over each, tries
  wrong passwords, a lost connection, another saved network and the cable
  in and out, and that the home network map forgets the wired devices on
  Wi-Fi; then Settings is used by hand. The log must show no network
  name and no password. Its password is made up at each start.
- **A real card**: QEMU has no model of any Wi-Fi card, so the driver
  itself can only be checked on hardware. Until then it is described as
  not tried on real hardware.

## Consequences

- FoddiOS has no Wi-Fi until step 3 has been checked on a real computer;
  the website and the README must not say otherwise.
- The code is new and unaudited, like the rest of FoddiOS's cryptography.
