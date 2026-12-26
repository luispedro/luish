//! The `style` module: theme-aware SGR sequences and painting for Rhai
//! extensions (`style::sgr`, `style::paint`, `style::scheme`), using luish's
//! active colour scheme (`crate::style`).

use rhai::{Dynamic, Module};

use super::rhai::{RhaiResult, with_shell};
use crate::builtins::style::scheme_in_use;
use crate::shell::Shell;
use crate::sys;

/// The SGR escape sequence for `role` in the active colour scheme, or `""`
/// if `role` has no style.
fn resolve_sgr(sh: &Shell, role: &str) -> String {
    let scheme = scheme_in_use(sh);
    let params = sh.styles.resolver(scheme.as_deref()).get(role).sgr();
    if params.is_empty() {
        String::new()
    } else {
        format!("\x1b[{params}m")
    }
}

/// Paints `text` with `sgr` when `tty` is true and `no_color` is false.
fn paint_with(sgr: &str, text: &str, tty: bool, no_color: bool) -> String {
    if !tty || no_color || sgr.is_empty() {
        text.to_string()
    } else {
        format!("{sgr}{text}\x1b[m")
    }
}

fn sgr(role: &str) -> RhaiResult<String> {
    with_shell(|sh| Ok(resolve_sgr(sh, role)))
}

fn paint(role: &str, text: &str) -> RhaiResult<String> {
    with_shell(|sh| {
        let no_color = sh.get_var(b"NO_COLOR").is_some_and(|v| !v.is_empty());
        let tty = sys::isatty(1);
        if !tty || no_color {
            return Ok(text.to_string());
        }
        let seq = resolve_sgr(sh, role);
        Ok(paint_with(&seq, text, tty, no_color))
    })
}

fn scheme() -> RhaiResult<Dynamic> {
    with_shell(|sh| Ok(scheme_in_use(sh).map_or(Dynamic::UNIT, Dynamic::from)))
}

pub fn module() -> Module {
    let mut m = Module::new();
    m.set_native_fn("sgr", sgr);
    m.set_native_fn("paint", paint);
    m.set_native_fn("scheme", scheme);
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paint_respects_tty_and_no_color() {
        assert_eq!(paint_with("\x1b[32m", "ok", true, false), "\x1b[32mok\x1b[m");
        assert_eq!(paint_with("\x1b[32m", "ok", false, false), "ok");
        assert_eq!(paint_with("\x1b[32m", "ok", true, true), "ok");
        assert_eq!(paint_with("", "ok", true, false), "ok");
    }

    #[test]
    fn resolve_sgr_uses_active_scheme_and_custom_roles() {
        let mut sh = Shell::new();
        sh.styles
            .set_user("myplug.ok", crate::style::Style::parse(&["bold", "green"]).unwrap());
        assert_eq!(resolve_sgr(&sh, "myplug.ok"), "\x1b[1;32m");
        assert_eq!(resolve_sgr(&sh, "myplug.ok.sub"), "\x1b[1;32m");
        assert_eq!(resolve_sgr(&sh, "myplug.unset"), "");
    }
}
