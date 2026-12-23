# Wi-Fi protocols (provisional)

Two protocols (ADR-0097): **WIFI** between Settings and `wifid`, the Wi-Fi
service, and **CARD** between `wifid` and the driver of a Wi-Fi card.
Constants and clients (`Wifi`, `Card`) live in `libc/libfoddi/src/wifi.rs`.

- `wifid` signs in to networks (`libc/wifi`) and is the only service that
  keeps passwords.
- The driver is a radio: it scans, sends, receives, and encrypts with the
  keys it is given. It never sees a password.
- Once a network is joined, `netd` uses the card through the ordinary NIC
  messages (`net.md`) on the driver's endpoint.

As in `net.md`, each client attaches one shared buffer (64 KiB), and a
reply's label is 0 or a negative error code. **Names of networks are
personal data and passwords are secrets: neither is ever logged.**

## WIFI (Settings → wifid)

Only the shell gets this endpoint from `init`, and passes it on to Settings
only.

| Label | Name | Request | Reply |
|-------|------|---------|-------|
| 1 | `WIFI_ATTACH` | `cap` = buffer | – |
| 2 | `WIFI_STATUS` | – | a `Status` record in the buffer |
| 3 | `WIFI_SCAN` | – | – (the list is updated when the scan ends) |
| 4 | `WIFI_NETWORKS` | – | `Network` records in the buffer, the strongest first; `data[0]` their number |
| 5 | `WIFI_SAVED` | – | as above, the saved networks (without signal) |
| 6 | `WIFI_JOIN` | name and then password in the buffer, `data[0]` and `data[1]` their lengths, `data[2]` 1: save it. No password: the saved one, or an open network | at once; the result is in the status |
| 7 | `WIFI_LEAVE` | – | – (no network is joined by itself until the user picks one) |
| 8 | `WIFI_FORGET` | name in the buffer, `data[0]` its length | – |
| 9 | `WIFI_SET_ON` | `data[0]` 1: on, 0: off | – |

`wifid` wipes the password in the buffer before it replies, and the client
wipes it again.

Records:

- `Network`, 40 bytes: name length, signal in dBm (signed), channel,
  security (`foddi_wifi::ie::Security`), flags (bit 0 saved, bit 1
  connected), 3 bytes of zeros, name (32 bytes).
- `Status`, 48 bytes: card (0 none, 1 starting, 2 ready, 3 needs firmware,
  4 broken), state (0 off, 1 idle, 2 joining, 3 connected, 4 failed), why it
  failed (`foddi_wifi::station::Failure`, or 0x80: not near), flags (bit 0
  scanning, bit 1 saved networks survive a restart), 4 bytes of zeros, the
  `Network`.

## CARD (wifid → driver)

The driver tells its clients apart by badge and refuses the messages of
another client (`EPERM`): 1 `netd` (NIC messages only), 2 `wifid` (the
messages below). The stand-in card of the boot test also has 3 (the test)
and 4 (`netd`'s cable, so that the test can pull it out).

| Label | Name | Request | Reply |
|-------|------|---------|-------|
| 32 | `CARD_ATTACH` | `cap` = buffer | – |
| 33 | `CARD_EVENTS` | `cap` = notification, `data[0]` the bits to signal when `CARD_RECV` has something | – |
| 34 | `CARD_INFO` | – | `data[0]` address, `data[1]` card state |
| 35 | `CARD_SCAN` | – | – (beacons come through `CARD_RECV`, then kind 3) |
| 36 | `CARD_TUNE` | `data[0]` access point, `data[1]` channel, `data[2]` beacon interval; forgets the keys | `data[0]` bytes of rates and `data[1]` of capability elements in the buffer |
| 37 | `CARD_SEND` | `data[0]` kind (0 management, 1 management encrypted, 2 EAPOL payload), `data[1]` length, frame in the buffer | – |
| 38 | `CARD_KEY` | 16-byte AES key in the buffer, `data[0]` 0 pairwise or 1 group, `data[1]` key id, `data[2]` the last packet number already used | – (the driver wipes the buffer) |
| 39 | `CARD_RECV` | – | `data[0]` kind (0 nothing waits, 1 management, 2 EAPOL payload, 3 scan ended), `data[1]` length, `data[2]` 1 if it came encrypted, `data[3]` channel, `data[4]` signal |
| 40 | `CARD_LINK` | `data[0]` 1 joined or 0 left (the keys are forgotten), `data[1]` association id, `data[2]` a number that names the network for `netd` | – |

A frame leaves before a key installed by the next message is used. Until
`CARD_LINK` the driver passes no data frame to or from `netd`.

Labels 64 to 68 (`TEST_*`) are answered only by the stand-in card
(`userland/drivers/wifi-sim`), which no release image starts.
