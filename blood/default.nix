{
  tallyhoSrc ? import ./tallyho.nix,
  target ? null,
  opt ? "3",
}:
let
  pkgs = import ./pkgs.nix { inherit tallyhoSrc; };
  build = import (tallyhoSrc + "/nix/target.nix") { inherit pkgs target opt; };
  # Use the same library input for a fetched archive and a local checkout.
  tallyho = builtins.path { path = tallyhoSrc + "/tallyho"; };
  app = pkgs.lib.cleanSourceWith {
    src = ./.;
    filter =
      path: type:
      type == "regular" && pkgs.lib.hasSuffix ".blood" path && baseNameOf path != "embedded.blood";
  };
in
pkgs.runCommand "fr-blood" pkgs.bloodBuild ''
  export HOME=$TMPDIR/home BLOOD_CACHE_DIR=$TMPDIR/cache BLOOD_JOBS=$NIX_BUILD_CORES
  mkdir -p "$HOME" src/app src/pkg/ui "$out/bin"
  cd src
  cp -r ${tallyho} tallyho
  # Resolve regex from this workspace, including when Tallyho declares
  # it as a registry dependency. Older checkouts already use the workspace.
  if grep -Fq 'source: .Blood' tallyho/package.blood; then
    chmod u+w tallyho tallyho/package.blood
    substituteInPlace tallyho/package.blood \
      --replace-fail 'Dep { name: "regex", source: .Blood }' 'Dep { name: "regex" }'
  fi
  ${import (tallyhoSrc + "/nix/notices.nix") { inherit pkgs; }}
  install -Dm644 ${../LICENSE} "$out/share/doc/fr-blood/LICENSE"
  ln -s ../tallyho/THIRD_PARTY_NOTICES.md "$out/share/doc/fr-blood/THIRD_PARTY_NOTICES.md"
  cp -r ${./artwork} artwork
  cp -r ${pkgs.blood.source}/pkg/{bsqlite,time,verify,terminal,ansi,regex,image} pkg/
  cp -r ${pkgs.blood.source}/pkg/ui/tokens pkg/ui/
  blood --version
  # Blood checks every member on load. Build the host converter before
  # adding the app that calls its generated embedded_logo function.
  echo 'Workspace { members: ["artwork", "pkg/image", "pkg/verify"] }' > workspace.blood
  mkdir -p "$out/share/fr-blood"
  cp ${../assets/agents}/*.png "$out/share/fr-blood/"
  blood build --release --opt 3 artwork.main -o "$TMPDIR/artwork-bin"
  cp ${app}/*.blood app/
  "$TMPDIR/artwork-bin" "$out/share/fr-blood" app/embedded.blood
  echo 'Workspace { members: ["app", "artwork", "pkg/image", "tallyho", "pkg/regex", "pkg/bsqlite", "pkg/time", "pkg/verify", "pkg/terminal", "pkg/ansi", "pkg/ui/tokens"] }' > workspace.blood
  blood test app/*_tests.blood
  blood check fr artwork
  blood lint fr artwork
  ${build "fr.main" "$out/bin/fr-blood"}
''
