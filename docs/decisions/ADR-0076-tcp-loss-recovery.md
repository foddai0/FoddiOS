# ADR-0076: TCP loss recovery in netd

- Status: accepted (2026-12-18; backlog item NET2, first step)

## Context
netd's TCP (ADR-0007) accepted data only in order and recovered from a lost segment only by its retransmission timer, with a fixed starting timeout of 500 ms. On the real internet, where a small share of segments is lost or reordered, this meant:
- every early segment was thrown away, so the peer had to send it again;
- every loss of our own data waited for a timer;
- an acknowledgement for data sent before a resend was refused as "not sent yet".
A segment that partly overlapped data we already had was dropped whole.

## Decision
These rules come from RFC 9293, RFC 6298 and RFC 5681.
- **Early segments are kept in the receive ring.** A segment past the next expected byte, but inside the window, is written into the ring at its own place. Its range is recorded as an "island", up to four per connection; touching and overlapping islands are joined. When the gap is filled, `rcv_nxt` jumps over every island it reaches. This needs no extra memory, because the window already reserves that part of the ring. A range that finds no free island slot is forgotten, and the peer sends it again. Each early segment is acknowledged at once, so the peer gets the duplicate acknowledgements it needs for its own fast retransmit.
- **Old bytes are trimmed.** For a segment that starts before `rcv_nxt`, only its new part is taken.
- **Measured timeout (RFC 6298).** One segment of new data at a time is timed. A resent segment is never timed (Karn's rule), and a resend cancels the measurement. `SRTT` and `RTTVAR` are kept in ms. The timeout is `SRTT + max(10 ms, 4·RTTVAR)`, clamped to 200 ms to 8 s. It starts at 500 ms before the first sample: RFC 6298 asks for 1 s, but a local network answers far sooner, and the timer adapts after one sample. The 200 ms floor is also below RFC 6298's recommended 1 s minimum (2.4), for the same reason. It doubles at each timeout, as before.
- **Fast retransmit (RFC 5681, 3.2).** Three duplicate acknowledgements resend from the oldest unacknowledged byte, without waiting for the timer. A duplicate here is an acknowledgement with no data and no SYN or FIN, with the same window, while data is in flight. The resend is go-back-N, as for the timer: netd has no selective acknowledgements (SACK) yet.
- **`snd_max`.** Acknowledgements are accepted up to the highest sequence number ever sent, not just up to `snd_nxt`. After a go-back resend the peer often acknowledges data beyond it. A FIN that is acknowledged after a resend cleared `fin_sent` still completes the close.
- **No congestion window yet.** netd still sends whatever the peer's window allows, capped at eight segments. Slow start and congestion avoidance (RFC 5681, 3.1), SACK (RFC 2018), window scaling and keep-alive stay in NET2's remaining steps.

## Test
- The network boot test runs a loss test. Only on the `nettest` image, init sets bit 0 of netd's start argument.
- In that test netd drops data segments of connections to the host's bulk server: port 8098 in `tools/nethelper.py`. It drops one in 1000 that arrive and one in 50 that leave.
- Arriving losses are kept rarer because QEMU's user network (libslirp) is the sender on that side. In our test runs it usually recovered from a lost segment only after its retransmission timer (about 1 s), not by fast retransmit, with only a few segments in flight after the gap.
- `net-check` downloads 20,000,000 bytes and uploads 4,000,000 bytes, and every byte is checked against a pattern with a period of 1 MiB. This takes about 10 s and 1.5 s under TCG.

## Consequences
- Downloads over a lossy link no longer repeat every segment after a gap, and our own uploads recover within a round trip instead of a timeout.
- The loss test only exists in the test image. It is a start argument from init, not a setting.
