{ pkgs, lib, inputs, ... }:
let
  # The advisories of call/Cargo.lock that its pin keeps: `livekit` and
  # `webrtc-sys` follow the libwebrtc of nixpkgs, and each fix needs a
  # semver-incompatible version
  callIgnored = [
    # rustls 0.21, the TLS of the signalling connection to the media
    # server: the helper prints no TLS value
    "RUSTSEC-2026-0346"
    # rustls 0.21 has no post-quantum key exchange to downgrade from
    "RUSTSEC-2026-0349"
    # rustls-webpki 0.101, the certificate check of that connection: name
    # constraints and distrusted intermediates need a misissued
    # certificate of the media server
    "RUSTSEC-2026-0098"
    "RUSTSEC-2026-0099"
    "RUSTSEC-2026-0382"
    # rustls-webpki 0.101 CRL parsing: the helper reads no CRL
    "RUSTSEC-2026-0104"
    # rsa (Marvin) and crypto-bigint, in jsonwebtoken of livekit-api: the
    # helper signs and decrypts nothing; it passes the token it gets
    "RUSTSEC-2023-0071"
    "RUSTSEC-2026-0387"
    # zip and zstd, in webrtc-sys-build: build only, and with
    # LK_CUSTOM_WEBRTC it extracts no download
    "RUSTSEC-2026-0367"
    "RUSTSEC-2026-0368"
    "RUSTSEC-2026-0369"
    "RUSTSEC-2026-0429"
    "RUSTSEC-2026-0403"
  ];
  ignore = lib.concatMapStringsSep " " (id: "--ignore ${id}") callIgnored;
in
{
  # Known advisories (RustSec) against Cargo.lock and call/Cargo.lock,
  # offline: the database is the pinned `advisory-db` input (`nix flake
  # update advisory-db` for news)
  audit = pkgs.runCommand "herdr-matrix-audit"
    {
      nativeBuildInputs = [ pkgs.cargo-audit ];
    } ''
    HOME=$TMPDIR cargo-audit audit -n -d ${inputs.advisory-db} -f ${../../Cargo.lock}
    HOME=$TMPDIR cargo-audit audit -n -d ${inputs.advisory-db} -f ${../../call/Cargo.lock} ${ignore}
    touch $out
  '';
}
