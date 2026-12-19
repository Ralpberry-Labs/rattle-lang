fn main() {
    let size: i64 = 4000;
    let max_iter = 100;
    let mut inside: i64 = 0;
    for py in 0..size {
        let ci = 2.0 * (py as f64) / (size as f64) - 1.0;
        for px in 0..size {
            let cr = 2.0 * (px as f64) / (size as f64) - 1.5;
            let (mut zr, mut zi) = (0.0f64, 0.0f64);
            let mut n = 0;
            while n < max_iter && zr * zr + zi * zi <= 4.0 {
                let t = zr * zr - zi * zi + cr;
                zi = 2.0 * zr * zi + ci;
                zr = t;
                n += 1;
            }
            if n == max_iter { inside += 1; }
        }
    }
    println!("{}", inside);
}
