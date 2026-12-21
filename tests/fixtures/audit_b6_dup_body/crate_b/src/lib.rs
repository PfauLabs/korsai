pub struct Beta {
    bias: u32,
}

impl Beta {
    pub fn new(bias: u32) -> Self {
        Self { bias }
    }

    pub fn compute(&self, xs: &[u32]) -> u32 {
        let mut total = 0;
        for &x in xs {
            if x > 10 {
                total += x * 2 + 1;
            } else {
                total += x + 3;
            }
        }
        total
    }

    pub fn with_self(&self, xs: &[u32]) -> u32 {
        let mut total = self.bias;
        for &x in xs {
            if x > 10 {
                total += x * 2 + 1;
            } else {
                total += x + 3;
            }
        }
        total
    }

    pub fn mismatch(&mut self, xs: &[u32]) -> u32 {
        let mut acc = 1u32;
        let mut i = 0;
        while i < xs.len() {
            let v = xs[i];
            acc = acc.wrapping_mul(v.wrapping_add(1)) ^ v;
            i += 1;
        }
        acc
    }
}
