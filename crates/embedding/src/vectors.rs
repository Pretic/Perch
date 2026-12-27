//! Disk format v1: first 256 coordinates of a Qwen3 MRL embedding,
//! renormalized and quantized to signed, symmetric i8. Cosine similarity
//! cancels the individual scale factors, so no side table is needed.
use anyhow::{ensure, Result};
use std::{
    cmp::Ordering,
    collections::{BTreeSet, HashMap},
};

const D: usize = 256;

pub fn pack(v: &[f32]) -> Result<Vec<u8>> {
    ensure!(v.len() >= D, "向量维数不足");
    let input = &v[..D];
    let norm = input.iter().map(|x| x * x).sum::<f32>().sqrt();
    ensure!(norm.is_finite() && norm > 1e-12, "向量数值无效");
    let peak = input.iter().fold(0f32, |m, x| m.max(x.abs())) / norm;
    let scale = 127.0 / peak;
    Ok(input
        .iter()
        .map(|x| ((x / norm * scale).round().clamp(-127., 127.) as i8) as u8)
        .collect())
}

type Kernel = unsafe fn(&[i16; D], &[u8; D]) -> (i32, i32);

fn scalar(q: &[i16; D], d: &[u8; D]) -> (i32, i32) {
    let (mut dot, mut sum) = (0i32, 0i32);
    for i in 0..D {
        let x = d[i] as i8 as i32;
        dot += q[i] as i32 * x;
        sum += x * x;
    }
    (dot, sum)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn avx2(q: &[i16; D], d: &[u8; D]) -> (i32, i32) {
    use std::arch::x86_64::*;
    let mut dot = _mm256_setzero_si256();
    let mut norm = _mm256_setzero_si256();
    // Each iteration reads 16 i8s and 16 i16s. The largest possible
    // sum, 256*128*128, fits in i32. Unaligned SQLite BLOBs are valid.
    for i in (0..D).step_by(16) {
        let x = unsafe { _mm256_cvtepi8_epi16(_mm_loadu_si128(d.as_ptr().add(i).cast())) };
        let y = unsafe { _mm256_loadu_si256(q.as_ptr().add(i).cast()) };
        dot = _mm256_add_epi32(dot, _mm256_madd_epi16(x, y));
        norm = _mm256_add_epi32(norm, _mm256_madd_epi16(x, x));
    }
    let mut a = [0i32; 8];
    let mut b = [0i32; 8];
    unsafe {
        _mm256_storeu_si256(a.as_mut_ptr().cast(), dot);
        _mm256_storeu_si256(b.as_mut_ptr().cast(), norm);
    }
    (a.iter().sum(), b.iter().sum())
}
// Eight signed bytes per load. Widen before multiplying; all 256 products
// fit in signed 32-bit accumulators even for the most negative input.
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn neon(q: &[i16; D], d: &[u8; D]) -> (i32, i32) {
    use std::arch::aarch64::*;
    const {
        assert!(D % 8 == 0);
    }
    let mut dot = vdupq_n_s32(0);
    let mut norm = vdupq_n_s32(0);
    for i in (0..D).step_by(8) {
        // SAFETY: fixed-size arrays and a stride of eight guarantee full lanes.
        let x = vmovl_s8(unsafe { vld1_s8(d.as_ptr().add(i).cast()) });
        let y = unsafe { vld1q_s16(q.as_ptr().add(i)) };
        dot = vmlal_s16(dot, vget_low_s16(x), vget_low_s16(y));
        dot = vmlal_s16(dot, vget_high_s16(x), vget_high_s16(y));
        norm = vmlal_s16(norm, vget_low_s16(x), vget_low_s16(x));
        norm = vmlal_s16(norm, vget_high_s16(x), vget_high_s16(x));
    }
    (vaddvq_s32(dot), vaddvq_s32(norm))
}
fn kernel() -> Kernel {
    #[cfg(target_arch = "aarch64")]
    if std::arch::is_aarch64_feature_detected!("neon") {
        return neon;
    }
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") {
        return avx2;
    }
    scalar
}

#[derive(Clone, Copy, Debug)]
struct Hit {
    score: f32,
    doc: i64,
    chunk: i64,
}
impl Ord for Hit {
    fn cmp(&self, b: &Self) -> Ordering {
        self.score
            .total_cmp(&b.score)
            .then_with(|| b.doc.cmp(&self.doc))
            .then_with(|| b.chunk.cmp(&self.chunk))
    }
}
impl PartialOrd for Hit {
    fn partial_cmp(&self, b: &Self) -> Option<Ordering> {
        Some(self.cmp(b))
    }
}
impl PartialEq for Hit {
    fn eq(&self, b: &Self) -> bool {
        self.cmp(b) == Ordering::Equal
    }
}
impl Eq for Hit {}

/// Both collections contain only the current best `limit` files.
/// Arbitrary chunk order is fine. An evicted document can return
/// if one of its later chunks beats the current cutoff.
pub struct Top {
    query: [i16; D],
    inv_len: f32,
    score_fn: Kernel,
    limit: usize,
    files: HashMap<i64, Hit>,
    ranked: BTreeSet<Hit>,
    cutoff: Option<Hit>,
}

impl Top {
    pub fn new(q: &[f32], limit: usize) -> Result<Self> {
        let packed = pack(q)?;
        let query = std::array::from_fn(|i| packed[i] as i8 as i16);
        let norm = query.iter().map(|v| i32::from(*v).pow(2)).sum::<i32>();
        Ok(Self {
            query,
            inv_len: 1.0 / (norm as f32).sqrt(),
            score_fn: kernel(),
            limit,
            files: HashMap::new(),
            ranked: BTreeSet::new(),
            cutoff: None,
        })
    }

    #[inline]
    fn score(&self, packed: &[u8]) -> Option<f32> {
        if self.limit == 0 {
            return None;
        }
        let d = <&[u8; D]>::try_from(packed).ok()?;
        // SAFETY: runtime dispatch checks CPU features and the array
        // conversion guarantees the full input width on every platform.
        let (dot, norm) = unsafe { (self.score_fn)(&self.query, d) };
        (norm != 0).then(|| (dot as f32 * self.inv_len / (norm as f32).sqrt()).clamp(-1., 1.))
    }

    pub fn push(&mut self, doc: i64, chunk: i64, packed: &[u8]) {
        if let Some(score) = self.score(packed) {
            self.offer(doc, chunk, score);
        }
    }

    /// For a database scan, delay fetching the row keys and looking up
    /// duplicate groups until the score can enter the current top K.
    /// Equal scores still need both keys for deterministic tie-breaking.
    #[inline]
    pub fn push_lazy<E>(
        &mut self,
        packed: &[u8],
        ids: impl FnOnce() -> Result<(i64, i64), E>,
    ) -> Result<(), E> {
        if let Some(score) = self.score(packed) {
            if self.cutoff.is_none_or(|floor| score >= floor.score) {
                let (doc, chunk) = ids()?;
                self.offer(doc, chunk, score);
            }
        }
        Ok(())
    }

    fn offer(&mut self, doc: i64, chunk: i64, score: f32) {
        let hit = Hit { score, doc, chunk };
        if self.cutoff.is_some_and(|worst| hit <= worst) {
            return;
        }
        if let Some(old) = self.files.get(&doc) {
            if *old >= hit {
                return;
            }
            self.ranked.remove(old);
        } else if let Some(worst) = self.cutoff {
            self.files.remove(&worst.doc);
            self.ranked.remove(&worst);
        }
        self.files.insert(doc, hit);
        self.ranked.insert(hit);
        if self.ranked.len() == self.limit {
            self.cutoff = self.ranked.first().copied()
        }
    }

    pub fn finish(self) -> Vec<(i64, i64, f32)> {
        self.ranked
            .into_iter()
            .rev()
            .map(|h| (h.doc, h.chunk, h.score))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn unit(k: usize, x: f32) -> Vec<f32> {
        let mut v = vec![0.; 1024];
        v[k] = x;
        v
    }

    #[test]
    fn rejects_invalid_coordinates_and_deduplicates_after_eviction() {
        let x = unit(0, 1.);
        let y = unit(1, 1.);
        let z = unit(0, -1.);
        let mut xy = x.clone();
        xy[1] = 1.;
        assert!(
            pack(&[]).is_err() && pack(&unit(0, 0.)).is_err() && pack(&unit(0, f32::NAN)).is_err()
        );
        let mut t = Top::new(&x, 2).unwrap();
        t.push(4, 7, &[0; D]);
        t.push(4, 9, &[12; D - 1]);
        t.push(1, 1, &pack(&z).unwrap());
        t.push(2, 2, &pack(&y).unwrap());
        t.push(3, 3, &pack(&xy).unwrap());
        t.push(1, 4, &pack(&x).unwrap());
        t.push(1, 5, &pack(&x).unwrap());
        t.push(1, 6, &pack(&y).unwrap());
        let a = t.finish();
        assert_eq!(a.len(), 2);
        assert_eq!((a[0].0, a[0].1, a[1].0, a[1].1), (1, 4, 3, 3));
        assert!((a[1].2 - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5);
    }

    #[test]
    fn lazy_keys_skip_losers_but_keep_equal_scores_and_evicted_groups() {
        let q = unit(0, 1.);
        let mut a = Top::new(&q, 7).unwrap();
        let mut b = Top::new(&q, 7).unwrap();
        let mut calls = 0;
        for i in (0..10000i64).rev() {
            let doc = (i * 23) % 277;
            let mut packed = [0u8; D];
            packed[0] = (i % 255) as u8;
            packed[1] = ((i % 13) * 17) as u8;
            a.push(doc, i, &packed);
            b.push_lazy(&packed, || {
                calls += 1;
                Ok::<_, ()>((doc, i))
            })
            .unwrap();
        }
        assert!(calls < 1000);
        assert_eq!(a.finish(), b.finish());
        let mut ties = Top::new(&q, 1).unwrap();
        let v = pack(&q).unwrap();
        for i in (1..100).rev() {
            ties.push_lazy(&v, || Ok::<_, ()>((i / 3, i))).unwrap();
        }
        let winner = ties.finish()[0];
        assert_eq!((winner.0, winner.1), (0, 1));
    }

    #[test]
    fn simd_matches_scalar_for_signed_coordinates() {
        let q = std::array::from_fn(|i| i as i8 as i16);
        for k in 0..256 {
            let d = std::array::from_fn(|i| (i * 17 + k) as u8);
            assert_eq!(unsafe { kernel()(&q, &d) }, scalar(&q, &d));
        }
    }
}
