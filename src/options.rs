#![allow(unused_variables, dead_code, non_snake_case, non_camel_case_types)]

pub const MB_F_PAF: u64 = 0x1;
pub const MB_F_NO_UNMAP: u64 = 0x2;
pub const MB_F_COPY_COMMENT: u64 = 0x4;
pub const MB_F_PE: u64 = 0x8;
pub const MB_F_LONG: u64 = 0x10;
pub const MB_F_EQX: u64 = 0x20;
pub const MB_F_NO_KALLOC: u64 = 0x40;
pub const MB_F_NO_ALN: u64 = 0x80;
pub const MB_F_PE_PREDEF: u64 = 0x100;
pub const MB_F_WRITE_DS: u64 = 0x200;
pub const MB_F_WRITE_CS: u64 = 0x400;
pub const MB_F_WRITE_MD: u64 = 0x800;
pub const MB_F_2ND_SEQ: u64 = 0x1000;
pub const MB_F_SUPP_SOFT: u64 = 0x2000;
pub const MB_F_ADAP: u64 = 0x4000;
pub const MB_F_PRIMARY5: u64 = 0x8000;
pub const MB_F_NO_PAIRING: u64 = 0x10000;
pub const MB_F_METH: u64 = 0x20000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct mb_opt_t {
    pub flag: u64,
    pub min_len: i32,
    pub max_sub_occ: i32,
    pub max_occ: i32,
    pub bw: i32,
    pub bw_long: i32,
    pub max_gap: i32,
    pub max_sr_len: i32,
    pub max_chain_skip: i32,
    pub max_chain_iter: i32,
    pub min_chain_score: i32,
    pub chain_gap_scale: f32,
    pub mask_level: f32,
    pub mask_len: i32,
    pub pri_ratio: f32,
    pub best_n: i32,
    pub a: i32,
    pub b: i32,
    pub b_ts: i32,
    pub b_ambi: i32,
    pub q: i32,
    pub q2: i32,
    pub e: i32,
    pub e2: i32,
    pub end_bonus: i32,
    pub min_dp_max: i32,
    pub zdrop: i32,
    pub zdrop_inv: i32,
    pub min_ksw_len: i32,
    pub max_pe_ins: i32,
    pub max_rescue: i32,
    pub pen_unpair: i32,
    pub pe_avg: i32,
    pub pe_std: i32,
    pub pe_lo: i32,
    pub pe_hi: i32,
    pub sb_len: i32,
    pub sb_seq: i32,
    pub n_thread: i32,
    pub out_n: i32,
    pub out_s: f32,
    pub seed: i32,
    pub xa_max: i32,
    pub mb_size: i64,
    pub max_mb_size: i64,
    pub max_sw_mat: i64,
    pub cap_kalloc: i64,
}

impl mb_opt_t {
    pub(crate) fn validate_mapping_options(&self) -> std::io::Result<()> {
        let message = if !(1..=i32::MAX / 2).contains(&self.min_len) {
            "invalid minimum seed length"
        } else if self.max_occ < 0 || self.max_sub_occ < 0 {
            "seed occurrence limits must be nonnegative"
        } else if self.max_gap < 0 || self.bw < 0 || self.bw_long < 0 {
            "gap size and bandwidths must be nonnegative"
        } else if !(1..=i8::MAX as i32).contains(&self.a) {
            "match score must be between 1 and 127"
        } else if self.flag & MB_F_NO_ALN == 0
            && (!(1..=i8::MAX as i32).contains(&self.e) || !(1..=i8::MAX as i32).contains(&self.e2))
        {
            "gap extension penalties must be between 1 and 127"
        } else if self.flag & MB_F_NO_ALN == 0
            && [self.b, self.b_ts, self.b_ambi, self.q, self.q2]
                .iter()
                .any(|penalty| !(0..=i8::MAX as i32).contains(penalty))
        {
            "mismatch and gap opening penalties must be between 0 and 127"
        } else if self.flag & MB_F_NO_ALN == 0
            && self.b.max(self.b_ts).max(self.b_ambi) > 2 * (self.q + self.e).min(self.q2 + self.e2)
        {
            // ksw_extz2/ksw_extd2 refuse to align (no CIGAR, score
            // KSW_NEG_INF) when -min(mat) > 2*(q+e) of the cheaper gap pair.
            "mismatch penalties must be at most twice the smaller one-base gap penalty"
        } else if self.flag & MB_F_NO_ALN == 0 && self.a + 2 * (self.q + self.e) > i8::MAX as i32 {
            // 8-bit ksw_extz2 (single-affine alignment and mate rescue, both
            // with -O/-E first values) overflows beyond this.
            "match score plus twice the first one-base gap penalty must be at most 127"
        } else if self.flag & MB_F_NO_ALN == 0 && (self.q + self.e) + (self.q2 + self.e2) > 128 {
            // 8-bit ksw_extd2 (dual-affine alignment) overflows beyond this.
            // Its other limit, a + min(q+e, q2+e2) <= 126, follows from the
            // check above.
            "the two one-base gap penalties must sum to at most 128"
        } else {
            return Ok(());
        };
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            message,
        ))
    }
}

/// Original C static function `mb_opt_reset` from `minibwa/options.c:5`.
pub fn mb_opt_reset(opt: &mut mb_opt_t) {
    *opt = mb_opt_t::default();
    opt.min_len = 19;
    opt.max_sr_len = 325;
    opt.max_sub_occ = 10;
    opt.max_occ = 250;
    opt.max_chain_skip = 25;
    opt.max_chain_iter = 5000;
    opt.chain_gap_scale = 0.8;
    opt.bw_long = 20000;
    opt.pri_ratio = 0.5;
    opt.mask_level = 0.5;
    opt.mask_len = 0x7fffffff;
    opt.a = 2;
    opt.b = 8;
    opt.q = 12;
    opt.q2 = 23;
    opt.e = 2;
    opt.e2 = 1;
    opt.b_ambi = 1;
    opt.max_pe_ins = 10000;
    opt.max_rescue = 10;
    opt.pen_unpair = 17;
    opt.pe_avg = 400;
    opt.pe_std = 100;
    opt.pe_lo = 50;
    opt.pe_hi = 800;
    opt.sb_len = 1000000;
    opt.sb_seq = 24;
    opt.n_thread = 1;
    opt.seed = 11;
    opt.out_s = 0.8;
    opt.xa_max = 5;
    opt.max_sw_mat = 100000000;
    opt.cap_kalloc = 1i64 << 28;
    opt.max_mb_size = 1000000000;
    opt.flag |= MB_F_NO_KALLOC;
}

/// Original C global function `mb_opt_init` from `minibwa/options.c:46`.
pub fn mb_opt_init(opt: &mut mb_opt_t) {
    mb_opt_reset(opt);
    mb_opt_preset(opt, "adap");
}

/// Original C global function `mb_opt_preset` from `minibwa/options.c:52`.
pub fn mb_opt_preset(opt: &mut mb_opt_t, preset: &str) -> i32 {
    mb_opt_reset(opt);
    let preset = preset
        .as_bytes()
        .iter()
        .position(|&c| c == 0)
        .map(|end| &preset[..end])
        .unwrap_or(preset);
    if preset == "sr" || preset == "adap" {
        opt.flag |= MB_F_PE;
        if preset == "adap" {
            opt.flag |= MB_F_ADAP;
        }
        opt.min_dp_max = 30;
        opt.bw = 100;
        opt.max_gap = 100;
        opt.zdrop = 80;
        opt.zdrop_inv = 80;
        opt.best_n = 50;
        opt.end_bonus = 10;
        opt.min_chain_score = 25;
        opt.min_ksw_len = 20;
        opt.mb_size = 100000000;
    } else if preset == "lr" {
        opt.flag |= MB_F_LONG;
        opt.flag &= !MB_F_PE;
        opt.min_dp_max = 50;
        opt.bw = 500;
        opt.max_gap = 5000;
        opt.zdrop = 400;
        opt.zdrop_inv = 240;
        opt.best_n = 5;
        opt.end_bonus = -1;
        opt.min_chain_score = 40;
        opt.min_ksw_len = 200;
        opt.mb_size = 500000000;
    } else {
        return -1;
    }
    0
}

/// Original C global function `mb_opt_adap` from `minibwa/options.c:88`.
pub fn mb_opt_adap(opt0: &mb_opt_t, len: i32, opt: &mut mb_opt_t) {
    let min_len = 100;
    let mid_len = 2000;
    *opt = opt0.clone();
    if (opt0.flag & MB_F_ADAP) == 0 {
        return;
    }
    let a = -0.5f64.ln() / (mid_len - min_len) as f64;
    let b = (-a * ((if len > min_len { len } else { min_len }) - min_len) as f64).exp();
    if opt0.max_gap < 5000 {
        opt.max_gap = (5000.0 - (5000.0 - f64::from(opt0.max_gap)) * b + 0.499) as i32;
        if opt.max_gap > len {
            opt.max_gap = len;
        }
    }
    if opt0.bw < 500 {
        opt.bw = (500.0 - (500.0 - f64::from(opt0.bw)) * b + 0.499) as i32;
    }
    opt.bw_long = opt.bw_long.min(len.saturating_mul(5));
    if opt.bw_long < opt.bw {
        opt.bw_long = opt.bw;
    }
    if opt0.zdrop < 400 {
        opt.zdrop = (400.0 - (400.0 - f64::from(opt0.zdrop)) * b + 0.499) as i32;
    }
    if opt0.zdrop_inv < 240 {
        opt.zdrop_inv = (240.0 - (240.0 - f64::from(opt0.zdrop_inv)) * b + 0.499) as i32;
    }
    if opt0.best_n > 5 {
        opt.best_n = ((opt0.best_n - 5) as f64 * b + 5.0 + 0.499) as i32;
    }
    if opt0.min_dp_max < 50 {
        opt.min_dp_max = (50.0 - (50.0 - f64::from(opt0.min_dp_max)) * b + 0.499) as i32;
    }
    if opt0.min_chain_score < 40 {
        opt.min_chain_score = (40.0 - (40.0 - f64::from(opt0.min_chain_score)) * b + 0.499) as i32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adap_preset_matches_original_defaults() {
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        assert_eq!(
            opt.flag & (MB_F_PE | MB_F_ADAP | MB_F_NO_KALLOC),
            MB_F_PE | MB_F_ADAP | MB_F_NO_KALLOC
        );
        assert_eq!(opt.min_len, 19);
        assert_eq!(opt.bw, 100);
        assert_eq!(opt.max_gap, 100);
        assert_eq!(opt.zdrop, 80);
        assert_eq!(opt.zdrop_inv, 80);
        assert_eq!(opt.best_n, 50);
        assert_eq!(opt.mb_size, 100000000);
    }

    #[test]
    fn sr_preset_disables_adaptive_mapping() {
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        assert_eq!(mb_opt_preset(&mut opt, "sr"), 0);
        assert_eq!(opt.flag & (MB_F_PE | MB_F_ADAP), MB_F_PE);
    }

    #[test]
    fn lr_preset_matches_original_defaults() {
        let mut opt = mb_opt_t::default();
        assert_eq!(mb_opt_preset(&mut opt, "lr"), 0);
        assert_ne!(opt.flag & MB_F_LONG, 0);
        assert_eq!(opt.flag & MB_F_PE, 0);
        assert_eq!(opt.bw, 500);
        assert_eq!(opt.max_gap, 5000);
        assert_eq!(opt.zdrop, 400);
        assert_eq!(opt.zdrop_inv, 240);
        assert_eq!(opt.best_n, 5);
        assert_eq!(opt.end_bonus, -1);
        assert_eq!(opt.mb_size, 500000000);
    }

    #[test]
    fn preset_names_stop_at_embedded_nul_like_strcmp() {
        let mut opt = mb_opt_t::default();
        assert_eq!(mb_opt_preset(&mut opt, "lr\0hidden"), 0);
        assert_ne!(opt.flag & MB_F_LONG, 0);
        assert_eq!(mb_opt_preset(&mut opt, "adap\0hidden"), 0);
        assert_ne!(opt.flag & MB_F_ADAP, 0);
        assert_eq!(mb_opt_preset(&mut opt, "bad\0lr"), -1);
    }

    #[test]
    fn adaptive_options_change_with_length() {
        let mut base = mb_opt_t::default();
        mb_opt_init(&mut base);
        let mut opt = mb_opt_t::default();
        mb_opt_adap(&base, 2000, &mut opt);
        assert_eq!(opt.max_gap, 2000);
        assert_eq!(opt.bw, 300);
        assert_eq!(opt.zdrop, 240);
        assert_eq!(opt.zdrop_inv, 160);
        assert_eq!(opt.best_n, 27);
        assert_eq!(opt.min_dp_max, 40);
        assert_eq!(opt.min_chain_score, 32);
    }

    #[test]
    fn adaptive_bandwidth_accepts_lengths_above_i32_max_divided_by_five() {
        let mut base = mb_opt_t::default();
        mb_opt_init(&mut base);
        let mut opt = mb_opt_t::default();
        mb_opt_adap(&base, i32::MAX / 5 + 1, &mut opt);
        assert_eq!(opt.bw_long, base.bw_long);
    }

    fn scoring(a: i32, b: i32, q: (i32, i32), e: (i32, i32)) -> mb_opt_t {
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        opt.a = a;
        opt.b = b;
        (opt.q, opt.q2) = q;
        (opt.e, opt.e2) = e;
        opt
    }

    fn rejected(opt: &mb_opt_t, needle: &str) -> bool {
        match opt.validate_mapping_options() {
            Ok(()) => false,
            Err(err) => err.to_string().contains(needle),
        }
    }

    #[test]
    fn mismatch_penalty_above_twice_the_cheaper_gap_is_rejected() {
        // UPSTREAM_BUGS D1: the ksw kernels return without a CIGAR here.
        assert!(scoring(2, 6, (2, 23), (1, 1))
            .validate_mapping_options()
            .is_ok());
        assert!(rejected(
            &scoring(2, 7, (2, 23), (1, 1)),
            "twice the smaller"
        ));
        assert!(rejected(
            &scoring(2, 11, (4, 24), (1, 1)),
            "twice the smaller"
        ));
        assert!(rejected(
            &scoring(2, 29, (12, 23), (2, 1)),
            "twice the smaller"
        ));
        let mut opt = scoring(2, 4, (2, 23), (1, 1));
        opt.b_ambi = 7;
        assert!(rejected(&opt, "twice the smaller"));
        opt.b_ambi = 1;
        opt.b_ts = 7;
        assert!(rejected(&opt, "twice the smaller"));
        // Without alignment the kernels never run.
        opt.flag |= MB_F_NO_ALN;
        assert!(opt.validate_mapping_options().is_ok());
    }

    #[test]
    fn gap_penalties_that_overflow_the_8bit_kernels_are_rejected() {
        // UPSTREAM_BUGS D2. Bounds measured against an exact DP:
        // extz2 is exact iff a + 2(q+e) <= 127; extd2 iff
        // (q+e)+(q2+e2) <= 128 and a + min(q+e, q2+e2) <= 126.
        assert!(scoring(1, 8, (61, 61), (2, 2))
            .validate_mapping_options()
            .is_ok());
        assert!(rejected(&scoring(2, 8, (61, 61), (2, 2)), "at most 127"));
        assert!(rejected(&scoring(2, 8, (60, 23), (5, 1)), "at most 127"));
        assert!(scoring(2, 8, (4, 121), (2, 1))
            .validate_mapping_options()
            .is_ok());
        assert!(rejected(
            &scoring(2, 8, (4, 122), (2, 1)),
            "sum to at most 128"
        ));
        assert!(rejected(
            &scoring(2, 8, (12, 120), (2, 1)),
            "sum to at most 128"
        ));
        // Reversed pair: rescue runs extz2 with the first pair.
        assert!(scoring(66, 8, (58, 67), (2, 1))
            .validate_mapping_options()
            .is_err());
        assert!(scoring(2, 8, (40, 21), (2, 1))
            .validate_mapping_options()
            .is_ok());
        assert!(scoring(107, 8, (4, 21), (6, 1))
            .validate_mapping_options()
            .is_ok());
        assert!(rejected(&scoring(108, 8, (4, 21), (6, 1)), "at most 127"));
    }

    #[test]
    fn zero_gap_extension_and_match_score_stay_rejected() {
        // Upstream divides by opt->e, opt->e2 and opt->a (align.c, pe.c).
        assert!(rejected(&scoring(2, 8, (12, 23), (0, 1)), "gap extension"));
        assert!(rejected(&scoring(2, 8, (12, 23), (2, 0)), "gap extension"));
        assert!(rejected(&scoring(0, 8, (12, 23), (2, 1)), "match score"));
    }
}
