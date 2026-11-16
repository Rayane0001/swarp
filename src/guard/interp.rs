/// Option specification for interpreter inline-code validation.
pub(super) struct InterpSpec {
    long_value: &'static [&'static str],
    long_any_eq: bool,
    long_eq_prefixes: &'static [&'static str],
    long_bool: &'static [&'static str],
    deny_short: &'static [char],
    stop_short: Option<char>,
    arg_short: &'static [char],
    rest_short: &'static [char],
    bool_short: &'static str,
}

pub(super) const PYTHON_SPEC: InterpSpec = InterpSpec {
    long_value: &["--check-hash-based-pycs"],
    long_any_eq: false,
    long_eq_prefixes: &["--check-hash-based-pycs="],
    long_bool: &["--help", "--version", "--help-all", "--help-env", "--help-xoptions"],
    deny_short: &['c'],
    stop_short: Some('m'),
    arg_short: &['W', 'X', 'Q'],
    rest_short: &[],
    bool_short: "bBdEhiIOPqsSuvVx?",
};

pub(super) const PERL_SPEC: InterpSpec = InterpSpec {
    long_value: &[],
    long_any_eq: false,
    long_eq_prefixes: &[],
    long_bool: &["--help", "--version"],
    deny_short: &['e', 'E'],
    stop_short: None,
    arg_short: &['I', 'F'],
    rest_short: &['0', 'C', 'd', 'D', 'i', 'l', 'm', 'M', 'V', 'x'],
    bool_short: "acfgnpsStTuUvwWXh",
};

pub(super) const RUBY_SPEC: InterpSpec = InterpSpec {
    long_value: &[
        "--encoding",
        "--external-encoding",
        "--internal-encoding",
        "--backtrace-limit",
        "--disable",
        "--enable",
        "--dump",
        "--crash-report",
    ],
    long_any_eq: true,
    long_eq_prefixes: &[],
    long_bool: &["--jit", "--yjit", "--zjit", "--debug", "--copyright", "--help", "--version"],
    deny_short: &['e'],
    stop_short: None,
    arg_short: &['I', 'C', 'r', 'E', 'F', 'W'],
    rest_short: &['0', 'i', 'x'],
    bool_short: "acdlnpsSvwh",
};

/// Validates interpreter CLI flags against `spec`, rejecting stdin or inline-code flags.
pub(super) fn check_interp_args(name: &str, args: &[String], spec: &InterpSpec) -> Result<(), String> {
    let mut idx = 0;
    while idx < args.len() {
        let tok = &args[idx];
        idx += 1;
        if tok == "--" || !tok.starts_with('-') {
            break;
        }
        if tok == "-" {
            return Err(format!("{name} stdin execution is not allowed"));
        }
        if tok.starts_with("--") {
            if spec.long_value.contains(&tok.as_str()) {
                idx += 1;
                continue;
            }
            if (spec.long_any_eq && tok.contains('='))
                || spec.long_eq_prefixes.iter().any(|p| tok.starts_with(p))
                || spec.long_bool.contains(&tok.as_str())
            {
                continue;
            }
            return Err(format!("{name} option {tok:?} is not allowed"));
        }
        let mut chars = tok[1..].chars().peekable();
        while let Some(ch) = chars.next() {
            if spec.deny_short.contains(&ch) {
                return Err(format!("{name} -{ch} inline code is not allowed"));
            }
            if spec.stop_short == Some(ch) {
                return Ok(());
            }
            if spec.arg_short.contains(&ch) {
                if chars.peek().is_none() {
                    idx += 1;
                }
                break;
            }
            if spec.rest_short.contains(&ch) {
                break;
            }
            if !spec.bool_short.contains(ch) {
                return Err(format!("{name} option {tok:?} is not allowed"));
            }
        }
    }
    Ok(())
}

fn is_node_inline_flag(tok: &str) -> bool {
    tok == "-e"
        || tok == "-p"
        || tok == "--eval"
        || tok == "--print"
        || tok.starts_with("--eval=")
        || tok.starts_with("--print=")
        || (tok.starts_with('-')
            && !tok.starts_with("--")
            && !tok.starts_with("-r")
            && !tok.starts_with("-C")
            && tok[1..].chars().any(|c| matches!(c, 'e' | 'p')))
}

pub(super) fn check_js_or_other_interpreter_args(name: &str, args: &[String]) -> Result<(), String> {
    match name {
        "node" | "nodejs" | "bun" => {
            let mut idx = 0;
            let mut saw_ambiguous = false;
            while idx < args.len() {
                let tok = &args[idx];
                idx += 1;
                if tok == "--" || !tok.starts_with('-') {
                    break;
                }
                if tok == "-" {
                    return Err(format!("{name} stdin execution is not allowed"));
                }
                if is_node_inline_flag(tok) {
                    return Err(format!("{name} inline eval/print code is not allowed"));
                }
                if matches!(
                    tok.as_str(),
                    "-r" | "--require"
                        | "-C"
                        | "--conditions"
                        | "--import"
                        | "--loader"
                        | "--experimental-loader"
                        | "--env-file"
                        | "--input-type"
                        | "--watch-path"
                        | "--redirect-warnings"
                        | "--diagnostic-dir"
                        | "--cpu-prof-dir"
                        | "--heap-prof-dir"
                        | "--openssl-config"
                ) {
                    idx += 1;
                    continue;
                }
                if tok.starts_with("--") && !tok.contains('=') {
                    let known_bool = matches!(
                        tok.as_str(),
                        "--check"
                            | "--help"
                            | "--interactive"
                            | "--version"
                            | "--watch"
                            | "--no-warnings"
                            | "--enable-source-maps"
                            | "--v8-options"
                            | "--completion-bash"
                            | "--jitless"
                            | "--frozen-intrinsics"
                            | "--preserve-symlinks"
                            | "--pending-deprecation"
                            | "--throw-deprecation"
                            | "--abort-on-uncaught-exception"
                            | "--zero-fill-buffers"
                    ) || tok.starts_with("--no-")
                        || tok.starts_with("--trace-")
                        || tok.starts_with("--allow-");
                    if !known_bool {
                        saw_ambiguous = true;
                    }
                }
            }
            if saw_ambiguous
                && args
                    .iter()
                    .take_while(|t| t.as_str() != "--")
                    .any(|t| is_node_inline_flag(t))
            {
                return Err(format!("{name} inline eval/print code is not allowed"));
            }
        }
        "deno" => {
            if let Some(sub) = args.iter().find(|t| !t.starts_with('-')) {
                if matches!(sub.as_str(), "eval" | "repl") {
                    return Err(format!("deno {sub} is not allowed"));
                }
                if sub == "run" && args.iter().any(|t| t == "-") {
                    return Err("deno stdin execution is not allowed".into());
                }
            }
        }
        "php" | "lua" | "luajit" => {
            let flag = if name == "php" { 'r' } else { 'e' };
            for tok in args {
                if tok == "--" || !tok.starts_with('-') {
                    break;
                }
                if !tok.starts_with("--") && tok[1..].contains(flag) {
                    return Err(format!("{name} -{flag} inline code is not allowed"));
                }
            }
        }
        _ => {}
    }
    Ok(())
}
