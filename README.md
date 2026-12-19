# Rattle

**Rattle is a Rust-like programming language optimised for speed.**

You write familiar Rust-style code: structs, `impl` blocks, enums with data, `match`, `Vec<T>`, `let mut`, references.
The Rattle compiler checks it and turns it into native machine code that runs as fast as hand-written C.

```rust
struct Vec2 {
    x: f64,
    y: f64,
}

impl Vec2 {
    fn len(&self) -> f64 {
        (self.x * self.x + self.y * self.y).sqrt()
    }
}

enum Shape {
    Circle(f64),
    Rect(f64, f64),
}

fn area(s: Shape) -> f64 {
    match s {
        Shape::Circle(r) => 3.14159 * r * r,
        Shape::Rect(w, h) => w * h,
    }
}

fn main() {
    let shapes = vec![Shape::Circle(1.0), Shape::Rect(2.0, 3.5)];
    let mut total = 0.0;
    for s in &shapes {
        total += area(s);
    }
    println!("total area = {:.3}", total);
    println!("length = {}", Vec2 { x: 3.0, y: 4.0 }.len());
}
```

```
$ rattle run shapes.rt
total area = 10.142
length = 5
```

## Why it's fast

Speed is the first design goal, and every part of the compiler is built around it.

- **Whole-program native code.** Rattle compiles your entire program into one C translation unit where every function is `static`, then hands it to clang or gcc at `-O3`. The optimiser sees all of your code at once, so it inlines and vectorises across every function boundary.
- **Tuned for your CPU by default.** Builds use `-march=native` (`-mcpu=native` on ARM). Use `--portable` for a binary you can copy to other machines.
- **No runtime, no GC.** Structs and enums are plain C structs and tagged unions, passed by value. A `Vec<T>` is a pointer, a length and a capacity. Nothing runs behind your back.
- **Safety checks that cost (almost) nothing.** Index bounds and division by zero are checked, as in Rust, but each check is a single branch hinted as never taken. When a loop variable provably stays inside an array, the compiler removes the check entirely. `--no-bounds-checks` removes the rest if you want the last few percent.
- **Defined, predictable arithmetic.** Integers wrap on overflow, like Rust release builds, so the optimiser never trips over undefined behaviour.

## Benchmarks

The same six programs written in Rattle, C and Rust, all printing identical output. Best of 7 interleaved runs on an Apple M5 Pro with Apple clang 21 and rustc 1.100. Lower is better.

| Benchmark | What it stresses | Rattle | C (clang -O3) | Rust (-O3) | Rattle vs C |
|---|---|---:|---:|---:|---:|
| fib | recursive calls | 0.147 s | 0.147 s | 0.148 s | 0.99x |
| sieve | 100M-element `Vec<bool>`, bounds-checked | 0.400 s | 0.405 s | 0.388 s | 0.99x |
| nbody | structs in an array, float math | 1.017 s | 1.156 s | 0.954 s | 0.88x |
| mandelbrot | tight float loops | 0.855 s | 0.853 s | 1.034 s | 1.00x |
| spectral-norm | `Vec<f64>` through references | 0.462 s | 0.459 s | 0.365 s | 1.01x |
| collatz | integer division and branches | 1.057 s | 1.056 s | 1.056 s | 1.00x |

Rattle matches C on every benchmark, and beats it on nbody, where its static bounds analysis lets clang optimise the loop better. Rust still wins spectral-norm, where its aliasing guarantees let LLVM vectorise further. That's an honest gap, and it's on the roadmap.

Reproduce them with:

```bash
cargo build --release
python3 bench/bench.py
```

## Install

You need Rust (to build the compiler) and clang or gcc (Rattle uses it as its backend). Rattle runs on macOS and Linux.

```bash
git clone https://github.com/Ralpberry-Labs/rattle-lang
cd rattle-lang
cargo install --path .
```

## Usage

```bash
rattle run program.rt            # compile and run
rattle run calc.rt -- "1 + 2"    # pass arguments to the program
rattle build program.rt -o app   # build an optimised binary
rattle check program.rt          # type-check only
rattle emit-c program.rt         # print the generated C
```

| Option | Effect |
|---|---|
| `--debug` | No optimisations, with debug info: fast to compile, easy to step through |
| `--no-bounds-checks` | Remove the remaining index checks |
| `--portable` | Don't tune for this machine's CPU |
| `--emit-c` | Keep the generated C next to the binary |

Set `RATTLE_CC` to pick the C compiler; by default Rattle tries `clang`, then `gcc`, then `cc`.

## A quick tour

Rattle reads like Rust. The full reference is in [docs/LANGUAGE.md](docs/LANGUAGE.md).

```rust
const N: i64 = 10;

fn main() {
    // Integers: i8..i64, u8..u64 (usize = u64). Floats: f32, f64. Plus bool and str.
    let mut count: u32 = 0;
    let ratio = 0.75;                 // f64
    let byte = 'A';                   // char literals are u8

    // Everything is an expression.
    let kind = if ratio > 0.5 { "high" } else { "low" };
    let size = match count {
        0 => "none",
        1..=9 => "a few",
        _ => "many",
    };

    // Vec<T> with inference, growth, indexing, and iteration.
    let mut squares = Vec::new();
    for i in 0..N {
        squares.push(i * i);
    }
    for _ in (0..3).rev() {
        count += 1;
    }
    let grid = vec![vec![0; 4]; 3];   // nested Vecs
    let table = [0u8; 16];            // fixed-size arrays

    println!("{} {} {} {} {}", kind, size, squares[9], grid[2].len(), table.len());
}
```

The compiler catches mistakes with clear errors:

```
error: use of moved value `v`
 --> example.rt:4:20
  |
4 |     println!("{}", v.len());
  |                    ^
  = note: it was moved earlier (Vec values move on assignment and when passed by value); borrow it with `&` instead, or `.clone()` it
```

What it checks:

- **Types**: no implicit numeric conversions (use `as`), with literal types inferred from context.
- **Mutability**: you can only change things declared `let mut`, or reached through `&mut`.
- **Moves**: a `Vec` (or a struct holding one) moves when assigned or passed by value; using it afterwards is an error. Plain-data structs and enums are `Copy`.
- **Exhaustive `match`**: every enum variant must be handled, or there must be a `_` arm.
- **Format strings**: `println!` placeholders are counted and type-checked at compile time.

At run time Rattle checks index bounds, division by zero, `pop()` on an empty `Vec`, `assert!` and `assert_eq!`. A failed check panics with the file and line number and exits with code 101, as Rust does.

## Examples

| File | Shows |
|---|---|
| [examples/hello.rt](examples/hello.rt) | structs, methods, enums, `match`, `Vec`, loops |
| [examples/life.rt](examples/life.rt) | Conway's Game of Life with a struct that owns a `Vec` |
| [examples/calc.rt](examples/calc.rt) | tokenizer and shunting-yard calculator, with program arguments |
| [examples/primes.rt](examples/primes.rt) | prime sieve with timing |

## How it works

```
source.rt ──lexer──▶ tokens ──parser──▶ AST ──checker──▶ typed AST ──codegen──▶ C ──clang -O3──▶ native binary
```

| Stage | File | Job |
|---|---|---|
| Lexer | [src/lexer.rs](src/lexer.rs) | tokens, numeric suffixes, escapes |
| Parser | [src/parser.rs](src/parser.rs) | recursive descent with Rust's operator precedence |
| Checker | [src/check.rs](src/check.rs) | name resolution, type inference, mutability, moves, exhaustiveness |
| Codegen | [src/codegen.rs](src/codegen.rs) | GNU C11 output, a small inlined runtime, static bounds-check elimination |
| Driver | [src/main.rs](src/main.rs) | the `rattle` command |

The compiler is about 6,500 lines of Rust with no dependencies.

## Tests

```bash
cargo test
```

The test suite runs every program in `tests/programs` with both optimised and debug builds and compares the output line by line. It also checks that every program in `tests/errors` is rejected with the right error message.

## Status and roadmap

Rattle 0.1 is a working, tested compiler for a useful subset of Rust. It's young, so here's what it doesn't do yet:

- **Generics and traits.** `Vec<T>` is built in; user-defined generic types and traits come next.
- **A full borrow checker.** Rattle checks moves and mutability, but references aren't lifetime-checked yet. Don't keep a `&` to a `Vec` element across a `push`.
- **Automatic drop.** Memory is freed with `drop(v)` or when the program exits.
- **Closures, tuples, slices, `String`, modules and `?`.**
- **An LLVM backend** that passes aliasing information along, to close the spectral-norm gap with Rust.

## License

MIT, see [LICENSE](LICENSE).
