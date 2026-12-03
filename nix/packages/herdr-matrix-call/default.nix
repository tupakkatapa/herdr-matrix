{ rustPlatform
, lib
, glib
, livekit-libwebrtc
, pkg-config
, sherpa-onnx
}:
let
  manifest = (lib.importTOML ../../../call/Cargo.toml).package;
in
# call/src/spot.rs writes the structs of the C API by hand, as 1.12.38 has
  # them; a patch release can change them
assert lib.assertMsg (sherpa-onnx.version == "1.12.38")
  "sherpa-onnx ${sherpa-onnx.version}: call/src/spot.rs writes the structs of the C API of sherpa-onnx 1.12.38 by hand. Compare them with include/sherpa-onnx/c-api/c-api.h of ${sherpa-onnx.version}, then change the version in nix/packages/herdr-matrix-call/default.nix.";
rustPlatform.buildRustPackage {
  pname = manifest.name;
  inherit (manifest) version;

  # The tests read the protocol fixtures that the bot's tests share
  src = lib.fileset.toSource {
    root = ../../..;
    fileset = lib.fileset.unions [
      ../../../call/Cargo.toml
      ../../../call/Cargo.lock
      ../../../call/src
      ../../../tests/fixtures/helper
    ];
  };
  sourceRoot = "source/call";

  cargoLock.lockFile = ../../../call/Cargo.lock;

  # `checks.call-test` runs the tests, with the keyword model they hear
  doCheck = false;

  # webrtc-sys links a static libwebrtc and reads glib from the sysroot of
  # its prebuilt download; nixpkgs ships a shared libwebrtc and no sysroot
  postPatch = ''
    substituteInPlace $cargoDepsCopy/webrtc-sys-[0-9]*/build.rs \
      --replace-fail "cargo:rustc-link-lib=static=webrtc" "cargo:rustc-link-lib=dylib=webrtc" \
      --replace-fail 'builder.include(&glib_path);' 'builder.include("${lib.getInclude glib}/include/glib-2.0");' \
      --replace-fail 'builder.include(&glib_path_config);' 'builder.include("${lib.getLib glib}/lib/glib-2.0/include");'
  '';

  nativeBuildInputs = [ pkg-config ];
  # sherpa-onnx: the C API of the keyword spotter
  buildInputs = [ glib sherpa-onnx ];

  env.LK_CUSTOM_WEBRTC = livekit-libwebrtc;

  # The link search path is the dev output, whose headers pull about 600 MiB
  # into the closure; the libraries live in the out output
  postFixup = ''
    patchelf --set-rpath \
      "$(patchelf --print-rpath $out/bin/${manifest.name} | sed 's|${lib.getDev livekit-libwebrtc}|${lib.getLib livekit-libwebrtc}|')" \
      $out/bin/${manifest.name}
  '';

  meta = {
    inherit (manifest) description;
    homepage = "https://github.com/tupakkatapa/herdr-matrix";
    license = lib.licenses.gpl3Plus;
    mainProgram = manifest.name;
    platforms = lib.platforms.linux;
  };
}
