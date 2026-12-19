use std::collections::HashMap;
use std::io::{self, BufRead};

#[derive(Default)]
struct Totals {
    requests: i64,
    client_errors: i64,
    server_errors: i64,
    bytes: i64,
    micros: i64,
    peak_micros: i32,
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--empty") {
        return;
    }

    let mut routes = HashMap::<String, Totals>::new();
    let mut line = String::new();
    let mut input = io::stdin().lock();
    loop {
        line.clear();
        if input.read_line(&mut line).unwrap() == 0 {
            break;
        }
        let record = line.strip_suffix('\n').unwrap_or(&line);
        let record = record.strip_suffix('\r').unwrap_or(record);
        let mut fields = record.split('\t');
        let route = fields.next().unwrap();
        let status: i32 = fields.next().unwrap().parse().unwrap();
        let bytes: i32 = fields.next().unwrap().parse().unwrap();
        let micros: i32 = fields.next().unwrap().parse().unwrap();
        if fields.next().is_some() {
            std::process::exit(2);
        }

        let totals = match routes.get_mut(route) {
            Some(row) => row,
            None => routes.entry(route.to_owned()).or_default(),
        };
        totals.requests += 1;
        if status >= 500 {
            totals.server_errors += 1;
        } else if status >= 400 {
            totals.client_errors += 1;
        }
        totals.bytes += i64::from(bytes);
        totals.micros += i64::from(micros);
        totals.peak_micros = totals.peak_micros.max(micros);
    }

    for (route, row) in routes {
        println!(
            "{route}\t{}\t{}\t{}\t{}\t{}\t{}",
            row.requests,
            row.client_errors,
            row.server_errors,
            row.bytes,
            row.micros,
            row.peak_micros
        );
    }
}
