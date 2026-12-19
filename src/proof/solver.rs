//! One isolated Z3 process per query. Only an exact, successful "unsat"
//! response discharges a refutation. Any protocol or process error fails closed.
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::HashMap,
    io::{Read, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[derive(Debug)]
pub(super) enum Answer {
    Unsat,
    Sat(Vec<String>),
}

pub(super) fn deadline(timeout_ms: u64) -> Result<Instant> {
    Instant::now()
        .checked_add(Duration::from_millis(timeout_ms))
        .context("proof timeout is too large")
}

fn remaining(end: Instant) -> Result<Duration> {
    end.checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .context("proof process timed out")
}

const MAX_OUTPUT: u64 = 1024 * 1024;

fn read(stream: impl Read) -> Result<String> {
    let mut bytes = Vec::new();
    stream.take(MAX_OUTPUT + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_OUTPUT,
        "proof process output too large"
    );
    String::from_utf8(bytes).context("non-UTF-8 output from proof process")
}

// Drain stdout and stderr concurrently, including while sending the script.
// The deadline applies to all three pipes as well as the child's exit. Never
// wait indefinitely for a pipe inherited by a descendant of a solver wrapper.
pub(super) fn run(cmd: &mut Command, script: String, end: Instant) -> Result<String> {
    enum Pipe {
        Sent,
        Out(String),
        Err(String),
    }
    remaining(end)?;
    let tool = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("could not start {tool}. Install {tool} and put it on PATH"))?;
    let response = (|| {
        let mut input = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let (tx, rx) = mpsc::channel::<Result<Pipe>>();
        let out = tx.clone();
        let err = tx.clone();
        thread::Builder::new().spawn(move || {
            let _ = out.send(read(stdout).map(Pipe::Out));
        })?;
        thread::Builder::new().spawn(move || {
            let _ = err.send(read(stderr).map(Pipe::Err));
        })?;
        thread::Builder::new().spawn(move || {
            let _ = tx.send(
                input
                    .write_all(script.as_bytes())
                    .context("sending proof input")
                    .map(|()| Pipe::Sent),
            );
        })?;
        let (mut stdout, mut stderr) = (String::new(), String::new());
        for _ in 0..3 {
            let result = rx.recv_timeout(remaining(end)?).map_err(|err| match err {
                mpsc::RecvTimeoutError::Timeout => anyhow::anyhow!("proof process timed out"),
                mpsc::RecvTimeoutError::Disconnected => anyhow::anyhow!("proof I/O worker stopped"),
            })?;
            match result? {
                Pipe::Out(s) => stdout = s,
                Pipe::Err(s) => stderr = s,
                Pipe::Sent => {}
            }
        }
        let status = loop {
            let delay = remaining(end)?.min(Duration::from_millis(1));
            if let Some(status) = child.try_wait()? {
                break status;
            }
            thread::sleep(delay);
        };
        if !status.success() || !stderr.trim().is_empty() {
            let detail = if stderr.trim().is_empty() {
                // Lean writes both successful #print reports and errors to
                // stdout. Keep the failing location even in a long replay.
                stdout
                    .lines()
                    .skip_while(|line| line.starts_with("'csxx_"))
                    .take(8)
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                stderr
            };
            bail!(
                "{tool} failed ({status}): {}",
                detail.trim().chars().take(512).collect::<String>()
            );
        }
        Ok(stdout)
    })();
    if response.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    response
}

pub(super) fn version(timeout_ms: u64) -> Result<String> {
    let text = run(
        Command::new("z3").arg("-version"),
        String::new(),
        deadline(timeout_ms)?,
    )?;
    let version = text.trim();
    ensure!(
        version.len() <= 256
            && version.starts_with("Z3 version ")
            && !version.contains(['\r', '\n']),
        "unexpected Z3 version response"
    );
    Ok(version.to_owned())
}

fn query(script: &str, variables: &[String]) -> String {
    let mut query = script.to_owned();
    if !query.ends_with('\n') {
        query.push('\n');
    }
    query.push_str("(check-sat)\n");
    if !variables.is_empty() {
        query.push_str("(get-value (");
        query.push_str(&variables.join(" "));
        query.push_str("))\n");
    }
    query.push_str("(exit)\n");
    query
}

pub(super) fn script_for_check(script: &str) -> String {
    query(script, &[])
}

pub(super) fn solve(script: &str, variables: &[String], timeout_ms: u64) -> Result<Answer> {
    let end = deadline(timeout_ms)?;
    ask(script, variables, |text| {
        run(Command::new("z3").args(["-in", "-smt2"]), text, end)
    })
}

fn ask(
    script: &str,
    variables: &[String],
    mut check: impl FnMut(String) -> Result<String>,
) -> Result<Answer> {
    match check(script_for_check(script))?.trim_ascii() {
        "unsat" => Ok(Answer::Unsat),
        "sat" if variables.is_empty() => Ok(Answer::Sat(Vec::new())),
        "sat" => {
            // Only compiler-generated identifiers enter get-value. A second
            // query must again be satisfiable and produce the entire model.
            ensure!(
                variables.iter().all(|v| v
                    .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                    && v.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')),
                "invalid Z3 model identifier"
            );
            let response = check(query(script, variables))?;
            Ok(Answer::Sat(model(&response, variables)?))
        }
        "unknown" => bail!("Z3 returned unknown"),
        _ => bail!("expected a single sat or unsat response from Z3"),
    }
}

// For counterexamples, retain the exact width even when Z3 prints a small
// decimal numeral instead of leading zeroes in hexadecimal or binary.
pub(super) fn bits(value: &str) -> Option<(u64, u32)> {
    let (n, width) = if let Some(digits) = value.strip_prefix("#x") {
        if !matches!(digits.len(), 2 | 8 | 16) || !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        (
            u64::from_str_radix(digits, 16).ok()?,
            digits.len() as u32 * 4,
        )
    } else if let Some(digits) = value.strip_prefix("#b") {
        if !matches!(digits.len(), 8 | 32 | 64) || !digits.bytes().all(|c| matches!(c, b'0' | b'1'))
        {
            return None;
        }
        (u64::from_str_radix(digits, 2).ok()?, digits.len() as u32)
    } else {
        let (digits, width) = value
            .strip_prefix("(_ bv")?
            .strip_suffix(')')?
            .split_once(' ')?;
        if !matches!(width, "8" | "32" | "64")
            || !digits.bytes().all(|c| c.is_ascii_digit())
            || digits.len() > 1 && digits.starts_with('0')
        {
            return None;
        }
        (digits.parse().ok()?, width.parse().ok()?)
    };
    (width == 64 || n < (1_u64 << width)).then_some((n, width))
}

fn model(text: &str, variables: &[String]) -> Result<Vec<String>> {
    let tokens = text.replace('(', " ( ").replace(')', " ) ");
    let mut it = tokens.split_ascii_whitespace();
    ensure!(
        it.next() == Some("sat") && it.next() == Some("("),
        "missing satisfying Z3 model"
    );
    let mut values = HashMap::new();
    for _ in variables {
        ensure!(it.next() == Some("("), "missing Z3 variable");
        let name = it.next().context("missing Z3 variable name")?;
        let token = it.next().context("missing Z3 variable value")?;
        let value = if token == "(" {
            ensure!(it.next() == Some("_"), "invalid Z3 numeral");
            let n = it.next().context("missing Z3 numeral")?;
            let width = it.next().context("missing Z3 width")?;
            ensure!(it.next() == Some(")"), "invalid Z3 numeral");
            format!("(_ {n} {width})")
        } else {
            token.to_owned()
        };
        ensure!(
            matches!(value.as_str(), "true" | "false") || bits(&value).is_some(),
            "invalid Z3 model value"
        );
        ensure!(
            it.next() == Some(")") && values.insert(name, value).is_none(),
            "invalid or repeated Z3 variable"
        );
    }
    ensure!(
        it.next() == Some(")") && it.next().is_none(),
        "trailing or incomplete Z3 response"
    );
    variables
        .iter()
        .map(|v| values.remove(v.as_str()).context("unexpected Z3 variable"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_exact_status_can_prove_a_goal() {
        let names = ["v0".to_owned()];
        assert!(matches!(
            ask("", &names, |_| Ok("unsat\r\n".into())),
            Ok(Answer::Unsat)
        ));
        assert!(matches!(ask("", &[], |_| Ok("sat".into())), Ok(Answer::Sat(v)) if v.is_empty()));
        for invalid in [
            "",
            "unknown",
            "unsat?",
            "(error)\nunsat",
            "sat\nunsat",
            "unsat\nunsat",
        ] {
            assert!(
                ask("", &names, |_| Ok(invalid.into())).is_err(),
                "{invalid:?}"
            );
        }
    }

    #[test]
    fn get_value_rechecks_the_exact_query_and_orders_bindings() {
        let script = "(assert true) ; trailing comment";
        let names = ["v0".into(), "v1".into(), "v2".into()];
        let mut requests = Vec::new();
        let result = ask(script, &names, |text| {
            requests.push(text);
            Ok(if requests.len() == 1 {
                "sat"
            } else {
                "sat\n((v1 #x0000000A)\n (v2 (_ bv15 64)) (v0 false))"
            }
            .into())
        })
        .unwrap();
        assert_eq!(
            requests,
            [
                format!("{script}\n(check-sat)\n(exit)\n"),
                format!("{script}\n(check-sat)\n(get-value (v0 v1 v2))\n(exit)\n")
            ]
        );
        assert!(
            matches!(result, Answer::Sat(values) if values == ["false", "#x0000000A", "(_ bv15 64)"])
        );
    }

    #[test]
    fn bad_models_never_turn_into_proofs_or_counterexamples() {
        let names = ["v0".into(), "v1".into()];
        for invalid in [
            "unsat",
            "unknown",
            "sat ((v0 true))",
            "sat ((v0 true) (v0 true))",
            "sat ((v0 true) (v1 #x00)",
            "sat ((v0 true) (v1 foo))",
            "sat ((v0 false) (v2 true))",
            "sat ((v0 true) (v1 false)) unsat",
            "sat ((v0 true) (v1 false) (v2 true))",
            "sat ((v0 true) (v1 (_ bv256 8)))",
        ] {
            assert!(model(invalid, &names).is_err(), "{invalid:?}");
        }
        let mut count = 0;
        assert!(
            ask("", &["v0) (exit".into()], |_| {
                count += 1;
                Ok("sat".to_owned())
            })
            .is_err()
        );
        assert_eq!(count, 1);
    }

    #[test]
    fn bitvector_values_are_width_checked() {
        assert_eq!(bits("#b11110000"), Some((240, 8)));
        assert_eq!(bits("#x80000000"), Some((1 << 31, 32)));
        assert_eq!(bits("(_ bv18446744073709551615 64)"), Some((u64::MAX, 64)));
        for invalid in [
            "#b00000002",
            "#x0",
            "#x+f",
            "(_ bv1 0)",
            "(_ bv00 8)",
            "(_ bv256 8)",
            "(_ bv18446744073709551616 64)",
        ] {
            assert_eq!(bits(invalid), None);
        }
    }

    #[test]
    fn output_and_time_are_bounded() {
        assert!(read(std::io::repeat(b' ')).is_err());
        assert!(read(&b"unsat\xff"[..]).is_err());
        assert!(version(0).is_err());
        assert!(solve("", &[], 0).is_err());
    }

    #[test]
    #[cfg(unix)]
    fn solver_subprocess_failures_do_not_discharge_proofs() {
        for script in ["echo unsat; exit 1", "echo unsat; echo error >&2"] {
            assert!(
                run(
                    Command::new("sh").args(["-c", script]),
                    String::new(),
                    deadline(2000).unwrap()
                )
                .is_err()
            );
        }
        let err = run(
            Command::new("sleep").arg("4"),
            "x".repeat(2_000_000),
            deadline(100).unwrap(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("timed out"));
    }
}
