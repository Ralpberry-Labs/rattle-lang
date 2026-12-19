fn main() {
    let limit: i64 = 10_000_000;
    let (mut best, mut best_n) = (0, 0);
    for start in 1..limit {
        let mut n = start;
        let mut steps = 0;
        while n != 1 {
            if n % 2 == 0 { n = n / 2; } else { n = 3 * n + 1; }
            steps += 1;
        }
        if steps > best { best = steps; best_n = start; }
    }
    println!("{} {}", best_n, best);
}
