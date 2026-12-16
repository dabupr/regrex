use regrex_core::enumerate::{enumerate, Grammar};
use regrex_core::expr::{BinaryOp, UnaryOp};
use std::hash::{Hash, Hasher};
fn main() {
    let n_vars: usize = std::env::args().nth(1).map_or(6, |s| s.parse().unwrap());
    let g = Grammar {
        n_vars,
        unary: UnaryOp::ALL.to_vec(),
        binary: BinaryOp::ALL.to_vec(),
        max_size: 5,
        max_params: 1,
        max_expressions: 500_000,
        var_dims: None,
    };
    let mut seed = 12345u64;
    let mut rnd = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((seed >> 11) as f64) / ((1u64 << 53) as f64)
    };
    let sample: Vec<Vec<f64>> = (0..n_vars)
        .map(|_| (0..16).map(|_| 0.5 + 3.0 * rnd()).collect())
        .collect();
    let t = std::time::Instant::now();
    let mut out = Vec::new();
    for _ in 0..10 {
        out = enumerate(&g, &sample);
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for e in &out {
        e.to_string().hash(&mut h);
    }
    println!(
        "n={} hash={:x} ms/call={:.1}",
        out.len(),
        h.finish(),
        t.elapsed().as_secs_f64() * 100.0
    );
}
