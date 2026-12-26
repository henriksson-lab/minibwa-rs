#![allow(
    unused_variables,
    dead_code,
    non_snake_case,
    non_camel_case_types,
    non_upper_case_globals
)]

pub const ko_no_argument: i32 = 0;
pub const ko_required_argument: i32 = 1;
pub const ko_optional_argument: i32 = 2;

/// Parser state. `A` is the argument type: `String`, or `Vec<u8>` for raw
/// byte arguments such as non-UTF-8 command lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ketopt_t<A = String> {
    pub ind: i32,
    pub opt: i32,
    pub arg: Option<A>,
    pub longidx: i32,
    pub erri: i32,
    pub i: i32,
    pub pos: i32,
    pub n_args: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ko_longopt_t {
    pub name: Option<String>,
    pub has_arg: i32,
    pub val: i32,
}

pub static KETOPT_INIT: ketopt_t = ketopt_t::init();

impl<A> ketopt_t<A> {
    /// The initial parser state, `KETOPT_INIT` for any argument type.
    pub const fn init() -> Self {
        ketopt_t {
            ind: 1,
            opt: 0,
            arg: None,
            longidx: -1,
            erri: -1,
            i: 1,
            pos: 0,
            n_args: 0,
        }
    }
}

/// A command-line argument that `ketopt` can parse: its bytes, and a way to
/// build an option argument from a byte range of it.
pub trait KoArg: Clone {
    fn ko_bytes(&self) -> &[u8];
    fn ko_from_bytes(bytes: &[u8]) -> Self;
}

impl KoArg for String {
    fn ko_bytes(&self) -> &[u8] {
        self.as_bytes()
    }

    fn ko_from_bytes(bytes: &[u8]) -> Self {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

impl KoArg for Vec<u8> {
    fn ko_bytes(&self) -> &[u8] {
        self
    }

    fn ko_from_bytes(bytes: &[u8]) -> Self {
        bytes.to_vec()
    }
}

fn c_strlen_bytes<S: AsRef<[u8]> + ?Sized>(s: &S) -> usize {
    let s = s.as_ref();
    s.iter().position(|&c| c == 0).unwrap_or(s.len())
}

fn c_prefix(s: &[u8]) -> &[u8] {
    &s[..c_strlen_bytes(s)]
}

/// Original C static function `ketopt_permute` from `minibwa/ketopt.h:27`.
pub fn ketopt_permute<A: Clone>(argv: &mut [A], j: i32, n: i32) {
    let mut k = 0;
    let p = argv[j as usize].clone();
    while k < n {
        let dst = (j - k) as usize;
        let src = (j - k - 1) as usize;
        argv[dst] = argv[src].clone();
        k += 1;
    }
    argv[(j - k) as usize] = p;
}

/// Parse command-line options and arguments
///
/// This fuction has a similar interface to GNU's getopt_long(). Each call
/// parses one option and returns the option name.  s->arg points to the option
/// argument if present. The function returns -1 when all command-line arguments
/// are parsed. In this case, s->ind is the index of the first non-option
/// argument.
///
/// # Arguments
/// - `s`: status; shall be initialized to KETOPT_INIT on the first call
/// - `argc`: length of argv[]
/// - `argv`: list of command-line arguments; argv[0] is ignored
/// - `permute`: non-zero to move options ahead of non-option arguments
/// - `ostr`: option string
/// - `longopts`: long options
///
/// # Returns
/// ASCII for a short option; ko_longopt_t::val for a long option; -1 if
/// argv[] is fully processed; '?' for an unknown option or an ambiguous
/// long option; ':' if an option argument is missing
///
/// Original C static function `ketopt` from `minibwa/ketopt.h:56`.
pub fn ketopt<A: KoArg>(
    s: &mut ketopt_t<A>,
    argc: i32,
    argv: &mut [A],
    permute: i32,
    ostr: &str,
    longopts: Option<&[ko_longopt_t]>,
) -> i32 {
    let opt = ketopt_impl(s, argc, argv, permute, ostr, longopts);
    if opt == -1 {
        record_permuted_argv(argv);
    }
    opt
}

thread_local! {
    /// `None` when not capturing; `Some(None)` while capturing with nothing
    /// recorded yet; `Some(Some(argv))` once a parse has finished.
    static PERMUTED_ARGV: std::cell::RefCell<Option<Option<Vec<Vec<u8>>>>> =
        const { std::cell::RefCell::new(None) };
}

fn record_permuted_argv<A: KoArg>(argv: &[A]) {
    PERMUTED_ARGV.with(|slot| {
        if let Some(recorded) = slot.borrow_mut().as_mut() {
            *recorded = Some(argv.iter().map(|a| a.ko_bytes().to_vec()).collect());
        }
    });
}

/// Run `f` and return, with its result, the argument vector as permuted by the
/// last `ketopt` parse that ran to completion on this thread inside `f`.
///
/// C's `ketopt` permutes the caller's `argv` in place, so `main()` prints the
/// permuted order in its `[M::main] CMD:` line. Rust commands parse a copy;
/// this recovers the order C would print.
pub(crate) fn capture_permuted_argv<R>(f: impl FnOnce() -> R) -> (R, Option<Vec<Vec<u8>>>) {
    let previous = PERMUTED_ARGV.with(|slot| slot.borrow_mut().replace(None));
    let result = f();
    let recorded = PERMUTED_ARGV.with(|slot| std::mem::replace(&mut *slot.borrow_mut(), previous));
    (result, recorded.flatten())
}

fn ketopt_impl<A: KoArg>(
    s: &mut ketopt_t<A>,
    argc: i32,
    argv: &mut [A],
    permute: i32,
    ostr: &str,
    longopts: Option<&[ko_longopt_t]>,
) -> i32 {
    let mut opt: i32;
    if permute != 0 {
        while s.i < argc {
            let a = argv[s.i as usize].ko_bytes();
            if a.first() == Some(&b'-') && a.get(1) != Some(&b'\0') && a.len() > 1 {
                break;
            }
            s.i += 1;
            s.n_args += 1;
        }
    }
    s.arg = None;
    s.longidx = -1;
    s.erri = -1;
    let i0 = s.i;
    if s.i >= argc {
        s.ind = s.i - s.n_args;
        return -1;
    }
    let cur = argv[s.i as usize].clone();
    let cur_b = c_prefix(cur.ko_bytes());
    if cur_b.first() != Some(&b'-') || cur_b.get(1).is_none() {
        s.ind = s.i - s.n_args;
        return -1;
    }
    if cur_b.first() == Some(&b'-') && cur_b.get(1) == Some(&b'-') {
        if cur_b.get(2).is_none() {
            ketopt_permute(argv, s.i, s.n_args);
            s.i += 1;
            s.ind = s.i - s.n_args;
            return -1;
        }
        s.opt = 0;
        opt = '?' as i32;
        s.erri = s.i;
        s.pos = -1;
        if let Some(longopts) = longopts {
            let mut j = 2usize;
            while j < cur_b.len() && cur_b[j] != b'=' {
                j += 1;
            }
            let query = &cur_b[2..j];
            let mut n_exact = 0;
            let mut n_partial = 0;
            let mut exact_idx = 0usize;
            let mut partial_idx = 0usize;
            for (k, o) in longopts.iter().enumerate() {
                let Some(name) = &o.name else {
                    break;
                };
                let name_len = c_strlen_bytes(name);
                let name_c = &name.as_bytes()[..name_len];
                if name_c.starts_with(query) {
                    if name_len == query.len() {
                        n_exact += 1;
                        exact_idx = k;
                    } else {
                        n_partial += 1;
                        partial_idx = k;
                    }
                }
            }
            if n_exact > 1 || (n_exact == 0 && n_partial > 1) {
                s.i += 1;
                return '?' as i32;
            }
            let o_idx = if n_exact == 1 {
                Some(exact_idx)
            } else if n_partial == 1 {
                Some(partial_idx)
            } else {
                None
            };
            if let Some(o_idx) = o_idx {
                let o = &longopts[o_idx];
                s.erri = -1;
                s.opt = o.val;
                opt = o.val;
                s.longidx = o_idx as i32;
                if j < cur_b.len() && cur_b[j] == b'=' {
                    s.arg = Some(A::ko_from_bytes(&cur_b[j + 1..]));
                }
                if o.has_arg == ko_required_argument && j == cur_b.len() {
                    if s.i < argc - 1 {
                        s.i += 1;
                        s.arg = Some(A::ko_from_bytes(c_prefix(argv[s.i as usize].ko_bytes())));
                    } else {
                        opt = ':' as i32;
                    }
                }
            }
        }
    } else {
        if s.pos == 0 {
            s.pos = 1;
        }
        let pos = s.pos as usize;
        opt = cur_b[pos] as i32;
        s.opt = opt;
        s.pos += 1;
        let ostr_len = c_strlen_bytes(ostr);
        let ostr_b = &ostr.as_bytes()[..ostr_len];
        if let Some(p) = ostr_b.iter().position(|&c| c as i32 == opt) {
            if ostr_b.get(p + 1) == Some(&b':') {
                if s.pos as usize >= cur_b.len() {
                    if s.i < argc - 1 {
                        s.i += 1;
                        s.arg = Some(A::ko_from_bytes(c_prefix(argv[s.i as usize].ko_bytes())));
                    } else {
                        opt = ':' as i32;
                    }
                } else {
                    s.arg = Some(A::ko_from_bytes(&cur_b[s.pos as usize..]));
                }
                s.pos = -1;
            }
        } else {
            s.erri = s.i;
            opt = '?' as i32;
        }
    }
    let active_len = c_strlen_bytes(argv[s.i as usize].ko_bytes());
    if s.pos < 0 || s.pos as usize >= active_len {
        s.i += 1;
        s.pos = 0;
        if s.n_args > 0 {
            let mut j = i0;
            while j < s.i {
                ketopt_permute(argv, j, s.n_args);
                j += 1;
            }
        }
        if s.erri >= 0 {
            s.erri -= s.n_args;
        }
    }
    s.ind = s.i - s.n_args;
    opt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ketopt_parses_short_options_and_permutes_arguments() {
        let mut argv = vec![
            "prog".to_string(),
            "input.fa".to_string(),
            "-abval".to_string(),
            "tail".to_string(),
        ];
        let mut st = KETOPT_INIT.clone();
        assert_eq!(ketopt(&mut st, 4, &mut argv, 1, "ab:", None), 'a' as i32);
        assert_eq!(st.arg, None);
        assert_eq!(ketopt(&mut st, 4, &mut argv, 1, "ab:", None), 'b' as i32);
        assert_eq!(st.arg.as_deref(), Some("val"));
        assert_eq!(ketopt(&mut st, 4, &mut argv, 1, "ab:", None), -1);
        assert_eq!(st.ind, 2);
        assert_eq!(argv[1], "-abval");
        assert_eq!(argv[2], "input.fa");
    }

    #[test]
    fn ketopt_parses_long_options_and_errors() {
        let longopts = vec![
            ko_longopt_t {
                name: Some("threads".to_string()),
                has_arg: ko_required_argument,
                val: 't' as i32,
            },
            ko_longopt_t {
                name: Some("verbose".to_string()),
                has_arg: ko_no_argument,
                val: 'v' as i32,
            },
            ko_longopt_t {
                name: None,
                has_arg: 0,
                val: 0,
            },
        ];
        let mut argv = vec![
            "prog".to_string(),
            "--threads=8".to_string(),
            "--verb".to_string(),
            "--unknown".to_string(),
        ];
        let mut st = KETOPT_INIT.clone();
        assert_eq!(
            ketopt(&mut st, 4, &mut argv, 0, "", Some(&longopts)),
            't' as i32
        );
        assert_eq!(st.longidx, 0);
        assert_eq!(st.arg.as_deref(), Some("8"));
        assert_eq!(
            ketopt(&mut st, 4, &mut argv, 0, "", Some(&longopts)),
            'v' as i32
        );
        assert_eq!(st.longidx, 1);
        assert_eq!(
            ketopt(&mut st, 4, &mut argv, 0, "", Some(&longopts)),
            '?' as i32
        );
    }

    #[test]
    fn ketopt_treats_argv_and_option_tables_as_c_strings() {
        let longopts = vec![
            ko_longopt_t {
                name: Some("threads\0tail".to_string()),
                has_arg: ko_required_argument,
                val: 't' as i32,
            },
            ko_longopt_t {
                name: None,
                has_arg: 0,
                val: 0,
            },
        ];
        let mut argv = vec![
            "prog".to_string(),
            "-a\0b".to_string(),
            "--threads=8\0tail".to_string(),
            "--\0not-long".to_string(),
            "tail".to_string(),
        ];
        let mut st = KETOPT_INIT.clone();
        assert_eq!(
            ketopt(&mut st, 5, &mut argv, 0, "a\0b:", Some(&longopts)),
            'a' as i32
        );
        assert_eq!(
            ketopt(&mut st, 5, &mut argv, 0, "a\0b:", Some(&longopts)),
            't' as i32
        );
        assert_eq!(st.arg.as_deref(), Some("8"));
        assert_eq!(
            ketopt(&mut st, 5, &mut argv, 0, "a\0b:", Some(&longopts)),
            -1
        );
        assert_eq!(st.ind, 4);
    }
}
