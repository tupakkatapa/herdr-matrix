{ pkgs, lib, ... }:
{
  # A model is kept only with its hash, and only a new one restarts the bot
  models-script =
    let
      weights = pkgs.writeText "model.bin" "weights";
      systemctl = pkgs.writeShellScriptBin "systemctl" ''echo "$*" >> restarts'';
      fetch = text: lib.getExe (pkgs.callPackage ../homeModules/herdr-matrix/models.nix {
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
      if ${fetch "other"}; then exit 1; fi
      test ! -e models/m.bin
      test ! -e models/m.bin.part
      test ! -e restarts
      ${fetch "weights"}
      test "$(cat models/m.bin)" = weights
      test "$(cat restarts)" = "--user try-restart --no-block herdr-matrix.service"
      ${fetch "weights"}
      test "$(wc -l < restarts)" = 1
      touch $out
    '';
}
