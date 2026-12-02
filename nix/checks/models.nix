{ pkgs, lib, ... }:
{
  # A model is kept only with its hash; curl retries each error; only a new
  # one restarts the bot, and starts the voice server when speech is on
  models-script =
    let
      weights = pkgs.writeText "model.bin" "weights";
      systemctl = pkgs.writeShellScriptBin "systemctl" ''echo "$*" >> restarts'';
      curl = pkgs.writeShellScriptBin "curl" ''echo "$*" >> curls; exec ${lib.getExe pkgs.curl} "$@"'';
      fetch = { text, speak ? false }: lib.getExe (pkgs.callPackage ../homeModules/herdr-matrix/models.nix {
        inherit curl speak;
        systemd = systemctl;
        dir = "models";
        files = [{
          path = "models/m.bin";
          url = "file://${weights}";
          sha256 = builtins.hashString "sha256" text;
        }];
      });
    in
    pkgs.runCommand "herdr-matrix-models-script" { } ''
      if ${fetch { text = "other"; }}; then exit 1; fi
      test ! -e models/m.bin
      test ! -e models/m.bin.part
      test ! -e restarts
      grep -q -- "--retry 5 --retry-delay 10 --retry-all-errors " curls
      ${fetch { text = "weights"; }}
      test "$(cat models/m.bin)" = weights
      test "$(cat restarts)" = "--user try-restart --no-block herdr-matrix.service"
      ${fetch { text = "weights"; }}
      test "$(wc -l < restarts)" = 1
      rm -r models restarts
      ${fetch { text = "weights"; speak = true; }}
      test "$(cat restarts)" = "$(printf '%s\n' "--user try-restart --no-block herdr-matrix.service" "--user start --no-block herdr-matrix-speak.service")"
      touch $out
    '';
}
