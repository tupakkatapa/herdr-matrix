# Downloads the models the bot needs to `dir`, each checked against its
# sha256. After a new one it restarts the bot, which looks for its models
# only as it starts, and starts the voice server when `speak`.
{ lib
, writeShellApplication
, coreutils
, curl
, systemd
, dir
, files
, speak ? false
}:
writeShellApplication {
  name = "herdr-matrix-models";
  runtimeInputs = [ coreutils curl systemd ];
  text = ''
    mkdir -p ${dir}
    status=0
    fetched=0
    while read -r path url sha256; do
      [[ -e $path ]] && continue
      echo "downloading $url"
      if ! curl -fsSL --connect-timeout 30 --max-time 600 --retry 5 --retry-delay 10 --retry-all-errors -C - -o "$path.part" "$url"; then
        echo "failed to download $url"
        status=1
      elif echo "$sha256  $path.part" | sha256sum -c --status; then
        mv "$path.part" "$path"
        fetched=1
      else
        echo "wrong hash: $url"
        rm "$path.part"
        status=1
      fi
    done <<'EOF'
    ${lib.concatMapStringsSep "\n" (file: "${file.path} ${file.url} ${file.sha256}") files}
    EOF
    if ((fetched)); then
      systemctl --user try-restart --no-block herdr-matrix.service
      ${lib.optionalString speak "systemctl --user start --no-block herdr-matrix-speak.service"}
    fi
    exit "$status"
  '';
}
