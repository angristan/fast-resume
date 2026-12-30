{
  tallyhoSrc ? import ./tallyho.nix,
  target ? null,
  runId ? null,
}:
let
  pkgs = import (tallyhoSrc + "/pkgs.nix");
  # Python runs on the host. The host must also be able to run the target.
  app = import ./default.nix { inherit tallyhoSrc target; };
in
pkgs.runCommand "fr-blood-integration"
  (
    {
      nativeBuildInputs = [ pkgs.python3 ];
    }
    // pkgs.lib.optionalAttrs (runId != null) {
      # A fresh ID tests this machine even if Nix has already cached the app.
      inherit runId;
      preferLocalBuild = true;
      allowSubstitutes = false;
    }
  )
  ''
    export HOME=$TMPDIR/home
    mkdir -p "$HOME"
    fr=${app}/bin/fr-blood
    # The picker and integrity checks load fixtures next to their scripts.
    cp ${./compare.py} compare.py
    cp ${./interactive.py} interactive.py
    cp ${./preview_test.py} preview_test.py
    cp ${./persistent.py} persistent.py
    cp ${./readers.py} readers.py
    cp ${./strict_transcript.py} strict_transcript.py
    cp ${./adapter_integrity.py} adapter_integrity.py
    cp ${./database_integrity.py} database_integrity.py
    python3 -ISB compare.py "$fr"
    python3 -ISB persistent.py "$fr"
    python3 -ISB strict_transcript.py "$fr"
    python3 -ISB adapter_integrity.py "$fr"
    python3 -ISB database_integrity.py "$fr"
    python3 -ISB interactive.py "$fr" --artwork
    python3 -ISB preview_test.py "$fr"
    ${pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
      cp ${./progressive.py} progressive.py
      python3 -ISB progressive.py "$fr"
    ''}
    touch "$out"
  ''
