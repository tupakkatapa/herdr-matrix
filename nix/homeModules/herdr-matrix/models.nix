# Downloads the models the bot needs to `dir`, each checked against its
# sha256. The bot looks for a model each time it uses one, so it needs no
# restart; after a new one this starts the voice server when `speak`, and
# starts the whisper server again when `hear`.
{ lib
, writeShellApplication
, coreutils
, curl
, systemd
, dir
, files
, speak ? false
, hear ? false
}:
writeShellApplication {
  name = "herdr-matrix-models";
  runtimeInputs = [ coreutils curl ] ++ lib.optional (speak || hear) systemd;
  text = ''
    mkdir -p ${dir}
    status=0
    ${lib.optionalString (speak || hear) "fetched=0"}
    while read -r path url sha256; do
      [[ -e $path ]] && continue
      echo "downloading $url"
      if ! curl -fsSL --connect-timeout 30 --max-time 600 --retry 5 --retry-delay 10 --retry-all-errors -C - -o "$path.part" "$url"; then
        echo "failed to download $url"
        status=1
      elif echo "$sha256  $path.part" | sha256sum -c --status; then
        mv "$path.part" "$path"
        ${lib.optionalString (speak || hear) "fetched=1"}
      else
        echo "wrong hash: $url"
        rm "$path.part"
        status=1
      fi
    done <<'EOF'
    ${lib.concatMapStringsSep "\n" (file: "${file.path} ${file.url} ${file.sha256}") files}
    EOF
  '' + lib.optionalString speak ''
    if ((fetched)); then
      systemctl --user start --no-block herdr-matrix-speak.service
    fi
  '' + lib.optionalString hear ''
    # A server that ran without the VAD model does not see it until it starts again
    if ((fetched)); then
      systemctl --user restart --no-block herdr-matrix-hear.service
    fi
  '' + ''
    exit "$status"
  '';
}
