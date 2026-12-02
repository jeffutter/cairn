//! The shared belay CLI contract, checked against the built binary: parse
//! errors, format choice and the skill file.

use std::path::Path;

use belay_test::Binary;

#[test]
fn belay_test_check_binary() {
    belay_test::check_binary(Binary {
        path: Path::new(env!("CARGO_BIN_EXE_cairn")),
        tool: &cairn::cli::TOOL,
        ok: &["list"],
        bad: &["--nope"],
    });
}
