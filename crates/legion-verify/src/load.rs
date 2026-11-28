//! A CPU load heavy enough to reach the package power ceiling.
//!
//! AVX2 with FMA is used when the CPU has it, because scalar code can leave a
//! modern part well under its limit and then a test proves nothing. The
//! portable path exists so this still works elsewhere.

use std::hint::black_box;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn burn_avx2(stop: &AtomicBool) {
    use std::arch::x86_64::*;
    let a = _mm256_set1_pd(1.000_000_1);
    let b = _mm256_set1_pd(0.999_999_9);
    let mut c0 = a;
    let mut c1 = b;
    let mut c2 = a;
    let mut c3 = b;
    while !stop.load(Ordering::Relaxed) {
        for _ in 0..100_000 {
            c0 = _mm256_fmadd_pd(c0, b, a);
            c1 = _mm256_fmadd_pd(c1, a, b);
            c2 = _mm256_fmadd_pd(c2, b, a);
            c3 = _mm256_fmadd_pd(c3, a, b);
        }
        black_box((c0, c1, c2, c3));
    }
}

fn burn_portable(stop: &AtomicBool) {
    let mut v = [1.000_000_1f64; 8];
    while !stop.load(Ordering::Relaxed) {
        for _ in 0..100_000 {
            for x in v.iter_mut() {
                *x = *x * 0.999_999_9 + 1.0e-12;
            }
        }
        black_box(&v);
    }
}

fn burn(stop: &AtomicBool) {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            // Safety: the features were just checked at runtime.
            unsafe { burn_avx2(stop) };
            return;
        }
    }
    burn_portable(stop);
}

/// Which instruction mix the load ended up using, for the report.
pub fn kind() -> &'static str {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            return "AVX2+FMA";
        }
    }
    "scalar"
}

/// A running load that stops when dropped.
pub struct Load {
    stop: Arc<AtomicBool>,
    handles: Vec<JoinHandle<()>>,
}

impl Load {
    pub fn start(threads: usize) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let handles = (0..threads)
            .map(|_| {
                let stop = Arc::clone(&stop);
                thread::spawn(move || burn(&stop))
            })
            .collect();
        Load { stop, handles }
    }
}

impl Drop for Load {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}
