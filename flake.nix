{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    crane.url = "github:ipetkov/crane";
    # The belay code cairn builds comes from the rev named in Cargo.toml. This input
    # has to name that same rev, because it supplies `lib.mkTool`,
    # `lib.mkServiceModule` and the reusable workflows. `belayPinCheck` compares all
    # four pin sites (Cargo.toml, Cargo.lock, this url plus the revision Nix actually
    # fetched, and .github/workflows) and fails `nix flake check` when they disagree.
    # To bump belay: edit the rev in Cargo.toml, `cargo check` to refresh Cargo.lock,
    # edit this url, `nix flake lock --update-input belay`, update the three workflow
    # refs, then `nix flake check`. Once belay pushes its v0.1.0 tag, this rev becomes
    # the tagged commit and the Cargo.toml query becomes `tag = "v0.1.0"`.
    belay.url = "github:jeffutter/belay/579eeeb976b2a877030ff222f532b9b39069811a";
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

        # Every pin site must name one belay revision. The anchor is the rev in
        # Cargo.toml, which is the code cairn compiles; everything else is compared to
        # it. A Cargo.toml with no single such rev (a leftover branch pin, or two
        # different revs) fails here rather than silently picking one.
        belayRevMatches =
          map
            (
              line:
              builtins.match ''.*git = "https://github.com/jeffutter/belay", rev = "([0-9a-f]{40})".*''
                line
            )
            (lib.splitString "\n" (builtins.readFile ./Cargo.toml));
        belayRevs = lib.unique (builtins.filter lib.isList belayRevMatches);
        belayRev =
          if builtins.length belayRevs == 1 then builtins.head (builtins.head belayRevs) else null;

        belayPinCheck = pkgs.runCommand "cairn-belay-pin-check" { } ''
          set -eu
          fail() { echo "FAIL: $1" >&2; exit 1; }
          # Assert exactly $2 lines of file $1 contain the literal string $3.
          count_is() {
            got=$( { grep -F -- "$3" "$1" || true; } | wc -l )
            [ "$got" = "$2" ] || fail "$1: wanted $2 line(s) matching '$3', found $got"
          }

          REV=${builtins.toJSON belayRev}
          [ "$REV" != null ] || fail "Cargo.toml does not name exactly one belay rev"
          echo "checking belay pins against $REV"

          # Cargo.toml: every belay dependency names $REV, so none can still track a
          # branch or repeat an earlier rev.
          direct=$( { grep -c '^belay-' ${./Cargo.toml} || true; } )
          [ "$direct" -ge 1 ] || fail "Cargo.toml names no belay dependency"
          count_is ${./Cargo.toml} "$direct" "git = \"https://github.com/jeffutter/belay\", rev = \"$REV\""

          # Cargo.lock: one source id for all of them, at $REV. Belay's crates depend on
          # each other by path, so a second rev anywhere would resolve twice.
          locked=$( { grep -F -- 'github.com/jeffutter/belay' ${./Cargo.lock} || true; } | wc -l )
          [ "$locked" -ge 1 ] || fail "Cargo.lock names no belay crate"
          count_is ${./Cargo.lock} "$locked" \
            "source = \"git+https://github.com/jeffutter/belay?rev=$REV#$REV\""

          # flake.nix: this input's url, and the revision Nix really fetched (a stale
          # flake.lock shows up only in the second).
          count_is ${./flake.nix} 1 "belay.url = \"github:jeffutter/belay/$REV\""
          [ "${belay.rev}" = "$REV" ] \
            || fail "flake.lock resolved belay to ${belay.rev}, but Cargo.toml pins $REV"

          # Reusable workflows: three refs, all at $REV.
          count_is ${./.github/workflows/ci.yml} 1 ".github/workflows/rust-ci.yml@$REV"
          count_is ${./.github/workflows/cd.yml} 1 ".github/workflows/rust-release.yml@$REV"
          count_is ${./.github/workflows/audit.yml} 1 ".github/workflows/rust-audit.yml@$REV"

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
          inherit herdr-mod homeModuleCheck belayPinCheck;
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
