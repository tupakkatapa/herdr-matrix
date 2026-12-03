# The open-vocabulary English keyword spotter of sherpa-onnx, trained on
# GigaSpeech: the files that the call helper loads, the wavs of its tests,
# and the tokens of a keyword. Apache-2.0, as its README and
# https://github.com/k2-fsa/sherpa-onnx/issues/3802 say.
{ lib
, stdenvNoCC
, fetchurl
, python3
, runCommand
}:
let
  version = "2024-01-01";
  files = [
    "encoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx"
    "decoder-epoch-12-avg-2-chunk-16-left-64.onnx"
    "joiner-epoch-12-avg-2-chunk-16-left-64.int8.onnx"
    "tokens.txt"
    "bpe.model"
  ];
  model = stdenvNoCC.mkDerivation {
    pname = "herdr-matrix-keyword-model";
    inherit version;
    src = fetchurl {
      url = "https://github.com/k2-fsa/sherpa-onnx/releases/download/kws-models/sherpa-onnx-kws-zipformer-gigaspeech-3.3M-${version}.tar.bz2";
      hash = "sha256-8XABO0cW5Btiub/YCWh8IHzveY75vGU01SThevm2Vho=";
    };
    outputs = [ "out" "wavs" ];
    installPhase = ''
      mkdir -p $out $wavs
      cp ${lib.escapeShellArgs files} $out/
      cp test_wavs/*.wav $wavs/
    '';
    passthru.tokens = keyword: runCommand "herdr-matrix-keyword-tokens"
      {
        nativeBuildInputs = [ (python3.withPackages (ps: [ ps.sentencepiece ])) ];
        inherit keyword;
      } ''
      python3 -I -c '
      import os, sys, sentencepiece
      bpe = sentencepiece.SentencePieceProcessor(model_file=sys.argv[1])
      print(" ".join(bpe.encode(os.environ["keyword"].upper(), out_type=str)), end="")
      ' ${model}/bpe.model > $out
    '';
    meta = {
      description = "Open-vocabulary English keyword spotter of sherpa-onnx";
      homepage = "https://k2-fsa.github.io/sherpa/onnx/kws/pretrained_models/index.html";
      license = lib.licenses.asl20;
      platforms = lib.platforms.all;
    };
  };
in
model
