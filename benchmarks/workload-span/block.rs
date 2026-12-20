//! Safe, standard-library Rust counterpart to workload-block/Program.csxx.
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::process::ExitCode;

const BLOCK: usize = 16 * 1024;
const MAX_RECORD: usize = 1024 * 1024;

#[derive(Default)]
pub(crate) struct Totals {
    pub(crate) requests: i64,
    pub(crate) client_errors: i64,
    pub(crate) server_errors: i64,
    pub(crate) bytes: i64,
    pub(crate) micros: i64,
    pub(crate) peak_micros: i32,
}

pub(crate) type Routes = HashMap<Box<[u8]>, Totals>;

#[inline]
fn number(input: &mut &[u8], delimiter: u8) -> Result<i32, &'static str> {
    let mut value = 0_i64;
    let mut remaining = *input;
    while let Some((&b, rest)) = remaining.split_first() {
        let digit = b.wrapping_sub(b'0');
        if digit > 9 {
            if remaining.len() == input.len() {
                return Err("expected digits");
            }
            *input = match (b, delimiter) {
                (b'\r', b'\n') => rest.strip_prefix(b"\n").ok_or("incomplete CRLF")?,
                _ if b == delimiter => rest,
                _ => return Err("invalid field"),
            };
            return Ok(value as i32);
        }
        value = value * 10 + i64::from(digit);
        if value > i64::from(i32::MAX) {
            return Err("field overflow");
        }
        remaining = rest;
    }
    Err("incomplete record")
}

impl Totals {
    #[inline]
    pub(crate) fn record(
        &mut self,
        status: i32,
        bytes: i32,
        micros: i32,
    ) -> Result<(), &'static str> {
        self.requests += 1;
        if status >= 500 {
            self.server_errors += 1;
        } else if status >= 400 {
            self.client_errors += 1;
        }
        self.bytes = self
            .bytes
            .checked_add(i64::from(bytes))
            .ok_or("byte total overflow")?;
        self.micros = self
            .micros
            .checked_add(i64::from(micros))
            .ok_or("time total overflow")?;
        self.peak_micros = self.peak_micros.max(micros);
        Ok(())
    }
}

pub(crate) trait Lookup {
    fn record(
        &mut self,
        key: &[u8],
        status: i32,
        bytes: i32,
        micros: i32,
    ) -> Result<(), &'static str>;
}

impl Lookup for Routes {
    #[inline]
    fn record(
        &mut self,
        route: &[u8],
        status: i32,
        bytes: i32,
        micros: i32,
    ) -> Result<(), &'static str> {
        // Only miss paths copy and validate. A hit compares all route bytes
        // with an already validated key, even when two hashes collide.
        let totals = match self.get_mut(route) {
            Some(row) => row,
            None => {
                std::str::from_utf8(route).map_err(|_| "invalid UTF-8")?;
                self.entry(route.into()).or_default()
            }
        };
        totals.record(status, bytes, micros)
    }
}

fn parse(mut input: &[u8], routes: &mut impl Lookup, line: &mut u64) -> Result<(), &'static str> {
    while !input.is_empty() {
        let n = input.iter().position(|&b| b < 32).ok_or("invalid route")?;
        let (route, rest) = input.split_at(n);
        input = rest.strip_prefix(b"\t").ok_or("invalid route")?;
        if route.is_empty() {
            return Err("empty route");
        }
        let status = number(&mut input, b'\t')?;
        let bytes = number(&mut input, b'\t')?;
        let micros = number(&mut input, b'\n')?;

        routes.record(route, status, bytes, micros)?;
        *line += 1;
    }
    Ok(())
}

pub(crate) fn read(file: impl Read, routes: &mut Routes, line: &mut u64) -> io::Result<()> {
    read_buffered(file, routes, line, &mut vec![0_u8; BLOCK])
}

pub(crate) fn read_buffered(
    mut file: impl Read,
    routes: &mut impl Lookup,
    line: &mut u64,
    buffer: &mut Vec<u8>,
) -> io::Result<()> {
    assert!(buffer.len() >= BLOCK && buffer.len() <= MAX_RECORD);
    let read_size = buffer.len();
    let mut pending = 0;
    loop {
        if pending == buffer.len() {
            if pending == MAX_RECORD {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "record too long",
                ));
            }
            buffer.resize((pending * 2).min(MAX_RECORD), 0);
        }
        let room = (buffer.len() - pending).min(read_size);
        let count = file.read(&mut buffer[pending..pending + room])?;
        let filled = pending + count;
        let data = if count == 0 {
            if pending == 0 {
                break;
            }
            if buffer[pending - 1] == b'\r' {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "incomplete CRLF",
                ));
            }
            buffer[pending] = b'\n';
            &buffer[..=pending]
        } else if let Some(pos) = buffer[pending..filled].iter().rposition(|&b| b == b'\n') {
            &buffer[..=pending + pos]
        } else {
            pending = filled;
            continue;
        };
        parse(data, routes, line).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if count == 0 {
            break;
        }
        let end = data.len();
        buffer.copy_within(end..filled, 0);
        pending = filled - end;
    }
    Ok(())
}

fn main() -> io::Result<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let path = match (args.next(), args.next()) {
        (Some(path), None) if path == "--empty" => return Ok(ExitCode::SUCCESS),
        (Some(path), None) => path,
        _ => {
            eprintln!("Usage: block INPUT_PATH");
            return Ok(ExitCode::FAILURE);
        }
    };
    let mut routes = Routes::with_capacity(1024);
    let mut line = 1;
    if let Err(error) = read(File::open(path)?, &mut routes, &mut line) {
        if error.kind() != io::ErrorKind::InvalidData {
            return Err(error);
        }
        eprintln!("Line {line}: {error}");
        return Ok(ExitCode::from(2));
    }
    print_routes(routes)
}

pub(crate) fn print_routes(routes: Routes) -> io::Result<ExitCode> {
    let mut output = io::stdout().lock();
    for (route, row) in routes {
        output.write_all(&route)?;
        writeln!(
            output,
            "\t{}\t{}\t{}\t{}\t{}\t{}",
            row.requests,
            row.client_errors,
            row.server_errors,
            row.bytes,
            row.micros,
            row.peak_micros
        )?;
    }
    Ok(ExitCode::SUCCESS)
}
