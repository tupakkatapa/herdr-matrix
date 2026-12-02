{ pkgs, inputs, ... }:
{
  # Known advisories (RustSec) against Cargo.lock, offline: the
  # database is the pinned `advisory-db` input (`nix flake update
  # advisory-db` for news)
  audit = pkgs.runCommand "herdr-matrix-audit"
    {
      nativeBuildInputs = [ pkgs.cargo-audit ];
    } ''
    HOME=$TMPDIR cargo-audit audit -n -d ${inputs.advisory-db} -f ${../../Cargo.lock}
    touch $out
  '';
}
