{
  description = "sonnette - global admission control with capacity leases";

  inputs = {
    # Every input is fetched over git, not as a GitHub tarball: the cloud
    # session proxy refuses GitHub tarballs, so tarball inputs cannot lock there.
    nixpkgs.url = "git+https://github.com/NixOS/nixpkgs?ref=nixos-unstable&shallow=1";
    systems.url = "git+https://github.com/nix-systems/default?shallow=1";
    flake-utils = {
      url = "git+https://github.com/numtide/flake-utils?shallow=1";
      inputs.systems.follows = "systems";
    };
    rust-overlay = {
      url = "git+https://github.com/oxalica/rust-overlay?shallow=1";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { self, nixpkgs, systems, flake-utils, rust-overlay }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ (import rust-overlay) ];
        };

        # The version and the components come from rust-toolchain.toml.
        toolchain = (builtins.fromTOML (builtins.readFile ./rust-toolchain.toml)).toolchain;
        rust-toolchain = pkgs.rust-bin.stable.${toolchain.channel}.default.override {
          extensions = toolchain.components or [ ];
          targets = toolchain.targets or [ ];
        };
      in
      {
        devShells.default = pkgs.mkShell {
          buildInputs = with pkgs; [
            rust-toolchain
            gcc
            cargo-nextest
            release-plz
            jq
          ];

          shellHook = ''
            export RUST_BACKTRACE=1
            echo "sonnette: $(rustc --version)"
          '';

          RUST_SRC_PATH = "${rust-toolchain}/lib/rustlib/src/rust/library";
        };
      }
    );
}
