{ self', ... }:
{
  # The unit tests of the call helper, which `cargo test` in the
  # development shell cannot build: they need libwebrtc
  call-test = self'.packages.herdr-matrix-call.overrideAttrs {
    pname = "herdr-matrix-call-test";
    buildPhase = ''
      cargo test --offline
    '';
    doCheck = false;
    installPhase = "touch $out";
    postFixup = "";
  };
}
