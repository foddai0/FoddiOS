//! Times the row-times-vector products of every weight format on random
//! data, fused kernels against the plain version: `cargo run --release
//! --example bench` (BENCH_LEVEL, BENCH_TY, BENCH_FN and BENCH_REPS narrow it down).
use foddi_llm::kernels::Level;
use foddi_llm::quant::{QVec, Type, dot_row, dot_row_ref};
use std::time::Instant;

fn main() {
    // BENCH_LEVEL=sse2 or ssse3: as on an older processor.
    let level = foddi_llm::kernels::limit(match std::env::var("BENCH_LEVEL").as_deref() {
        Ok("sse2") => Level::Sse2,
        Ok("ssse3") => Level::Ssse3,
        _ => Level::Avx2,
    });
    println!("kernels: {}", level.name());
    let mut seed = 0x9e3779b97f4a7c15u64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for (ty, cols) in [
        (Type::Q8_0, 896),
        (Type::Q5_0, 896),
        (Type::Q4_0, 896),
        (Type::Q4K, 4864),
        (Type::Q5K, 4864),
        (Type::Q6K, 4864),
    ] {
        if std::env::var("BENCH_TY").is_ok_and(|only| format!("{ty:?}") != only) {
            continue;
        }
        let rows = 2048;
        let rb = ty.row_bytes(cols);
        let mut m: Vec<u8> = (0..rows * rb).map(|_| (rnd() >> 24) as u8).collect();
        // Keep the f16 scales small and finite.
        let bb = ty.block_bytes();
        for blk in m.chunks_exact_mut(bb) {
            match ty {
                Type::Q6K => {
                    blk[208] = 0x00;
                    blk[209] = 0x3c;
                }
                _ => {
                    blk[0] = 0x00;
                    blk[1] = 0x3c;
                    if matches!(ty, Type::Q4K | Type::Q5K) {
                        blk[2] = 0;
                        blk[3] = 0x3c;
                    }
                }
            }
        }
        let x: Vec<f32> = (0..cols).map(|_| (rnd() >> 40) as f32 / 16777216.0 - 0.5).collect();
        let mut xq = QVec::new(cols);
        xq.set(&x);
        let which = std::env::var("BENCH_FN").unwrap_or_default();
        for (name, f) in [("fused", dot_row as fn(Type, &[u8], &QVec) -> f32), ("ref", dot_row_ref)]
        {
            if !which.is_empty() && which != name {
                continue;
            }
            let t = Instant::now();
            let mut s = 0.0;
            let reps: usize =
                std::env::var("BENCH_REPS").ok().and_then(|r| r.parse().ok()).unwrap_or(20);
            for _ in 0..reps {
                for r in 0..rows {
                    s += f(ty, &m[r * rb..(r + 1) * rb], &xq);
                }
            }
            let ns = t.elapsed().as_nanos() as f64;
            let gmac = (reps * rows * cols) as f64 / ns;
            println!("{ty:?} {name}: {:.2} G multiply-adds per second ({s:.1})", gmac);
        }
    }
}
