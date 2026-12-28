# ADR-0076: TCP loss recovery in netd

- Status: accepted (2026-12-18; backlog item NET2, first step; step 2 on 2026-12-19, step 3 on 2026-12-27, step 4 and step 5 on 2026-12-28)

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
- **No congestion window yet** (in step 1). netd sent whatever the peer's window allowed, capped at eight segments. Step 2 below adds it. SACK (RFC 2018), window scaling and keep-alive stay in NET2's remaining steps.

## Step 2: congestion control (2026-12-19)
These rules come from RFC 5681.
- **Congestion window.** Each connection keeps `cwnd` and `ssthresh` in bytes. Data in flight is limited by the smallest of the peer's window, `cwnd` (at least one segment) and eight segments (the send buffer's share, as before).
- **Initial window (3.1).** When the connection opens, `cwnd` is two, three or four segments by segment size (RFC 5681 3.1); `ssthresh` starts arbitrarily high.
- **Growth (3.1).** For each acknowledgement of new data, `cwnd` grows by the bytes acknowledged, at most one segment, while it is below `ssthresh` (slow start, equation 2), and by `SMSS·SMSS/cwnd`, at least one byte, above it (congestion avoidance, equation 3: about one segment per round trip).
- **Fast retransmit (3.2).** `ssthresh` becomes half of the data in flight (counted up to `snd_max`), at least two segments, and `cwnd` becomes `ssthresh`. There is no fast recovery with window inflation: the resend is still go-back-N, so all the missing data goes out again inside the new window.
- **Timeout (3.1).** `cwnd` becomes one segment. `ssthresh` becomes half of the data in flight (at least two segments) only at the first timeout of a segment, not again when the same segment times out once more.
- **Restart after idle (4.1).** When nothing is in flight and nothing was sent for longer than the retransmission timeout, `cwnd` goes back to at most the initial window.
- **Test.** The loss test prints the first cut of a congestion window and, when an uploading connection with at least 1,000,000 acknowledged bytes ends, how often its window was cut by fast retransmit and by timeout and its peak. The network boot test expects both lines for the 4,000,000-byte upload, which still arrives intact.

## Step 3: keep-alive (2026-12-27)
- **Off unless asked (RFC 1122 4.2.3.6).** A program turns keep-alive on or off per connection with `TCP_KEEPALIVE` (`Net::tcp_keepalive`); the RFC wants it off by default and a probe never sooner than after two hours of silence.
- **Times.** After 2 hours without a segment from the peer, and only when nothing waits to be sent or acknowledged (retransmission covers that case), netd sends a probe: an acknowledgement with no data and the sequence number one below the oldest unacknowledged byte. A live peer sees an old segment and acknowledges it. Then one probe every 75 s; after 9 unanswered probes the connection ends with `ETIMEDOUT`. Any segment from the peer resets the count.
- **Answering the peer's probes.** netd now acknowledges a segment without data whose sequence number is below the next expected one (RFC 9293 3.10.7.4), so a peer's keep-alive probe gets its answer. Before, such a segment was dropped in silence, and a peer with keep-alive could end a healthy idle connection.
- **Test.** In the `nettest` boot only, connections to port 8099 of the host helper probe after 1 s and then every second. `net-check` opens one to the helper's quiet server, turns keep-alive on, waits 3.5 s and sends a line; the server answers PONG. The boot test expects netd's report that a probe was answered and the PONG. The ending after unanswered probes is not tested in a boot: QEMU's user network always answers.
- SACK and window scaling stay for later: with a 16 KiB receive buffer the window fits 16 bits, so scaling only pays once the buffers grow.

## Step 4: a larger receive window (2026-12-28)
- **Receive ring of 128 KiB** per connection instead of 16 KiB (32 connections, 4 MiB of zero-filled statics in netd). A peer may now have up to 128 KiB in flight towards us, so a download is no longer held to 16 KiB per round trip.
- **Window scaling (RFC 7323 2).** Every SYN netd sends to open a connection carries the window scale option with shift 2; a SYN-ACK carries it only when the peer's SYN did. Scaling is on only when both SYNs carried it: then the window field of every later segment counts 4-byte units each way (the peer's shift for what it sends, capped at 14). The window of a SYN is never scaled. Without the option the window field stays at most 65,535 bytes, which still lets four times more data in flight than before.
- The send side is unchanged: a 16 KiB send buffer and at most eight segments in flight.
- **Test.** `net-check` sends 1,000,000 bytes of the bulk pattern to itself over 127.0.0.1 (netd on both ends, so both SYNs offer the option) and checks every byte; the network boot expects netd's report that a connection agreed on scaling (shift 2 each way, 128 KiB buffer). The 20 MB download and the loss test run with the larger window too.

## Step 5: a larger send side (2026-12-28)
- **Send ring of 64 KiB** per connection instead of a 16 KiB linear buffer (2 MiB of zero-filled statics in netd). The buffer is now a ring like the receive side: an acknowledgement moves its start instead of copying the rest of the buffer down, so a full buffer no longer costs a 64 KiB copy per acknowledgement.
- **In flight up to the whole ring.** The fixed limit of eight segments is gone: what may be in flight is the smallest of the peer's (scaled) window, the congestion window and the 64 KiB ring. Congestion control (step 2) still starts every connection at the initial window and grows it by slow start, so a lossy path is not flooded.
- **Test.** In the network boot netd reports once when a connection has more than 16 KiB in flight, which the old buffer made impossible; the loopback transfer of step 4 reaches it. The 4 MB upload of the loss test runs with the larger flight too and must still arrive intact.
- SACK stays for later.

## Test
- The network boot test runs a loss test. Only on the `nettest` image, init sets bit 0 of netd's start argument.
- In that test netd drops data segments of connections to the host's bulk server: port 8098 in `tools/nethelper.py`. It drops one in 1000 that arrive and one in 50 that leave.
- Arriving losses are kept rarer because QEMU's user network (libslirp) is the sender on that side. In our test runs it usually recovered from a lost segment only after its retransmission timer (about 1 s), not by fast retransmit, with only a few segments in flight after the gap.
- `net-check` downloads 20,000,000 bytes and uploads 4,000,000 bytes, and every byte is checked against a pattern with a period of 1 MiB. This takes about 10 s and 1.5 s under TCG.

## Consequences
- Downloads over a lossy link no longer repeat every segment after a gap, and our own uploads recover within a round trip instead of a timeout.
- The loss test only exists in the test image. It is a start argument from init, not a setting.
