//! Eight equal-size nominal partitions. Use the existing checked block
//! parser in each worker, then join before printing any output.
#[path = "../workload-span/block.rs"]
#[allow(dead_code)]
mod block;
use block::{Routes, print_routes, read};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::process::ExitCode;
use std::thread;

const JOBS: usize = 8;

fn main() -> io::Result<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let path = match (args.next(), args.next()) {
        (Some(path), None) if path == "--empty" => return Ok(ExitCode::SUCCESS),
        (Some(path), None) => path,
        _ => return Ok(ExitCode::FAILURE),
    };
    let mut file = File::open(&path)?;
    let length = file.metadata()?.len();
    let mut cuts = [0; JOBS + 1];
    let mut scratch = [0; 4096];
    cuts[JOBS] = length;
    for (i, cut) in cuts.iter_mut().enumerate().take(JOBS).skip(1) {
        let at = length / JOBS as u64 * i as u64;
        if at == 0 {
            continue;
        }
        let mut cursor = file.seek(SeekFrom::Start(at - 1))?;
        *cut = loop {
            let n = file.read(&mut scratch)?;
            if n == 0 {
                break cursor;
            }
            if let Some(j) = scratch[..n].iter().position(|&b| b == b'\n') {
                break cursor + j as u64 + 1;
            }
            cursor += n as u64;
        };
    }
    let mut combined = Routes::new();
    thread::scope(|scope| -> io::Result<()> {
        let mut handles = Vec::with_capacity(JOBS);
        for bounds in cuts.windows(2) {
            let path = &path;
            handles.push(scope.spawn(move || -> io::Result<Routes> {
                let mut routes = Routes::with_capacity(1024);
                if bounds[0] != bounds[1] {
                    let mut file = File::open(path)?;
                    file.seek(SeekFrom::Start(bounds[0]))?;
                    let mut part = file.take(bounds[1] - bounds[0]);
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
