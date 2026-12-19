# The Rattle language, version 0.1

Rattle is a Rust-like language optimised for speed. This page lists everything the 0.1 compiler accepts. Anything Rust has that isn't on this page isn't supported yet, and the compiler says so with an error.

A program is a single `.rt` file with a `fn main()`.

## Items

```rust
const LIMIT: i64 = 1_000;              // numbers, bool or str; may use other consts
struct Point { x: f64, y: f64 }        // `pub` is accepted and ignored
enum Cell { Empty, Wall, Coin(i64) }   // unit and tuple-like variants
impl Point {
    fn origin() -> Point { Point { x: 0.0, y: 0.0 } }   // associated function
    fn norm(&self) -> f64 { (self.x * self.x + self.y * self.y).sqrt() }
    fn shift(&mut self, dx: f64) { self.x += dx; }
    fn into_x(self) -> f64 { self.x }
}
#[inline]                              // forces inlining; other attributes are ignored
fn square(x: i64) -> i64 { x * x }
fn main() { }                          // may also return i32 or i64 as the exit code
```

Inside an `impl`, `Self` names the type: `Self { x, y }`, `Self::Coin(1)`, `-> Self`.

## Types

| Type | Notes |
|---|---|
| `i8` `i16` `i32` `i64` `u8` `u16` `u32` `u64` | `usize` is `u64`, `isize` is `i64` |
| `f32` `f64` | |
| `bool` | |
| `str` | an immutable string; literals like `"hi"` |
| `()` | unit, the type of statements |
| `[T; N]` | a fixed-size array; `N` is a literal or a `const` |
| `Vec<T>` | a growable array |
| `&T`, `&mut T` | references |
| structs and enums | declared in your program |

Structs, enums and arrays made only of plain data are `Copy`. Anything that holds a `Vec` moves instead.

There are no implicit conversions between number types. Write `x as f64`. Integer literals take their type from context and default to `i64`. Float literals default to `f64`. An integer literal also works where a float is expected (`let x: f64 = 1;`). Suffixes work too: `10u8`, `2.5f32`.

## Expressions and statements

Blocks, `if` and `match` are expressions, and the last expression of a block is its value.

```rust
let mut x = 5;                    // `let mut` to allow changes; shadowing is allowed
let y: u32 = 7;                   // optional type annotation
let label = if x > 3 { "big" } else { "small" };
let v = { let a = 2; a * a };
x += 1;                           // += -= *= /= %= &= |= ^= <<= >>=
```

Operators, from tightest to loosest binding: method calls, field access and indexing; unary `-` `!` `*` `&` `&mut`; `as`; `*` `/` `%`; `+` `-`; `<<` `>>`; `&`; `^`; `|`; comparisons (these can't be chained); `&&`; `||`; ranges `..` `..=`; assignment.

- Integer arithmetic wraps on overflow.
- Integer `/` and `%` panic on a zero divisor.
- Shift amounts are masked to the type's width.
- `!` on an integer is bitwise NOT.
- `str` supports `==` and `!=`.

### Loops

```rust
while cond { }
loop { if done { break; } }              // `break` and `continue` work in every loop
for i in 0..n { }                        // exclusive range
for i in 1..=n { }                       // inclusive range, safe up to the type's maximum
for i in (0..n).rev() { }                // counting down
for x in &v { }                          // a Vec, array or str, element by element (by value)
for x in v.iter() { }                    // the same
```

### Match

```rust
match value {
    0 => "zero",
    1 | 2 => "small",                    // alternatives
    3..=9 => "medium",                   // integer and char ranges
    n if n < 0 => "negative",            // guards
    _ => "large",
}

match shape {
    Shape::Circle(r) => r * r,
    Shape::Rect(w, _) => w,              // `_` ignores a field
    Shape::Poly(..) => 0.0,              // `..` ignores the rest
    Dot => 0.0,                          // the enum name may be left out
}
```

You can match on integers (including `u8` char literals like `'a'`), on `bool` and on enums, including through a reference. Every match must be exhaustive.

## References and moves

`&x` and `&mut x` borrow, and `*r` dereferences. Field access, indexing and method calls dereference automatically. Methods take `self`, `&self` or `&mut self`, and the receiver is borrowed for you when needed.

The checker enforces:

- You can only change a variable declared `let mut`, or something reached through a `&mut` reference.
- A `Vec`, or a struct or enum holding one, moves when it's assigned, passed by value or returned. Using it after the move is an error, and so is moving a value declared outside a loop from inside the loop. Assigning a new value makes the variable usable again.
- You can't move a `Vec` out of an index, a field or a reference. Borrow it, or call `.clone()`.

References aren't lifetime-checked in 0.1. Don't keep a reference into a `Vec` across a `push` that might reallocate it.

## Vec

```rust
let mut v: Vec<i64> = Vec::new();        // the element type can also be inferred from later use
let v2 = Vec::<f64>::with_capacity(100);
let v3 = vec![1, 2, 3];
let zeros = vec![0.0; 1_000_000];        // all-zero fills use calloc: they're nearly free
let grid = vec![vec![0; 8]; 8];          // each row is its own copy
```

| Method | |
|---|---|
| `v.push(x)` | append |
| `v.pop()` | remove and return the last element; panics if empty |
| `v.len()`, `v.is_empty()` | length is an `i64` |
| `v[i]`, `v[i] = x` | bounds-checked |
| `v.last()` | last element; panics if empty |
| `v.swap(i, j)`, `v.truncate(n)`, `v.clear()` | |
| `v.clone()` | a deep copy (elements must be `Copy`, or `Vec`s of `Copy`) |
| `drop(v)` | free the memory now |

Arrays support `a[i]`, `a.len()` and iteration. Strings support `s.len()`, `s[i]` (a `u8`), iteration over bytes, `s.parse_i64()` and `s.parse_f64()`.

## Numbers

Float methods: `sqrt cbrt sin cos tan asin acos atan sinh cosh tanh abs floor ceil round trunc exp exp2 ln log2 log10`, plus `powf(f) powi(i32) min(f) max(f) atan2(f) hypot(f)`.

Integer methods: `abs()` (signed types), `min(x)`, `max(x)` and `pow(u32)`.

## Built-in macros and functions

| | |
|---|---|
| `println!("x = {}, y = {:.2}", x, y)` | also `print!`, `eprintln!` and `eprint!`; `{{` and `}}` print braces |
| `panic!("bad value {}", v)` | also `unreachable!()` and `todo!()` |
| `assert!(cond)`, `assert!(cond, "msg {}", x)`, `assert_eq!(a, b)` | |
| `now_ns()` | monotonic clock in nanoseconds |
| `args_len()`, `arg(i)` | command-line arguments; `arg(0)` is the program |
| `exit(code)` | flush output and exit |
| `black_box(x)` | hide a value from the optimiser, for benchmarks |

Format placeholders are checked against the arguments at compile time. `{}` prints numbers, bools and str. A float prints the shortest text that reads back to the same value, never in exponent form, just as Rust does. `{:.N}` sets a fixed precision for floats.

## Compiling

Rattle generates one GNU C11 file and builds it with clang or gcc. It uses `-O3 -march=native -fwrapv -fno-math-errno` by default, or `-O0 -g` with `--debug`. Index checks are removed at compile time when a loop variable provably stays in range. `--no-bounds-checks` removes the remaining ones.

A failed check prints `panic at file.rt:LINE: message` to stderr and exits with code 101.
