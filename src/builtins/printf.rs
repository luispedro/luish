//! `printf`.

use super::echo::echo_escapes;
use crate::shell::{ExecResult, Shell};
use crate::sys;

/// Maximum buffered `printf` output (64 MiB in normal runs; 1 MiB under
/// fuzzing) so a huge width/precision specifier cannot OOM the shell.
#[cfg(not(fuzzing))]
const MAX_OUTPUT: usize = 64 << 20;
#[cfg(fuzzing)]
const MAX_OUTPUT: usize = 1 << 20;

struct Args<'a> {
    args: &'a [Vec<u8>],
    next: usize,
    status: i32,
}

impl Args<'_> {
    fn next(&mut self) -> Option<&[u8]> {
        let a = self.args.get(self.next)?;
        self.next += 1;
        Some(a)
    }

    fn report(&mut self, sh: &Shell, arg: &[u8], msg: &str) {
        #[cfg(not(fuzzing))]
        sh.berr(b"printf", format!("{}: {msg}", String::from_utf8_lossy(arg)));
        #[cfg(fuzzing)]
        let _ = (sh, arg, msg);
        self.status = 1;
    }

    fn int(&mut self, sh: &Shell) -> i64 {
        self.number(sh, true)
    }

    /// dash's `getuintmax`: an argument converted with `strtoll` (signed)
    /// or `strtoull` (for the unsigned conversions, where `-1` wraps).
    /// The result is the bits of either.
    fn number(&mut self, sh: &Shell, signed: bool) -> i64 {
        let Some(a) = self.next() else { return 0 };
        let a = a.to_vec();
        if let Some(&q) = a.first()
            && (q == b'\'' || q == b'"')
        {
            return a.get(1).copied().unwrap_or(0) as i64;
        }
        let c = sys::cstr(&a);
        let mut end: *mut libc::c_char = std::ptr::null_mut();
        // SAFETY: valid C string; strtoll/strtoull set `end` inside it.
        let (v, consumed, err) = unsafe {
            *libc::__errno_location() = 0;
            let v = if signed {
                libc::strtoll(c.as_ptr(), &mut end, 0)
            } else {
                libc::strtoull(c.as_ptr(), &mut end, 0) as i64
            };
            (v, end.offset_from(c.as_ptr()) as usize, *libc::__errno_location())
        };
        if a.is_empty() {
            return 0;
        }
        if consumed == 0 {
            self.report(sh, &a, "expected numeric value");
        } else if consumed < a.len() {
            self.report(sh, &a, "not completely converted");
        } else if err == libc::ERANGE {
            self.report(sh, &a, &sys::strerror(libc::ERANGE));
        }
        v
    }

    fn float(&mut self, sh: &Shell) -> f64 {
        let Some(a) = self.next() else { return 0.0 };
        let a = a.to_vec();
        if let Some(&q) = a.first()
            && (q == b'\'' || q == b'"')
        {
            return a.get(1).copied().unwrap_or(0) as f64;
        }
        let c = sys::cstr(&a);
        let mut end: *mut libc::c_char = std::ptr::null_mut();
        // SAFETY: valid C string.
        let (v, consumed) = unsafe {
            let v = libc::strtod(c.as_ptr(), &mut end);
            (v, end.offset_from(c.as_ptr()) as usize)
        };
        if a.is_empty() {
            return 0.0;
        }
        if consumed == 0 {
            self.report(sh, &a, "expected numeric value");
        } else if consumed < a.len() {
            self.report(sh, &a, "not completely converted");
        }
        v
    }
}

fn pad(out: &mut Vec<u8>, s: &[u8], width: Option<usize>, prec: Option<usize>, left: bool) -> Result<(), ()> {
    let s = match prec {
        Some(p) if p < s.len() => &s[..p],
        _ => s,
    };
    let w = width.unwrap_or(0);
    let fill = w.saturating_sub(s.len());
    let add = fill.saturating_add(s.len());
    if out.len().saturating_add(add) > MAX_OUTPUT || (fill > 0 && out.try_reserve(add).is_err()) {
        return Err(());
    }
    if !left {
        out.extend(std::iter::repeat_n(b' ', fill));
    }
    out.extend_from_slice(s);
    if left {
        out.extend(std::iter::repeat_n(b' ', fill));
    }
    Ok(())
}

fn c_format(max_len: usize, mut call: impl FnMut(*mut libc::c_char, usize) -> libc::c_int) -> Result<Vec<u8>, ()> {
    let mut buf = vec![0u8; 512];
    let n = call(buf.as_mut_ptr() as *mut libc::c_char, buf.len());
    if n < 0 {
        return Ok(Vec::new());
    }
    let len = n as usize;
    if len > max_len {
        return Err(());
    }
    if len >= buf.len() {
        let Some(needed) = len.checked_add(1) else {
            return Err(());
        };
        buf = Vec::new();
        if buf.try_reserve_exact(needed).is_err() {
            return Err(());
        }
        buf.resize(needed, 0);
        let n2 = call(buf.as_mut_ptr() as *mut libc::c_char, buf.len());
        if n2 < 0 {
            return Ok(Vec::new());
        }
        buf.truncate((n2 as usize).min(len));
        return Ok(buf);
    }
    buf.truncate(len);
    Ok(buf)
}

fn c_format_int(spec: &[u8], v: i64, max_len: usize) -> Result<Vec<u8>, ()> {
    let fmt = sys::cstr(spec);
    // SAFETY: fmt is a valid single integer conversion with the `ll` modifier.
    c_format(max_len, |ptr, cap| unsafe {
        libc::snprintf(ptr, cap, fmt.as_ptr(), v as libc::c_longlong)
    })
}

fn c_format_float(spec: &[u8], v: f64, max_len: usize) -> Result<Vec<u8>, ()> {
    let fmt = sys::cstr(spec);
    // SAFETY: fmt is a valid single floating-point conversion.
    c_format(max_len, |ptr, cap| unsafe { libc::snprintf(ptr, cap, fmt.as_ptr(), v) })
}

/// Processes the format once. Returns `Err(())` to stop all output (`\c`
/// or an invalid directive).
fn format_once(sh: &Shell, fmt: &[u8], args: &mut Args, out: &mut Vec<u8>) -> Result<(), ()> {
    let mut i = 0;
    while i < fmt.len() {
        let c = fmt[i];
        if c == b'\\' {
            i += 1;
            let Some(&e) = fmt.get(i) else {
                out.push(b'\\');
                break;
            };
            i += 1;
            match e {
                b'a' => out.push(7),
                b'b' => out.push(8),
                b'c' => return Err(()),
                b'f' => out.push(12),
                b'n' => out.push(b'\n'),
                b'r' => out.push(b'\r'),
                b't' => out.push(b'\t'),
                b'v' => out.push(11),
                b'e' => out.push(0x1b),
                b'\\' => out.push(e),
                b'0'..=b'7' => {
                    let mut v = (e - b'0') as u32;
                    let mut n = 1;
                    while n < 3 && i < fmt.len() && (b'0'..=b'7').contains(&fmt[i]) {
                        v = v * 8 + (fmt[i] - b'0') as u32;
                        i += 1;
                        n += 1;
                    }
                    out.push(v as u8);
                }
                _ => {
                    out.push(b'\\');
                    out.push(e);
                }
            }
            continue;
        }
        if c != b'%' {
            out.push(c);
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        if fmt.get(i) == Some(&b'%') {
            out.push(b'%');
            i += 1;
            continue;
        }
        let mut flags = Vec::new();
        while let Some(&f) = fmt.get(i) {
            if b"-+ #0".contains(&f) {
                flags.push(f);
                i += 1;
            } else {
                break;
            }
        }
        let mut width: Option<i64> = None;
        if fmt.get(i) == Some(&b'*') {
            width = Some(args.int(sh));
            i += 1;
        } else {
            let s = i;
            while fmt.get(i).is_some_and(|c| c.is_ascii_digit()) {
                i += 1;
            }
            if i > s {
                width = std::str::from_utf8(&fmt[s..i]).unwrap().parse().ok();
            }
        }
        let mut prec: Option<i64> = None;
        if fmt.get(i) == Some(&b'.') {
            i += 1;
            if fmt.get(i) == Some(&b'*') {
                prec = Some(args.int(sh));
                i += 1;
            } else {
                let s = i;
                while fmt.get(i).is_some_and(|c| c.is_ascii_digit()) {
                    i += 1;
                }
                prec = Some(std::str::from_utf8(&fmt[s..i]).unwrap().parse().unwrap_or(0));
            }
        }
        let Some(&conv) = fmt.get(i) else {
            #[cfg(not(fuzzing))]
            sh.berr(
                b"printf",
                format!("{}: invalid directive", String::from_utf8_lossy(&fmt[start..])),
            );
            #[cfg(fuzzing)]
            let _ = (sh, start);
            args.status = 2;
            return Err(());
        };
        i += 1;
        let mut left = flags.contains(&b'-');
        let uwidth = width.map(|w| {
            if w < 0 {
                left = true;
            }
            w.unsigned_abs() as usize
        });
        let uprec = prec.filter(|&p| p >= 0).map(|p| p as usize);
        let mut spec = b"%".to_vec();
        let allow_alt = !matches!(conv, b'd' | b'i' | b'u');
        for &f in &flags {
            if f != b'#' || allow_alt {
                spec.push(f);
            }
        }
        if let Some(w) = uwidth {
            if left && !flags.contains(&b'-') {
                spec.push(b'-');
            }
            spec.extend_from_slice(w.to_string().as_bytes());
        }
        if let Some(p) = uprec {
            spec.push(b'.');
            spec.extend_from_slice(p.to_string().as_bytes());
        }
        let remaining = MAX_OUTPUT.saturating_sub(out.len());
        let too_large = |args: &mut Args| {
            #[cfg(not(fuzzing))]
            sh.berr(b"printf", "output too large");
            args.status = 1;
            Err(())
        };
        match conv {
            b's' => {
                let a = args.next().unwrap_or_default().to_vec();
                if pad(out, &a, uwidth, uprec, left).is_err() {
                    return too_large(args);
                }
            }
            b'b' => {
                let a = args.next().unwrap_or_default().to_vec();
                let mut s = Vec::new();
                let stop = echo_escapes(&a, &mut s);
                if pad(out, &s, uwidth, uprec, left).is_err() {
                    return too_large(args);
                }
                if stop {
                    return Err(());
                }
            }
            b'c' => {
                let a = args.next().unwrap_or_default();
                let s: Vec<u8> = a.first().copied().into_iter().collect();
                if pad(out, &s, uwidth, None, left).is_err() {
                    return too_large(args);
                }
            }
            b'd' | b'i' | b'o' | b'u' | b'x' | b'X' => {
                let v = args.number(sh, matches!(conv, b'd' | b'i'));
                if uwidth.is_some_and(|w| w > remaining) || uprec.is_some_and(|p| p > remaining) {
                    return too_large(args);
                }
                spec.extend_from_slice(b"ll");
                spec.push(conv);
                let Ok(formatted) = c_format_int(&spec, v, remaining) else {
                    return too_large(args);
                };
                out.extend(formatted);
            }
            b'e' | b'E' | b'f' | b'F' | b'g' | b'G' | b'a' | b'A' => {
                let v = args.float(sh);
                if uwidth.is_some_and(|w| w > remaining) || uprec.is_some_and(|p| p > remaining) {
                    return too_large(args);
                }
                spec.push(conv);
                let Ok(formatted) = c_format_float(&spec, v, remaining) else {
                    return too_large(args);
                };
                out.extend(formatted);
            }
            _ => {
                #[cfg(not(fuzzing))]
                sh.berr(
                    b"printf",
                    format!("{}: invalid directive", String::from_utf8_lossy(&fmt[start..i])),
                );
                #[cfg(fuzzing)]
                let _ = (sh, start, i);
                args.status = 2;
                return Err(());
            }
        }
    }
    Ok(())
}

pub fn printf(sh: &mut Shell, argv: &[Vec<u8>]) -> ExecResult {
    let mut rest = &argv[1..];
    // As in dash (`nextopt("")`), printf has no options.
    match rest.first() {
        Some(a) if a == b"--" => rest = &rest[1..],
        Some(a) if a.len() > 1 && a[0] == b'-' => {
            sh.berr(&argv[0], format!("Illegal option -{}", a[1] as char));
            return Ok(2);
        }
        _ => {}
    }
    let Some(fmt) = rest.first() else {
        sh.berr(&argv[0], "usage: printf format [arg ...]");
        return Ok(2);
    };
    let (out, status) = format(sh, fmt, &rest[1..]);
    sh.out(&out);
    Ok(status)
}

/// Formats `args` as `printf` does with `fmt`, reusing it while arguments
/// remain. Returns the output and the status.
pub fn format(sh: &Shell, fmt: &[u8], args: &[Vec<u8>]) -> (Vec<u8>, i32) {
    let mut args = Args {
        args,
        next: 0,
        status: 0,
    };
    let mut out = Vec::new();
    loop {
        let before = args.next;
        if format_once(sh, fmt, &mut args, &mut out).is_err() {
            break;
        }
        if args.next >= args.args.len() || args.next == before {
            break;
        }
    }
    (out, args.status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_and_edge_specs() {
        let sh = Shell::new();
        let (out, status) = format(&sh, b"%600d", &[b"1".to_vec()]);
        assert_eq!(status, 0);
        assert_eq!(out.len(), 600);
        assert!(!out.contains(&0));
        assert!(out.ends_with(b"1"));

        let (out, status) = format(
            &sh,
            b"%.*d|%.*f|%#d",
            &[
                b"-5".to_vec(),
                b"42".to_vec(),
                b"-1".to_vec(),
                b"1.5".to_vec(),
                b"7".to_vec(),
            ],
        );
        assert_eq!(status, 0);
        assert_eq!(out, b"42|1.500000|7");

        // Must not panic or OOM on huge widths/precisions or i64::MIN width.
        let (out, status) = format(&sh, b"%*d", &[i64::MIN.to_string().into_bytes(), b"1".to_vec()]);
        assert!(out.is_empty());
        assert_eq!(status, 1);
        let (out, status) = format(&sh, b"%*f", &[b"3000000000".to_vec(), b"1".to_vec()]);
        assert!(out.is_empty());
        assert_eq!(status, 1);
        let (out, status) = format(
            &sh,
            b"%0547041747e",
            &[b"1".to_vec(), b"2".to_vec(), b"3".to_vec(), b"4".to_vec()],
        );
        assert!(out.is_empty());
        assert_eq!(status, 1);
    }
}
