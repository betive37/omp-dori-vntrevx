//! Embed the OMP modules (IR req. 6). Raw Deflate has no file names or timestamps.

use std::io::Write;
use std::path::PathBuf;

use flate2::{Compression, write::DeflateEncoder};

fn pack(path: PathBuf, source: std::fmt::Arguments<'_>) -> std::io::Result<()> {
    let mut data = DeflateEncoder::new(std::fs::File::create(path)?, Compression::best());
    data.write_fmt(source)?;
    data.finish()?;
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=extension/cataly.ts");
    println!("cargo::rerun-if-changed=extension/worker-memory.ts");
    let source = include_str!("extension/cataly.ts");
    let (before, after) = source
        .split_once("const VERSION = \"0.0.0-source\";")
        .ok_or("missing OMP bridge version declaration")?;
    let out = PathBuf::from(std::env::var_os("OUT_DIR").ok_or("missing OUT_DIR")?);
    pack(
        out.join("cataly.ts.deflate"),
        format_args!(
            "{before}const VERSION = \"{}\";{after}",
            env!("CARGO_PKG_VERSION")
        ),
    )?;
    pack(
        out.join("worker-memory.ts.deflate"),
        format_args!("{}", include_str!("extension/worker-memory.ts")),
    )?;
    Ok(())
}
