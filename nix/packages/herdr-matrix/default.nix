{ rustPlatform
, lib
}:
let
  manifest = (lib.importTOML ../../../Cargo.toml).package;
in
rustPlatform.buildRustPackage {
  pname = manifest.name;
  inherit (manifest) version;

  src = lib.sourceByRegex ../../.. [
    "^Cargo.toml$"
    "^Cargo.lock$"
    "^docs$"
    "^docs/guide.md$"
    "^src.*$"
  ];

  cargoLock.lockFile = ../../../Cargo.lock;

  # The pre-commit hook runs the tests in the development shell
  doCheck = false;

  postInstall = ''
    install -Dm644 docs/guide.md $out/share/herdr-matrix/guide.md
  '';

  meta = {
    inherit (manifest) description;
    homepage = "https://github.com/tupakkatapa/herdr-matrix";
    license = lib.licenses.gpl3Plus;
    mainProgram = manifest.name;
    platforms = lib.platforms.linux;
  };
}
