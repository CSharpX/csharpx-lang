//! Eight workers take successive line-aligned ranges. The atomic only
//! distributes unique indices. Thread joins publish the private tables.
#[path = "../workload-span/block.rs"]
#[allow(dead_code)]
mod block;
use block::{Lookup, Routes, Totals, print_routes, read_buffered};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

const CHUNKS: usize = 64;
const JOBS: usize = 8;

// IDs keep the direct table valid across reallocations. The backing map
// owns every route, including keys displaced from the direct table.
#[derive(Clone, Copy, Default)]
struct Entry {
    first: u64,
    last: u64,
    length: usize,
    index: usize,
}

struct Table {
    recent: Vec<Entry>,
    ids: HashMap<Box<[u8]>, usize>,
    rows: Vec<Totals>,
}

impl Table {
    #[inline]
    fn resolve(&mut self, key: &[u8]) -> Result<usize, &'static str> {
        if let Some(&index) = self.ids.get(key) {
            return Ok(index);
        }
        std::str::from_utf8(key).map_err(|_| "invalid UTF-8")?;
        let id = self.rows.len();
        self.ids.insert(key.into(), id);
        self.rows.push(Totals::default());
        Ok(id)
    }
}

impl Lookup for Table {
    #[inline]
    fn record(
        &mut self,
        key: &[u8],
        status: i32,
        bytes: i32,
        micros: i32,
    ) -> Result<(), &'static str> {
        let length = key.len();
        let index = if (8..=16).contains(&length) {
            let first = u64::from_le_bytes(key[..8].try_into().unwrap());
            let last = u64::from_le_bytes(key[length - 8..].try_into().unwrap());
            let mix = (first ^ last.wrapping_mul(11400714819323198485))
                .wrapping_mul(14029467366897019727);
            let slot = ((mix >> 50) ^ mix) as usize & (self.recent.len() - 1);
            let hit = self.recent[slot];
            if (hit.first, hit.last, hit.length) == (first, last, length) {
                hit.index
            } else {
                let index = self.resolve(key)?;
                self.recent[slot] = Entry {
                    first,
                    last,
                    length,
                    index,
                };
                index
            }
        } else {
            self.resolve(key)?
        };
        self.rows[index].record(status, bytes, micros)
    }
}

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
            handles.push(scope.spawn(|| -> io::Result<Table> {
                let mut file = File::open(&path)?;
                let mut scratch = [0; 512];
                let mut routes = Table {
                    recent: vec![Entry::default(); 2048],
                    ids: HashMap::with_capacity(1024),
                    rows: Vec::with_capacity(1024),
                };
                let mut block = vec![0_u8; 64 * 1024];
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
                    read_buffered(&mut part, &mut routes, &mut 1, &mut block)?;
                    if part.limit() != 0 {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                }
                Ok(routes)
            }));
        }
        for task in handles {
            let table = task.join().unwrap()?;
            for (key, id) in table.ids {
                let row = &table.rows[id];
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
