{ pkgs, self', ... }:
{
  # The pre-commit clippy for the call helper: its build needs
  # libwebrtc, which the development shell does not carry
  call-clippy = self'.packages.herdr-matrix-call.overrideAttrs (old: {
    pname = "herdr-matrix-call-clippy";
    nativeBuildInputs = old.nativeBuildInputs ++ [ pkgs.clippy ];
    buildPhase = ''
      cargo clippy --offline --all-targets -- -D clippy::pedantic -D clippy::cognitive_complexity
    '';
    doCheck = false;
    installPhase = "touch $out";
    postFixup = "";
  });
}
