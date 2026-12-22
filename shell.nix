{
  pkgs ? import <nixpkgs> { },
}:

pkgs.mkShell {
  packages = [
    pkgs.rustup
    pkgs.cargo-bootimage
    pkgs.qemu
  ];
}
