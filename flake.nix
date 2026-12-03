{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    crane.url = "github:ipetkov/crane";
    # The belay code cairn builds comes from the tag named in Cargo.toml. This input
    # uses the same tag so that `lib.mkTool`, `lib.mkServiceModule` and the reusable
    # workflows come from that commit. `belayPinCheck` compares all four pin sites
    # (the tag in Cargo.toml, the commit in Cargo.lock, this url plus the revision Nix
    # actually fetched, and .github/workflows) and fails `nix flake check` when they
    # disagree.
    # To bump belay: edit the tag in Cargo.toml, `cargo check` to refresh Cargo.lock,
    # edit this url, `nix flake lock`, point the three workflow refs at the commit the
    # tag names, then `nix flake check`.
    belay.url = "github:jeffutter/belay/v0.1.1";
    home-manager = {
      url = "github:nix-community/home-manager";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    { self
    , nixpkgs
    , flake-utils
    , rust-overlay
    , crane
    , belay
    , home-manager
    ,
    }:
    let
      # `services.cairn`: `cairn serve` as a launchd agent (macOS) or a systemd
      # user service (Linux), from belay's shared module.
      serviceModule = belay.lib.mkServiceModule {
        inherit self;
        optionName = "cairn";
        pname = "cairn";
        envPrefix = "CAIRN";
        subcommand = "serve";
        defaultPort = 7878;
        description = "cairn review server";
      };
    in
    {
      homeManagerModules.default = serviceModule;
    }
    // flake-utils.lib.eachDefaultSystem (
      system:
      let
        overlays = [ (import rust-overlay) ];
        pkgs = import nixpkgs { inherit system overlays; };

        lib = nixpkgs.lib;

        # One rust-overlay toolchain for rustc, cargo, rustfmt and clippy.
        rustToolchain = pkgs.rust-bin.stable.latest.default;
        craneLib = (crane.mkLib pkgs).overrideToolchain rustToolchain;

        src = lib.cleanSourceWith { src = craneLib.path ./.; };

        envVars = lib.attrsets.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
          RUSTFLAGS = "-Clinker=clang -Clink-arg=--ld-path=${pkgs.mold}/bin/mold";
        };

        # Pele, the Mermaid renderer, embedded with include_str! (src/diagram.rs).
        pele = pkgs.fetchzip {
          url = "https://registry.npmjs.org/pele/-/pele-1.13.0.tgz";
          hash = "sha256-1mxtui9HY6TO5Sdpt+DtoTf/O7q8rvcba76Ifg1txBs=";
        };
        peleJs = "${pele}/dist/pele.global.js";

        # htmx, embedded with include_str! (src/ui.rs) and served from the UI port.
        htmxJs = pkgs.fetchurl {
          url = "https://cdn.jsdelivr.net/npm/htmx.org@2.0.4/dist/htmx.min.js";
          hash = "sha256-4gndpcgjVHnzFm3vx3UOHbzVpcGAi3eS/C5nM3aPtEc=";
        };

        tool = belay.lib.mkTool {
          inherit pkgs craneLib src;
          pname = "cairn";
          clippyToml = ./clippy.toml;
          # The scoping tests shell out to git.
          nativeCheckInputs = [ pkgs.git ];
          commonArgs = {
            PELE_JS = peleJs;
            HTMX_JS = htmxJs;
          };
        };
        cairn = tool.package;

        # The Herdr mod (herdr/cairn/mods/cairn), laid out as a Herdr home's mods/ folder so
        # another flake can link $out/mods/cairn into ~/.config/herdr-app/mods/. The mod's
        # cairn binary is pinned to this flake's package.
        herdr-mod = pkgs.runCommand "cairn-herdr-mod" { } ''
          mkdir -p $out/mods
          cp -r ${./herdr/cairn/mods/cairn} $out/mods/cairn
          chmod -R u+w $out/mods/cairn
          substituteInPlace $out/mods/cairn/main.js --replace-fail "@cairn@" "${cairn}/bin/cairn"
        '';

        # `${toString true}` yields "1" in Nix (Bool coerces to bash form), but
        # launchd plist keys need "true"/"false". Render launchd bools through
        # lib.boolToString here, shared with the check's regression lock below,
        # so reverting to toString fails the check on both CI legs.
        renderLaunchdLifecycle = runAtLoad: keepAlive:
          "RunAtLoad=${lib.boolToString runAtLoad} "
          + "KeepAlive=${lib.boolToString keepAlive}";

        # Evaluate the Home Manager module through real Home Manager and
        # extract the native platform's service facts as plain strings, so one
        # check covers both branches across the CI matrix (each leg touches only
        # its own platform's option tree).
        homeModuleReport = mods:
          let
            hm = home-manager.lib.homeManagerConfiguration {
              inherit pkgs;
              modules = [
                serviceModule
                {
                  home.username = "cairn-check";
                  home.homeDirectory =
                    if pkgs.stdenv.hostPlatform.isDarwin then "/Users/cairn-check"
                    else "/home/cairn-check";
                  home.stateVersion = "25.11";
                  programs.home-manager.enable = true;
                }
                mods
              ];
            };
            c = hm.config;
            isLinux = pkgs.stdenv.hostPlatform.isLinux;
            cmdline =
              if isLinux then
                builtins.head c.systemd.user.services.cairn.Service.ExecStart
              else
                lib.escapeShellArgs c.launchd.agents.cairn.config.ProgramArguments;
            dbEnv =
              if isLinux then
                builtins.head c.systemd.user.services.cairn.Service.Environment
              else
                "CAIRN_DB=${c.launchd.agents.cairn.config.EnvironmentVariables.CAIRN_DB}";
            lifecycle =
              if isLinux then
                "Restart=${c.systemd.user.services.cairn.Service.Restart} "
                + "WantedBy=${builtins.head c.systemd.user.services.cairn.Install.WantedBy}"
              else
                renderLaunchdLifecycle
                  c.launchd.agents.cairn.config.RunAtLoad
                  c.launchd.agents.cairn.config.KeepAlive;
          in
          {
            inherit cmdline dbEnv lifecycle;
          };

        defaults = homeModuleReport { services.cairn.enable = true; };
        overrides = homeModuleReport {
          services.cairn.enable = true;
          services.cairn.port = 0;
          services.cairn.extraArgs = [ "--bind" "0.0.0.0" ];
        };
        escaped = homeModuleReport {
          services.cairn.enable = true;
          services.cairn.extraArgs = [ "100%" "$HOME" ];
        };

        # Words as the platform renders them: quoted for systemd, bare for the
        # shell-escaped launchd arguments.
        words = ws:
          lib.concatStringsSep " " (
            map (w: if pkgs.stdenv.hostPlatform.isLinux then ''"${w}"'' else lib.escapeShellArg w) ws
          );

        # Every pin site must agree on one belay tag and the commit it resolves to.
        # The tag is the anchor read from Cargo.toml; the commit comes from what Nix
        # fetched for that input. A Cargo.toml with no single such tag (a leftover rev
        # pin, or two different tags) fails here rather than silently picking one.
        belayTagsOf = text:
          lib.unique (
            builtins.filter lib.isString (
              map (
                line:
                let m = builtins.match ''.*git = "https://github.com/jeffutter/belay", tag = "(v[0-9]+\.[0-9]+\.[0-9]+)".*'' line;
                in if m != null then builtins.head m else null
              )
              (lib.splitString "\n" text)
            )
          );
        belayTagList = belayTagsOf (builtins.readFile ./Cargo.toml);
        belayTag =
          if builtins.length belayTagList == 1 then builtins.head belayTagList else null;

        belayPinCheck = pkgs.runCommand "cairn-belay-pin-check" { } ''
          set -eu
          fail() { echo "FAIL: $1" >&2; exit 1; }
          # Assert exactly $2 lines of file $1 contain the literal string $3.
          count_is() {
            got=$( { grep -F -- "$3" "$1" || true; } | wc -l )
            [ "$got" = "$2" ] || fail "$1: wanted $2 line(s) matching '$3', found $got"
          }

          TAG=${builtins.toJSON belayTag}
          COMMIT=${builtins.toJSON belay.rev}
          [ "$TAG" != null ] || fail "Cargo.toml does not name exactly one belay tag"
          echo "$COMMIT" | grep -qE '^[0-9a-f]{40}$' \
            || fail "the belay flake input did not resolve to a commit (got '$COMMIT')"
          echo "checking belay pins against $TAG ($COMMIT)"

          # Cargo.toml: every belay dependency names $TAG, so none can still track a
          # branch or repeat an earlier rev.
          direct=$( { grep -c '^belay-' ${./Cargo.toml} || true; } )
          [ "$direct" -ge 1 ] || fail "Cargo.toml names no belay dependency"
          count_is ${./Cargo.toml} "$direct" "git = \"https://github.com/jeffutter/belay\", tag = \"$TAG\""

          # Cargo.lock: one source id for all of them, tying what cargo compiled to
          # what Nix fetched. Belay's crates depend on each other by path, so a second
          # commit anywhere would resolve twice.
          locked=$( { grep -F -- 'github.com/jeffutter/belay' ${./Cargo.lock} || true; } | wc -l )
          [ "$locked" -ge 1 ] || fail "Cargo.lock names no belay crate"
          count_is ${./Cargo.lock} "$locked" \
            "source = \"git+https://github.com/jeffutter/belay?tag=$TAG#$COMMIT\""

          # flake.nix: this input's url names the same tag.
          count_is ${./flake.nix} 1 "belay.url = \"github:jeffutter/belay/$TAG\""

          # Reusable workflows: three refs, all at $COMMIT.
          count_is ${./.github/workflows/ci.yml} 1 ".github/workflows/rust-ci.yml@$COMMIT"
          count_is ${./.github/workflows/cd.yml} 1 ".github/workflows/rust-release.yml@$COMMIT"
          count_is ${./.github/workflows/audit.yml} 1 ".github/workflows/rust-audit.yml@$COMMIT"

          # BELAY_FINDINGS.md: every Cargo.toml:<n> line ref must land on a belay- dep.
          for n in $(grep 'Cargo\.toml:' ${./BELAY_FINDINGS.md} \
              | grep -oP 'Cargo\.toml:\d+(?:-\d+)?|(?<=`:)\d+(?=`)' \
              | grep -oP '\d+' | sort -un); do
            head -n "$n" ${./Cargo.toml} | tail -1 | grep -q '^belay-' \
              || fail "BELAY_FINDINGS.md refs Cargo.toml:$n, not a belay dep"
          done

          # Belay citation table: every line-number cite pointing into belay source
          # must appear here with a pattern proving it lands on the right code at the
          # pinned commit. A bump that shifts lines without updating this table fails.
          BELAY=${belay.outPath}
          cat > "$TMPDIR/cites.txt" <<'CITEEOF'
crates/belay-cli/src/global.rs:85	macro_rules! global_args
crates/belay-cli/src/global.rs:86	$prefix:literal
crates/belay-cli/src/flag.rs:37	macro_rules! env_flag
crates/belay-cli/src/flag.rs:100	pub fn stated
crates/belay-cli/src/text.rs:674	pub fn is_stdin
crates/belay-cli/src/text.rs:680	pub fn path
crates/belay-cli/src/text.rs:697	fn arg() -> Arg
crates/belay-cli/src/text.rs:701	value_parser!(PathBuf)
crates/belay-cli/src/text.rs:702	    }
crates/belay-cli/src/text.rs:140	TooLong
crates/belay-cli/src/text.rs:164	check_length
crates/belay-cli/src/text.rs:292	SOLE_ARG
crates/belay-test/src/pty.rs:110	pub fn run_in_terminals
crates/belay-core/src/diagnostics.rs:55	ScopeReport
crates/belay-core/src/diagnostics.rs:60	}
crates/belay-git/src/lib.rs:38	pub fn report
crates/belay-git/src/lib.rs:50	    }
crates/belay-cli/src/text.rs:183	bytes.is_empty
crates/belay-core/src/identity.rs:132	pub fn resolve
crates/belay-core/tests/contract.rs:258	author_and_session_prefer_the_flag_then_the_variable
crates/belay-core/tests/contract.rs:282	the_claude_session_is_used_only_with_the_fallback
crates/belay-core/tests/contract.rs:153	a_terminal_on_only_one_of_input_and_output_gives_agent
crates/belay-core/tests/contract.rs:367	both_format_flags_are_rejected
crates/belay-core/tests/contract.rs:378	a_bad_format_variable_is_rejected
crates/belay-core/src/format.rs:62	BothFormats
crates/belay-core/src/format.rs:74	BadValue
crates/belay-test/src/lib.rs:133	fn formats
crates/belay-test/src/lib.rs:153	_FORMAT
crates/belay-test/src/lib.rs:159	.require_json()
crates/belay-test/src/lib.rs:169	    }
crates/belay-test/src/lib.rs:163	fn role_format
CITEEOF

          while IFS=$'\t' read -r key pattern; do
            path="''${key%:*}"; line="''${key##*:}"
            sed -n "''${line}p" "$BELAY/$path" | grep -qF "$pattern" \
              || fail "cite $key: expected '$pattern' at line $line of $path"
          done < "$TMPDIR/cites.txt"

          # Cross-check: every belay file:line reference extracted from the repo must
          # have an EXACT row in the table above, and the table loop has already shown
          # each row's pattern sits on that line of the pinned source. A cite that moves
          # up or down, or is a prefix of a longer line number, therefore fails; there is
          # no substring or "at or above" fallback. A range cite file.rs:<a>-<b> needs a
          # row for each endpoint (a range row verifies its endpoints only, not the
          # lines between; rows for a closing brace use the brace as their pattern).
          # An edit to prose without the table, or vice versa, fails here. Cites are
          # written two ways in this repo: with the crates/ prefix (BELAY_FINDINGS.md,
          # the table keys) and without it (Rust source comments). The pattern makes the
          # prefix optional and normalizes each hit to the table key form, so both bite.
          # Sources are the whole src/ and tests/ trees (--include='*.rs') plus
          # BELAY_FINDINGS.md, so a new .rs file that cites belay is covered with no
          # flake edit. NOTE: this makes the check depend on the entire src/ and tests/
          # trees. --include filters even explicitly named files, so the markdown cannot
          # share the recursive grep; it is grepped separately without the filter.
          belay_cross_check() {
            local table="$1" findings="$2"; shift 2
            local RE='(crates/)?belay-[a-z]+/(src|tests)/[a-z_]+\.rs:\d+(-\d+)?'
            local ref rpath spec n
            for ref in $( { grep -hoP "$RE" "$findings" 2>/dev/null; \
                            grep -rohP "$RE" --include='*.rs' "$@" 2>/dev/null; } \
                          | sort -u ); do
              case "$ref" in crates/*) ;; *) ref="crates/$ref" ;; esac
              rpath="''${ref%:*}"; spec="''${ref##*:}"
              for n in "''${spec%%-*}" "''${spec##*-}"; do
                awk -F'\t' -v k="$rpath:$n" '$1 == k { f = 1 } END { exit !f }' "$table" \
                  || { echo "repo cites $ref but the table has no row $rpath:$n" >&2; return 1; }
              done
            done
            return 0
          }

          # Regression self-test (CAI-68): run the same pipeline against mutated copies
          # of the sources and require each mutation to bite. If a later edit weakens the
          # cross-check so these no longer fail, nix flake check fails here. Copies keep
          # the store paths intact; relative names match the live call.
          mkdir -p "$TMPDIR/selftest/base"
          cp ${./BELAY_FINDINGS.md} "$TMPDIR/selftest/base/BELAY_FINDINGS.md"
          cp -r ${./src}   "$TMPDIR/selftest/base/src"
          cp -r ${./tests} "$TMPDIR/selftest/base/tests"
          # Store paths are read-only; make the copies writable so sed -i can rewrite
          # them (it needs a writable parent dir for its temp file).
          chmod -R u+w "$TMPDIR/selftest/base"
          selftest_case() {
            local name="$1" file="$2" expr="$3"
            rm -rf "$TMPDIR/selftest/v"
            cp -r "$TMPDIR/selftest/base" "$TMPDIR/selftest/v"
            chmod -R u+w "$TMPDIR/selftest/v"
            sed -i "$expr" "$TMPDIR/selftest/v/$file"
            if belay_cross_check "$TMPDIR/cites.txt" \
                 "$TMPDIR/selftest/v/BELAY_FINDINGS.md" \
                 "$TMPDIR/selftest/v/src" "$TMPDIR/selftest/v/tests" 2>/dev/null; then
              fail "belayPinCheck self-test: $name did not bite"
            fi
          }
          selftest_case "src/cli.rs identity.rs" src/cli.rs \
            's#identity\.rs:132#identity.rs:999#'
          selftest_case "tests/cli.rs lib.rs range" tests/cli.rs \
            's#lib\.rs:153-159#lib.rs:900-906#'
          selftest_case "BELAY_FINDINGS.md global.rs" BELAY_FINDINGS.md \
            's#global\.rs:85#global.rs:999#'
          # CAI-69: lowering a number, or landing on a prefix of a table row, must bite.
          selftest_case "lowering text.rs:292 to :291" BELAY_FINDINGS.md \
            's#text\.rs:292#text.rs:291#'
          selftest_case "lowering text.rs:292 to :10" BELAY_FINDINGS.md \
            's#text\.rs:292#text.rs:10#'
          selftest_case "lowering text.rs:140 to :14 (prefix of a row)" BELAY_FINDINGS.md \
            's#text\.rs:140#text.rs:14#'
          selftest_case "raising text.rs:674 to :999" BELAY_FINDINGS.md \
            's#text\.rs:674#text.rs:999#'
          selftest_case "moving a range endpoint, text.rs:697-702" BELAY_FINDINGS.md \
            's#text\.rs:697-702#text.rs:697-703#'

          # Live cross-check against the real store paths.
          belay_cross_check "$TMPDIR/cites.txt" \
            ${./BELAY_FINDINGS.md} ${./src} ${./tests} \
            || fail "belay cite cross-check failed (see message above)"

          touch $out
        '';


        homeModuleCheck = pkgs.runCommand "cairn-home-module-check" { } ''
          set -eu
          fail() { echo "FAIL: $1" >&2; exit 1; }
          contains() { case "$1" in *"$2"*) ;; *) fail "expected '$2' in '$1'" ;; esac; }

          # Default config runs `cairn serve --port 7878`, and the database env
          # matches where the CLI looks. On Linux every word of ExecStart is
          # double-quoted; on macOS the arguments are rendered shell-escaped.
          echo "default cmdline: ${defaults.cmdline}"
          echo "override cmdline: ${overrides.cmdline}"
          echo "db env: ${defaults.dbEnv}"
          echo "lifecycle: ${defaults.lifecycle}"
          contains ${lib.escapeShellArg defaults.cmdline} ${lib.escapeShellArg (words [ "serve" "--port" "7878" ])}
          contains ${lib.escapeShellArg defaults.dbEnv} "CAIRN_DB="
          contains ${lib.escapeShellArg defaults.dbEnv} "/cairn/cairn.db"

          # port = 0 plus extraArgs render onto the same command line.
          contains ${lib.escapeShellArg overrides.cmdline} ${lib.escapeShellArg (words [ "--port" "0" "--bind" "0.0.0.0" ])}

          ${lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
            # systemd expands % and $ in ExecStart, so extraArgs must reach it
            # escaped (%% and $$) to arrive literal.
            contains ${lib.escapeShellArg escaped.cmdline} ${lib.escapeShellArg (words [ "100%%" "$$HOME" ])}
          ''}

          # Regression lock (runs on every CI leg): launchd bools must render as
          # plist-style text, never Nix toString's bash "1". It shares the
          # renderLaunchdLifecycle site the Darwin branch uses above, so a revert
          # to toString fails this check on Linux and macOS alike.
          [ "${renderLaunchdLifecycle true true}" = "RunAtLoad=true KeepAlive=true" ] \
            || fail "launchd lifecycle rendered as bash integers, not plist true/false"

          # Platform-specific restart/keepalive parity.
          ${if pkgs.stdenv.hostPlatform.isLinux then ''
            contains "${defaults.lifecycle}" "Restart=always"
            contains "${defaults.lifecycle}" "WantedBy=default.target"
          '' else ''
            contains "${defaults.lifecycle}" "RunAtLoad=true"
            contains "${defaults.lifecycle}" "KeepAlive=true"
            lifecycle="${defaults.lifecycle}"
            [ "$lifecycle" = "RunAtLoad=true KeepAlive=true" ] \
              || fail "unexpected launchd lifecycle '$lifecycle'"
          ''}

          touch $out
        '';
        # Self-test for the tag extractor: proves belayTagsOf parses correctly
        # without needing to break a pin site by hand.
        belayPinTest =
          let failures = lib.runTests {
            extracts-tag = {
              expr = belayTagsOf ''
belay-core = { git = "https://github.com/jeffutter/belay", tag = "v0.1.1" }
'';
              expected = ["v0.1.1"];
            };
            ignores-rev = {
              expr = belayTagsOf ''
belay-core = { git = "https://github.com/jeffutter/belay", rev = "cf52bf1761b591659da332a501ea8db78ce52ed0" }
'';
              expected = [];
            };
            finds-two-tags = {
              expr = builtins.length (belayTagsOf ''
belay-core = { git = "https://github.com/jeffutter/belay", tag = "v0.1.0" }
belay-cli = { git = "https://github.com/jeffutter/belay", tag = "v0.2.0" }
'');
              expected = 2;
            };
          };
          in pkgs.runCommand "cairn-belay-pin-test" { }
            (if failures == [] then ''touch $out''
             else throw "belayTagsOf self-test failed: ${toString (map (f: f.name) failures)}");
      in
      {
        packages = {
          default = cairn;
          # The agent skill: a directory holding SKILL.md, so another flake can
          # link it as a whole skill directory (e.g. ~/.claude/skills/cairn).
          inherit (tool) skill;
          inherit herdr-mod;
        };

        checks = tool.checks // {
          inherit herdr-mod homeModuleCheck belayPinCheck belayPinTest;
        };

        devShells.default = pkgs.mkShell ({
          packages = [
            rustToolchain
            pkgs.cargo-nextest
            pkgs.cargo-release
            pkgs.cargo-watch
            pkgs.clang
            pkgs.sqlite
          ] ++ lib.optionals pkgs.stdenv.hostPlatform.isLinux [ pkgs.mold ];
          PELE_JS = peleJs;
          HTMX_JS = htmxJs;
        } // envVars);

        # `nix develop .#demo`: tools to record the captures of demo/video/.
        # cairn comes from this flake's package so the recording matches a release build.
        devShells.demo = pkgs.mkShell {
          packages = [
            cairn
            pkgs.agent-browser
            pkgs.asciinema-agg
            pkgs.ffmpeg
            pkgs.jq
            pkgs.git
            pkgs.python3
          ];
          # The font demo/video draws its terminals in.
          MAPLE_FONT_DIR = "${pkgs.maple-mono.NF}/share/fonts";
        };

        formatter = pkgs.nixpkgs-fmt;
      }
    );
}
