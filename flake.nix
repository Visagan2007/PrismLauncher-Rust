{
  description = "Prism Launcher (Rust), an independent Minecraft instance manager";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      eachSystem = nixpkgs.lib.genAttrs systems;
    in {
      packages = eachSystem (system:
        let
          pkgs = import nixpkgs { inherit system; };
          manifest = builtins.fromTOML (builtins.readFile ./Cargo.toml);
          libraries = with pkgs; [
            libGL libxkbcommon wayland
            xorg.libX11 xorg.libXcursor xorg.libXi xorg.libXrandr xorg.libxcb
          ];
          launcher = pkgs.rustPlatform.buildRustPackage {
            pname = "prism-launcher-rust";
            inherit (manifest.package) version;
            src = pkgs.lib.cleanSource self;
            cargoLock.lockFile = ./Cargo.lock;
            nativeBuildInputs = with pkgs; [ pkg-config python3 makeWrapper ];
            buildInputs = libraries;
            cargoTestFlags = [ "--" "--test-threads=1" ];
            postInstall = ''
              sh scripts/install-linux.sh "$out/bin/PrismLauncher-Rust" "$version" "$out" ""
              rm "$out/bin/PrismLauncher-Rust"
              wrapProgram "$out/bin/prism-rust" \
                --prefix LD_LIBRARY_PATH : "${pkgs.lib.makeLibraryPath libraries}" \
                --prefix PATH : "${pkgs.lib.makeBinPath [ pkgs.xdg-utils ]}"
            '';
            meta = {
              description = "Manage Minecraft instances and modpacks";
              homepage = "https://github.com/Visagan2007/PrismLauncher-Rust";
              license = pkgs.lib.licenses.gpl3Only;
              platforms = systems;
              mainProgram = "prism-rust";
            };
          };
        in { default = launcher; prism-launcher-rust = launcher; });
      apps = eachSystem (system: {
        default = {
          type = "app";
          program = "${self.packages.${system}.default}/bin/prism-rust";
        };
      });
    };
}
