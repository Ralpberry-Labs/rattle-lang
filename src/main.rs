//! The `rattle` command: check, build and run Rattle programs.

mod ast;
mod check;
mod codegen;
mod error;
mod lexer;
mod parser;

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::{exit, Command};

const VERSION: &str = env!("CARGO_PKG_VERSION");

const USAGE: &str = "\
rattle - a Rust-like language built for speed

USAGE:
    rattle run <file.rt> [options] [-- program args...]
    rattle build <file.rt> [-o <output>] [options]
    rattle check <file.rt>
    rattle emit-c <file.rt> [options]

OPTIONS:
    --debug              Build without optimisations, with debug info
    --no-bounds-checks   Remove index bounds checks (fastest, unchecked)
    --portable           Do not tune for this machine's CPU (-march=native)
    --emit-c             Also write the generated C next to the binary
    -o <path>            Output path for `build`
    -h, --help           Show this help
    -V, --version        Show the version

ENVIRONMENT:
    RATTLE_CC            C compiler to use (default: clang, then gcc, then cc)
";

struct Options {
    cmd: String,
    file: PathBuf,
    out: Option<PathBuf>,
    debug: bool,
    bounds: bool,
    portable: bool,
    emit_c: bool,
    prog_args: Vec<String>,
}

fn die(msg: &str) -> ! {
    eprintln!("rattle: {}", msg);
    exit(2);
}

fn parse_args() -> Options {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" || args[0] == "help" {
        print!("{}", USAGE);
        exit(0);
    }
    if args[0] == "-V" || args[0] == "--version" {
        println!("rattle {}", VERSION);
        exit(0);
    }
    let cmd = args[0].clone();
    if !["run", "build", "check", "emit-c"].contains(&cmd.as_str()) {
        die(&format!("unknown command `{}` (try `rattle --help`)", cmd));
    }
    let mut o = Options {
        cmd,
        file: PathBuf::new(),
        out: None,
        debug: false,
        bounds: true,
        portable: false,
        emit_c: false,
        prog_args: vec![],
    };
    let mut i = 1;
    let mut have_file = false;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "--" => {
                o.prog_args = args[i + 1..].to_vec();
                break;
            }
            "--debug" => o.debug = true,
            "--release" => o.debug = false,
            "--no-bounds-checks" => o.bounds = false,
            "--portable" => o.portable = true,
            "--emit-c" => o.emit_c = true,
            "-o" => {
                i += 1;
                if i >= args.len() {
                    die("`-o` needs a path");
                }
                o.out = Some(PathBuf::from(&args[i]));
            }
            _ if a.starts_with('-') => die(&format!("unknown option `{}`", a)),
            _ => {
                if have_file {
                    if o.cmd == "run" {
                        o.prog_args = args[i..].to_vec();
                        break;
                    }
                    die("only one source file is supported");
                }
                o.file = PathBuf::from(a);
                have_file = true;
            }
        }
        i += 1;
    }
    if !have_file {
        die("missing source file");
    }
    o
}

/// Front end: source text to C. Prints errors and exits on failure.
fn compile_to_c(path: &Path, bounds: bool) -> String {
    let src = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => die(&format!("cannot read {}: {}", path.display(), e)),
    };
    let fname = path.display().to_string();
    let color = std::io::stderr().is_terminal();
    let fail = |e: error::CompileError| -> ! {
        eprint!("{}", e.render(&fname, &src, color));
        exit(1);
    };
    let toks = lexer::lex(&src).unwrap_or_else(|e| fail(e));
    let mut prog = parser::parse(toks).unwrap_or_else(|e| fail(e));
    let mut ck = check::Checker::new();
    ck.check_program(&mut prog).unwrap_or_else(|e| fail(e));
    let opts = codegen::Opts {
        bounds_checks: bounds,
        file: fname.clone(),
    };
    codegen::Gen::new(&ck, &opts)
        .program(&prog)
        .unwrap_or_else(|e| fail(e))
}

fn find_cc() -> String {
    if let Ok(cc) = std::env::var("RATTLE_CC") {
        return cc;
    }
    for cand in ["clang", "gcc", "cc"] {
        let ok = Command::new(cand)
            .arg("--version")
            .output()
            .map(|o| {
                let s = String::from_utf8_lossy(&o.stdout).to_lowercase();
                o.status.success()
                    && (s.contains("clang") || s.contains("gcc") || s.contains("free software"))
            })
            .unwrap_or(false);
        if ok {
            return cand.to_string();
        }
    }
    die("no C compiler found: install clang or gcc, or set RATTLE_CC");
}

fn cc_flags(debug: bool, portable: bool) -> Vec<String> {
    let mut f: Vec<String> = vec![
        "-std=gnu11".into(),
        "-w".into(),
        "-fwrapv".into(),
        "-fno-strict-aliasing".into(),
    ];
    if debug {
        f.extend(["-O0".into(), "-g".into()]);
    } else {
        f.extend([
            "-O3".into(),
            "-fno-math-errno".into(),
            "-fomit-frame-pointer".into(),
        ]);
        if !portable {
            if cfg!(target_arch = "aarch64") {
                f.push("-mcpu=native".into());
            } else {
                f.push("-march=native".into());
            }
        }
    }
    f
}

fn temp_dir() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let d = std::env::temp_dir().join(format!("rattle-{}-{}", std::process::id(), nanos));
    std::fs::create_dir_all(&d).unwrap_or_else(|e| die(&format!("cannot create temp dir: {}", e)));
    d
}

fn build_binary(c: &str, c_path: &Path, exe: &Path, o: &Options) {
    std::fs::write(c_path, c)
        .unwrap_or_else(|e| die(&format!("cannot write {}: {}", c_path.display(), e)));
    let cc = find_cc();
    let status = Command::new(&cc)
        .args(cc_flags(o.debug, o.portable))
        .arg(c_path)
        .arg("-o")
        .arg(exe)
        .arg("-lm")
        .status()
        .unwrap_or_else(|e| die(&format!("cannot run C compiler `{}`: {}", cc, e)));
    if !status.success() {
        die(&format!(
            "the C compiler `{}` failed on generated code. This is a Rattle bug; please report it with your program.",
            cc
        ));
    }
}

fn main() {
    let o = parse_args();
    match o.cmd.as_str() {
        "check" => {
            compile_to_c(&o.file, true);
            eprintln!("ok: {}", o.file.display());
        }
        "emit-c" => {
            print!("{}", compile_to_c(&o.file, o.bounds));
        }
        "build" => {
            let c = compile_to_c(&o.file, o.bounds);
            let exe = o.out.clone().unwrap_or_else(|| {
                let stem = o
                    .file
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or("a".into());
                PathBuf::from(stem)
            });
            let c_path = if o.emit_c {
                exe.with_extension("c")
            } else {
                temp_dir().join("main.c")
            };
            build_binary(&c, &c_path, &exe, &o);
            if !o.emit_c {
                let _ = std::fs::remove_dir_all(c_path.parent().unwrap());
            }
            eprintln!("built {}", exe.display());
        }
        "run" => {
            let c = compile_to_c(&o.file, o.bounds);
            let dir = temp_dir();
            let c_path = dir.join("main.c");
            let exe = dir.join("main");
            build_binary(&c, &c_path, &exe, &o);
            let status = Command::new(&exe).args(&o.prog_args).status();
            let _ = std::fs::remove_dir_all(&dir);
            match status {
                Ok(s) => exit(s.code().unwrap_or(1)),
                Err(e) => die(&format!("cannot run program: {}", e)),
            }
        }
        _ => unreachable!(),
    }
}
