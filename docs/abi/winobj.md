# winobj: named objects of the Windows subsystem

`winobj` keeps the events, mutexes, semaphores and file mappings that
Windows programs create with a name, so that every winrun process finds
the same object (single-instance programs, programs that share memory).
Objects without a name never reach it. Constants are in
`libfoddi::winobj`.

A client gets the server from vfs: `VFS_LOOKUP` of the name `winobj`
answers a capability with a badge of its own, as for a mount, but
`VFS_LIST` does not show it. The client then attaches a buffer of at
least 4 KiB (`ATTACH`, `cap` the memory object) for names and lists of
ids. Failures put `-errno` in the reply label.

| Label | Request | Reply |
|-------|---------|-------|
| 1 `ATTACH` | `cap`: the buffer's memory object | – |
| 2 `CREATE` | name in the buffer (`data[1]` bytes of UTF-8, at most 512), `data[0]` kind (1 event, 2 mutex, 3 semaphore, 4 mapping), `data[2..5]` the new object's state: event `manual`, `set`; mutex the owner thread (0: free); semaphore `count`, `max`; mapping its size, with `cap` its memory object | `data[0]` object id, `data[1]` 1 when it existed (the state arguments are ignored then), `data[2]` a mapping's size, `cap` its memory object when it existed; `EBADF` when the name belongs to another kind |
| 3 `OPEN` | `data[0]` kind, name as for `CREATE` | as `CREATE`; `ENOENT` when there is none |
| 4 `CLOSE` | `data[0]` id | – |
| 5 `TRY_WAIT` | `data[0]` thread id, `data[1]` 1 for all or nothing, `data[2]` count (at most 64), the ids in the buffer (u64, little-endian) | `data[0]` the index taken (0 for all) or `u64::MAX` when nothing could be taken, `data[1]` 1 when that was an abandoned mutex |
| 6 `SET_EVENT` | `data[0]` id, `data[1]` 1 set, 0 reset | – |
| 7 `RELEASE_MUTEX` | `data[0]` id, `data[1]` thread id | – (`EPERM` when that thread does not hold it) |
| 8 `RELEASE_SEMAPHORE` | `data[0]` id, `data[1]` count to add | `data[0]` the count before (`EOVERFLOW` past the maximum) |
| 9 `THREAD_END` | `data[0]` thread id | – (the mutexes it holds are abandoned) |
| 10 `DETACH` | – | – (the client's references go, its mutexes are abandoned, its buffer slot is freed) |

Names are compared exactly (Windows object names are case-sensitive);
winrun removes a `Local\` or `Global\` prefix first, as FoddiOS has one
session. Mutex owners are (badge, thread id), so threads of different
processes never mix. An object is removed when no client holds a
reference; a mapping's memory object is closed then. Waiting does not
block in the server: winrun tries with `TRY_WAIT` and sleeps 1 to 16 ms
between tries, which lets one wait mix named objects with the unnamed ones
of its own process. Clients that end without `DETACH` (a crash) keep their
references until the server restarts.
