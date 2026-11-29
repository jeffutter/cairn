# Home Manager module: `cairn serve` as a background service.
#
# On macOS it installs a launchd agent; on Linux, a systemd user service that
# starts at login. Logs go to `~/Library/Logs` on macOS and the user journal on
# Linux (`journalctl --user -u cairn.service`).
#
# The server listens on `services.cairn.port` (default 7878; 0 picks free
# ports). The CLI finds it over the control socket beside the database
# (`cairn status`, `cairn view`).
self:
{ config, lib, pkgs, ... }:
let
  cfg = config.services.cairn;
  logs = "${config.home.homeDirectory}/Library/Logs";
  isDarwin = pkgs.stdenv.hostPlatform.isDarwin;
  isLinux = pkgs.stdenv.hostPlatform.isLinux;
  bin = "${cfg.package}/bin/cairn";
  # Shared so both platform branches provably render the same effective
  # `cairn serve` arguments.
  serveArgs = [ "serve" "--port" (toString cfg.port) ] ++ cfg.extraArgs;
  # The service and the CLI find each other through the database path, so pin
  # CAIRN_DB to the same place on both platforms (ADR 0009). Neither launchd
  # nor systemd passes the shell's XDG_DATA_HOME.
  cairnDb = "${config.xdg.dataHome}/cairn/cairn.db";
in
{
  options.services.cairn = {
    enable = lib.mkEnableOption "the cairn review server as a background service";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "cairn.packages.\${system}.default";
      description = "The cairn package to run. Install the same one for the CLI.";
    };

    port = lib.mkOption {
      type = lib.types.port;
      default = 7878;
      example = 0;
      description = ''
        Web UI port. The content port is the next one up, unless `extraArgs`
        sets `--content-port`. 0 picks free ports for both.
      '';
    };

    extraArgs = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      example = [ "--bind" "0.0.0.0" "--advertise-host" "mac.lan" ];
      description = ''
        Further `cairn serve` flags. A non-loopback `--bind` has no
        authentication: anyone who can reach the ports can read and comment.
        Do not pass `--port`; set the `port` option.
      '';
    };
  };

  config = lib.mkMerge [
    (
      lib.mkIf cfg.enable
        {
          assertions = [
            {
              assertion = isDarwin || isLinux;
              message = "services.cairn supports only macOS (launchd) and Linux (a systemd user service)";
            }
          ];
        }
    )
    (lib.mkIf (cfg.enable && isDarwin) {
      launchd.agents.cairn = {
        enable = true;
        config = {
          ProgramArguments = [ bin ] ++ serveArgs;
          RunAtLoad = true;
          KeepAlive = true;
          EnvironmentVariables.CAIRN_DB = cairnDb;
          StandardOutPath = "${logs}/cairn.log";
          StandardErrorPath = "${logs}/cairn.err.log";
        };
      };
    })
    (lib.mkIf (cfg.enable && isLinux) {
      systemd.user.services.cairn = {
        Unit.Description = "cairn review server";
        Service = {
          ExecStart = lib.escapeShellArgs ([ bin ] ++ serveArgs);
          # launchd KeepAlive parity: restart even on a clean exit.
          Restart = "always";
          Environment = [ "CAIRN_DB=${cairnDb}" ];
        };
        Install.WantedBy = [ "default.target" ];
      };
    })
  ];
}
