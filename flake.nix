{
  description = "Mellow (nmb) — lightweight desktop music player for Linux";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = f:
        nixpkgs.lib.genAttrs systems (system: f (import nixpkgs { inherit system; }));

      mkNmb = pkgs:
        let
          runtimeLibs = with pkgs; [
            alsa-lib
            dbus
            libGL
            libxkbcommon
            wayland
            xorg.libX11
            xorg.libXcursor
            xorg.libXi
            xorg.libXrandr
            xorg.libXext
            xorg.libXfixes
            xorg.libXrender
            xorg.libxcb
          ];
        in
        pkgs.rustPlatform.buildRustPackage {
          pname = "nmb";
          version = "0.1.12";
          src = ./.;

          cargoLock.lockFile = ./Cargo.lock;

          nativeBuildInputs = with pkgs; [ pkg-config makeWrapper ];
          buildInputs = runtimeLibs ++ (with pkgs; [ wayland-protocols ]);

          # В репозитории лежит локальный ALSA shim для обычных сборок;
          # в Nix используем системные библиотеки из buildInputs.
          preBuild = ''
            rm -f .cargo/config.toml
          '';

          postInstall = ''
            wrapProgram "$out/bin/nmb" \
              --prefix PATH : ${pkgs.lib.makeBinPath [ pkgs.yt-dlp ]} \
              --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath runtimeLibs}
          '';

          meta = with pkgs.lib; {
            description = "Mellow (nmb) — lightweight desktop music player for Linux";
            mainProgram = "nmb";
            platforms = platforms.linux;
          };
        };
    in
    {
      packages = forAllSystems (pkgs:
        let nmb = mkNmb pkgs;
        in {
          default = nmb;
          nmb = nmb;
        });

      apps = forAllSystems (pkgs: {
        default = {
          type = "app";
          program = "${self.packages.${pkgs.system}.nmb}/bin/nmb";
        };
      });

      devShells = forAllSystems (pkgs:
        let
          libs = with pkgs; [
            alsa-lib
            dbus
            libGL
            libxkbcommon
            wayland
            wayland-protocols
            xorg.libX11
            xorg.libXcursor
            xorg.libXi
            xorg.libXrandr
            xorg.libXext
            xorg.libXfixes
            xorg.libXrender
            xorg.libxcb
          ];
        in
        pkgs.mkShell {
          nativeBuildInputs = with pkgs; [
            rustc
            cargo
            rustfmt
            clippy
            pkg-config
          ];
          buildInputs = libs ++ (with pkgs; [ yt-dlp ]);

          shellHook = ''
            export PKG_CONFIG_PATH="${
              pkgs.lib.makeSearchPathOutput "dev" "lib/pkgconfig" libs
            }:${pkgs.lib.makeSearchPathOutput "dev" "share/pkgconfig" libs}''${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
          '';
        });
    };
}
