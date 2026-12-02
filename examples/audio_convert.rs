//! Convert an audio file to Ogg Opus and print sizes.
use std::fs;
use std::io::Write;

#[allow(
    clippy::disallowed_methods,
    clippy::disallowed_macros,
    reason = "a standalone example binary, not the cairn CLI: it reads argv and prints its result"
)]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let input_path = &args[1];
    let output_path = args.get(2).map(|s| s.as_str()).unwrap_or("/tmp/output.ogg");

    let input = fs::read(input_path).expect("read input");
    let opts = cairn::audio::Options::default();
    let ogg_bytes = cairn::audio::convert(&input, &opts).expect("convert failed");

    fs::File::create(output_path)
        .expect("create output")
        .write_all(&ogg_bytes)
        .expect("write output");

    println!(
        "{} ({} bytes) -> {} ({} bytes)",
        input_path,
        input.len(),
        output_path,
        ogg_bytes.len()
    );
}
