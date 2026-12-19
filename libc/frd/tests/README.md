# Test vectors

`text.bin` is text made up for these tests. `dynamic.bin` and `stored.bin`
are that text packed by zlib (raw DEFLATE, a sync flush at the end) at
level 9 and at level 0: pieces from another implementation for our
decompressor to read (`src/flate.rs`). They hold no code.

Made with Python's `zlib` module: `c = zlib.compressobj(level,
zlib.DEFLATED, -15); c.compress(text) + c.flush(zlib.Z_SYNC_FLUSH)` with
level 9 and 0. The files are data produced by zlib, not part of it; no
zlib code is in this repository.
