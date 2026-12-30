# Keep Tallyho's build targets and nixpkgs while the pinned library uses
# an older compiler. Use one Blood release for the toolchain and pkg sources.
{ tallyhoSrc }:
let
  pkgs = import (tallyhoSrc + "/pkgs.nix");
  # grisetio/blood-nix for Blood 0.0.28.
  bloodNix = builtins.fetchTarball {
    url = "https://codeload.github.com/grisetio/blood-nix/tar.gz/f4be4e1a9e4cd33d650528ee950029fcf42f47b3";
    sha256 = "sha256-9czbcoJ07fh3nOBcK2E16pr87hH6tRq2kDvuRuf8ji4=";
  };
  inherit (import bloodNix { inherit pkgs; }) blood;
  # On Linux, blood-nix reseals the standard library after patching the
  # executable. Run that step offline with Nix's build parallelism.
  compiler = blood.override {
    callPackage =
      path: args:
      let
        package = pkgs.callPackage path args;
      in
      if baseNameOf path == "unwrapped.nix" then
        package.overrideAttrs {
          BLOOD_OFFLINE = "1";
          preInstall = "export BLOOD_JOBS=$NIX_BUILD_CORES";
        }
      else
        package;
  };
in
assert compiler.version == "0.0.28";
pkgs
// {
  blood = compiler;
  bloodBuild = removeAttrs pkgs.bloodBuild [ "BLOOD_DAEMON" ] // {
    nativeBuildInputs = [ compiler ];
    BLOOD_TOOLCHAIN_AUTO = "0";
    BLOOD_STD_STORE = "${compiler}/libexec/blood/std-store";
  };
}
