//! Eight workers take successive line-aligned ranges. The atomic only
//! distributes unique indices. Thread joins publish the private tables.
#[path = "../workload-span/block.rs"]
#[allow(dead_code)]
mod block;
use block::{Routes, print_routes, read};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

const CHUNKS: usize = 64;
const JOBS: usize = 8;

fn cut(file: &mut File, at: u64, length: u64, scratch: &mut [u8]) -> io::Result<u64> {
    if at == 0 || at >= length {
        return Ok(at);
    }
    let mut pos = file.seek(SeekFrom::Start(at - 1))?;
    while pos < length {
        let n = file.read(scratch)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if let Some(hit) = scratch[..n].iter().position(|&b| b == b'\n') {
            return Ok(pos + hit as u64 + 1);
        }
        pos += n as u64;
    }
    Ok(length)
}

fn main() -> io::Result<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let path = match (args.next(), args.next()) {
        (Some(path), None) if path == "--empty" => return Ok(ExitCode::SUCCESS),
        (Some(path), None) => path,
        _ => return Ok(ExitCode::FAILURE),
    };
    let length = File::open(&path)?.metadata()?.len();
    let width = length / CHUNKS as u64;
    let next = AtomicUsize::new(0);
    let mut combined = Routes::new();
    thread::scope(|scope| -> io::Result<()> {
        let mut handles = Vec::with_capacity(JOBS);
        for _ in 0..JOBS {
            handles.push(scope.spawn(|| -> io::Result<Routes> {
                let mut file = File::open(&path)?;
                let mut scratch = [0; 4096];
                let mut routes = Routes::with_capacity(1024);
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= CHUNKS {
                        break;
                    }
                    let lo = cut(&mut file, width * i as u64, length, &mut scratch)?;
                    let hi = if i + 1 == CHUNKS {
                        length
                    } else {
                        cut(&mut file, width * (i + 1) as u64, length, &mut scratch)?
                    };
                    if lo == hi {
                        continue;
                    }
                    file.seek(SeekFrom::Start(lo))?;
                    let mut part = (&mut file).take(hi - lo);
                    read(&mut part, &mut routes, &mut 1)?;
                    if part.limit() != 0 {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                }
                Ok(routes)
            }));
        }
        for task in handles {
            for (key, row) in task.join().unwrap()? {
                let totals = combined.entry(key).or_default();
                totals.requests += row.requests;
                totals.client_errors += row.client_errors;
                totals.server_errors += row.server_errors;
                totals.bytes += row.bytes;
                totals.micros += row.micros;
                totals.peak_micros = totals.peak_micros.max(row.peak_micros);
            }
        }
        Ok(())
    })?;
    print_routes(combined)
}
