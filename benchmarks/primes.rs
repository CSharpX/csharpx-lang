fn is_prime(n: i32) -> bool {
    if n < 2 {
        return false;
    }
    if n % 2 == 0 {
        return n == 2;
    }

    let mut d = 3;
    while d <= n / d {
        if n % d == 0 {
            return false;
        }
        d += 2;
    }
    true
}

fn main() {
    let mut count = 0;
    for n in 2..=1_000_000 {
        if is_prime(n) {
            count += 1;
        }
    }
    println!("{count}");
}
