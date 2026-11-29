# PROTOTYPE spike, wipe me. Does cairn's chosen audio stack build under nix?
# Pure-Rust pipeline: symphonia + ropus + ogg + rubato, no cmake, no system libs.
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay.url = "github:oxalica/rust-overlay";
    rust-overlay.inputs.nixpkgs.follows = "nixpkgs";
    crane.url = "github:ipetkov/crane";
  };
  outputs = { self, nixpkgs, flake-utils, rust-overlay, crane }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs { inherit system; overlays = [ (import rust-overlay) ]; };
        craneLib = (crane.mkLib pkgs).overrideToolchain pkgs.rust-bin.stable.latest.default;
        common = {
          src = craneLib.cleanCargoSource ./.;
          # ffmpeg is dev-only here (fixtures + reference encodes), not a build dep.
          nativeBuildInputs = [ pkgs.pkg-config ];
        };
        deps = craneLib.buildDepsOnly common;
      in {
        packages.default = craneLib.buildPackage (common // { cargoArtifacts = deps; });
      });
}
