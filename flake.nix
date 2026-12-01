{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    crane.url = "github:ipetkov/crane";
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
    , home-manager
    ,
    }:
    {
      # `services.cairn`: `cairn serve` as a launchd agent (macOS) or a systemd
      # user service (Linux); see nix/home-module.nix.
      homeManagerModules.default = import ./nix/home-module.nix self;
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

        commonArgs = {
          inherit src;
          PELE_JS = peleJs;
          HTMX_JS = htmxJs;
          strictDeps = true;
          nativeBuildInputs = [ pkgs.clang ];
          buildInputs = lib.optionals pkgs.stdenv.hostPlatform.isDarwin [ pkgs.libiconv ];
        } // envVars;

        cargoArtifacts = craneLib.buildDepsOnly commonArgs;

        cairn = craneLib.buildPackage (commonArgs // {
          inherit cargoArtifacts;
          doCheck = false; # nextest runs in checks.nextest
        });
        # The agent skill: a directory holding SKILL.md, so another flake can
        # link it as a whole skill directory (e.g. ~/.claude/skills/cairn).
        skill = pkgs.runCommand "cairn-skill" { nativeBuildInputs = [ cairn ]; } ''
          mkdir -p $out
          cairn skill > $out/SKILL.md
          cairn skill --check $out/SKILL.md
        '';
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
                (import ./nix/home-module.nix self)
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

        homeModuleCheck = pkgs.runCommand "cairn-home-module-check" { } ''
          set -eu
          fail() { echo "FAIL: $1" >&2; exit 1; }
          contains() { case "$1" in *"$2"*) ;; *) fail "expected '$2' in '$1'" ;; esac; }

          # Default config runs `cairn serve --port 7878` (the cairn binary path
          # ends in /cairn), and the database env matches where the CLI looks.
          echo "default cmdline: ${defaults.cmdline}"
          echo "override cmdline: ${overrides.cmdline}"
          echo "db env: ${defaults.dbEnv}"
          echo "lifecycle: ${defaults.lifecycle}"
          contains "${defaults.cmdline}" "cairn serve --port 7878"
          contains "${defaults.dbEnv}" "CAIRN_DB="
          contains "${defaults.dbEnv}" "/cairn/cairn.db"

          # port = 0 plus extraArgs render onto the same command line.
          contains "${overrides.cmdline}" "cairn serve --port 0 --bind 0.0.0.0"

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
          inherit skill herdr-mod;
        };

        checks = {
          build = cairn;
          inherit herdr-mod homeModuleCheck;
          clippy = craneLib.cargoClippy (commonArgs // {
            inherit cargoArtifacts;
            cargoClippyExtraArgs = "--all-targets -- -D warnings";
          });
          fmt = craneLib.cargoFmt { inherit src; };
          nextest = craneLib.cargoNextest (commonArgs // {
            inherit cargoArtifacts;
            # The scoping tests shell out to git.
            nativeCheckInputs = [ pkgs.git ];
          });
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
