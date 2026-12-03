{ self', ... }:
{
  # The unit tests of the call helper, which `cargo test` in the
  # development shell cannot build: they need libwebrtc. The spotter's
  # tests hear the keyword model's own wavs
  call-test = self'.packages.herdr-matrix-call.overrideAttrs (old: {
    pname = "herdr-matrix-call-test";
    env = old.env // {
      HERDR_MATRIX_KEYWORD_MODEL = "${self'.packages.keyword-model}";
      HERDR_MATRIX_KEYWORD_WAVS = "${self'.packages.keyword-model.wavs}";
    };
    buildPhase = ''
      cargo test --offline
    '';
    doCheck = false;
    installPhase = "touch $out";
    postFixup = "";
  });
  # The helper as the module installs it: its build differs from the test's
  call-package = self'.packages.herdr-matrix-call;
}
